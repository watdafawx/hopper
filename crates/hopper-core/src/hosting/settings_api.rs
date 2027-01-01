//! What a server's Settings pages read and save, as the JSON the panel's
//! routes carry (see crates/hopperd/README.md, "API (v1)"): its
//! server.properties, memory and Java arguments, and its Minecraft and
//! loader version. Hopper Server answers its routes with this, and Hopper
//! desktop's [`LocalApi`](super::local_api::LocalApi) answers the same ones
//! for a server on this PC.

use super::jvm::{self, JvmArgs, JvmPreset};
use super::properties::{self, PropKind, Properties};
use super::version_change::{self as vc, ModFit};
use super::{ServerLoader, create, motd, script};
use crate::java::{JavaInstall, Side};
use crate::jobs::Job;
use crate::jvm_args::{self, Options, Target};
use crate::undo::PackRestore;
use crate::{jvm_advice, jvm_editor};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ---- server.properties --------------------------------------------------------

fn spec_json(s: &properties::PropSpec) -> Value {
    let (kind, options, min, max) = match s.kind {
        PropKind::Bool => ("bool", None, None, None),
        PropKind::Int { min, max } => ("int", None, Some(min), Some(max)),
        PropKind::Enum(o) => ("enum", Some(o), None, None),
        PropKind::String => ("string", None, None, None),
    };
    json!({ "key": s.key, "label": s.label, "kind": kind, "options": options, "min": min, "max": max,
            "description": s.description, "default": s.default })
}

/// `GET .../properties`: the file's values without the keys `hide` picks,
/// what Hopper knows about the common ones, and the message as a template
/// ({pack_version}…) with the values its variables have now (`vars`).
/// `locked`: keys that can't be changed now, and why.
pub fn props(root: &Path, vars: BTreeMap<String, String>, locked: &BTreeMap<&str, &str>, hide: impl Fn(&str) -> bool) -> anyhow::Result<Value> {
    let p = Properties::load(&root.join("server.properties"))?;
    let message = motd::template(root);
    let mut values: BTreeMap<&str, &str> = p.entries().collect();
    values.retain(|k, _| !hide(k));
    if values.contains_key("motd") || !message.is_empty() {
        values.insert("motd", &message);
    }
    Ok(json!({
        "values": values,
        "specs": properties::COMMON.iter().map(spec_json).collect::<Vec<_>>(),
        "motd_vars": vars,
        "locked": locked,
    }))
}

/// `PUT .../properties`: changes keys (others stay as they are, comments
/// too). Known keys are checked first; nothing is written when one is
/// wrong. A key left out keeps its value, so a page that wasn't shown a
/// password never wipes it.
pub fn save_props(root: &Path, mut values: BTreeMap<String, String>, locked: &BTreeMap<&str, &str>) -> anyhow::Result<()> {
    for (k, v) in &values {
        // The message has two lines; nothing else may break a line.
        let lines_ok = k == "motd" && v.lines().count() <= 2 && !v.contains('\r');
        if k.trim().is_empty() || k.contains(['=', '\n', '\r']) || (!lines_ok && v.contains(['\n', '\r'])) {
            anyhow::bail!("\"{k}\" can't be saved");
        }
        if let Some(s) = properties::spec(k) {
            s.validate(v).map_err(anyhow::Error::msg)?;
        }
    }
    let message = values.remove("motd");
    let path = root.join("server.properties");
    let mut p = Properties::load(&path)?;
    // A key the relay set stays as it is (sending it unchanged is fine).
    for (k, v) in &values {
        if let Some(why) = locked.get(k.as_str())
            && p.get(k).map(str::trim) != Some(v.trim())
        {
            anyhow::bail!("{k} can't be changed now. {why} Stop using the relay on this server, or play at home, to change it.");
        }
    }
    for (k, v) in values {
        p.set(&k, v.trim());
    }
    p.save(&path)?;
    // After the rest: {difficulty} and the like fill in from the new values.
    if let Some(t) = message {
        motd::save(root, &t)?;
    }
    Ok(())
}

// ---- memory and Java arguments ---------------------------------------------------

/// The Java the server starts with (what the start script says, or the
/// one Hopper puts in place of a plain `java`) and what it is, when it can
/// be run.
pub fn java_install(root: &Path) -> (Option<String>, Option<JavaInstall>) {
    let java = script::launch_command(root).ok().map(|l| l.java.to_string_lossy().into_owned()).or_else(|| crate::server::load(root).java);
    let install = java.as_deref().and_then(|j| crate::java::inspect(Path::new(j)));
    (java, install)
}

/// The Java the generator writes flags for: the server's, else Java 21
/// (what a server Hopper makes gets).
pub fn target_of(install: Option<&JavaInstall>) -> Target {
    install.map(Target::of).unwrap_or(Target { major: Some(21), ..Target::default() })
}

/// An argument as a line of the box: quoted when it has spaces (`flagsToText` in the panel's page).
fn quote_arg(f: &str) -> String {
    if f.chars().any(char::is_whitespace) { format!("\"{f}\"") } else { f.to_string() }
}

/// What the Memory & Java page shows for these arguments: the generator's
/// rows, the flags it doesn't cover and how the server would start (script
/// line and args file). The problems are for the box's text, as the editor
/// shows it.
pub fn jvm_view(root: &Path, a: &JvmArgs, target: Target) -> Value {
    let line = a.args().iter().map(|f| jvm::quote(f)).collect::<Vec<_>>().join(" ");
    let o = Options::parse(&jvm_args::without_memory(&line));
    // The script's own line and the args file apart, as the files hold
    // them, so the flags don't look written into both.
    let start = script::start_preview(root, a).ok();
    json!({
        "rows": o.rows(target), "extra": o.extra,
        "problems": jvm_editor::problems(&a.flags.iter().map(|f| quote_arg(f)).collect::<Vec<_>>().join("\n"), target, jvm_editor::Memory::Dropped),
        "advice": jvm_advice::advice(&line, target, Side::Server),
        "start": start,
        "target": { "major": target.major, "graalvm": target.graalvm, "oracle": target.oracle },
    })
}

/// The files that decide how the server starts and that exist: start
/// scripts and the JVM arguments file.
fn start_files(root: &Path) -> Vec<&'static str> {
    script::SCRIPTS.into_iter().chain([jvm::ARGS_FILE]).filter(|f| root.join(f).is_file()).collect()
}

/// `GET .../jvm`. `host_memory`: the machine's memory in bytes.
pub fn jvm(root: &Path, host_memory: u64) -> anyhow::Result<Value> {
    let a = JvmArgs::load(root)?;
    let (java, install) = java_install(root);
    let major = install.as_ref().map(|j| j.major);
    let view = jvm_view(root, &a, target_of(install.as_ref()));
    let presets: Vec<Value> = [JvmPreset::Aikar, JvmPreset::Zgc, JvmPreset::Plain]
        .into_iter()
        .map(|p| json!({ "id": format!("{p:?}").to_lowercase(), "label": p.label(), "supported": p.supported(major.unwrap_or(21)) }))
        .collect();
    // The heap the server starts with: the last -Xmx on its command
    // line, from user_jvm_args.txt or the start script (BCG's start.bat
    // says -Xmx8G and has no args file). None: the JVM's default.
    let memory = script::start_info(root).max_memory_mb.or(a.xmx_mb);
    let host_mb = host_memory / (1024 * 1024);
    let mut v = json!({
        "memory_mb": memory, "preset": format!("{:?}", a.preset()).to_lowercase(), "flags": a.flags,
        "presets": presets, "java": java, "java_major": major, "host_memory_mb": host_mb,
        "files": start_files(root), "xms_mb": a.xms_mb, "xmx_mb": a.xmx_mb,
        "memory_max_mb": jvm_args::memory_max_mb(host_mb),
        "catalog": jvm_args::catalog().iter().map(|(t, d)| json!({ "insert": t, "detail": d })).collect::<Vec<_>>(),
    });
    if let (Value::Object(v), Value::Object(more)) = (&mut v, view) {
        v.extend(more);
    }
    Ok(v)
}

/// `PUT .../jvm`.
#[derive(Deserialize)]
pub struct JvmEdit {
    memory_mb: Option<u32>,
    preset: Option<String>,
    /// The Java flags, one or more per line, replacing every flag in
    /// user_jvm_args.txt. An -Xmx / -Xms in it sets memory too.
    flags_text: Option<String>,
    /// -Xms on its own (a two-thumb slider), applied last: 0 leaves it
    /// out, above -Xmx it becomes -Xmx.
    xms_mb: Option<u32>,
}

pub fn save_jvm(root: &Path, b: JvmEdit) -> anyhow::Result<()> {
    let mut a = JvmArgs::load(root)?;
    if let Some(mb) = b.memory_mb {
        anyhow::ensure!((512..=262_144).contains(&mb), "Memory must be between 512 MB and 256 GB.");
        a.set_memory(mb);
        // A start script with its own -Xmx (start.bat packs) gets it too.
        script::set_script_memory(root, mb)?;
    }
    if let Some(p) = b.preset {
        let preset = match p.as_str() {
            "aikar" => JvmPreset::Aikar,
            "zgc" => JvmPreset::Zgc,
            "plain" => JvmPreset::Plain,
            other => anyhow::bail!("Unknown preset {other}"),
        };
        let major = java_install(root).1.map_or(21, |j| j.major);
        anyhow::ensure!(preset.supported(major), "{} needs a newer Java than this server's (Java {major}).", preset.label());
        a.set_preset(preset, major);
    }
    if let Some(t) = b.flags_text {
        let p = JvmArgs::parse(&t);
        a.flags = p.flags;
        if p.xmx_mb.is_some() {
            a.xmx_mb = p.xmx_mb;
        }
        if p.xms_mb.is_some() {
            a.xms_mb = p.xms_mb;
        }
    }
    if let Some(xms) = b.xms_mb {
        let xmx = a.xmx_mb.unwrap_or(xms.max(1024));
        a.set_memory_range(Some(xms), xmx);
    }
    // Java won't start with a minimum heap above the maximum.
    if let (Some(min), Some(max)) = (a.xms_mb, a.xmx_mb)
        && min > max
    {
        a.xms_mb = Some(max);
    }
    a.save(root)
}

// ---- Minecraft and loader version ----------------------------------------------------

/// `GET .../version`: what the server runs, the warnings a modpack's own
/// Minecraft needs, and the last change.
pub fn version(root: &Path) -> Value {
    let have = vc::installed(root);
    let java = script::read_launch(root).ok().map(|(l, _)| l.java);
    let major = java.as_deref().and_then(crate::java::inspect).map(|j| j.major);
    let record = vc::Record::load(root).map(|r| {
        let mut v = serde_json::to_value(&r).unwrap_or_default();
        v["ran_since"] = json!(r.ran_since(root));
        v["ok"] = json!(r.ok());
        v["can_undo"] = json!(r.can_undo());
        v
    });
    json!({
        "installed": have,
        "label": have.label(),
        "pack": crate::server_pack_update::recorded(root).is_some(),
        "risk": { "title": crate::mc_change::RISK_TITLE, "points": crate::mc_change::RISKS, "ack": crate::mc_change::RISK_ACK, "button": crate::mc_change::RISK_BUTTON },
        "java": java.map(|j| j.to_string_lossy().into_owned()),
        "java_major": major,
        "record": record,
    })
}

/// A Minecraft and loader version picked for a server.
#[derive(Clone, Deserialize)]
pub struct Pick {
    pub minecraft: String,
    #[serde(default)]
    pub loader_version: String,
}

/// The loader `pick` means on a server that runs `have`. Refuses what
/// isn't a version: it becomes part of file and web addresses.
pub fn version_target(have: &vc::Installed, pick: &Pick) -> anyhow::Result<ServerLoader> {
    // A server whose Minecraft Hopper can't tell sends none.
    let ok = |v: &str| v.is_empty() || create::valid_version(v);
    anyhow::ensure!(ok(pick.loader_version.trim()) && ok(&pick.minecraft), "That isn't a version.");
    anyhow::ensure!(!have.kind.is_empty(), "Hopper can't tell what this server runs, so it can't change its version.");
    vc::loader_for(&have.kind, pick.loader_version.trim())
}

/// `POST .../version/check`: what changing to `pick` would mean (Java, the
/// loader's changelog, mods). `inst`: the server's mods, when they can be
/// read.
pub fn version_check(root: &Path, inst: Option<&crate::instances::Instance>, pick: &Pick, job: &Job) -> anyhow::Result<Value> {
    let have = vc::installed(root);
    version_target(&have, pick)?;
    let need = crate::java::recommended_major(&pick.minecraft);
    let java = script::read_launch(root).ok().map(|(l, _)| l.java);
    let bare = java.as_deref().is_some_and(script::is_bare_java);
    let major = java.as_deref().and_then(crate::java::inspect).map(|j| j.major);
    let installed_java = crate::java::best(&crate::java::detect(Path::new("")), &pick.minecraft, Side::Server).map(|r| r.install.major);
    let to_version = pick.loader_version.trim().to_string();
    let same = pick.minecraft == have.minecraft;
    let changes = if same && !have.version.is_empty() && !to_version.is_empty() && matches!(have.kind.as_str(), "neoforge" | "forge" | "fabric") {
        job.detail("Reading the loader's changelog");
        crate::loader_changes::between(&have.kind, &have.minecraft, &have.version, &to_version)
            .map(|v| v.into_iter().map(|c| json!({ "version": c.version, "text": c.text })).collect::<Vec<_>>())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mods: Vec<ModFit> = match inst {
        Some(inst) if !same => {
            job.detail("Looking up mods for the new version");
            let to = vc::Installed { minecraft: pick.minecraft.clone(), kind: have.kind.clone(), version: to_version };
            vc::mod_check_with(inst, &pick.minecraft, &to.instance_loader(), &|i, n| job.progress(i, n))
        }
        _ => Vec::new(),
    };
    let jars = std::fs::read_dir(root.join("mods")).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".jar")).count();
    Ok(json!({
        "same_minecraft": same,
        "java": { "need": need, "have": major, "bare": bare, "ok": bare || major.is_some_and(|m| m >= need), "installed": installed_java },
        "changes": changes,
        "mods": mods,
        "mod_count": jars,
        "backup_size": super::clone::sizes(root).total,
    }))
}

/// `POST .../version/change`.
#[derive(Deserialize)]
pub struct VersionChange {
    #[serde(flatten)]
    pub pick: Pick,
    /// The mod check's answer (Minecraft changes).
    #[serde(default)]
    mods: Vec<ModFit>,
    #[serde(default)]
    update_mods: bool,
    #[serde(default)]
    off_none: bool,
    #[serde(default)]
    off_unknown: bool,
    /// Back the whole server up first (the "Back up the server first"
    /// tick; off unless the person asks). Without it a Minecraft change
    /// can't be undone.
    #[serde(default)]
    backup_first: bool,
    /// Ticked "I understand" (a modpack's own Minecraft changes).
    #[serde(default)]
    pack_ack: bool,
}

/// Whether `b` can be done to the server in `root`; the loader it means.
/// Quick, so a panel can answer before it starts a job.
pub fn check_change(root: &Path, b: &VersionChange) -> anyhow::Result<ServerLoader> {
    let have = vc::installed(root);
    let loader = version_target(&have, &b.pick)?;
    if crate::server_pack_update::recorded(root).is_some() && b.pick.minecraft != have.minecraft && !b.pack_ack {
        anyhow::bail!("Tick \"{}\" first: this changes a modpack's own Minecraft.", crate::mc_change::RISK_ACK);
    }
    Ok(loader)
}

/// Changes the version of the stopped server in `root`, with its mods when
/// its Minecraft changes. History names `who` on the mods.
pub fn change_version(root: &Path, b: VersionChange, who: crate::actor::Who, job: &Job) -> anyhow::Result<vc::Record> {
    let loader = check_change(root, &b)?;
    // Before a Java is downloaded for it.
    crate::remotefs::local_only(root, "Changing the loader")?;
    let same_mc = b.pick.minecraft == vc::installed(root).minecraft;
    let java = java_for(&b.pick.minecraft, job)?;
    let change = vc::Change { minecraft: b.pick.minecraft, loader, version: b.pick.loader_version.trim().to_string(), java, backup: b.backup_first };
    let mut r = vc::change(root, &change, job)?;
    if !same_mc && !b.mods.is_empty() {
        // History's Undo all puts this back: the server's loader as a
        // kind and version ("neoforge-21.1.200", "vanilla-").
        let mark = crate::backups::McMark {
            to: r.to.minecraft.clone(),
            to_loader: format!("{}-{}", r.to.kind, r.to.version),
            from: r.from.minecraft.clone(),
            from_loader: format!("{}-{}", r.from.kind, r.from.version),
            undone: false,
            of: 0,
        };
        let done = vc::apply_mods(root, &mark, &b.mods, b.update_mods, b.off_none, b.off_unknown, who, job);
        r.notes.extend(done.notes());
        r.save(root)?;
    }
    Ok(r)
}

/// Whether the last version change can be undone, and why not.
pub fn check_undo(root: &Path) -> anyhow::Result<()> {
    match vc::Record::load(root) {
        None => anyhow::bail!("There's no version change to undo."),
        Some(r) if !r.can_undo() => anyhow::bail!("No backup was made before this Minecraft change, so it can't be undone."),
        Some(_) => Ok(()),
    }
}

/// `POST .../version/undo`: the last change put back.
pub fn undo_version(root: &Path, job: &Job) -> anyhow::Result<Value> {
    check_undo(root)?;
    let r = vc::undo(root, job)?;
    Ok(json!({ "label": r.from.label(), "minecraft": r.from.minecraft }))
}

/// History's Undo all on a Minecraft change of the stopped server in
/// `root`: installs the version and loader it was on before (`m.from`),
/// as the Version page changes it, without a backup. `Moved` when the
/// server was changed again since, `Unknown` when History doesn't know what
/// it was on.
pub fn put_minecraft_back(root: &Path, m: &crate::backups::McMark, job: &Job) -> anyhow::Result<PackRestore> {
    if !m.can_put_back() {
        return Ok(PackRestore::Unknown);
    }
    let have = vc::installed(root);
    if have.minecraft != m.to {
        return Ok(PackRestore::Moved { version: have.minecraft });
    }
    let (kind, version) = m.from_loader.split_once('-').unwrap_or((m.from_loader.as_str(), ""));
    let loader = vc::loader_for(kind, version)?;
    let java = java_for(&m.from, job)?;
    let change = vc::Change { minecraft: m.from.clone(), loader, version: version.to_string(), java, backup: false };
    vc::change(root, &change, job)?;
    Ok(PackRestore::Restored { version: m.from.clone() })
}

/// A Java that runs `mc`'s server: an installed one, else Temurin downloaded.
pub fn java_for(mc: &str, job: &Job) -> anyhow::Result<PathBuf> {
    use crate::java;
    job.detail("Finding Java");
    let installs = java::detect(Path::new(""));
    if let Some(r) = java::best(&installs, mc, Side::Server) {
        return Ok(script::console_java(&r.install.exe));
    }
    crate::javadl::install_temurin(java::recommended_major(mc), crate::javadl::Package::Jdk, job)
}

/// `GET /meta/loaders/{mc}`: every loader's versions for Minecraft `mc`,
/// newest first, and the one to pick by default where a loader names one.
pub fn loader_versions(mc: &str) -> anyhow::Result<Value> {
    // It becomes part of the lists' addresses.
    anyhow::ensure!(create::valid_version(mc), "That isn't a Minecraft version.");
    // The mod loaders' lists, Paper's and Purpur's builds and Forge's
    // recommended version, fetched at once. A list that fails is left out
    // (old Minecraft versions have no NeoForge, Paper starts at 1.8...).
    let (list, paper, purpur, forge_pick) = std::thread::scope(|s| {
        let l = s.spawn(|| crate::cf::loader_versions(mc).unwrap_or_default());
        let p = s.spawn(|| create::paper_builds(mc).unwrap_or_default());
        let u = s.spawn(|| create::purpur_builds(mc).unwrap_or_default());
        let f = s.spawn(|| create::forge_promoted(mc));
        (
            l.join().unwrap_or_default(),
            p.join().unwrap_or_default(),
            u.join().unwrap_or_default(),
            f.join().ok().flatten(),
        )
    });
    let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for l in list {
        if let Some((kind, v)) = l.name.split_once('-') {
            by.entry(kind.to_string()).or_default().push(v.to_string());
        }
    }
    for (kind, builds) in [("paper", paper), ("purpur", purpur)] {
        if !builds.is_empty() {
            by.insert(kind.to_string(), builds);
        }
    }
    let mut recommended = serde_json::Map::new();
    // Forge's recommended version goes first, so forms pick it by default.
    if let (Some(pick), Some(forge)) = (forge_pick, by.get_mut("forge"))
        && let Some(i) = forge.iter().position(|v| *v == pick)
    {
        let v = forge.remove(i);
        forge.insert(0, v.clone());
        recommended.insert("forge".into(), json!(v));
    }
    for kind in ["paper", "purpur"] {
        if let Some(first) = by.get(kind).and_then(|b| b.first()) {
            recommended.insert(kind.into(), json!(first));
        }
    }
    Ok(json!({ "loaders": by, "recommended": recommended }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-settings-api-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn values(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
        kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn a_save_changes_only_what_it_was_sent() {
        let root = temp("props");
        let file = root.join("server.properties");
        std::fs::write(&file, "#mine\nmax-players=50\npvp=true\nrcon.password=x\n").unwrap();
        save_props(&root, values(&[("pvp", "false")]), &BTreeMap::new()).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap().replace('\r', ""), "#mine\nmax-players=50\npvp=false\nrcon.password=x\n");
        // One wrong value: nothing is written.
        assert!(save_props(&root, values(&[("pvp", "true"), ("max-players", "lots")]), &BTreeMap::new()).is_err());
        assert!(std::fs::read_to_string(&file).unwrap().contains("pvp=false"));
        // A locked key only as it is.
        let locked = BTreeMap::from([("max-players", "The relay set it.")]);
        assert!(save_props(&root, values(&[("max-players", "50")]), &locked).is_ok());
        assert!(save_props(&root, values(&[("max-players", "10")]), &locked).unwrap_err().to_string().contains("The relay set it."));
        // A hidden key isn't in the answer.
        let v = props(&root, BTreeMap::new(), &locked, |k| k == "rcon.password").unwrap();
        assert!(v["values"].get("rcon.password").is_none() && v["values"]["pvp"] == "false");
        assert_eq!(v["locked"]["max-players"], "The relay set it.");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_java_save_keeps_what_it_wasnt_sent() {
        let root = temp("jvm");
        let edit = |v: Value| serde_json::from_value::<JvmEdit>(v).unwrap();
        JvmArgs::parse("-Xms2G\n-Xmx4G\n-Da=2\n").save(&root).unwrap();
        // Only the memory: the flag stays.
        save_jvm(&root, edit(json!({ "memory_mb": 8192, "xms_mb": 0 }))).unwrap();
        let a = JvmArgs::load(&root).unwrap();
        assert_eq!((a.xms_mb, a.xmx_mb, a.flags), (None, Some(8192), vec!["-Da=2".to_string()]));
        // Only the flags: the memory stays.
        save_jvm(&root, edit(json!({ "flags_text": "-Da=3" }))).unwrap();
        let a = JvmArgs::load(&root).unwrap();
        assert_eq!((a.xmx_mb, a.flags), (Some(8192), vec!["-Da=3".to_string()]));
        assert!(save_jvm(&root, edit(json!({ "memory_mb": 5 }))).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_versions_are_changed_to() {
        let have = vc::Installed { kind: "neoforge".into(), ..Default::default() };
        let to = |mc: &str, v: &str| version_target(&have, &Pick { minecraft: mc.into(), loader_version: v.into() }).is_ok();
        assert!(to("1.21.1", "21.1.256") && to("26.1", " 26.1.0.0-alpha.1+snapshot-1 ") && to("", "21.1.256"));
        for v in ["..", "21.1/../x", "21.1..1", "-21.1", "21.1\"", "21.1 & calc", "21.1\nx"] {
            assert!(!to("1.21.1", v), "{v}");
            assert!(!to(v, "21.1.256"), "{v}");
        }
        // Nothing Hopper can tell runs there.
        assert!(version_target(&vc::Installed::default(), &Pick { minecraft: "1.21.1".into(), loader_version: String::new() }).is_err());
    }

    #[test]
    fn a_modpacks_minecraft_needs_the_tick() {
        let root = temp("ack");
        super::super::HostedMeta { minecraft: "1.21.1".into(), loader: "Paper 100".into() }.save(&root).unwrap();
        let ask = |mc: &str, ack: bool| {
            check_change(&root, &serde_json::from_value(json!({ "minecraft": mc, "loader_version": "101", "pack_ack": ack })).unwrap())
        };
        // Not a modpack's server: no tick needed.
        assert!(ask("1.21.4", false).is_ok(), "{:?}", ask("1.21.4", false).err());
        std::fs::write(root.join(crate::server_pack_update::MARKER), r#"{"project_id":1,"pack_file_id":2,"server_pack_file_id":3,"server_pack":"p.zip"}"#).unwrap();
        assert!(crate::server_pack_update::recorded(&root).is_some());
        assert!(ask("1.21.4", false).unwrap_err().to_string().contains(crate::mc_change::RISK_ACK));
        assert!(ask("1.21.4", true).is_ok() && ask("1.21.1", false).is_ok());
        assert!(check_undo(&root).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
