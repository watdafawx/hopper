//! Crash help's ties to the rest of Hopper: the rules in crashrules
//! (crashdetect.rs) read the app's jar caches, History and config tools
//! through [`APP`], and the fixes (put a mod back, turn mods off, change a
//! setting) live here. Everything the rules offer is re-exported, so
//! `crashdetect::...` paths stay as they were.

pub use crate::crashrules::*;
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

/// The rules' [`crate::crashrules::LiveWatch`], looking with [`APP`].
#[derive(Default)]
pub struct LiveWatch(crate::crashrules::LiveWatch);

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
                .map(|f| crate::crashengine::HistoryFile { path: f.path.clone(), name: f.name.clone(), restore_to: f.restore_to.clone(), now: f.now.clone(), title: f.title() })
                .collect(),
        })
        .collect()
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
    let now = root.join("mods").join(&c.file_name);
    if now.is_file() {
        let dir = root.join(crate::sync::BACKUP_DIR).join(crate::time::now().to_string());
        fs::create_dir_all(&dir)?;
        crate::retention::schedule(root);
        let aside = dir.join(&c.file_name);
        if fs::rename(&now, &aside).is_err() {
            fs::copy(&now, &aside)?;
            fs::remove_file(&now)?;
        }
        crate::backups::record(&dir, &aside, &format!("mods/{}", c.file_name));
    }
    crate::backups::restore(root, &saved)
}

/// Turns these jars off in a server folder, as Hopper Server does: through
/// the folder's mod list when it has one (its entry follows), else by
/// renaming each to `.disabled`.
pub fn turn_off_in(root: &Path, files: &[String]) -> anyhow::Result<()> {
    let mut inst = crate::instances::load(root).filter(|i| i.unreadable.is_none());
    for f in files {
        let bare = f.trim_end_matches(".disabled");
        let listed = inst
            .as_mut()
            .and_then(|i| Some((i.addons.iter().position(|a| a.file_name.eq_ignore_ascii_case(bare) && a.folder() == "mods")?, i)));
        match listed {
            Some((idx, i)) => crate::install::set_enabled(i, idx, false).map_err(crate::install::explain_locked)?,
            None => {
                let p = root.join("mods").join(bare);
                if p.is_file() {
                    fs::rename(&p, root.join("mods").join(format!("{bare}.disabled")))?;
                }
            }
        }
    }
    Ok(())
}

