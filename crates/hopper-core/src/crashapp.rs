//! Crash help's ties to the rest of Hopper: the rules in hopper-crash
//! (`hopper_crash::crashdetect`) read the app's jar caches, History and
//! config tools through [`APP`], and the fixes (put a mod back, turn mods
//! off, change a setting) live here. Everything the rules offer is
//! re-exported, so `crashdetect::...` paths stay as they were.

pub use hopper_crash::crashdetect::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// The rules' view of Hopper: the jar caches in deps.rs, History, the
/// instance's added dates and the config settings crashconfig.rs finds.
pub const APP: Env<'static> = Env {
    facts: &crate::deps::Jars,
    history: &history,
    added: &crate::instances::added_dates,
    switches: &switches,
    kept: &crate::backups::exists,
};

/// [`detect_with`] in Hopper.
pub fn detect(root: &Path, started: i64, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
    detect_with(&APP, root, started, mods, ids)
}

/// [`reread_with`] in Hopper.
pub fn reread(root: &Path, saved: &Crash, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
    reread_with(&APP, root, saved, mods, ids)
}

/// [`from_report_with`] in Hopper.
pub fn from_report(root: &Path, report: &Path, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
    from_report_with(&APP, root, report, mods, ids)
}

/// [`explain_with`] in Hopper.
pub fn explain(root: &Path) -> String {
    explain_with(&APP, root)
}

/// [`server_with`] in Hopper.
pub fn server(root: &Path) -> Option<Crash> {
    server_with(&APP, root)
}

/// [`server_report_with`] in Hopper.
pub fn server_report(root: &Path, report: &Path) -> Option<Crash> {
    server_report_with(&APP, root, report)
}

/// [`game_report_with`] in Hopper.
pub fn game_report(root: &Path, report: &Path) -> Option<Crash> {
    game_report_with(&APP, root, report)
}

/// [`card_with`] in Hopper: the crash card's verdict and its parts
/// (design/crash-card.md).
pub fn card(root: &Path, c: &Crash) -> Card {
    card_with(&APP, root, c)
}

/// The two files "Copy for AI" shares, as they go to mclo.gs: the crash
/// report and the log of its start, each made safe to share
/// ([`crate::hosting::logshare::for_share`]: IPs and secrets hidden, and
/// unless `keep_names`, the user folder and `player`). `None` for a file
/// that isn't there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AiFiles {
    pub report: Option<String>,
    pub log: Option<String>,
}

/// [`AiFiles`] for crash `c` of the game or server in `root`. The UI uploads
/// each ([`crate::mclogs::upload`]) and builds the prompt with [`ai_prompt`].
pub fn ai_files(root: &Path, c: &Crash, keep_names: bool, player: Option<&str>) -> AiFiles {
    let (report, run) = crash_texts(root, c);
    let share = |t: &str| crate::hosting::logshare::for_share(t, Some(root), keep_names, player);
    // The whole start's log, not only up to the crash: what came after
    // can matter to a reader too.
    let log = match &c.log_file {
        Some(rel) => hopper_crash::runlog::read_text(&root.join(rel)),
        None => run.and_then(|(rel, _)| hopper_crash::runlog::read_text(&root.join(rel))),
    };
    AiFiles { report: (!report.is_empty()).then(|| share(&report)), log: log.map(|l| share(&l)) }
}

/// mclo.gs's plain-text link for a share link (`https://mclo.gs/abc` ->
/// `https://api.mclo.gs/1/raw/abc`): AIs read plain text better than the
/// page. Anything else is kept as it is.
pub fn mclogs_raw(url: &str) -> String {
    match url.trim().trim_end_matches('/').rsplit_once('/') {
        Some((host, id)) if (host.ends_with("://mclo.gs") || host.ends_with("://www.mclo.gs")) && !id.is_empty() => format!("https://api.mclo.gs/1/raw/{id}"),
        _ => url.trim().to_string(),
    }
}

/// "Copy for AI": a short, neutral prompt with the raw links of the
/// uploaded files. It says nothing of Hopper's own verdict, so the AI reads
/// the files without being steered.
pub fn ai_prompt(server: bool, report_url: Option<&str>, log_url: Option<&str>) -> String {
    let (what, log) = if server { ("server", "Server log") } else { ("game", "Game log") };
    let mut s = format!(
        "My modded Minecraft {what} crashed. Please read the crash report and the {} below and tell me which mod most likely caused it and how to fix it. Keep it simple.",
        log.to_lowercase()
    );
    if let Some(u) = report_url {
        s.push_str(&format!("\nCrash report: {}", mclogs_raw(u)));
    }
    if let Some(u) = log_url {
        s.push_str(&format!("\n{log}: {}", mclogs_raw(u)));
    }
    s
}

/// The rules' [`hopper_crash::crashdetect::LiveWatch`], looking with [`APP`].
#[derive(Default)]
pub struct LiveWatch(hopper_crash::crashdetect::LiveWatch);

impl LiveWatch {
    /// Forgets games that ended.
    pub fn retain(&mut self, running: &[PathBuf]) {
        self.0.retain(running);
    }

    /// Whether this game's crash was already told while it ran.
    pub fn reported(&self, root: &Path) -> Option<&Path> {
        self.0.reported(root)
    }

    /// One look at the game in `root`, which started at `started`.
    pub fn look(&mut self, root: &Path, started: i64, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> LiveNews {
        self.0.look(&APP, root, started, mods, ids)
    }
}

/// Settings in the crash's mods' configs that work around it (see
/// crashconfig.rs): those still as the crash had them, and those changed
/// since (the crash is worked around until the next game says otherwise).
/// Only the Certain and Likely mods' configs are read for what the crash
/// names; a mixin whose failure is the error points at its own mod.
fn switches(root: &Path, text: &str, log: &str, suspects: &[Suspect], server: bool) -> (Vec<crate::configswitch::Switch>, Vec<crate::configswitch::Switch>) {
    let ids: Vec<String> =
        suspects.iter().filter(|s| s.certainty <= Certainty::Likely && !s.mod_id.is_empty()).map(|s| s.mod_id.clone()).collect();
    crate::crashconfig::suggest(root, text, log, &ids, server)
}

/// A jar's name when it gives itself one (mods.toml / fabric.mod.json), so a
/// card can say "Unknown mod" instead of a file stem like "auditdep-1.0".
pub fn jar_known_name(mods_dir: &Path, file: &str) -> Option<String> {
    let (_, name) = crate::deps::own_ids(&mods_dir.join(file));
    (!name.is_empty()).then_some(name)
}

/// A config of a mod a server crash names that isn't the same as in the
/// paired instance: one setting (the switch for the item the crash names:
/// "fe_seed: instance false, server true"), or the whole file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfigDiff {
    pub mod_id: String,
    /// The file, relative to both folders with `/` (`config/x-common.toml`).
    pub file: String,
    /// The setting that differs, with its value in the instance and on the
    /// server; `None` when the files differ somewhere else.
    pub setting: Option<(crate::configswitch::Switch, bool, bool)>,
}

/// The configs of the mods a server crash names (Certain and Likely) that
/// differ from the paired instance's: first the settings for the item the
/// crash names, then whole files. `server_text` reads a file of the server
/// (relative path), there or through Hopper Server.
pub fn config_differs(inst_root: &Path, c: &Crash, server_text: impl Fn(&str) -> Option<String>) -> Vec<ConfigDiff> {
    let texts = |rels: &[String]| rels.iter().filter_map(|r| server_text(r).map(|t| (r.clone(), t))).collect();
    config_differs_with(inst_root, c, |_| std::collections::HashMap::new(), texts)
}

/// [`config_differs`] for a server that is far away (Hopper Server): its
/// files' content hashes come in one request (`server_hashes`, as
/// [`crate::hopperd::Client::hashes`]), and the text of the files whose
/// hash differs from the instance's copy in one more (`server_texts`, as
/// [`crate::hopperd::Client::read_texts`]; a file left out of its answer
/// isn't compared). A file the server has no hash for is read as before.
/// The result is the same either way.
pub fn config_differs_with(
    inst_root: &Path,
    c: &Crash,
    server_hashes: impl Fn(&[String]) -> std::collections::HashMap<String, String>,
    server_texts: impl Fn(&[String]) -> std::collections::HashMap<String, String>,
) -> Vec<ConfigDiff> {
    let norm = |t: &str| t.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
    let mut out: Vec<ConfigDiff> = Vec::new();
    let on = c.switches.iter().map(|s| (s, true));
    let off = c.switched_off.iter().map(|s| (s, false));
    for (s, server) in on.chain(off) {
        let Some(mine) = fs::read_to_string(inst_root.join(&s.file)).ok().and_then(|t| crate::configswitch::value_in(&t, &s.key)) else {
            continue;
        };
        if mine != server && !out.iter().any(|d| d.file == s.file) {
            out.push(ConfigDiff { mod_id: s.mod_id.clone(), file: s.file.clone(), setting: Some((s.clone(), mine, server)) });
        }
    }
    let mut wanted: Vec<(String, String)> = Vec::new();
    for s in c.suspects.iter().filter(|s| s.certainty <= Certainty::Likely && !s.mod_id.is_empty() && !s.client_only) {
        for rel in crate::modconfig::files_for(inst_root, std::slice::from_ref(&s.mod_id)).into_iter().take(8) {
            if out.iter().any(|d| d.file == rel) || wanted.iter().any(|w| w.1 == rel) || !crate::configdiff::safe_rel(&rel) {
                continue;
            }
            wanted.push((s.mod_id.clone(), rel));
        }
    }
    let rels: Vec<String> = wanted.iter().map(|w| w.1.clone()).collect();
    let theirs_hash = if rels.is_empty() { Default::default() } else { server_hashes(&rels) };
    let mut differ: Vec<(String, String, String)> = Vec::new();
    for (mod_id, rel) in wanted {
        let Ok(mine) = fs::read_to_string(inst_root.join(&rel)) else { continue };
        // The very same bytes: nothing to read from the server.
        if theirs_hash.get(&rel).is_some_and(|h| *h == sha1_smol::Sha1::from(mine.as_bytes()).hexdigest()) {
            continue;
        }
        differ.push((mod_id, rel, mine));
    }
    // Every file still in question in one ask, not one ask per file: a big
    // pack's crash named enough mods to hit Hopper Server's rate limit.
    let rels: Vec<String> = differ.iter().map(|d| d.1.clone()).collect();
    let theirs_text = if rels.is_empty() { Default::default() } else { server_texts(&rels) };
    for (mod_id, rel, mine) in differ {
        let Some(theirs) = theirs_text.get(&rel) else { continue };
        if norm(&mine) != norm(theirs) {
            out.push(ConfigDiff { mod_id, file: rel, setting: None });
        }
    }
    out
}

/// The mods a crash report (and the game log) points at, most likely first.
/// `loading` is what [`loading_lines`] kept of the whole game log.
/// Only backups set aside by `before` (the crash) count as what changed.
/// The instance's History as the rules read it.
pub fn history(root: &Path) -> Vec<crate::crashengine::HistorySet> {
    crate::backups::list(root)
        .into_iter()
        .map(|s| crate::crashengine::HistorySet {
            when: s.when,
            files: s
                .files
                .iter()
                .map(|f| crate::crashengine::HistoryFile {
                    path: f.path.clone(),
                    name: f.name.clone(),
                    restore_to: f.restore_to.clone(),
                    now: f.now.clone(),
                    title: f.title(),
                    change: history_change(f.change),
                })
                .collect(),
        })
        .collect()
}

/// History's word for a change, as the crash card's list reads it.
fn history_change(c: crate::backups::Change) -> crate::crashengine::HistoryChange {
    use crate::backups::Change;
    use crate::crashengine::HistoryChange as H;
    match c {
        Change::Added => H::Added,
        Change::Updated | Change::Switched | Change::Replaced => H::Updated,
        Change::RolledBack => H::RolledBack,
        Change::Removed => H::Removed,
        Change::TurnedOn => H::TurnedOn,
        Change::TurnedOff => H::TurnedOff,
        _ => H::Other,
    }
}

/// A suspect's steps to show. `newer`: whether a newer version of it is
/// out, when the app knows (from its own update check; `None`: unknown).
/// With none out, "Update <mod>" goes, and the "Or …" step after it leads.
pub fn steps_shown(s: &Suspect, mods_dir: &Path, newer: Option<bool>) -> Vec<String> {
    if newer != Some(false) {
        return s.steps.clone();
    }
    let name = jar_name(mods_dir, &s.file_name).to_lowercase();
    let mut out: Vec<String> = s
        .steps
        .iter()
        .filter(|t| {
            let l = t.to_lowercase();
            !(l.starts_with(&format!("update {name}")) || l.starts_with(&format!("or update {name}")))
        })
        .cloned()
        .collect();
    if let Some(first) = out.first_mut()
        && let Some(rest) = first.strip_prefix("Or ")
    {
        let mut c = rest.chars();
        *first = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
    }
    out
}

/// A jar's name for people when the instance's list has none: the name the
/// jar gives itself, else its file name without ".jar".
pub fn jar_name(mods_dir: &Path, file: &str) -> String {
    jar_name_with(&crate::deps::Jars, mods_dir, file)
}

/// Puts the older copy of a changed mod back: the jar there now goes to
/// `.hopper-backups` first (so Backups can undo this), then the older copy
/// returns to the mods folder. The restored jar's path.
pub fn put_back(root: &Path, c: &Changed) -> anyhow::Result<PathBuf> {
    let saved = crate::backups::list(root)
        .into_iter()
        .flat_map(|s| s.files)
        .find(|f| f.path == c.backup)
        .ok_or_else(|| anyhow::anyhow!("The older copy of {} isn't in History any more.", c.name))?;
    // Set aside like any update's old jar, so History knows which mod it is.
    // The jar the change named may be gone since (removed, or turned off:
    // then it is `.disabled`); the older copy must not land beside it.
    let mods = root.join("mods");
    let bare = c.file_name.trim_end_matches(".disabled");
    let mut swapped = false;
    for now in [bare.to_string(), format!("{bare}.disabled")] {
        swapped |= crate::sync::backup_into(root, &mods.join(now))?.is_some();
    }
    let back = crate::backups::restore(root, &saved)?;
    // The newer jar was gone already: no file set aside says this happened.
    if !swapped {
        crate::actor::note_put_back(root, &back, None);
    }
    Ok(back)
}

/// What "Undo those changes" did: the mods whose change was undone, and
/// those it couldn't undo, with why.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Undone {
    pub done: Vec<String>,
    pub left: Vec<LeftChange>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeftChange {
    pub name: String,
    pub why: String,
}

/// The crash card's "Undo those changes" on a game or server folder, the
/// same in both apps: older copies back from History, removed mods back,
/// added mods off, switched mods back, with the mod list in step. One
/// History row for all of it, in `by`'s name.
pub fn undo_changes(inst: &mut crate::instances::Instance, entries: &[ChangeEntry], by: crate::actor::Who) -> Undone {
    let root = inst.root.clone();
    let _one = crate::actor::batch(&root, by);
    let _edit = crate::instances::edit_lock(&root);
    let sets = crate::backups::list(&root);
    let mut out = Undone::default();
    let mut dirty = false;
    for e in entries {
        let name = if e.name.is_empty() { e.file_name.clone() } else { e.name.clone() };
        let no_copy = || anyhow::anyhow!("Hopper has no kept copy of the older one.");
        let res: anyhow::Result<()> = match e.kind {
            ChangeKind::Updated | ChangeKind::RolledBack => e.backup.clone().ok_or_else(no_copy).and_then(|backup| {
                let c = Changed { file_name: e.file_name.clone(), name: e.name.clone(), from: e.from.clone(), to: e.to.clone(), when: e.when, backup };
                let back = put_back(&root, &c)?;
                // The mod list's entry follows the jar that's back.
                if let Some(a) = inst.addons.iter_mut().find(|a| a.file_name == c.file_name) {
                    a.file_name = back.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    dirty = true;
                }
                Ok(())
            }),
            ChangeKind::Removed => e.backup.as_ref().ok_or_else(no_copy).and_then(|kept| {
                let f = sets.iter().flat_map(|s| &s.files).find(|f| &f.path == kept).ok_or_else(|| anyhow::anyhow!("The older copy isn't in History any more."))?;
                crate::undo::undo_apart(inst, f)?;
                dirty = true;
                Ok(())
            }),
            ChangeKind::Added | ChangeKind::TurnedOn => switch_one(Some(inst), &root, &e.file_name, false),
            ChangeKind::TurnedOff => switch_one(Some(inst), &root, &e.file_name, true),
        };
        match res {
            Ok(()) => out.done.push(name),
            Err(err) => out.left.push(LeftChange { name, why: format!("{err:#}") }),
        }
    }
    if dirty && let Err(e) = inst.save() {
        log::warn!("{}: saving the mod list after an undo: {e:#}", root.display());
    }
    out
}

/// Turns these jars off in a server folder, as Hopper Server does: through
/// the folder's mod list when it has one (its entry follows), else by
/// renaming each to `.disabled`.
pub fn turn_off_in(root: &Path, files: &[String]) -> anyhow::Result<()> {
    switch_in(root, files, false)
}

/// Undoes [`turn_off_in`] (the crash card's Undo).
pub fn turn_on_in(root: &Path, files: &[String]) -> anyhow::Result<()> {
    switch_in(root, files, true)
}

fn switch_in(root: &Path, files: &[String], on: bool) -> anyhow::Result<()> {
    let mut inst = crate::instances::load(root).filter(|i| i.unreadable.is_none());
    for f in files {
        // A jar that isn't there any more has nothing to switch.
        let bare = f.trim_end_matches(".disabled");
        if root.join("mods").join(bare).is_file() || root.join("mods").join(format!("{bare}.disabled")).is_file() {
            switch_one(inst.as_mut(), root, f, on)?;
        }
    }
    Ok(())
}

/// Switches one jar in `mods/`: through the mod list when it lists it, else
/// by renaming it.
fn switch_one(inst: Option<&mut crate::instances::Instance>, root: &Path, file: &str, on: bool) -> anyhow::Result<()> {
    let bare = file.trim_end_matches(".disabled");
    let (jar, off) = (root.join("mods").join(bare), root.join("mods").join(format!("{bare}.disabled")));
    anyhow::ensure!(jar.is_file() || off.is_file(), "It isn't in the mods folder any more.");
    let inst = match inst {
        Some(i) => {
            crate::install::list_jar(i, bare)?;
            Some(i)
        }
        None => None,
    };
    let listed = inst.and_then(|i| Some((i.addons.iter().position(|a| a.file_name.eq_ignore_ascii_case(bare) && a.folder() == "mods")?, i)));
    match listed {
        Some((idx, i)) => crate::install::set_enabled(i, idx, on).map_err(crate::install::explain_locked)?,
        None => {
            let (from, to) = if on { (off, jar) } else { (jar, off) };
            if from.is_file() {
                fs::rename(&from, &to)?;
            }
        }
    }
    Ok(())
}

/// The rules with what the app keeps: History (older copies, put back),
/// added dates, config suggestions and differences. The rules' own tests
/// are in hopper-crash.
#[cfg(test)]
mod tests {
    use super::*;

    /// History hands the rules the older copy, and putting it back swaps
    /// the two (the rules' side is in hopper-crash's
    /// `the_mod_an_error_names_and_its_older_copy`).
    #[test]
    fn the_older_copy_from_history_is_put_back() {
        let root = std::env::temp_dir().join(format!("hopper-crash-wc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let set = root.join(".hopper-backups").join("1792845542");
        fs::create_dir_all(&mods).unwrap();
        fs::create_dir_all(&set).unwrap();
        fake_jar(&mods.join("forbidden_arcanus-1.21.1-2.6.2.jar"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.2");
        fake_jar(&set.join("forbidden_arcanus-2.6.1.jar"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.1");
        fs::write(set.join(crate::backups::ORIGINS), r#"{"forbidden_arcanus-2.6.1.jar":"mods/forbidden_arcanus-2.6.1.jar"}"#).unwrap();
        let h = history(&root);
        let f = &h[0].files[0];
        assert_eq!((h[0].when, f.path.clone(), f.name.as_str(), f.restore_to.as_str()), (1792845542, set.join("forbidden_arcanus-2.6.1.jar"), "forbidden_arcanus-2.6.1.jar", "mods/forbidden_arcanus-2.6.1.jar"));
        let c = Changed {
            file_name: "forbidden_arcanus-1.21.1-2.6.2.jar".into(),
            name: "Forbidden Arcanus".into(),
            from: "2.6.1".into(),
            to: "2.6.2".into(),
            when: 1792845542,
            backup: f.path.clone(),
        };
        // Putting it back swaps the two: 2.6.1 in mods, 2.6.2 in backups.
        let back = put_back(&root, &c).unwrap();
        assert_eq!(back, mods.join("forbidden_arcanus-2.6.1.jar"));
        assert!(!mods.join("forbidden_arcanus-1.21.1-2.6.2.jar").exists());
        let aside: Vec<String> = crate::backups::list(&root).into_iter().flat_map(|s| s.files).map(|f| f.restore_to).collect();
        assert_eq!(aside, ["mods/forbidden_arcanus-1.21.1-2.6.2.jar"]);
        assert!(put_back(&root, &c).is_err(), "the older copy is used up");
        let _ = fs::remove_dir_all(&root);
    }

    /// "Undo those changes": an update goes back, an added mod goes off,
    /// and a change History no longer has the older copy of is named.
    #[test]
    fn undo_those_changes_puts_back_turns_off_and_names_what_it_cant() {
        let root = std::env::temp_dir().join(format!("hopper-crash-undo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let set = root.join(".hopper-backups").join("1792845542");
        fs::create_dir_all(&mods).unwrap();
        fs::create_dir_all(&set).unwrap();
        fake_jar(&mods.join("forbidden_arcanus-2.6.2.jar"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.2");
        fake_jar(&set.join("forbidden_arcanus-2.6.1.jar"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.1");
        fs::write(set.join(crate::backups::ORIGINS), r#"{"forbidden_arcanus-2.6.1.jar":"mods/forbidden_arcanus-2.6.1.jar"}"#).unwrap();
        fake_jar(&mods.join("newmod-1.0.jar"), "newmod", "New Mod", "1.0");
        fake_jar(&mods.join("off-1.0.jar.disabled"), "off", "Off Mod", "1.0");
        fake_jar(&set.join("removed-1.0.jar"), "removed", "Removed Mod", "1.0");
        fs::write(set.join(crate::backups::ORIGINS), r#"{"forbidden_arcanus-2.6.1.jar":"mods/forbidden_arcanus-2.6.1.jar","removed-1.0.jar":"mods/removed-1.0.jar"}"#).unwrap();
        let entry = |kind, file: &str, name: &str, backup: Option<PathBuf>| ChangeEntry {
            kind,
            file_name: file.into(),
            name: name.into(),
            from: String::new(),
            to: String::new(),
            when: 1792845542,
            backup,
            involved: false,
        };
        let entries = [
            entry(ChangeKind::Updated, "forbidden_arcanus-2.6.2.jar", "Forbidden Arcanus", Some(set.join("forbidden_arcanus-2.6.1.jar"))),
            entry(ChangeKind::Added, "newmod-1.0.jar", "New Mod", None),
            entry(ChangeKind::Updated, "gone-2.0.jar", "Gone Mod", Some(root.join(".hopper-backups/1/gone-1.0.jar"))),
            entry(ChangeKind::TurnedOff, "off-1.0.jar", "Off Mod", None),
            entry(ChangeKind::Removed, "removed-1.0.jar", "Removed Mod", Some(set.join("removed-1.0.jar"))),
        ];
        let mut inst = crate::instances::Instance { root: root.clone(), ..Default::default() };
        let done = undo_changes(&mut inst, &entries, crate::actor::Who::you());
        assert_eq!(done.done, ["Forbidden Arcanus", "New Mod", "Off Mod", "Removed Mod"]);
        assert_eq!(done.left.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Gone Mod"]);
        let mut jars: Vec<String> = fs::read_dir(&mods).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        jars.sort();
        assert_eq!(jars, ["forbidden_arcanus-2.6.1.jar", "newmod-1.0.jar.disabled", "off-1.0.jar", "removed-1.0.jar"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// "Undo those changes" on a change whose jar went since (removed) or
    /// was turned off: the older copy comes back, and a turned-off newer jar
    /// goes to History instead of staying beside it.
    #[test]
    fn putting_back_over_a_gone_or_turned_off_jar() {
        let root = std::env::temp_dir().join(format!("hopper-crash-gone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let set = root.join(".hopper-backups").join("1792845542");
        fs::create_dir_all(&mods).unwrap();
        fs::create_dir_all(&set).unwrap();
        fake_jar(&set.join("forbidden_arcanus-2.6.1.jar"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.1");
        fs::write(set.join(crate::backups::ORIGINS), r#"{"forbidden_arcanus-2.6.1.jar":"mods/forbidden_arcanus-2.6.1.jar"}"#).unwrap();
        let c = Changed {
            file_name: "forbidden_arcanus-1.21.1-2.6.2.jar".into(),
            name: "Forbidden Arcanus".into(),
            from: "2.6.1".into(),
            to: "2.6.2".into(),
            when: 1792845542,
            backup: set.join("forbidden_arcanus-2.6.1.jar"),
        };
        // Gone from mods: nothing to set aside, the older copy still returns.
        assert_eq!(put_back(&root, &c).unwrap(), mods.join("forbidden_arcanus-2.6.1.jar"));
        let jars = |d: &Path| -> Vec<String> {
            let mut v: Vec<String> = fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        assert_eq!(jars(&mods), ["forbidden_arcanus-2.6.1.jar"]);

        // Turned off since: the .disabled newer jar goes to History.
        fs::remove_file(mods.join("forbidden_arcanus-2.6.1.jar")).unwrap();
        fs::create_dir_all(&set).unwrap();
        fake_jar(&set.join("forbidden_arcanus-2.6.1.jar"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.1");
        fs::write(set.join(crate::backups::ORIGINS), r#"{"forbidden_arcanus-2.6.1.jar":"mods/forbidden_arcanus-2.6.1.jar"}"#).unwrap();
        fake_jar(&mods.join("forbidden_arcanus-1.21.1-2.6.2.jar.disabled"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.2");
        assert_eq!(put_back(&root, &c).unwrap(), mods.join("forbidden_arcanus-2.6.1.jar"));
        assert_eq!(jars(&mods), ["forbidden_arcanus-2.6.1.jar"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// The "While you last played" box, end to end on a copy of the log:
    /// only Vista: Advanced Player's mixin failed (the log's harmless mixin
    /// lines are in hopper-crash's `only_real_mixin_failures_are_warned_about`).
    #[test]
    fn the_live_watch_warns_only_about_real_mixin_failures() {
        let (root, mods) = vista_root("live", "5.6.8", "vista-1.21.1-5.6.5-neoforge.jar");
        fs::write(root.join("logs/latest.log"), VISTA_LOG).unwrap();
        let dir = root.join("mods");
        let news = LiveWatch::default().look(&root, crate::time::now() - 600, &mods, |f| crate::deps::own_ids(&dir.join(f)).0);
        let warned: Vec<&str> = news.warnings.iter().map(|s| s.file_name.as_str()).collect();
        assert_eq!(warned, ["vista-advanced-player-1.21.1-1.0.1.jar"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// A jar with just enough metadata to name its mod.
    fn fake_jar(p: &Path, id: &str, name: &str, ver: &str) {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(fs::File::create(p).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\ndisplayName=\"{name}\"\n").unwrap();
        z.finish().unwrap();
    }

    /// A server folder with these mods, its crash report and log.
    fn server_root(tag: &str, mods: &[(&str, &str, &str)], report: (&str, &str), log: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hopper-srvcrash-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        for (file, id, name) in mods {
            fake_jar(&root.join("mods").join(file), id, name, "1.0");
        }
        fs::write(root.join("crash-reports").join(report.0), report.1).unwrap();
        fs::write(root.join("logs/latest.log"), log).unwrap();
        root
    }

    fn set_mtime(p: &Path, t: std::time::SystemTime) {
        fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    }

    /// A jar with mod metadata, a version and these (empty) classes.
    fn versioned_jar(p: &Path, id: &str, name: &str, ver: &str, classes: &[&str]) {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(fs::File::create(p).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\ndisplayName=\"{name}\"\n").unwrap();
        for c in classes {
            z.start_file::<_, ()>(format!("{}.class", c.replace('.', "/")), Default::default()).unwrap();
            z.write_all(b"\xca\xfe\xba\xbe").unwrap();
        }
        z.finish().unwrap();
    }

    const LOOP_REPORT: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/emi-loop-crash.txt");

    const LOOP_LOG: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/emi-loop-latest.log");

    const TNP_REPORT: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/tnp-server-crash.txt");

    const TNP_LOG: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/tnp-server-latest.log");

    const TNP_SERVER_CFG: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/tnp-server-mysticalagricultureplus-common.toml");

    const TNP_INSTANCE_CFG: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/tnp-instance-mysticalagricultureplus-common.toml");

    const TNP_UNBOUND_REPORT: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/tnp-unbound-crash.txt");

    const TNP_UNBOUND_LOG: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/tnp-unbound-latest.log");

    const VISTA_REPORT: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/atm10-vista-mixin-crash.txt");

    const VISTA_AGAIN_REPORT: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/atm10-vista-mixin-again-crash.txt");

    const VISTA_LOG: &str = include_str!("../../hopper-crash/src/crashdetect_fixtures/atm10-vista-mixin-latest.log");

    /// TNP Limitless 8's client, 2026-11-03, cut down: a StackOverflowError
    /// whose report is DataResult$Error.lambda$ap$2 a thousand times. Just
    /// before it, Collapsible Groups (a beta added that day) had EMI
    /// serialize every item without the game's registries; each failure
    /// chained another error, and Silent Gear's nested gear data made the
    /// chain deep enough to overflow.
    #[test]
    fn a_loop_the_report_cannot_name_is_read_from_the_log() {
        let mods = [
            ("collapsible_groups-neoforge-2.0.0-beta6.jar", "collapsible_groups", "Collapsible Groups"),
            ("emi-1.1.24+1.21.1+neoforge.jar", "emi", "EMI"),
            ("silent-gear-1.21.1-neoforge-4.0.20.jar", "silentgear", "Silent Gear"),
            ("cc-tweaked-1.21.1-forge-1.120.2.jar", "computercraft", "CC: Tweaked"),
            ("MysticalAgriculturePlus-2.0.1.jar", "mysticalagricultureplus", "Mystical Agriculture Plus"),
            // Wraps every tick of the game (a mixin): in every trace, never the cause.
            ("smoothloading-neoforge-1.21.1-0.1.6-alpha.1.jar", "smoothloading", "Smooth Loading"),
        ];
        let root = server_root("emi-loop", &mods, ("crash-2026-11-03_06.15.27-client.txt", LOOP_REPORT), LOOP_LOG);
        // Hopper's list says when each mod went in: Collapsible Groups today.
        let today = crate::time::now_iso();
        let hopper = serde_json::json!({ "addons": [
            { "file_name": mods[0].0, "date_added": today },
            { "file_name": mods[2].0, "date_added": "2026-01-01T00:00:00Z" },
        ] });
        fs::write(root.join(crate::instances::HOPPER_FILE), hopper.to_string()).unwrap();
        let jars: Vec<String> = mods.iter().map(|m| m.0.to_string()).collect();
        let dir = root.join("mods");
        let report = root.join("crash-reports/crash-2026-11-03_06.15.27-client.txt");
        let c = from_report(&root, &report, &jars, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        assert_eq!(c.kind, CrashKind::Mods);
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.mod_id.as_str(), s.certainty)).collect();
        assert_eq!(
            got,
            [
                ("collapsible_groups", Certainty::Likely),
                ("mysticalagricultureplus", Certainty::Possible),
                ("silentgear", Certainty::Possible),
            ],
            "EMI and DataFixerUpper only passed the work on; the report's blamed frame names no mod"
        );
        let why = &c.suspects[0].why;
        assert!(why.contains("stuck in a loop inside DataFixerUpper"), "{why}");
        assert!(why.contains("test version (2.0.0-beta6)"), "{why}");
        assert!(why.ends_with("You added it today."), "{why}");
        assert!(c.suspects[2].why.contains("trigger, not the cause") && !c.suspects[2].why.contains("added"), "{}", c.suspects[2].why);
        assert!(c.advice.is_empty(), "the suspects say it: {}", c.advice);
        // A card saved by an older Hopper that named nothing is read again.
        let old = Crash { source: report.clone(), headline: c.headline.clone(), kind: CrashKind::Unknown, ..Default::default() };
        let again = reread(&root, &old, &jars, |f| crate::deps::own_ids(&dir.join(f)).0).expect("today's rules name a mod");
        assert_eq!(again.kind, CrashKind::Mods);
        assert_eq!(again.suspects, c.suspects);
        // Hopper Server reads a server's crash the same way.
        let s = server(&root).expect("this run's report");
        assert_eq!(s.suspects.iter().map(|s| s.mod_id.as_str()).collect::<Vec<_>>(), ["collapsible_groups", "mysticalagricultureplus", "silentgear"]);
        assert!(s.suspects[0].why.starts_with("The server got stuck in a loop"), "{}", s.suspects[0].why);

        // Without the log's errors: no mod, but the card says what happened.
        fs::write(root.join("logs/latest.log"), "[03Nov2026 06:15:20.000] [Render thread/INFO] [x/]: nothing\n").unwrap();
        let c = from_report(&root, &report, &jars, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        assert!(c.suspects.is_empty(), "{:?}", c.suspects);
        assert!(c.advice.contains("loop inside DataFixerUpper") && c.advice.contains("added or updated last"), "{}", c.advice);
        let _ = fs::remove_dir_all(&root);
    }

    /// TNP Limitless 8's server, 2026-10-28, cut down: Mystical Agriculture
    /// Plus failed while the server started. While it shut down (after the
    /// report was written), Small Ships' config failed to unload: the old
    /// scan blamed that one. Stuck threads kept the log going for minutes.
    #[test]
    fn a_server_crash_names_the_mod_and_not_the_shutdown() {
        let mods = [
            ("MysticalAgriculturePlus-1.0.1.jar", "mysticalagricultureplus", "Mystical Agriculture Plus"),
            ("cc-tweaked-1.21.1-forge-1.120.2.jar", "computercraft", "CC: Tweaked"),
            ("smallships-neoforge-1.21.1-2.0.2.jar", "smallships", "Small Ships"),
        ];
        let root = server_root("tnp", &mods, ("crash-2026-10-28_22.47.24-server.txt", TNP_REPORT), TNP_LOG);
        let cfg = "config/mysticalagricultureplus-common.toml";
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join(cfg), TNP_SERVER_CFG).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(600);
        fs::File::options().write(true).open(root.join("logs/latest.log")).unwrap().set_modified(later).unwrap();
        let c = server(&root).expect("the log names the report: this run's crash");
        assert!(c.server);
        assert_eq!(c.kind, CrashKind::Mods);
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.mod_id.as_str(), s.certainty)).collect();
        assert_eq!(got, [("mysticalagricultureplus", Certainty::Certain), ("computercraft", Certainty::Possible)]);
        assert!(c.suspects[0].why.contains("creative tab next to mysticalagricultureplus:fe_seeds"), "{}", c.suspects[0].why);
        assert!(c.suspects[1].why.contains("set off the step where mysticalagricultureplus failed"), "{}", c.suspects[1].why);
        assert!(c.stopped.is_none(), "the report itself names it: no knock-on story");
        assert!(!c.suspects.iter().any(|s| s.client_only));
        assert!(c.headline.contains("fe_seeds does not exist"));
        assert!(!before_crash(TNP_LOG).contains("smallships") && TNP_LOG.contains("smallships"));
        assert!(!loading_lines(&root.join("logs/latest.log")).contains("smallships"));

        // The player turned the FE Seed off in the pack for this crash; the
        // server still has it on.
        let keys: Vec<&str> = c.switches.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["fe_seed"]);
        let inst = root.with_file_name(format!("{}-instance", root.file_name().unwrap().to_string_lossy()));
        let _ = fs::remove_dir_all(&inst);
        fs::create_dir_all(inst.join("config")).unwrap();
        fs::write(inst.join(cfg), TNP_INSTANCE_CFG).unwrap();
        let d = config_differs(&inst, &c, |rel| fs::read_to_string(root.join(rel)).ok());
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].file, cfg);
        let (sw, mine, theirs) = d[0].setting.clone().expect("the setting, not just the file");
        assert_eq!((sw.key.as_str(), mine, theirs), ("fe_seed", false, true));
        // The same in both: nothing to say.
        fs::write(inst.join(cfg), TNP_SERVER_CFG).unwrap();
        assert!(config_differs(&inst, &c, |rel| fs::read_to_string(root.join(rel)).ok()).is_empty());
        let _ = fs::remove_dir_all(&inst);

        // Started again since: a new log that doesn't name the report.
        fs::write(root.join("logs/latest.log"), "[29Oct2026 10:00:00.000] [main/INFO] [x/]: Starting\n").unwrap();
        fs::File::options().write(true).open(root.join("logs/latest.log")).unwrap().set_modified(later).unwrap();
        assert!(server(&root).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn config_differs_asks_the_server_for_text_only_where_the_hash_differs() {
        use std::cell::Cell;
        use std::collections::HashMap;
        let inst = std::env::temp_dir().join(format!("hopper-cfgdiff-hash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&inst);
        fs::create_dir_all(inst.join("config")).unwrap();
        let mine = "a = 1\nb = 2\n";
        fs::write(inst.join("config/mymod-common.toml"), mine).unwrap();
        let c = Crash {
            suspects: vec![Suspect { mod_id: "mymod".into(), certainty: Certainty::Likely, ..Default::default() }],
            ..Default::default()
        };
        let rel = "config/mymod-common.toml";
        let sha = |t: &str| sha1_smol::Sha1::from(t.as_bytes()).hexdigest();
        let reads = Cell::new(0);
        // Counts asks, not files: every file in question goes in one.
        let text = |t: &'static str| {
            let reads = &reads;
            move |rels: &[String]| {
                reads.set(reads.get() + 1);
                rels.iter().map(|r| (r.clone(), t.to_string())).collect::<HashMap<_, _>>()
            }
        };
        let hashes = |h: String| move |_: &[String]| HashMap::from([(rel.to_string(), h.clone())]);

        // Same hash: same bytes, so no text crosses the wire and no difference.
        assert!(config_differs_with(&inst, &c, hashes(sha(mine)), text("never")).is_empty());
        assert_eq!(reads.get(), 0);
        // Another hash: the text is read and compared (a different value is a difference).
        let d = config_differs_with(&inst, &c, hashes(sha("x")), text("a = 1\nb = 3\n"));
        assert_eq!((d.len(), reads.get()), (1, 1));
        // Another hash but the same words (line endings): read, not a difference.
        reads.set(0);
        assert!(config_differs_with(&inst, &c, hashes(sha("x")), text("a = 1\r\nb = 2\r\n")).is_empty());
        assert_eq!(reads.get(), 1);
        // No hash for the file (an older server): read as before.
        reads.set(0);
        let d = config_differs_with(&inst, &c, |_| HashMap::new(), text("a = 9\n"));
        assert_eq!((d.len(), reads.get()), (1, 1));
        // Several files of the mod differ: still one ask for their text.
        fs::write(inst.join("config/mymod-server.toml"), mine).unwrap();
        fs::write(inst.join("config/mymod-client.toml"), mine).unwrap();
        reads.set(0);
        let d = config_differs_with(&inst, &c, |_| HashMap::new(), text("a = 9\n"));
        assert_eq!(reads.get(), 1);
        assert!(d.len() >= 2, "{d:?}");
        let _ = fs::remove_dir_all(&inst);
    }

    /// The TNP crash as a player sent it on 2026-12-10, renamed: Large Meals
    /// (needs Farmer's Delight) was updated 1.0.1 → 1.1.0 a few minutes
    /// before, and its new code reads `farmersdelight:shepherds_pie_block`,
    /// which this Farmer's Delight doesn't have. MineColonies failed in the
    /// same step after it, and the report's own error (GlitchCore's config)
    /// only followed. Every view tells one story: Large Meals, roll it back.
    fn large_meals_root(tag: &str, updated: bool) -> (PathBuf, PathBuf, Vec<String>) {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("hopper-crash-largemeals-{tag}-{updated}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        fake_jar(&dir.join("glitchcore-neoforge-1.21.1-2.1.0.0.jar"), "glitchcore", "GlitchCore", "2.1.0.0");
        fake_jar(&dir.join("minecolonies-1.1.1000-1.21.1.jar"), "minecolonies", "MineColonies", "1.1.1000");
        fake_jar(&dir.join("FarmersDelight-1.21.1-1.2.9.jar"), "farmersdelight", "Farmer's Delight", "1.21.1-1.2.9");
        let meals = |p: &Path, ver: &str| {
            let mut z = zip::ZipWriter::new(fs::File::create(p).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            write!(
                z,
                "modLoader=\"javafml\"\n[[mods]]\nmodId=\"largemeals\"\nversion=\"{ver}\"\ndisplayName=\"Large Meals\"\n\
                 [[dependencies.largemeals]]\nmodId=\"farmersdelight\"\ntype=\"required\"\nversionRange=\"[1.2,)\"\nordering=\"AFTER\"\nside=\"BOTH\"\n"
            )
            .unwrap();
            z.finish().unwrap();
        };
        meals(&dir.join("largemeals-1.21.1-1.1.0.jar"), "1.21.1-1.1.0");
        if updated {
            let set = root.join(crate::sync::BACKUP_DIR).join((crate::time::now() - 1200).to_string());
            fs::create_dir_all(&set).unwrap();
            let old = set.join("largemeals-1.21.1-1.0.1.jar");
            meals(&old, "1.21.1-1.0.1");
            crate::backups::record(&set, &old, "mods/largemeals-1.21.1-1.0.1.jar");
        }
        let rename = |t: &str| {
            t.replace("additional_attributes", "largemeals")
                .replace("neoforge:entity_data_serializers / sussysniffers:sniffer_variant", "minecraft:block / farmersdelight:shepherds_pie_block")
                .replace("screenshot_viewer", "glitchcore")
        };
        let log = rename(TNP_UNBOUND_LOG).replace(
            "[06Nov2026 00:12:39.888] [Render thread/FATAL]",
            "[06Nov2026 00:12:35.700] [modloading-sync-worker/ERROR] [net.neoforged.fml.ModContainer/LOADING]: Caught exception during event net.neoforged.neoforge.registries.RegisterEvent@1a2b3c4d dispatch for modid minecolonies\n\
             java.lang.NullPointerException: Registry Object not present: minecolonies:blockhutcook\n\
             [06Nov2026 00:12:39.888] [Render thread/FATAL]",
        );
        let report = root.join("crash-reports/crash-2026-12-10_16.55.12-client.txt");
        fs::write(&report, rename(TNP_UNBOUND_REPORT)).unwrap();
        fs::write(root.join("logs/latest.log"), log).unwrap();
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
        set_mtime(&report, at);
        set_mtime(&root.join("logs/latest.log"), at);
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        (root, report, mods)
    }

    #[test]
    fn an_updated_reader_of_an_unbound_value_is_the_cause() {
        let (root, report, mods) = large_meals_root("reader", true);
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        let got: Vec<(&str, Certainty, bool)> = c.suspects.iter().map(|s| (s.mod_id.as_str(), s.certainty, s.knock_on)).collect();
        let l = lead(&c).unwrap_or_else(|| panic!("a lead: {got:?}"));
        assert_eq!((l.mod_id.as_str(), l.certainty), ("largemeals", Certainty::Likely), "{got:?}");
        assert_eq!(l.partner.as_ref().map(|p| p.name.as_str()), Some("Farmer's Delight"));
        let ch = l.changed.as_ref().expect("its own update");
        assert_eq!((ch.from.as_str(), ch.to.as_str()), ("1.21.1-1.0.1", "1.21.1-1.1.0"));
        assert_eq!(lead_rollback(&c).map(|ch| ch.file_name.as_str()), Some("largemeals-1.21.1-1.1.0.jar"));
        // The card, the row and the banner name the same mod.
        assert_eq!(c.stopped.as_ref().map(|s| s.mod_id.as_str()), Some("largemeals"), "{got:?}");
        let name = |s: &Suspect| jar_name(&dir, &s.file_name);
        let v = verdict(&c, &name);
        assert!(v.starts_with("likely Large Meals"), "{v}");
        assert!(v.ends_with("failed to load"), "{v}");
        assert_eq!(plain_headline(&c, Some("Large Meals")), "Large Meals failed to load.");
        // In the first 20 minutes after midnight the update was yesterday.
        let explain = |day: &str| format!("It was updated {day} and no longer works with your Farmer's Delight.");
        let got_explain = plain_explain(&c).unwrap_or_default();
        assert!(got_explain == explain("today") || got_explain == explain("yesterday"), "{got_explain}");
        // Rolling back is the fix: turning off offers the lead at most.
        let offer: Vec<&str> = turn_off_offer(&c).iter().map(|s| s.mod_id.as_str()).collect();
        assert!(offer.len() <= 1 && offer.iter().all(|i| *i == "largemeals"), "{offer:?}");
        // The owner is only touched; the others only followed.
        let fd = c.suspects.iter().find(|s| s.mod_id == "farmersdelight").expect("the owner is named");
        assert_eq!(fd.certainty, Certainty::Possible, "{fd:?}");
        for id in ["glitchcore", "minecolonies"] {
            let s = c.suspects.iter().find(|s| s.mod_id == id).unwrap_or_else(|| panic!("{id}: {got:?}"));
            assert!(s.knock_on, "{s:?}");
        }
        let st = story(&root, &c, &|f| jar_name(&dir, f));
        assert_eq!(st.timeline[0].text, "Large Meals was updated, 1.21.1-1.0.1 → 1.21.1-1.1.0.");
        assert!(["Today", "Yesterday"].contains(&st.timeline[0].when.as_str()), "{}", st.timeline[0].when);
        assert!(st.error.contains("farmersdelight:shepherds_pie_block"), "{}", st.error);
        for f in ["glitchcore-neoforge-1.21.1-2.1.0.0.jar", "minecolonies-1.1.1000-1.21.1.jar", "FarmersDelight-1.21.1-1.2.9.jar"] {
            assert!(st.others.iter().any(|o| o == f), "{f}: {:?}", st.others);
        }
        // The main button works: the older copy is back, the newer one aside.
        let back = put_back(&root, lead_rollback(&c).unwrap()).expect("rolls back");
        assert_eq!(back, dir.join("largemeals-1.21.1-1.0.1.jar"));
        assert!(back.is_file() && !dir.join("largemeals-1.21.1-1.1.0.jar").exists());
        let _ = fs::remove_dir_all(&root);

        // No update in History: the owner stays the cause, as before.
        let (root, report, mods) = large_meals_root("reader", false);
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        assert_eq!(lead(&c).map(|s| (s.mod_id.as_str(), s.certainty)), Some(("farmersdelight", Certainty::Certain)));
        let _ = fs::remove_dir_all(&root);
    }

    /// One story on every fixture: the row's verdict, the card's headline
    /// and the "stopped loading" banner name the same lead.
    #[test]
    fn the_row_the_card_and_the_banner_name_the_same_mod() {
        let (root, report, mods) = large_meals_root("story", true);
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        let name = |s: &Suspect| jar_name(&dir, &s.file_name);
        let l = lead(&c).unwrap();
        let n = name(l);
        assert!(verdict(&c, &name).trim_start_matches("likely ").starts_with(&n));
        assert!(plain_headline(&c, Some(&n)).starts_with(&n));
        assert_eq!(c.stopped.as_ref().map(|s| s.file_name.as_str()), Some(l.file_name.as_str()));
        let row = crate::crashgroup::row_verdict(&verdict(&c, &name));
        assert!(row.title.starts_with(&n), "{}", row.title);
        assert_eq!(row.certainty, Some(l.certainty));
        let _ = fs::remove_dir_all(&root);
    }

    /// Prints what the real crash reports of every instance name.
    /// `cargo test real_crash_reports -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_crash_reports() {
        for inst in crate::instances::discover(Path::new(r"G:\Games\Minecraft\Curse\Instances")) {
            for p in crate::logs::crash_reports(&inst.root).into_iter().take(4) {
                let text = fs::read_to_string(&p).unwrap_or_default();
                println!("{} / {}", inst.name, p.file_name().unwrap().to_string_lossy());
                println!("   {}", headline(&text));
                let mut ids = Vec::new();
                for r in signals(&text) {
                    println!("   {:?} {} [{}] {}", r.certainty, r.mod_id, r.jar, r.why);
                    if r.certainty <= Certainty::Likely {
                        ids.push(r.mod_id.clone());
                    }
                }
                let (on, off) = crate::crashconfig::suggest(&inst.root, &text, "", &ids, false);
                for sw in on.iter().chain(&off) {
                    println!("      setting ({}): {} = {} -> {} ({}) at {}:{}", sw.score, sw.key, sw.from_text(), sw.to_text(), sw.label, sw.file, sw.line);
                }
            }
        }
    }

    /// All the Mods 10, 2026-11-12: Vista: Advanced Player's mixin, with
    /// `@Shadow projectorID`, and Vista installed at `vista_ver`; History
    /// holds the Vista jar `set_aside`, set aside 4 hours before.
    fn vista_root(tag: &str, vista_ver: &str, set_aside: &str) -> (PathBuf, Vec<String>) {
        let root = std::env::temp_dir().join(format!("hopper-vista-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        let vista = format!("vista-1.21.1-{vista_ver}-neoforge.jar");
        let class = "net.mehvahdjukaar.vista.client.video_source.WebUrlVideoSource";
        versioned_jar(&dir.join(&vista), "vista", "Vista", &format!("1.21.1-{vista_ver}"), &[class, "net.mehvahdjukaar.vista.common.wave_gate.WaveGateBlockEntity"]);
        versioned_jar(&dir.join("vista-advanced-player-1.21.1-1.0.1.jar"), "vista_advanced_player", "Vista: Advanced Player", "1.0.1", &["com.animenkin.vistaplus.mixin.WebUrlVideoSourceMixin"]);
        versioned_jar(&dir.join("connectivity-1.21.1-7.7.jar"), "connectivity", "Connectivity Mod", "7.7", &["com.connectivity.Connectivity"]);
        let old_ver = set_aside.split('-').nth(2).unwrap_or_default();
        // 20 minutes back, not hours: the card says "today", and a few hours
        // back crossed midnight for runs in the small hours.
        let set = root.join(crate::sync::BACKUP_DIR).join((crate::time::now() - 1200).to_string());
        fs::create_dir_all(&set).unwrap();
        let old = set.join(set_aside);
        versioned_jar(&old, "vista", "Vista", &format!("1.21.1-{old_ver}"), &[class]);
        crate::backups::record(&set, &old, &format!("mods/{set_aside}"));
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        (root, mods)
    }

    /// The first crash: Vista was updated 5.6.5 → 5.6.8 at 02:55, and its
    /// add-on's mixin looks for a field 5.6.8 doesn't have. The add-on is
    /// certain; Vista only changed (possible, not "its code was running").
    /// Turning the add-on off comes first; undoing the Vista update is the
    /// second, "may help" option.
    #[test]
    fn a_mixin_into_an_updated_mod_names_the_update() {
        let (root, mods) = vista_root("updated", "5.6.8", "vista-1.21.1-5.6.5-neoforge.jar");
        let report = root.join("crash-reports/crash-2026-11-12_06.32.00-client.txt");
        fs::write(&report, VISTA_REPORT).unwrap();
        fs::write(root.join("logs/latest.log"), VISTA_LOG).unwrap();
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        let addon = &c.suspects[0];
        assert_eq!((addon.file_name.as_str(), addon.certainty), ("vista-advanced-player-1.21.1-1.0.1.jar", Certainty::Certain));
        // In the first 20 minutes after midnight the update was yesterday.
        let why = |day: &str| format!("Vista was updated {day} (5.6.5 → 5.6.8). Vista: Advanced Player was made for an older Vista.");
        assert!(addon.why == why("today") || addon.why == why("yesterday"), "{}", addon.why);
        assert!(addon.steps[0].starts_with("Turn off Vista: Advanced Player"), "{:?}", addon.steps);
        assert!(addon.steps[1].starts_with("Or undo the Vista update (back to 5.6.5). This may help"), "{:?}", addon.steps);
        assert!(!addon.steps.iter().any(|s| s.starts_with("Update ")), "{:?}", addon.steps);
        let ch = addon.changed.as_ref().expect("the Vista update");
        assert_eq!((ch.file_name.as_str(), ch.from.as_str(), ch.to.as_str()), ("vista-1.21.1-5.6.8-neoforge.jar", "5.6.5", "5.6.8"));
        assert_eq!(addon.partner.as_ref().map(|p| p.name.as_str()), Some("Vista"));
        assert!(addon.facts.iter().any(|f| f.text == "It looks for projectorID in Vista, which this Vista no longer has."), "{:?}", addon.facts);
        assert!(addon.facts.iter().any(|f| f.text.contains("here in the world")), "the crash came in the world, not at start");
        let vista = c.suspects.iter().find(|s| s.file_name.starts_with("vista-1.21.1")).expect("Vista is named");
        assert_eq!(vista.certainty, Certainty::Possible);
        assert!(vista.why.starts_with("Changed by an update: Vista 5.6.8 doesn't have projectorID"), "{}", vista.why);
        assert!(!vista.why.contains("was running"), "{}", vista.why);
        assert!(vista.steps.is_empty() && vista.changed.is_none());
        assert_eq!(to_turn_off(&c).iter().map(|s| s.file_name.as_str()).collect::<Vec<_>>(), ["vista-advanced-player-1.21.1-1.0.1.jar"]);
        let name = |s: &Suspect| jar_name(&dir, &s.file_name);
        assert_eq!(verdict(&c, &name), "Vista: Advanced Player doesn't match Vista", "not \"failed to load\": it crashed in the world");
        let _ = fs::remove_dir_all(&root);
    }

    /// The second crash, 06:50: the player put Vista 5.6.5 back and the
    /// same mixin failed the same way. The add-on fits neither version: no
    /// rollback offer, just turn it off.
    #[test]
    fn the_same_mixin_failing_after_a_rollback_drops_the_rollback() {
        let (root, mods) = vista_root("again", "5.6.5", "vista-1.21.1-5.6.8-neoforge.jar");
        let first = root.join("crash-reports/crash-2026-11-12_06.32.00-client.txt");
        fs::write(&first, VISTA_REPORT).unwrap();
        set_mtime(&first, std::time::SystemTime::now() - std::time::Duration::from_secs(1110));
        let report = root.join("crash-reports/crash-2026-11-12_06.50.30-client.txt");
        fs::write(&report, VISTA_AGAIN_REPORT).unwrap();
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        let addon = &c.suspects[0];
        assert_eq!((addon.file_name.as_str(), addon.certainty), ("vista-advanced-player-1.21.1-1.0.1.jar", Certainty::Certain));
        assert_eq!(addon.why, "Vista: Advanced Player doesn't work with this Vista (tried 5.6.8 and 5.6.5). Turn it off until it's updated.");
        assert_eq!(addon.steps, ["Turn off Vista: Advanced Player until it's updated. Vista can stay."]);
        assert!(addon.changed.is_none(), "no rollback offer");
        assert!(addon.facts.iter().any(|f| f.text == "It looks for projectorID in Vista, which neither Vista 5.6.8 nor 5.6.5 has."), "{:?}", addon.facts);
        let vista = c.suspects.iter().find(|s| s.file_name.starts_with("vista-1.21.1")).expect("Vista is named");
        assert_eq!(vista.certainty, Certainty::Possible);
        assert!(vista.why.contains("Nothing is wrong with Vista itself"), "{}", vista.why);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn update_steps_go_when_no_newer_version_is_out() {
        let dir = std::env::temp_dir().join(format!("hopper-steps-{}", std::process::id()));
        let s = Suspect {
            file_name: "coolmod.jar".into(),
            steps: vec!["Update coolmod: a newer version may fix this.".into(), "Or turn off coolmod and start again (mods that need it go too).".into()],
            ..Default::default()
        };
        assert_eq!(steps_shown(&s, &dir, None), s.steps, "unknown: kept");
        assert_eq!(steps_shown(&s, &dir, Some(true)), s.steps);
        assert_eq!(steps_shown(&s, &dir, Some(false)), ["Turn off coolmod and start again (mods that need it go too)."]);
    }

    #[test]
    fn copy_for_ai_is_a_neutral_prompt_with_raw_links() {
        assert_eq!(mclogs_raw("https://mclo.gs/AbC12"), "https://api.mclo.gs/1/raw/AbC12");
        assert_eq!(mclogs_raw(" https://mclo.gs/AbC12/ "), "https://api.mclo.gs/1/raw/AbC12");
        assert_eq!(mclogs_raw("https://example.com/x"), "https://example.com/x");
        assert_eq!(
            ai_prompt(false, Some("https://mclo.gs/r1"), Some("https://mclo.gs/l1")),
            "My modded Minecraft game crashed. Please read the crash report and the game log below and tell me which mod most likely caused it and how to fix it. Keep it simple.\nCrash report: https://api.mclo.gs/1/raw/r1\nGame log: https://api.mclo.gs/1/raw/l1"
        );
        let server = ai_prompt(true, Some("https://mclo.gs/r1"), None);
        assert!(server.starts_with("My modded Minecraft server crashed. Please read the crash report and the server log below"), "{server}");
        assert!(!server.contains("Server log:"), "no log uploaded: no line for it");
    }

    #[test]
    fn copy_for_ai_shares_the_report_and_its_start_log_scrubbed() {
        let root = std::env::temp_dir().join(format!("hopper-ai-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("crash-reports")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        let report = root.join("crash-reports/crash-2026-12-17_19.16.35-fml.txt");
        fs::write(&report, "---- Minecraft Crash Report ----\nDescription: Initializing game\n\njava.lang.X: at C:\\Users\\bob\\x\n").unwrap();
        fs::write(root.join("logs/latest.log"), "[17Dec2026 19:16:00.000] [main/INFO] [x/]: Setting user: Steve\nlater\n").unwrap();
        let c = Crash { source: report.clone(), log_file: Some("logs/latest.log".into()), ..Default::default() };
        let f = ai_files(&root, &c, false, Some("Steve"));
        let r = f.report.expect("the report");
        assert!(r.contains("C:\\Users\\<user>") && !r.contains("bob"), "{r}");
        let l = f.log.expect("the log");
        assert!(l.contains("<player>") && l.contains("later"), "{l}");
        // Names kept when asked.
        assert!(ai_files(&root, &c, true, Some("Steve")).log.unwrap().contains("Steve"));
        let _ = fs::remove_dir_all(&root);
    }
}
