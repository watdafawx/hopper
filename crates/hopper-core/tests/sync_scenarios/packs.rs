//! Group modpack updates: one stated plan, shown before Update (design §6).

use super::*;
use hopper_core::synccore::{ConfigMode, Key, PackMode, Risk, Value};

fn packed() -> Group {
    let mut mods = base();
    mods.push((Key::Pack, Value::Text("cf:100/8600".into())));
    mods.push((m(4), Value::PackDefault));
    Group::with(&["A", "B", "C"], &mods)
}

const KEEP: PackMode = PackMode { here: ConfigMode::Keep, friends: ConfigMode::Keep, keep_off: true };
const CLEAN_HERE: PackMode = PackMode { here: ConfigMode::Clean, friends: ConfigMode::Keep, keep_off: true };

/// Covers W6, R4. B changed 3 config files. Before A presses Update, A's
/// plan says B keeps those 3 files; after it, B is on the new version with
/// the 3 files still B's, and never stuck at "Behind: needs you".
#[test]
fn w06_keep_my_changes_is_stated_and_done_per_friend() {
    let mut g = packed();
    for f in ["config/a.toml", "config/b.toml", "config/c.toml"] {
        g.edit_config("B", f);
    }
    g.settle();
    let plan = g.pack_plan("A", "cf:100/8700", KEEP);
    let b = plan.friends.iter().find(|p| p.member == "B").unwrap();
    assert_eq!(b.kept_files, 3);
    assert_eq!(b.configs, ConfigMode::Keep);
    g.update_pack("A", "cf:100/8700", KEEP);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text("cf:100/8700".into()));
    assert!(g.edited_config("B", "config/a.toml"));
    assert!(g.reviews("B").is_empty());
}

/// Covers W7, R4, D3. B turned pack mod 4 off. A runs a clean update: A's
/// configs are cleaned, B's are not, and mod 4 stays off for B. The plan
/// said both before Update.
#[test]
fn w07_clean_update_cleans_only_this_pc_and_keeps_friends_off_mods() {
    let mut g = packed();
    g.edit("B", m(4), Value::PackOff);
    g.edit_config("B", "config/b.toml");
    g.settle();
    let plan = g.pack_plan("A", "cf:100/8700", CLEAN_HERE);
    let b = plan.friends.iter().find(|p| p.member == "B").unwrap();
    assert_eq!(b.stays_off, vec![m(4)]);
    g.update_pack("A", "cf:100/8700", CLEAN_HERE);
    g.settle();
    assert_eq!(g.value("B", &m(4)), Value::PackOff);
    assert!(g.edited_config("B", "config/b.toml"));
}

/// Covers W8. A moves the pack back to an older version. B and C get a
/// "Move back too / Stay" card (a big move asks), and stay until they answer.
#[test]
fn w08_moving_the_pack_back_asks() {
    let mut g = packed();
    g.update_pack("A", "cf:100/8400", KEEP);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text("cf:100/8600".into()));
    assert_eq!(g.reviews("B")[0].risk, Risk::PackBack);
}

/// Covers W19. A switches the instance to another modpack. B is offered
/// "Get it as a new instance" and B's copy is left as it is.
#[test]
fn w19_switching_to_another_pack_offers_a_new_instance() {
    let mut g = packed();
    g.update_pack("A", "cf:200/100", KEEP);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text("cf:100/8600".into()));
    assert_eq!(g.reviews("B")[0].risk, Risk::OtherPack);
}

/// Covers R4. C's game is running: A's plan says "C: waits until the game
/// closes" before A presses Update.
#[test]
fn r4_the_plan_says_who_waits_for_their_game() {
    let mut g = packed();
    g.game("C", true);
    g.settle();
    let plan = g.pack_plan("A", "cf:100/8700", KEEP);
    assert!(plan.friends.iter().find(|p| p.member == "C").unwrap().waits_for_game);
}

/// Covers C1 (CC: Tweaked was deleted on followers). The new pack version
/// ships mod 4 as a pack jar that A had added by hand. Moving to it is no
/// removal of mod 4 anywhere.
#[test]
fn c1_a_jar_the_pack_now_ships_is_not_removed() {
    let mut g = packed();
    g.edit("A", m(9), f(91));
    g.settle();
    g.pack_ships("cf:100/8700", &[m(9)]);
    g.update_pack("A", "cf:100/8700", KEEP);
    g.settle();
    for p in ["A", "B", "C"] {
        assert_ne!(g.value(p, &m(9)), Value::Gone, "{p} still has mod 9");
    }
}

/// A member's hand-added jar (put in the mods folder in Explorer) stays on
/// that member's copy through the group's pack update, is shown to them as
/// "This PC differs", and reaches nobody.
#[test]
fn a_members_hand_added_jar_survives_a_pack_update_and_stays_theirs() {
    let mut g = packed();
    g.outside("B", m(9), f(91));
    g.settle();
    assert_eq!(g.drift("B").len(), 1, "B sees the jar as a difference");
    g.update_pack("A", "cf:100/8700", KEEP);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text("cf:100/8700".into()));
    assert_eq!(g.value("B", &m(9)), f(91), "B's own jar is still on B's disk");
    for p in ["A", "C"] {
        assert_eq!(g.value(p, &m(9)), Value::Gone, "{p} never got it");
        assert_eq!(g.group_value(p, &m(9)), Value::Gone);
    }
    assert_eq!(g.drift("B").len(), 1, "it is still B's to put back or share");
}

// ── a mod the pack ships twice (ATM10's CC: Tweaked) ─────────────────────
//
// ATM10 lists CC: Tweaked 1.113.1 (mod 4 here) and ships 1.120.2 in its
// overrides (a jar of the pack's own, `src:` key). NeoForge loads the newer
// one. A friend's removal of the listed copy deleted it on every PC.

fn twins() -> Vec<Key> {
    vec![m(4), Key::Mod("src:cc-tweaked-1.120.2.jar".into())]
}

fn atm10() -> Group {
    let mut mods = base();
    mods.push((Key::Pack, Value::Text("cf:925200/6000085".into())));
    mods.push((m(4), Value::PackDefault));
    mods.push((twins()[1].clone(), Value::PackDefault));
    Group::with(&["A", "B"], &mods)
}

/// The follower: a removal of the pack's listed copy (or a plain file in
/// its place) from a friend whose PC doesn't know the pair is ignored. The
/// copy stays, and three more sync passes change nothing.
#[test]
fn a_friends_removal_of_a_copy_the_pack_ships_twice_is_ignored() {
    let mut g = atm10();
    g.pack_twins("B", &twins());
    let files = (g.files_of("B", &m(4)), g.files_of("B", &twins()[1]));
    g.edit("A", m(4), Value::PackRemoved);
    g.settle();
    assert_eq!(g.value("A", &m(4)), Value::PackRemoved, "A's own PC did what A did");
    assert_eq!(g.value("B", &m(4)), Value::PackDefault, "B keeps the pack's copy");
    assert_eq!(g.value("B", &twins()[1]), Value::PackDefault);
    assert!(g.drift("B").is_empty(), "no \"This PC differs\" on B");
    // A friend's broken state: the copy as a plain file of its own.
    g.edit("A", m(4), f(41));
    g.settle();
    assert_eq!(g.value("B", &m(4)), Value::PackDefault, "no plain file in its place");
    let hash = g.group_hash("B");
    let records = g.records_by("B", "B");
    for _ in 0..3 {
        g.advance(60);
        g.settle();
        assert_eq!(g.value("B", &m(4)), Value::PackDefault);
        assert_eq!(g.group_hash("B"), hash, "nothing moves on later passes");
        assert_eq!(g.records_by("B", "B"), records, "B sends nothing back");
    }
    assert_eq!((g.files_of("B", &m(4)), g.files_of("B", &twins()[1])), files, "no file was touched");
}

/// The leader: removing the pack's listed copy here (by hand or with the
/// old "Remove other copy") is no change for the group. Turning it off still is.
#[test]
fn removing_a_copy_the_pack_ships_twice_is_never_shared() {
    let mut g = atm10();
    g.pack_twins("A", &twins());
    g.edit("A", m(4), Value::PackRemoved);
    g.edit("A", twins()[1].clone(), Value::Gone);
    g.settle();
    assert_eq!(g.records_by("B", "A"), 0, "nothing of A's reached B");
    assert_eq!(g.value("B", &m(4)), Value::PackDefault);
    assert_eq!(g.value("B", &twins()[1]), Value::PackDefault);
    assert!(g.drift("A").is_empty(), "no button on A offers to share it either");
    // On or off is still the group's.
    g.edit("A", m(4), Value::PackOff);
    g.settle();
    assert_eq!(g.value("B", &m(4)), Value::PackOff);
}

/// A pack update with both copies in it keeps both.
#[test]
fn a_pack_update_keeps_both_copies_of_a_mod_the_pack_ships_twice() {
    let mut g = atm10();
    g.pack_twins("A", &twins());
    g.pack_twins("B", &twins());
    g.pack_ships("cf:925200/6100000", &[m(4), twins()[1].clone()]);
    g.update_pack("A", "cf:925200/6100000", KEEP);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text("cf:925200/6100000".into()));
    for who in ["A", "B"] {
        assert_eq!(g.value(who, &m(4)), Value::PackDefault, "{who}");
        assert_eq!(g.value(who, &twins()[1]), Value::PackDefault, "{who}");
    }
}
