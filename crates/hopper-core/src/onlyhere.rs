//! "Only on this PC": mods a player keeps out of friends sync (a minimap,
//! shaders, a performance mod).
//!
//! A kept mod is never published the way it is here. The code carries it
//! the way friends last had it ([`Kept::theirs`]), so marking a mod doesn't
//! read as "removed" on their side, and changing it here sends nothing.
//! Changes from friends (a followed pack, a group copy, the pack update a
//! follow brings) leave it alone; they only update `theirs`. That way a new
//! follower still gets the group's version, and this copy's next publish
//! matches what the others already have, so nothing echoes back.
//! "Sync again" puts the mod back the way friends have it; it never sends
//! this PC's version over theirs.
//!
//! The marks live in the instance's `hopper.json` and never go in a code.

use crate::groupkey::{self, Change, State};
use crate::instances::{Addon, Instance};
use crate::jobs::Job;
use crate::sharecode::Entry;
use serde::{Deserialize, Serialize};

/// One kept mod.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// The mod as friends last had it: its entry in their code, or `None`
    /// when the code doesn't list it (a pack mod as the pack has it, or a
    /// mod they don't have).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theirs: Option<Entry>,
    /// The mod's name when it was marked, to list it after it's removed
    /// here.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// Whether this mod is kept only on this PC.
pub fn is_kept(inst: &Instance, a: &Addon) -> bool {
    inst.only_here.contains_key(&groupkey::addon_key(a))
}

/// The entries a code carries for the kept mods, in place of how they are
/// here.
pub fn theirs(inst: &Instance) -> impl Iterator<Item = Entry> + '_ {
    inst.only_here.values().filter_map(|k| k.theirs.clone())
}

/// Marks `keys` as kept only on this PC without reading the pack: each mod is remembered as it is here
/// now, before the change the player is about to make. That is what this
/// PC published while it's in step with friends, and it needs no network,
/// so the mark and the change land together on the UI thread. A pack mod
/// is taken to be the pack's file. Not saved.
pub fn mark_here(inst: &mut Instance, keys: &[String]) {
    let in_pack = inst.pack.as_ref().is_some_and(|p| p.project_id != 0);
    for k in keys {
        if inst.only_here.contains_key(k) {
            continue;
        }
        let Some(a) = inst.addons.iter().find(|a| groupkey::addon_key(a) == *k) else { continue };
        let theirs = if in_pack && a.from_pack {
            let t = if a.project_id != 0 && !crate::modrinth::is_mr(a.project_id) && !crate::sources::is_src(a.project_id) {
                crate::sharecode::Target::Curse(a.project_id)
            } else {
                crate::sharecode::Target::Named(a.file_name.clone())
            };
            (!a.enabled).then_some(Entry::Off(t))
        } else if let Some(s) = &a.source {
            let mut source = s.clone();
            source.prev_project = 0;
            source.prev_mr_project.clear();
            Some(Entry::Source { pin: crate::sources::carry::Pin { file: a.file_name.clone(), source }, enabled: a.enabled })
        } else {
            crate::sharecode::file_entry(a)
        };
        let name = a.name.clone();
        inst.only_here.insert(k.clone(), Kept { theirs, name });
    }
}

/// "Install for me only": marks the projects about to be installed (the
/// mod and what it brings along, by project id and name). One already
/// here is marked as it is now ([`mark_here`]), so updating it doesn't
/// reach friends; a new one is marked as one friends don't have. Not saved.
pub fn mark_projects(inst: &mut Instance, mods: &[(u64, String)]) {
    for (id, name) in mods {
        if *id == 0 {
            continue;
        }
        match inst.addons.iter().find(|a| a.project_id == *id).map(groupkey::addon_key) {
            Some(k) => mark_here(inst, &[k]),
            None => {
                inst.only_here.entry(format!("p:{id}")).or_insert(Kept { theirs: None, name: name.clone() });
            }
        }
    }
}

/// "Update for me only": marks the mods these updates replace, as they are
/// now (before the new file lands), so the update stays on this PC and
/// friends keep the version they have. A mod already kept stays as it is.
/// Not saved.
pub fn mark_updates<'a>(inst: &mut Instance, updates: impl IntoIterator<Item = &'a crate::install::Update>) {
    let keys: Vec<String> = updates
        .into_iter()
        .filter_map(|u| inst.addons.iter().find(|a| a.project_id == u.project_id))
        .map(groupkey::addon_key)
        .collect();
    mark_here(inst, &keys);
}

/// "Install for me only" for a mod named by its key (a mod from a link:
/// "s:<url>#<pattern>"): one already here is marked as it is now, a new one
/// as one friends don't have. Not saved.
pub fn mark_keyed(inst: &mut Instance, key: &str, name: &str) {
    if inst.addons.iter().any(|a| groupkey::is_addon(a, key)) {
        mark_here(inst, &[key.to_string()]);
    } else {
        inst.only_here.entry(key.to_string()).or_insert(Kept { theirs: None, name: name.to_string() });
    }
}

/// Runs an install `f` that marks its mods first when `only_here`; if it
/// fails or is cancelled the marks go back the way they were (what did land
/// stays kept, [`rollback_marks`]). One place for every install path.
pub fn guard<R>(inst: &mut Instance, only_here: bool, f: impl FnOnce(&mut Instance) -> anyhow::Result<R>) -> anyhow::Result<R> {
    let before = (inst.only_here.clone(), inst.addons.iter().map(|a| a.file_name.clone()).collect::<Vec<_>>());
    let r = f(inst);
    if r.is_err() && only_here {
        rollback_marks(inst, &before.0, &before.1);
        let _ = inst.save();
    }
    r
}

/// An "Install for me only" that failed or was cancelled: puts the marks
/// back the way they were (`before`), except for a mod whose file did land
/// (a name not in `files_before`): that one is on this PC for good and
/// stays kept, or it would reach friends. Not saved.
pub fn rollback_marks(inst: &mut Instance, before: &std::collections::BTreeMap<String, Kept>, files_before: &[String]) {
    let landed = |inst: &Instance, k: &str| inst.addons.iter().any(|a| groupkey::is_addon(a, k) && !files_before.contains(&a.file_name));
    let keys: Vec<String> = inst.only_here.keys().chain(before.keys()).cloned().collect();
    for k in keys {
        if inst.only_here.get(&k) == before.get(&k) || landed(inst, &k) {
            continue;
        }
        match before.get(&k) {
            Some(b) => inst.only_here.insert(k, b.clone()),
            None => inst.only_here.remove(&k),
        };
    }
}

/// Puts a mod's mark back the way it was before the change being undone. A
/// mark that is there stays as it is: friends may have moved on since, and
/// `theirs` follows them. Not saved.
pub fn put_mark_back(inst: &mut Instance, m: &crate::actor::MarkWas) {
    match &m.was {
        Some(k) => {
            inst.only_here.entry(m.key.clone()).or_insert_with(|| k.clone());
        }
        None => {
            inst.only_here.remove(&m.key);
        }
    }
}

/// A mod's file was replaced (an update, a version switch) and its key
/// changed (it gained or lost a link): the mark follows it to the new key.
/// Not saved.
pub fn rekey(inst: &mut Instance, old: &str, new: &str) {
    if old == new {
        return;
    }
    if let Some(k) = inst.only_here.remove(old) {
        inst.only_here.entry(new.to_string()).or_insert(k);
    }
}

/// "Share with friends": takes the marks off `keys` and leaves the mods as
/// they are here, so the next change friends get is this PC's version
/// (the opposite of [`sync_again`], which takes theirs). Returns the keys
/// that were marked. Not saved.
pub fn share(inst: &mut Instance, keys: &[String]) -> Vec<String> {
    keys.iter().filter(|k| inst.only_here.remove(*k).is_some()).cloned().collect()
}

/// What "Sync again" does to a kept mod here, for the confirm ("turns
/// on"). `None`: nothing changes.
pub fn sync_again_does(a: Option<&Addon>, theirs: Option<&Entry>) -> Option<&'static str> {
    match (a, theirs) {
        (None, None) | (None, Some(Entry::Off(_) | Entry::Remove(_))) => None,
        (None, Some(_)) => Some("is added"),
        (Some(a), None) if !a.from_pack => Some("is removed"),
        (Some(a), None) => (!a.enabled).then_some("turns on"),
        (Some(_), Some(Entry::Remove(_))) => Some("is removed"),
        (Some(a), Some(Entry::Off(_))) => a.enabled.then_some("turns off"),
        (Some(a), Some(e)) => {
            let (same, on) = match e {
                Entry::CurseFile { file, enabled } => (a.file_id == *file && !crate::modrinth::is_mr(a.project_id), *enabled),
                Entry::ModrinthFile { version, enabled } => (a.mr_version == *version, *enabled),
                Entry::Source { pin, enabled } => (a.file_name.eq_ignore_ascii_case(&pin.file), *enabled),
                Entry::Off(_) | Entry::Remove(_) | Entry::Lock { .. } => unreachable!(),
            };
            if !same {
                Some("changes to their version")
            } else if on != a.enabled {
                Some(if on { "turns on" } else { "turns off" })
            } else {
                None
            }
        }
    }
}

/// "Sync again": takes the marks off `keys` and puts each mod back the way
/// friends have it. The marks come off even when a change fails (it's
/// noted and the error returned); the mod is then an ordinary synced one.
pub fn sync_again(inst: &mut Instance, keys: &[String], job: &Job) -> anyhow::Result<()> {
    // The copy handed in can be older than the folder (an update or merge may
    // have finished since), so start from what's on disk.
    let _edit = crate::instances::edit_lock(&inst.root);
    crate::instances::reload(inst);
    // One History row, which also keeps the marks this takes off: its Undo
    // must not send this PC's version to friends.
    let _row = crate::actor::ensure_batch(&inst.root, crate::actor::Who::you());
    let mut todo = Vec::new();
    for k in keys {
        let Some(kept) = inst.only_here.remove(k) else { continue };
        let a = inst.addons.iter().find(|a| groupkey::addon_key(a) == *k);
        if sync_again_does(a, kept.theirs.as_ref()).is_none() {
            continue;
        }
        todo.push(Change { key: k.clone(), was: state_here(a), now: state_of(kept.theirs.as_ref()), entry: kept.theirs });
    }
    inst.save()?;
    if todo.is_empty() {
        return Ok(());
    }
    groupkey::apply(inst, &todo, &[], job)
}

/// A mod here as [`groupkey::apply`] reads the state it changes from.
fn state_here(a: Option<&Addon>) -> State {
    match a {
        None => State::Unlisted,
        Some(a) if !a.from_pack => State::File { file: String::new(), on: a.enabled },
        Some(a) if !a.enabled => State::Off,
        Some(_) => State::Unlisted,
    }
}

fn state_of(e: Option<&Entry>) -> State {
    match e {
        None | Some(Entry::Lock { .. }) => State::Unlisted,
        Some(Entry::Off(_)) => State::Off,
        Some(Entry::Remove(_)) => State::Removed,
        Some(Entry::CurseFile { enabled, .. } | Entry::ModrinthFile { enabled, .. } | Entry::Source { enabled, .. }) => {
            State::File { file: String::new(), on: *enabled }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sharecode::Share;
    use crate::sharecode::{Base, Target};

    fn addon(p: u64, file: u64, on: bool, from_pack: bool) -> Addon {
        Addon { project_id: p, file_id: file, file_name: format!("m{p}-{file}.jar"), name: format!("M{p}"), enabled: on, from_pack, ..Default::default() }
    }

    fn plain(entries: Vec<Entry>) -> Share {
        Share { base: Base::Plain { game_version: "1.21.1".into(), loader: "neoforge".into() }, name: None, loader: None, entries }
    }

    fn inst_with(addons: Vec<Addon>) -> Instance {
        Instance { name: "T".into(), game_version: "1.21.1".into(), loader: "neoforge".into(), addons, ..Default::default() }
    }


    fn job() -> (crate::jobs::Jobs, Job) {
        let jobs = crate::jobs::Jobs::default();
        let j = jobs.start("t");
        (jobs, j)
    }

    #[test]
    fn install_for_me_only_by_key_marks_new_and_present_and_a_failure_takes_it_back() {
        let dir = std::env::temp_dir().join(format!("hopper-onlyhere-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut inst = inst_with(vec![addon(1, 10, true, false)]);
        // The failure path saves; keep that out of the crate folder.
        inst.root = dir.clone();
        // A new mod from a link is marked as one friends don't have.
        let r: anyhow::Result<()> = guard(&mut inst, true, |i| {
            mark_keyed(i, "s:o/r#a#.jar", "A");
            anyhow::bail!("cancelled")
        });
        assert!(r.is_err());
        assert!(inst.only_here.is_empty(), "a cancelled install leaves no mark");
        // Done: the mark stays, and the mod is kept.
        let r = guard(&mut inst, true, |i| {
            mark_keyed(i, "s:o/r#a#.jar", "A");
            let mut a = addon(2, 20, true, false);
            a.source = Some(crate::sources::ModSource { url: "o/r".into(), pattern: "a#.jar".into(), ..Default::default() });
            i.addons.push(a);
            Ok(())
        });
        assert!(r.is_ok());
        assert_eq!(inst.only_here["s:o/r#a#.jar"], Kept { theirs: None, name: "A".into() });
        assert!(is_kept(&inst, &inst.addons[1]));
        // One already here is marked as it is now.
        mark_keyed(&mut inst, "p:1", "M1");
        assert_eq!(inst.only_here["p:1"].theirs, Some(Entry::CurseFile { file: 10, enabled: true }));
        // Not asked for: a failure touches nothing.
        let before = inst.only_here.clone();
        let _ = guard(&mut inst, false, |i| -> anyhow::Result<()> {
            i.only_here.clear();
            anyhow::bail!("x")
        });
        assert!(inst.only_here.is_empty() && !before.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_marks_are_saved_but_never_in_a_code() {
        let mut inst = inst_with(vec![addon(1, 10, true, false)]);
        inst.only_here.insert("p:1".into(), Kept { theirs: Some(Entry::Off(Target::Curse(1))), ..Default::default() });
        let json = serde_json::to_string(&inst).unwrap();
        let back: Instance = serde_json::from_str(&json).unwrap();
        assert_eq!(back.only_here, inst.only_here);
        // An instance with none writes nothing.
        assert!(!serde_json::to_string(&inst_with(vec![])).unwrap().contains("only_here"));
    }

    #[test]
    fn sync_again_says_what_changes_here() {
        let on = addon(1, 10, true, true);
        let off = addon(1, 10, false, true);
        let mine = addon(1, 10, true, false);
        let cf = |file, enabled| Entry::CurseFile { file, enabled };
        assert_eq!(sync_again_does(Some(&off), None), Some("turns on"));
        assert_eq!(sync_again_does(Some(&on), None), None);
        assert_eq!(sync_again_does(Some(&mine), None), Some("is removed"));
        assert_eq!(sync_again_does(Some(&on), Some(&Entry::Off(Target::Curse(1)))), Some("turns off"));
        assert_eq!(sync_again_does(Some(&on), Some(&Entry::Remove(Target::Curse(1)))), Some("is removed"));
        assert_eq!(sync_again_does(Some(&mine), Some(&cf(10, true))), None);
        assert_eq!(sync_again_does(Some(&mine), Some(&cf(11, true))), Some("changes to their version"));
        assert_eq!(sync_again_does(Some(&mine), Some(&cf(10, false))), Some("turns off"));
        assert_eq!(sync_again_does(None, Some(&cf(10, true))), Some("is added"));
        assert_eq!(sync_again_does(None, None), None);
    }

    #[test]
    fn sync_again_turns_a_kept_pack_mod_back_on() {
        let dir = std::env::temp_dir().join(format!("hopper-onlyhere-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut inst = inst_with(vec![addon(1, 10, true, true)]);
        inst.root = dir.clone();
        std::fs::create_dir_all(inst.mods_dir()).unwrap();
        std::fs::write(inst.mods_dir().join("m1-10.jar"), b"x").unwrap();
        inst.only_here.insert("p:1".into(), Kept::default());
        let (_j, job) = job();
        crate::install::set_enabled(&mut inst, 0, false).unwrap();
        sync_again(&mut inst, &["p:1".into()], &job).unwrap();
        assert!(inst.only_here.is_empty());
        assert!(inst.addons[0].enabled);
        assert!(inst.mods_dir().join("m1-10.jar").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_follow_leaves_kept_mods_alone() {
        let dir = std::env::temp_dir().join(format!("hopper-onlyhere-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = |f: &str| Addon { file_name: f.into(), name: f.into(), enabled: true, from_pack: true, ..Default::default() };
        let src = crate::sources::ModSource { url: "owner/d".into(), pattern: "d-#.jar".into(), ..Default::default() };
        let d = Addon { file_name: "d-1.jar".into(), name: "D".into(), enabled: true, source: Some(src.clone()), ..Default::default() };
        // a, c and d are kept here; b isn't.
        let mut inst = inst_with(vec![pack("a.jar"), pack("b.jar"), pack("c.jar"), d]);
        inst.root = dir.clone();
        std::fs::create_dir_all(inst.mods_dir()).unwrap();
        for a in &inst.addons {
            std::fs::write(inst.mods_dir().join(&a.file_name), b"x").unwrap();
        }
        for k in ["n:a.jar", "n:c.jar", "s:owner/d#d-#.jar"] {
            inst.only_here.insert(k.into(), Kept::default());
        }
        // The owner had d last time and turned a and b off and took c out.
        let prev = plain(vec![Entry::Source {
            pin: crate::sources::carry::Pin { file: "d-1.jar".into(), source: src },
            enabled: true,
        }]);
        let now = plain(vec![
            Entry::Off(Target::Named("a.jar".into())),
            Entry::Off(Target::Named("b.jar".into())),
            Entry::Remove(Target::Named("c.jar".into())),
        ]);
        let (_j, job) = job();
        crate::sharecode::apply_existing(&mut inst, &now, Some(&prev), &job).unwrap();
        let on = |f: &str| inst.addons.iter().find(|a| a.file_name == f).map(|a| a.enabled);
        assert_eq!(on("a.jar"), Some(true));
        assert_eq!(on("b.jar"), Some(false));
        assert_eq!(on("c.jar"), Some(true));
        assert_eq!(on("d-1.jar"), Some(true));
        // What the owner has now is remembered for the next publish.
        assert_eq!(inst.only_here["n:a.jar"].theirs, Some(Entry::Off(Target::Named("a.jar".into()))));
        assert_eq!(inst.only_here["n:c.jar"].theirs, Some(Entry::Remove(Target::Named("c.jar".into()))));
        assert_eq!(inst.only_here["s:owner/d#d-#.jar"].theirs, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_for_me_only_marks_new_and_present_mods_and_share_takes_it_off() {
        let mut inst = inst_with(vec![addon(1, 10, true, false)]);
        // Mod 2 is new with its dependency 3; mod 1 is here and gets updated.
        mark_projects(&mut inst, &[(2, "Two".into()), (3, "Three".into()), (1, "M1".into()), (0, "nothing".into())]);
        assert_eq!(inst.only_here["p:2"], Kept { theirs: None, name: "Two".into() });
        assert_eq!(inst.only_here["p:3"].theirs, None);
        // The one here is kept the way friends have it now.
        assert_eq!(inst.only_here["p:1"].theirs, Some(Entry::CurseFile { file: 10, enabled: true }));
        assert_eq!(inst.only_here.len(), 3);
        // Once installed, it is a kept mod like any other.
        inst.addons.push(addon(2, 20, true, false));
        assert!(is_kept(&inst, &inst.addons[1]));
        // The mark survives a restart (hopper.json).
        let back: Instance = serde_json::from_str(&serde_json::to_string(&inst).unwrap()).unwrap();
        assert_eq!(back.only_here, inst.only_here);
        // "Share with friends" takes the mark off and keeps the mod.
        assert_eq!(share(&mut inst, &["p:2".into(), "p:9".into()]), vec!["p:2".to_string()]);
        assert!(!is_kept(&inst, &inst.addons[1]));
        assert_eq!(inst.addons.len(), 2);
    }

    #[test]
    fn a_failed_install_for_me_only_takes_its_marks_back_but_keeps_a_landed_mod() {
        let mut inst = inst_with(vec![addon(1, 10, true, false)]);
        inst.only_here.insert("p:9".into(), Kept { theirs: None, name: "Old".into() });
        let before = inst.only_here.clone();
        let files_before: Vec<String> = inst.addons.iter().map(|a| a.file_name.clone()).collect();
        // Mods 2 (asked for), 3 (its dependency) and 1 (here) were marked.
        mark_projects(&mut inst, &[(2, "Two".into()), (3, "Three".into()), (1, "M1".into())]);
        // The dependency landed, then the download of mod 2 failed.
        inst.addons.push(addon(3, 30, true, false));
        rollback_marks(&mut inst, &before, &files_before);
        assert!(!inst.only_here.contains_key("p:2"), "failed mod keeps its mark");
        assert!(!inst.only_here.contains_key("p:1"), "mod here keeps a mark it didn't have");
        assert!(inst.only_here.contains_key("p:3"), "a dependency that landed must stay kept");
        assert_eq!(inst.only_here["p:9"].name, "Old");
    }

    #[test]
    fn update_for_me_only_keeps_friends_on_the_old_file_and_a_skipped_update_gives_the_mark_back() {
        let up = |p: u64| crate::install::Update { project_id: p, name: format!("M{p}"), from: format!("m{p}-{}0.jar", p), file: Default::default() };
        let mut inst = inst_with(vec![addon(1, 10, true, false), addon(2, 20, true, false), addon(3, 30, true, true)]);
        // Mod 3 is kept already, with its own note.
        inst.only_here.insert("p:3".into(), Kept { theirs: None, name: "Old".into() });
        let marks = inst.only_here.clone();
        let files: Vec<String> = inst.addons.iter().map(|a| a.file_name.clone()).collect();
        // Updates for 1, 2, 3 and a mod that isn't here (9).
        mark_updates(&mut inst, [&up(1), &up(2), &up(3), &up(9)]);
        // Friends keep the file they have; a mod not here gets no mark.
        assert_eq!(inst.only_here["p:1"].theirs, Some(Entry::CurseFile { file: 10, enabled: true }));
        assert_eq!(inst.only_here["p:2"].theirs, Some(Entry::CurseFile { file: 20, enabled: true }));
        assert_eq!(inst.only_here["p:3"].name, "Old", "a kept mod stays as it was");
        assert_eq!(inst.only_here.len(), 3);
        // Update 1 landed (a new file), update 2 was skipped.
        inst.addons[0].file_name = "m1-11.jar".into();
        inst.addons[0].file_id = 11;
        rollback_marks(&mut inst, &marks, &files);
        assert_eq!(inst.only_here["p:1"].theirs, Some(Entry::CurseFile { file: 10, enabled: true }), "the landed update stays kept, as friends have it");
        assert!(!inst.only_here.contains_key("p:2"), "a skipped update gives its mark back");
        assert!(inst.only_here.contains_key("p:3"));
        // Nothing for me only: no marks at all.
        let mut plain = inst_with(vec![addon(1, 10, true, false)]);
        mark_updates(&mut plain, std::iter::empty());
        assert!(plain.only_here.is_empty());
    }

    #[test]
    fn an_update_that_changes_a_mods_key_moves_its_mark() {
        let mut inst = inst_with(vec![]);
        inst.only_here.insert("s:u#p-#.jar".into(), Kept { theirs: None, name: "A".into() });
        rekey(&mut inst, "s:u#p-#.jar", "p:5");
        assert!(inst.only_here.contains_key("p:5") && inst.only_here.len() == 1);
        rekey(&mut inst, "p:5", "p:5");
        assert_eq!(inst.only_here.len(), 1);
    }

    #[test]
    fn marking_here_keeps_what_was_published() {
        // A pack mod (on), a pack mod (off) and one added by hand.
        let mut inst = inst_with(vec![addon(1, 10, true, true), addon(2, 20, false, true), addon(3, 30, true, false)]);
        inst.pack = Some(crate::instances::PackRef { project_id: 99, file_id: 990, ..Default::default() });
        let keys: Vec<String> = ["p:1", "p:2", "p:3"].iter().map(|s| s.to_string()).collect();
        mark_here(&mut inst, &keys);
        // As a code lists them: the pack's file needs no entry.
        assert_eq!(inst.only_here["p:1"].theirs, None);
        assert_eq!(inst.only_here["p:2"].theirs, Some(Entry::Off(Target::Curse(2))));
        assert_eq!(inst.only_here["p:3"].theirs, Some(Entry::CurseFile { file: 30, enabled: true }));
        // A plain instance's mods are all its own.
        let mut plain = inst_with(vec![addon(4, 40, false, false)]);
        mark_here(&mut plain, &["p:4".to_string()]);
        assert_eq!(plain.only_here["p:4"].theirs, Some(Entry::CurseFile { file: 40, enabled: false }));
    }
}
