//! Changing an instance's Minecraft version from its Settings.
//!
//! The steps: the loader follows (the recommended build for the new
//! version), an optional snapshot of mods, configs and `hopper.json` is
//! taken first, the version and loader are saved, then the mods the check
//! found are updated or turned off ([`apply_mods`]: every file goes to
//! History under one row). Undo puts the snapshot back, so it exists only
//! when the person ticked "Take a snapshot first": backups are theirs to
//! make.
//!
//! The check ([`mod_check_with`]) is the one Hopper Server's Version page
//! uses. A modpack's own Minecraft can change too, after a warning
//! ([`RISKS`]) the person acknowledges.

use crate::cf::LoaderVersion;
use crate::hosting::version_change::{Counts, ModFit, apply_mods};
use crate::instances::Instance;
use crate::jobs::Job;
use crate::snapshots::{self, Reason};
use anyhow::Context as _;
use std::path::Path;

/// The warning over a downloaded pack's Minecraft version (both apps).
pub const RISK_TITLE: &str = "This can break the pack";

/// What the warning says, one short line each.
pub const RISKS: [&str; 3] = [
    "The pack was made for its own Minecraft version. Some of its mods may have no file for the new one.",
    "The pack's next update may set the version back.",
    "A world opened on a newer Minecraft can't go back.",
];

/// The tick that unlocks the change, and the button it enables.
pub const RISK_ACK: &str = "I understand. Change it anyway.";
pub const RISK_BUTTON: &str = "Change anyway";

/// The loader build that goes with a new Minecraft version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// No loader: nothing to pick.
    Vanilla,
    /// This build (a `hopper.json` loader id: "neoforge-21.1.265").
    Build(String),
    /// The loader (its name: "neoforge") has no build for that version.
    NoBuild(String),
}

/// The loader of `loader` ("neoforge-21.1.200", "fabric-0.16.9") for the
/// version `builds` list: the recommended build, else the newest one
/// listed first.
pub fn pick_loader(loader: &str, builds: &[LoaderVersion]) -> Pick {
    let kind = loader.split('-').next().unwrap_or("");
    if kind.is_empty() {
        return Pick::Vanilla;
    }
    let prefix = format!("{kind}-");
    let mut options = builds.iter().filter(|v| v.name.starts_with(&prefix));
    let first = options.clone().next();
    match options.find(|v| v.recommended).or(first) {
        Some(v) => Pick::Build(v.name.clone()),
        None => Pick::NoBuild(kind.to_string()),
    }
}

/// What the person asked for.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub minecraft: String,
    /// The loader id to go with it ("" for vanilla).
    pub loader: String,
    /// The mod check's answer.
    pub fits: Vec<ModFit>,
    pub update: bool,
    pub off_none: bool,
    pub off_unknown: bool,
    /// "Take a snapshot first": what lets Undo exist.
    pub snapshot: bool,
    /// Ticked "I understand" (needed for a downloaded pack).
    pub pack_ack: bool,
    /// Who History names for the mods it changes.
    pub who: crate::actor::Who,
}

/// What a change did, for the result line and Undo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub from_minecraft: String,
    pub from_loader: String,
    pub to_minecraft: String,
    pub to_loader: String,
    /// The snapshot taken first (its id), when one was.
    pub snapshot: Option<String>,
    /// What it did to the mods.
    pub mods: crate::hosting::version_change::ModsDone,
}

impl Outcome {
    pub fn can_undo(&self) -> bool {
        self.snapshot.is_some()
    }
}

/// Changes the instance in `root` as `p` says. The game must be closed.
pub fn change(root: &Path, p: &Plan, job: &Job) -> anyhow::Result<Outcome> {
    let inst = crate::instances::load(root).with_context(|| format!("{} isn't an instance", root.display()))?;
    anyhow::ensure!(!p.minecraft.trim().is_empty(), "Pick a Minecraft version.");
    anyhow::ensure!(inst.game_version != p.minecraft, "It's on Minecraft {} already.", inst.game_version);
    anyhow::ensure!(!inst.pack.is_some() || p.pack_ack, "Tick \"{RISK_ACK}\" first: this changes a modpack's own Minecraft.");
    // The loader needs a build for the new version: "neoforge-21.4.90", not "neoforge-".
    let kind = inst.loader.split('-').next().unwrap_or("");
    let named = crate::hosting::version_change::kind_name(kind);
    let build = p.loader.strip_prefix(kind).and_then(|v| v.strip_prefix('-')).unwrap_or("");
    anyhow::ensure!(kind.is_empty() || !build.is_empty(), "{} has no build for Minecraft {}.", if named.is_empty() { kind } else { named }, p.minecraft);
    let mut out = Outcome {
        from_minecraft: inst.game_version.clone(),
        from_loader: inst.loader.clone(),
        to_minecraft: p.minecraft.clone(),
        to_loader: p.loader.clone(),
        ..Default::default()
    };
    if p.snapshot {
        let reason = Reason::VersionChange { from: inst.game_version.clone(), to: p.minecraft.clone() };
        out.snapshot = Some(snapshots::take_in(root, reason, job)?.id);
    }
    job.detail(format!("Setting Minecraft {}", p.minecraft));
    let (mc, loader) = (p.minecraft.clone(), p.loader.clone());
    Instance::update_on_disk(root, |i| {
        i.game_version = mc;
        if !loader.is_empty() {
            i.loader = loader;
        }
    })?;
    if !p.fits.is_empty() {
        let mark = crate::backups::McMark {
            to: p.minecraft.clone(),
            to_loader: if p.loader.is_empty() { inst.loader.clone() } else { p.loader.clone() },
            from: inst.game_version.clone(),
            from_loader: inst.loader.clone(),
            undone: false,
            of: 0,
        };
        out.mods = apply_mods(root, &mark, &p.fits, p.update, p.off_none, p.off_unknown, p.who.clone(), job);
    }
    // The finished card says what came of it, not the last file it fetched.
    job.detail(result_line(&out));
    Ok(out)
}

/// Puts the instance back as the snapshot taken before `o` had it: mods,
/// configs and `hopper.json`, so the version and loader too. The game must
/// be closed.
pub fn undo(root: &Path, o: &Outcome) -> anyhow::Result<()> {
    let id = o.snapshot.as_deref().context("No snapshot was taken before this change, so it can't be undone here.")?;
    snapshots::restore(root, id, false)?;
    Ok(())
}

/// The check's counts, for a line like "587 of 619 mods have a file for 1.21.4".
pub fn check_line(fits: &[ModFit], mc: &str) -> String {
    Counts::of(fits).line(mc)
}

/// The result as one line: "Now on Minecraft 1.21.4 · 23 mods switched, 9
/// turned off", then what failed.
pub fn result_line(o: &Outcome) -> String {
    let m = &o.mods;
    let line = now_on(&o.to_minecraft, &[(m.switched, "switched"), (m.off, "turned off")]);
    if m.failed.is_empty() { line } else { format!("{line}. Couldn't change: {}", m.failed.join(", ")) }
}

/// "Now on Minecraft 1.21.4 · 13 mods switched, 2 turned off": the line of a
/// finished Minecraft change, the player's own and a friend's alike. Each
/// count with what happened to that many mods; none left out at 0.
pub fn now_on(minecraft: &str, counts: &[(usize, &str)]) -> String {
    let parts: Vec<String> = counts
        .iter()
        .filter(|(n, _)| *n > 0)
        .enumerate()
        .map(|(i, (n, did))| if i == 0 { format!("{} {did}", crate::words::count(*n, "mod")) } else { format!("{n} {did}") })
        .collect();
    if parts.is_empty() { format!("Now on Minecraft {minecraft}") } else { format!("Now on Minecraft {minecraft} · {}", parts.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lv(name: &str, recommended: bool) -> LoaderVersion {
        LoaderVersion { name: name.into(), game_version: "1.21.4".into(), latest: false, recommended }
    }

    #[test]
    fn the_loader_follows_the_minecraft_version() {
        let builds = [lv("neoforge-21.4.100", false), lv("neoforge-21.4.90", true), lv("fabric-0.16.9", true), lv("fabric-0.16.8", false)];
        assert_eq!(pick_loader("neoforge-21.1.200", &builds), Pick::Build("neoforge-21.4.90".into()));
        // No recommended one: the first listed (the newest).
        assert_eq!(pick_loader("fabric-0.15.0", &[lv("fabric-0.16.8", false), lv("fabric-0.16.7", false)]), Pick::Build("fabric-0.16.8".into()));
        assert_eq!(pick_loader("", &builds), Pick::Vanilla);
        // The loader has no build for the version.
        assert_eq!(pick_loader("forge-47.4.10", &builds), Pick::NoBuild("forge".into()));
        assert_eq!(pick_loader("neoforge-21.1.200", &[]), Pick::NoBuild("neoforge".into()));
    }

    use crate::backups::Change;
    use crate::hosting::version_change::Fit;
    use std::fs;
    use std::path::PathBuf;

    /// 1.21.1 on NeoForge with a.jar (project 5) and b.jar (project 6) listed, c.jar not.
    fn instance(tag: &str, pack: bool) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hopper-mcc-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        for j in ["a", "b", "c"] {
            fs::write(root.join(format!("mods/{j}.jar")), j).unwrap();
        }
        let mut v = serde_json::json!({"name": "Test", "format": crate::instances::FORMAT, "game_version": "1.21.1", "loader": "neoforge-21.1.200", "addons": [
            {"project_id": 5, "file_name": "a.jar", "name": "A", "enabled": true},
            {"project_id": 6, "file_name": "b.jar", "name": "B", "enabled": true}
        ]});
        if pack {
            v["pack"] = serde_json::json!({"project_id": 9, "file_id": 1, "name": "Pack", "version": "1.0"});
        }
        fs::write(root.join(crate::instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        root
    }

    fn fit(file: &str, project_id: u64, fit: Fit) -> ModFit {
        ModFit { file: file.into(), name: file.into(), icon: String::new(), project_id, fit, new_file_id: 0, new_file: String::new(), from_pack: false }
    }

    fn plan() -> Plan {
        Plan {
            minecraft: "1.21.4".into(),
            loader: "neoforge-21.4.90".into(),
            fits: vec![fit("a.jar", 5, Fit::None), fit("b.jar", 6, Fit::Fits), fit("c.jar", 0, Fit::Unknown)],
            off_none: true,
            off_unknown: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_change_sets_the_version_and_notes_each_mod_in_history() {
        crate::actor::record_in_tests();
        let root = instance("change", false);
        let job = crate::jobs::Jobs::default().start("t");
        let out = change(&root, &Plan { snapshot: true, ..plan() }, &job).unwrap();
        let now = crate::instances::load(&root).unwrap();
        assert_eq!((now.game_version.as_str(), now.loader.as_str()), ("1.21.4", "neoforge-21.4.90"));
        assert!(root.join("mods/a.jar.disabled").is_file() && root.join("mods/c.jar.disabled").is_file());
        assert!(root.join("mods/b.jar").is_file());
        assert_eq!(out.mods.notes(), vec!["2 mods turned off".to_string()]);
        assert_eq!(result_line(&out), "Now on Minecraft 1.21.4 · 2 mods turned off");
        // History has a row per mod turned off, the one Hopper didn't list too,
        // and they are one batch.
        let files: Vec<_> = crate::backups::history(&root).into_iter().flat_map(|s| s.files).collect();
        let off: Vec<_> = files.iter().filter(|f| f.change == Change::TurnedOff).map(|f| f.name.as_str()).collect();
        assert_eq!(off.len(), 2, "{off:?}");
        assert!(off.contains(&"a.jar") && off.contains(&"c.jar"), "{off:?}");
        let sets = crate::backups::history(&root);
        assert_eq!(sets.iter().filter(|s| s.files.iter().any(|f| f.change == Change::TurnedOff)).count(), 1);
        // The row says which Minecraft it was for.
        let row = sets.iter().find(|s| s.files.iter().any(|f| f.change == Change::TurnedOff)).unwrap();
        let m = row.minecraft.clone().unwrap();
        assert_eq!((m.to.as_str(), m.to_loader.as_str(), m.from.as_str(), m.from_loader.as_str()), ("1.21.4", "neoforge-21.4.90", "1.21.1", "neoforge-21.1.200"));
        assert_eq!(row.undo_all_label(), "Back to 1.21.1");
        assert_eq!(row.headline().as_deref(), Some("You changed Minecraft to 1.21.4"));
        // The snapshot was taken before any of it, and puts all of it back.
        assert!(out.can_undo());
        assert_eq!(snapshots::list(&root)[0].reason, Reason::VersionChange { from: "1.21.1".into(), to: "1.21.4".into() });
        undo(&root, &out).unwrap();
        let back = crate::instances::load(&root).unwrap();
        assert_eq!((back.game_version.as_str(), back.loader.as_str()), ("1.21.1", "neoforge-21.1.200"));
        assert!(root.join("mods/a.jar").is_file() && root.join("mods/c.jar").is_file());
        assert!(!root.join("mods/a.jar.disabled").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn no_snapshot_unless_asked_and_so_no_undo() {
        let root = instance("nosnap", false);
        let job = crate::jobs::Jobs::default().start("t");
        let out = change(&root, &plan(), &job).unwrap();
        assert!(!out.can_undo() && snapshots::list(&root).is_empty());
        assert!(undo(&root, &out).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_downloaded_pack_needs_the_tick_and_a_loader_build() {
        let root = instance("pack", true);
        let job = crate::jobs::Jobs::default().start("t");
        let e = change(&root, &plan(), &job).unwrap_err();
        assert!(format!("{e:#}").contains("I understand"), "{e:#}");
        assert_eq!(crate::instances::load(&root).unwrap().game_version, "1.21.1");
        // Ticked, but the loader has no build for the version.
        let e = change(&root, &Plan { pack_ack: true, loader: "neoforge-".into(), ..plan() }, &job).unwrap_err();
        assert!(format!("{e:#}").contains("NeoForge has no build for Minecraft 1.21.4"), "{e:#}");
        assert_eq!(crate::instances::load(&root).unwrap().game_version, "1.21.1");
        change(&root, &Plan { pack_ack: true, ..plan() }, &job).unwrap();
        assert_eq!(crate::instances::load(&root).unwrap().game_version, "1.21.4");
        // The same version again isn't a change.
        assert!(change(&root, &Plan { pack_ack: true, minecraft: "1.21.4".into(), ..plan() }, &job).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_check_line_counts_honestly() {
        let f = [fit("a", 1, Fit::Fits), fit("b", 2, Fit::Update), fit("c", 3, Fit::None), fit("d", 0, Fit::Unknown)];
        assert_eq!(check_line(&f, "1.21.4"), "2 of 4 mods have a file for 1.21.4");
        assert_eq!(check_line(&f[..1], "1.21.4"), "1 of 1 mod has a file for 1.21.4");
        assert_eq!(check_line(&f[2..], "1.21.4"), "0 of 2 mods have a file for 1.21.4");
        let mods = |switched, off, failed: &[&str]| crate::hosting::version_change::ModsDone { switched, off, failed: failed.iter().map(|s| s.to_string()).collect() };
        let o = |m| Outcome { to_minecraft: "1.21.4".into(), mods: m, ..Default::default() };
        assert_eq!(result_line(&o(mods(2, 1, &[]))), "Now on Minecraft 1.21.4 · 2 mods switched, 1 turned off");
        assert_eq!(result_line(&o(mods(0, 1, &[]))), "Now on Minecraft 1.21.4 · 1 mod turned off");
        assert_eq!(result_line(&o(mods(0, 0, &[]))), "Now on Minecraft 1.21.4");
        assert_eq!(result_line(&o(mods(1, 0, &["Sodium"]))), "Now on Minecraft 1.21.4 · 1 mod switched. Couldn't change: Sodium");
    }
}
