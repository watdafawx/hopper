//! Undo: one History row, or one friend's changes at once (design §9).

use super::*;
use hopper_core::synccore::{Key, Status, Value, Why, cards};

/// Covers W15. A removes mod 2; B undoes it from History. Mod 2 is back on
/// every PC, named B, and a later change by C still reaches A.
#[test]
fn w15_undo_a_friends_change_reaches_everyone() {
    let mut g = three();
    g.edit("A", m(2), Value::Gone);
    g.settle();
    g.undo_last("B", &m(2));
    g.settle();
    assert_eq!(g.value("A", &m(2)), f(21));
    assert_eq!(g.last_by("C", &m(2)).as_deref(), Some("B"));
    g.edit("C", m(3), f(32));
    g.settle();
    assert_eq!(g.value("A", &m(3)), f(32));
}

/// Covers R5. C makes 3 changes today. A presses "Put back C's changes":
/// all three go back everywhere as one batch named A.
#[test]
fn r5_put_back_one_friends_changes_in_one_click() {
    let mut g = three();
    g.advance(DAY);
    let since = g.now();
    g.edits("C", &[(m(1), f(12)), (m(2), off(21)), (m(3), Value::Gone)]);
    g.settle();
    g.undo_member("A", "C", since);
    g.settle();
    for p in ["A", "B", "C"] {
        assert_eq!(g.value(p, &m(1)), f(11));
        assert_eq!(g.value(p, &m(2)), f(21));
        assert_eq!(g.value(p, &m(3)), f(31));
    }
}

/// Covers R5. Putting back C's changes leaves alone a key B changed after
/// C, and says so.
#[test]
fn r5_put_back_skips_what_someone_changed_since() {
    let mut g = three();
    let since = g.now();
    g.edits("C", &[(m(1), f(12)), (m(2), f(22))]);
    g.settle();
    g.edit("B", m(2), f(23));
    g.settle();
    g.undo_member("A", "C", since);
    g.settle();
    assert_eq!(g.value("A", &m(1)), f(11));
    assert_eq!(g.value("A", &m(2)), f(23));
    assert!(g.notes("A").iter().any(|n| n.contains("changed since")));
}

/// Covers C3. While B is offline, A turns mod 1 off and back on before B
/// returns (the relay only holds A's newest event). B ends on mod 1 on,
/// and its History shows both changes.
#[test]
fn c3_made_and_undone_while_away_both_arrive() {
    let mut g = three();
    g.offline("B");
    g.edit("A", m(1), off(11));
    g.settle();
    g.edit("A", m(1), f(11));
    g.settle();
    g.online("B");
    g.settle();
    assert_eq!(g.value("B", &m(1)), f(11));
    assert_eq!(g.history("B").iter().filter(|h| h.key == m(1)).count(), 2);
}

/// Covers C1, C3 (audit's `gap_a_members_undo_then_another_change...`). B
/// undoes A's update of mod 1 and then A changes mod 2: the undo still
/// reaches A (an undo used to match the last code, so nobody saw it).
#[test]
fn c3_an_undo_followed_by_another_change_still_arrives() {
    let mut g = three();
    g.edit("A", m(1), f(12));
    g.settle();
    g.undo_last("B", &m(1));
    g.edit("A", m(2), f(22));
    g.settle();
    assert_eq!(g.value("A", &m(1)), f(11));
    assert_eq!(g.value("B", &m(2)), f(22));
}

/// Two friends. A updates mod 1; B undoes that update from History (the
/// app's save only knows "undo"). It travels like any change: A goes back
/// to B's file with no card, and A's History says B put it back, as an
/// undo of A's own update. B's PC never reads as differing.
#[test]
fn a_history_undo_of_an_update_reaches_the_friend() {
    let mut g = Group::with(&["A", "B"], &base());
    g.edit("A", m(1), f(12));
    g.settle();
    assert_eq!(g.value("B", &m(1)), f(12));
    g.history_undo("B", &m(1), f(11));
    g.settle();
    assert_eq!(g.value("A", &m(1)), f(11));
    assert!(g.reviews("A").is_empty());
    assert_eq!(g.status("B"), Status::InSync);
    assert_eq!(g.status("A"), Status::InSync);
    let last = g.engine("A").last_change(&m(1)).cloned().unwrap();
    assert_eq!(last.name, "B");
    assert!(matches!(&last.why, Why::Undo { of } if of.author == "A"));
    assert_eq!(cards::why_line(g.engine("A"), &last).as_deref(), Some("B went back to the earlier version."));
    assert_eq!(g.history("A").last().map(|h| h.says.clone()).as_deref(), Some("Put back by B"));
}

/// The same for a mod from a GitHub link ("src:" key): A already has the
/// link's mod, so B going back to its older file is not a new source to
/// allow; it lands on A.
#[test]
fn a_history_undo_of_a_link_mod_lands_without_asking() {
    let key = Key::Mod("src:github:fox/tweaks".into());
    let file = |n: u64| Value::File { file: format!("link:{n}"), on: true };
    let mut mods = base();
    mods.push((key.clone(), file(142)));
    let mut g = Group::with(&["A", "B"], &mods);
    g.edit("A", key.clone(), file(143));
    g.settle();
    assert_eq!(g.value("B", &key), file(143));
    g.history_undo("B", &key, file(142));
    g.settle();
    assert!(g.reviews("A").is_empty(), "{:?}", g.reviews("A"));
    assert_eq!(g.value("A", &key), file(142));
}

/// B swapped mod 2 for an older file outside the sync (it reads "This PC
/// differs"). "Use mine for everyone" makes B's file the group's: A gets it,
/// B is in step, and A's History says why.
#[test]
fn use_mine_for_everyone_turns_another_file_into_the_groups() {
    let mut g = Group::with(&["A", "B"], &base());
    g.outside("B", m(2), f(20));
    g.settle();
    assert_eq!(g.status("B"), Status::Differs(1));
    assert_eq!(g.value("A", &m(2)), f(21));
    g.use_mine("B");
    g.settle();
    assert_eq!(g.value("A", &m(2)), f(20));
    assert_eq!(g.status("B"), Status::InSync);
    assert_eq!(g.status("A"), Status::InSync);
    let last = g.engine("A").last_change(&m(2)).cloned().unwrap();
    assert_eq!(cards::why_line(g.engine("A"), &last).as_deref(), Some("B had another version of it and chose Use mine for everyone."));
}

// ---- "Update for me only" and its Undo, on a real folder ----------------------------

use hopper_core::instances::{Addon, Instance};
use hopper_core::onlyhere::{self, Kept};
use hopper_core::synccore::local;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// A's folder: mods 1 to 3 as the group has them (`m(n)` at `f(n * 10 + 1)`).
fn folder(tag: &str) -> Instance {
    let root = std::env::temp_dir().join(format!("hopper-scen-undo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("mods")).unwrap();
    let mut inst = Instance { name: "A".into(), root, game_version: "1.21.1".into(), loader: "neoforge-21.1.1".into(), ..Default::default() };
    for n in 1..=3 {
        put(&mut inst, n, n * 10 + 1);
    }
    inst.save().unwrap();
    local::watch(&inst.root);
    let _ = local::take(&inst.root);
    inst
}

fn put(inst: &mut Instance, n: u64, file: u64) {
    let a = Addon { project_id: n, file_id: file, file_name: format!("m{n}-{file}.jar"), name: format!("M{n}"), enabled: true, class_id: hopper_core::cf::CLASS_MODS, ..Default::default() };
    std::fs::write(inst.addon_path(&a), format!("{n}/{file}")).unwrap();
    inst.addons.retain(|x| x.project_id != n);
    inst.addons.push(a);
}

/// "Update for me only" of mod 1, which brings mods 7 and 8 along: the marks
/// are saved before the files land, as the update job does.
fn update_for_me(inst: &mut Instance) {
    let _row = hopper_core::actor::batch(&inst.root, hopper_core::actor::Who::you());
    onlyhere::mark_here(inst, &["p:1".to_string()]);
    inst.save().unwrap();
    onlyhere::mark_projects(inst, &[(7, "M7".into()), (8, "M8".into())]);
    inst.save().unwrap();
    let old = inst.addon_path(inst.addons.iter().find(|a| a.project_id == 1).unwrap());
    hopper_core::sync::backup_into(&inst.root, &old).unwrap();
    for (n, file) in [(1, 12), (7, 71), (8, 81)] {
        put(inst, n, file);
    }
    inst.save().unwrap();
}

/// History's Undo all of the newest row.
fn undo_all(inst: &mut Instance) {
    let set = hopper_core::backups::history(&inst.root).into_iter().next().expect("a row in History");
    for f in set.files.iter().filter(|f| f.change.undoable()) {
        hopper_core::undo::undo(inst, f).unwrap();
    }
}

fn files(inst: &Instance) -> Vec<(u64, u64)> {
    let mut v: Vec<(u64, u64)> = hopper_core::instances::load(&inst.root).unwrap().addons.iter().map(|a| (a.project_id, a.file_id)).collect();
    v.sort();
    v
}

fn marks(inst: &Instance) -> Vec<String> {
    hopper_core::instances::load(&inst.root).unwrap().only_here.into_keys().collect()
}

/// What the app tells the sync is kept here.
fn kept(inst: &Instance) -> BTreeSet<Key> {
    let inst = hopper_core::instances::load(&inst.root).unwrap();
    inst.addons.iter().filter(|a| onlyhere::is_kept(&inst, a)).map(local::key_of).collect()
}

fn done(inst: Instance) {
    local::unwatch(&inst.root);
    let _ = std::fs::remove_dir_all(&inst.root);
}

/// A updates mod 1 "for me only" (it brings two libraries), then Undo all.
/// The marks are gone with the files, nothing was sent, and when B makes the
/// same update A gets all of it as an ordinary group change.
#[test]
fn undoing_an_update_for_me_only_takes_its_marks_off() {
    let mut a = folder("all");
    let mut g = Group::with(&["A", "B"], &base());
    update_for_me(&mut a);
    assert_eq!(marks(&a), ["p:1", "p:7", "p:8"]);
    g.only_here_are("A", kept(&a));
    g.settle();
    undo_all(&mut a);
    assert_eq!(files(&a), [(1, 11), (2, 21), (3, 31)]);
    assert!(marks(&a).is_empty(), "{:?}", marks(&a));
    assert!(local::take(&a.root).is_empty(), "neither the update nor its undo is a change for friends");
    g.only_here_are("A", kept(&a));
    g.edits("B", &[(m(1), f(12)), (m(7), f(71)), (m(8), f(81))]);
    g.settle();
    assert_eq!((g.value("A", &m(1)), g.value("A", &m(7)), g.value("A", &m(8))), (f(12), f(71), f(81)));
    assert_eq!((g.status("A"), g.status("B")), (Status::InSync, Status::InSync));
    done(a);
}

/// Mod 1 was "Only on this PC" before the update: Undo leaves it so, and
/// takes off only the marks the update made.
#[test]
fn undoing_an_update_for_me_only_keeps_an_earlier_mark() {
    let mut a = folder("earlier");
    let mine = Kept { theirs: None, name: "Mine".into() };
    a.only_here.insert("p:1".into(), mine.clone());
    a.save().unwrap();
    update_for_me(&mut a);
    undo_all(&mut a);
    assert_eq!(files(&a), [(1, 11), (2, 21), (3, 31)]);
    assert_eq!(marks(&a), ["p:1"]);
    assert_eq!(hopper_core::instances::load(&a.root).unwrap().only_here["p:1"], mine);
    assert!(local::take(&a.root).is_empty());
    done(a);
}

/// The Undo itself undone: the update is back "for me only", so it still
/// doesn't reach friends.
#[test]
fn undoing_the_undo_brings_the_marks_back() {
    let mut a = folder("redo");
    update_for_me(&mut a);
    {
        let _row = hopper_core::actor::batch(&a.root, hopper_core::actor::Who::you());
        undo_all(&mut a);
    }
    undo_all(&mut a);
    assert_eq!(files(&a), [(1, 12), (2, 21), (3, 31), (7, 71), (8, 81)]);
    assert_eq!(marks(&a), ["p:1", "p:7", "p:8"]);
    assert!(local::take(&a.root).is_empty());
    done(a);
}

/// The toast's Undo is the same Undo: the updated mod's mark goes too, not
/// only the libraries'. A mod another update still needs stays, kept.
#[test]
fn the_toasts_undo_takes_the_marks_off_too() {
    let mut a = folder("toast");
    update_for_me(&mut a);
    let copy: PathBuf = hopper_core::backups::find(&a.root, &a.root.join("mods/m1-11.jar"), 0).unwrap();
    let lib = |n: u64, needed_by: Vec<u64>| hopper_core::install::Added { project_id: n, name: format!("M{n}"), file_name: String::new(), needed_by };
    let (back, notes) = hopper_core::undo::undo_update(&mut a, &[(1, copy)], &[lib(7, vec![1]), lib(8, vec![1, 2])]);
    assert_eq!((back, notes), (1, Vec::new()));
    assert_eq!(files(&a), [(1, 11), (2, 21), (3, 31), (8, 81)]);
    assert_eq!(marks(&a), ["p:8"]);
    assert!(local::take(&a.root).is_empty());
    done(a);
}

/// "Just for me" on the toast after turning a mod off: the mark is part of
/// that change, so its Undo in History takes both back.
#[test]
fn undoing_a_change_kept_just_for_me_takes_its_mark_off() {
    let mut a = folder("just-me");
    let at = a.addons.iter().position(|x| x.project_id == 2).unwrap();
    hopper_core::install::set_enabled(&mut a, at, false).unwrap();
    a.only_here.insert("p:2".into(), Kept::default());
    a.save().unwrap();
    hopper_core::actor::marks_join_last(&a.root, &["p:2".to_string()]);
    let _ = local::take(&a.root);
    undo_all(&mut a);
    assert!(hopper_core::instances::load(&a.root).unwrap().addons.iter().all(|x| x.enabled));
    assert!(marks(&a).is_empty());
    done(a);
}

/// "Sync with friends again" took the mark off and put their file back. Its
/// Undo brings this PC's file back with the mark, so friends don't get it.
#[test]
fn undoing_sync_again_marks_the_mod_again() {
    let mut a = folder("again");
    // Kept here at file 12; friends have no such mod.
    a.only_here.insert("p:1".into(), Kept { theirs: None, name: "M1".into() });
    a.save().unwrap();
    let jobs = hopper_core::jobs::Jobs::default();
    onlyhere::sync_again(&mut a, &["p:1".to_string()], &jobs.start("t")).unwrap();
    assert!(marks(&a).is_empty());
    assert_eq!(files(&a), [(2, 21), (3, 31)]);
    let _ = local::take(&a.root);
    undo_all(&mut a);
    assert_eq!(files(&a), [(1, 11), (2, 21), (3, 31)]);
    assert_eq!(marks(&a), ["p:1"]);
    assert!(local::take(&a.root).is_empty(), "the kept mod isn't sent");
    done(a);
}
