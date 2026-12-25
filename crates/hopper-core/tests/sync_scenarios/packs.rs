//! Group modpack updates: one stated plan, shown before Update (design §6).

use super::*;
use hopper_core::synccore::{Answer, ConfigMode, Key, PackMode, Risk, Status, Value};

fn packed() -> Group {
    let mut mods = base();
    mods.push((Key::Pack, Value::Text("cf:100/8600".into())));
    mods.push((m(4), Value::PackDefault));
    Group::with(&["A", "B", "C"], &mods)
}

const KEEP: PackMode = PackMode { here: ConfigMode::Keep, friends: ConfigMode::Keep, keep_off: true };
const CLEAN_HERE: PackMode = PackMode { here: ConfigMode::Clean, friends: ConfigMode::Keep, keep_off: true };

/// Covers W6, R4. B changed 3 config files, and A's update carries no picks
/// (an older Hopper, or A wiped their own changes): B ends on the new version
/// with the 3 files still B's, and never stuck at "Behind: needs you".
#[test]
fn w06_an_update_without_picks_leaves_friends_files() {
    let mut g = packed();
    for f in ["config/a.toml", "config/b.toml", "config/c.toml"] {
        g.edit_config("B", f);
    }
    g.settle();
    let plan = g.pack_plan("A", "cf:100/8700", KEEP);
    let b = plan.friends.iter().find(|p| p.member == "B").unwrap();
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

/// Audit F1. A moves the pack back in the app: the mods the older version
/// lacks and the ones only it has are A's records too. Nothing of them lands
/// on B before B answers, and what A changes later still does.
#[test]
fn nothing_of_a_pack_moved_back_lands_before_the_answer() {
    let start = || {
        let mut g = Group::with(&["A", "B"], &base());
        g.pack_version(V87, &[m(7), m(9)], &[]);
        g.pack_version(V85, &[m(7), m(8)], &[]);
        g.update_pack_picking("A", V85, KEEP, &[]);
        g.settle();
        g
    };
    let mut g = start();
    assert_eq!(g.value("B", &Key::Pack), Value::Text(V87.into()));
    assert_eq!((g.value("B", &m(9)), g.value("B", &m(8))), (Value::PackDefault, Value::Gone));
    assert!(g.drift("B").is_empty() && g.engine("B").retry.is_empty());
    assert_eq!(g.reviews("B").len(), 1);
    // B stays (no answer): A's later change of a mod goes in as ever.
    g.edit("A", m(1), f(19));
    g.settle();
    assert_eq!(g.value("B", &m(1)), f(19));
    assert_eq!((g.value("B", &m(9)), g.value("B", &m(8))), (Value::PackDefault, Value::Gone));
    // A goes forward again: B is level, with nothing left to ask.
    g.update_pack_picking("A", V87, KEEP, &[]);
    g.settle();
    assert_eq!(g.status("B"), Status::InSync);
    assert!(g.reviews("B").is_empty());
    assert_eq!((g.value("B", &m(9)), g.value("B", &m(8)).is_away()), (Value::PackDefault, true));

    // "Move back too" brings the whole version.
    let mut g = start();
    let id = g.reviews("B")[0].id;
    g.answer("B", id, Answer::Take, false);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text(V85.into()));
    assert_eq!((g.value("B", &m(9)).is_away(), g.value("B", &m(8))), (true, Value::PackDefault));
    assert_eq!(g.status("B"), Status::InSync);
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

// ── A friend's pack update lands the same on every PC (2026-12-18) ─────

const V85: &str = "cf:925200/8500";
const V87: &str = "cf:925200/8700";
const TAGS: &str = "kubejs/server_scripts/mods/Oritech/tags.js";
const RELIQ: &str = "config/reliquary-common.toml";
const OTHER: &str = "config/other-common.toml";
const JEI: &str = "config/jei/jei-client.ini";
const PLAIN: &str = "config/plain-common.toml";

/// A, B and C on ATM10 8.5 (pack mods 7 and 8), with 8.7 known: it drops
/// mod 8, adds mod 9 and changes every file.
fn atm(names: &[&str]) -> Group {
    let mut g = Group::with(names, &base());
    g.pack_version(
        V85,
        &[m(7), m(8)],
        &[(TAGS, "// 8.5 tags\n"), (RELIQ, "entityBlockList = [\"a\"]\n"), (OTHER, "x = 1\n"), (JEI, "[layout]\ncols = 9\n"), (PLAIN, "y = 1\n")],
    );
    g.pack_version(
        V87,
        &[m(7), m(9)],
        &[(TAGS, "// 8.7 tags\n"), (RELIQ, "entityBlockList = [\"a\", \"b\", \"c\"]\n"), (OTHER, "x = 2\n"), (JEI, "[layout]\ncols = 12\n"), (PLAIN, "y = 2\n")],
    );
    g
}

/// The files that decide whether friends can join one server.
const SERVER_FILES: [&str; 4] = [TAGS, RELIQ, OTHER, PLAIN];

/// User report 2026-12-18: A updated 8.5 -> 8.7 with Mine on a kubejs
/// script and a common config; B followed with its own defaults, so their
/// files differed and B couldn't join. Now the picks travel: every PC ends
/// with A's files, and only each player's JEI layout stays their own.
#[test]
fn picks_travel_and_every_pc_ends_with_the_same_files() {
    let mut g = atm(&["A", "B", "C"]);
    g.write_file("A", TAGS, "// A's tags\n");
    g.write_file("B", TAGS, "// B's tags\n");
    g.write_file("A", RELIQ, "entityBlockList = []\n");
    g.write_file("A", OTHER, "x = 5\n");
    g.write_file("B", OTHER, "x = 6\n");
    g.write_file("A", JEI, "[layout]\ncols = 3\n");
    g.write_file("B", JEI, "[layout]\ncols = 4\n");
    g.settle();
    g.update_pack_picking("A", V87, KEEP, &[TAGS, RELIQ, JEI]);
    g.settle();
    for who in ["A", "B", "C"] {
        assert_eq!(g.value(who, &Key::Pack), Value::Text(V87.into()), "{who}");
        assert!(g.reviews(who).is_empty(), "{who} is never asked");
        assert_eq!(g.status(who), Status::InSync, "{who}");
    }
    for rel in SERVER_FILES {
        let a = g.file("A", rel);
        assert_eq!(g.file("B", rel), a, "{rel} on B");
        assert_eq!(g.file("C", rel), a, "{rel} on C");
    }
    assert_eq!(g.file("B", TAGS).as_deref(), Some("// A's tags\n"));
    assert_eq!(g.file("C", RELIQ).as_deref(), Some("entityBlockList = []\n"), "written though C never changed it");
    assert_eq!(g.file("B", OTHER).as_deref(), Some("x = 2\n"), "A took the pack's copy, so B does too");
    // Each player's own layout stays theirs.
    assert_eq!(g.file("A", JEI).as_deref(), Some("[layout]\ncols = 3\n"));
    assert_eq!(g.file("B", JEI).as_deref(), Some("[layout]\ncols = 4\n"));
    assert_eq!(g.file("C", JEI).as_deref(), Some("[layout]\ncols = 12\n"));
}

/// Live check 2026-12-18 (two ATM10 copies): mods had rewritten 180 of the
/// pack's config files on both PCs the same way, and A kept them all. Their
/// texts are far over the picks' room, so most travel as a hash: B's copies
/// read the same and stay, and A's small script edit still travels. Before,
/// B took the pack's copy of every file that didn't fit, including A's edit.
#[test]
fn kept_files_over_the_room_still_end_the_same() {
    let mut g = atm(&["A", "B"]);
    let big: Vec<String> = (0..12).map(|i| format!("config/quests/chapter{i:02}.snbt")).collect();
    let (pack85, pack87) = (format!("{}\n", "a".repeat(30 * 1024)), format!("{}\n", "b".repeat(30 * 1024)));
    let mut v85: Vec<(&str, &str)> = big.iter().map(|r| (r.as_str(), pack85.as_str())).collect();
    v85.push((TAGS, "// 8.5 tags\n"));
    let mut v87: Vec<(&str, &str)> = big.iter().map(|r| (r.as_str(), pack87.as_str())).collect();
    v87.push((TAGS, "// 8.7 tags\n"));
    g.pack_version(V85, &[m(7), m(8)], &v85);
    g.pack_version(V87, &[m(7), m(9)], &v87);
    // What the mods wrote on both PCs, the same.
    let rewritten = format!("{}\n", "c".repeat(30 * 1024));
    for who in ["A", "B"] {
        for r in &big {
            g.write_file(who, r, &rewritten);
        }
    }
    g.write_file("A", TAGS, "// A's tags\n");
    g.settle();
    let mut mine: Vec<&str> = big.iter().map(String::as_str).collect();
    mine.push(TAGS);
    g.update_pack_picking("A", V87, KEEP, &mine);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text(V87.into()));
    assert!(g.reviews("B").is_empty());
    for r in &big {
        assert_eq!(g.file("B", r), g.file("A", r), "{r}");
    }
    assert_eq!(g.file("B", TAGS).as_deref(), Some("// A's tags\n"));
}

/// B changed a setting the pack changes too: B's own update dialog would
/// ask about it, but a friend's update never stops to ask. B ends on 8.7
/// with A's file and nothing waiting.
#[test]
fn no_stall_when_the_friend_also_edited_the_file() {
    let mut g = atm(&["A", "B"]);
    let both = "config/both-common.toml";
    g.pack_version(V85, &[m(7), m(8)], &[(both, "[general]\n\tmaxColumns = 9\n\tspeed = 1\n")]);
    g.pack_version(V87, &[m(7), m(9)], &[(both, "[general]\n\tmaxColumns = 7\n\tspeed = 2\n")]);
    g.write_file("A", both, "[general]\n\tmaxColumns = 9\n\tspeed = 5\n");
    g.write_file("B", both, "[general]\n\tmaxColumns = 11\n\tspeed = 1\n");
    g.settle();
    assert!(g.update_would_ask("B", V87), "the fixture must be one B's own dialog would ask about");
    g.update_pack_picking("A", V87, KEEP, &[both]);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text(V87.into()));
    assert!(g.reviews("B").is_empty());
    assert_eq!(g.status("B"), Status::InSync);
    assert_eq!(g.file("B", both), g.file("A", both));
}

/// A setting B has only because the group shares it (configsync) is the
/// group's, not B's own change: it never makes the update ask.
#[test]
fn a_shared_setting_is_not_yours() {
    let mut g = atm(&["A", "B"]);
    let shared = "config/overlapless-common.toml";
    g.pack_version(V85, &[m(7), m(8)], &[(shared, "[general]\n\tmaxColumns = 9\n")]);
    g.pack_version(V87, &[m(7), m(9)], &[(shared, "[general]\n\tmaxColumns = 7\n")]);
    // The group's value, written on B by shared settings.
    g.write_file("B", shared, "[general]\n\tmaxColumns = 12\n");
    assert!(g.update_would_ask("B", V87), "unshared, it reads as B's own");
    g.share_settings_files(&[shared]);
    assert!(!g.update_would_ask("B", V87));
}

/// No Chat Reports and Polymorphic Energistics left the pack in 8.7: on
/// no PC are they "missing from the mods folder".
#[test]
fn mods_the_pack_dropped_are_not_drift() {
    let mut g = atm(&["A", "B"]);
    g.update_pack_picking("A", V87, KEEP, &[]);
    g.settle();
    for who in ["A", "B"] {
        assert!(g.drift(who).is_empty(), "{who}: {:?}", g.drift(who));
        assert!(g.value(who, &m(8)).is_away(), "{who}");
        assert_eq!(g.value(who, &m(9)), Value::PackDefault, "{who}");
        assert_eq!(g.status(who), Status::InSync, "{who}");
    }
}

/// The pack version goes in first, on its own; the mods that came with it
/// land on top of it. Before, B took them one by one on 8.5, and 8.7's new
/// mods failed ("isn't known here").
#[test]
fn the_pack_lands_before_its_mods() {
    let mut g = atm(&["A", "B"]);
    g.update_pack_picking("A", V87, KEEP, &[]);
    g.settle();
    let runs: Vec<Vec<Key>> = g.apply_runs("B").into_iter().filter(|r| !r.is_empty()).collect();
    let pack = runs.iter().position(|r| r.contains(&Key::Pack)).expect("the pack landed");
    assert_eq!(runs[pack], vec![Key::Pack], "the pack goes in alone: {runs:?}");
    assert!(runs[..pack].iter().all(|r| r.iter().all(|k| !matches!(k, Key::Mod(_)))), "no mod lands before it: {runs:?}");
    // Live check 2026-12-18: B downloaded the new version's mods a second
    // time after the pack had brought them, and read "This PC differs".
    assert!(runs[pack + 1..].iter().all(|r| r.is_empty()), "the pack brought its mods, nothing follows: {runs:?}");
    assert_eq!(g.value("B", &m(9)), Value::PackDefault);
    assert_eq!(g.status("B"), Status::InSync);
    assert!(g.engine("B").retry.is_empty(), "nothing failed: {:?}", g.engine("B").retry);
}

// ── two people move the pack at once ─────────────────────────────────

const V89: &str = "cf:925200/8900";

/// A and B, offline, each move 8.5 elsewhere: A to 8.7 (adds mod 9, drops
/// mod 8), B to 8.9 (keeps mod 8, adds mod 10). B's is newer and stays.
fn two_movers() -> Group {
    let mut g = Group::with(&["A", "B", "C"], &base());
    g.pack_version(V85, &[m(7), m(8)], &[]);
    g.pack_version(V87, &[m(7), m(9)], &[]);
    g.pack_version(V89, &[m(7), m(8), m(10)], &[]);
    g.offline("A");
    g.offline("B");
    g.update_pack_picking("A", V87, KEEP, &[]);
    g.update_pack_picking("B", V89, KEEP, &[]);
    g.online("A");
    g.online("B");
    g.settle();
    g
}

/// Everyone ends on `version` with exactly its mods, and nothing differs.
fn level_on(g: &Group, version: &str, has: &[u64], lacks: &[u64]) {
    for who in ["A", "B", "C"] {
        assert_eq!(g.value(who, &Key::Pack), Value::Text(version.into()), "{who}");
        for n in has {
            assert_eq!(g.value(who, &m(*n)), Value::PackDefault, "{who} mod {n}");
        }
        for n in lacks {
            assert!(g.value(who, &m(*n)).is_away(), "{who} mod {n}: {:?}", g.value(who, &m(*n)));
        }
        assert!(g.drift(who).is_empty(), "{who}: {:?}", g.drift(who));
        assert!(g.engine(who).retry.is_empty(), "{who}: {:?}", g.engine(who).retry);
    }
}

/// Before anyone answers, nothing of the move that lost lands anywhere: its
/// mods belong to a version nobody is on.
#[test]
fn two_movers_nothing_of_the_losing_move_lands_before_the_answer() {
    let g = two_movers();
    for who in ["A", "B", "C"] {
        assert_eq!(g.reviews(who)[0].risk, Risk::Clash, "{who}");
    }
    level_on(&g, V89, &[7, 8, 10], &[9]);
}

#[test]
fn two_movers_keeping_the_newer_leaves_it_that_way() {
    for who in ["A", "B", "C"] {
        let mut g = two_movers();
        let id = g.reviews(who)[0].id;
        g.answer(who, id, Answer::Keep, false);
        g.settle();
        level_on(&g, V89, &[7, 8, 10], &[9]);
        for p in ["A", "B", "C"] {
            assert!(g.reviews(p).is_empty(), "{who} answered, {p}: {:?}", g.reviews(p));
            assert_eq!(g.status(p), Status::InSync, "{p}");
        }
    }
}

/// Taking the other version is a move back for those on the newer one, so
/// they're asked, and nothing of either side moves until they say.
#[test]
fn two_movers_taking_the_other_brings_its_mods_only_with_the_yes() {
    let mut g = two_movers();
    let id = g.reviews("B")[0].id;
    g.answer("B", id, Answer::Take, false);
    g.settle();
    assert_eq!(g.value("B", &Key::Pack), Value::Text(V87.into()));
    assert_eq!(g.value("A", &Key::Pack), Value::Text(V89.into()));
    assert_eq!(g.value("A", &m(10)), Value::PackDefault, "A still on 8.9 keeps its mod");
    assert!(g.value("A", &m(9)).is_away(), "nothing of 8.7 before the yes");
    for who in ["A", "C"] {
        let id = g.reviews(who)[0].id;
        g.answer(who, id, Answer::Take, false);
        g.settle();
    }
    level_on(&g, V87, &[7, 9], &[8, 10]);
}

/// A later move made on top of the one that stood closes the clash: the
/// losing move's mods don't come back with it, and the standing one's stay.
#[test]
fn two_movers_a_later_move_does_not_bring_the_losing_mods_back() {
    let mut g = two_movers();
    g.pack_version("cf:925200/9000", &[m(7), m(8), m(10)], &[]);
    g.update_pack_picking("B", "cf:925200/9000", KEEP, &[]);
    g.settle();
    level_on(&g, "cf:925200/9000", &[7, 8, 10], &[9]);
    assert!(g.reviews("A").is_empty());
}

/// Two-PC test 2026-12-25: A and B, both online, press Update a second
/// apart, to different versions. Whoever finishes last had the other's
/// version come in meanwhile, but not when they pressed.
fn two_pressers(first: (&str, &str), last: (&str, &str)) -> Group {
    let mut g = Group::with(&["A", "B", "C"], &base());
    g.pack_version(V85, &[m(7), m(8)], &[]);
    g.pack_version(V87, &[m(7), m(9)], &[]);
    g.pack_version(V89, &[m(7), m(8), m(10)], &[]);
    g.press_update("A");
    g.press_update("B");
    g.update_pack_picking(first.0, first.1, KEEP, &[]);
    g.settle();
    g.update_pack_picking(last.0, last.1, KEEP, &[]);
    g.settle();
    g
}

/// The normal clash card, on every PC, with one whole version standing:
/// nothing of the other lands, and no mod reads as added or missing.
#[test]
fn updates_pressed_together_ask_and_leave_one_whole_version() {
    for (first, last) in [(("A", V87), ("B", V89)), (("B", V89), ("A", V87))] {
        let g = two_pressers(first, last);
        for who in ["A", "B", "C"] {
            assert_eq!(g.reviews(who).first().map(|r| r.risk.clone()), Some(Risk::Clash), "{last:?} last, {who}");
        }
        level_on(&g, V89, &[7, 8, 10], &[9]);
    }
}

#[test]
fn updates_pressed_together_level_out_with_either_answer() {
    let mut g = two_pressers(("B", V89), ("A", V87));
    let id = g.reviews("A")[0].id;
    g.answer("A", id, Answer::Keep, false);
    g.settle();
    level_on(&g, V89, &[7, 8, 10], &[9]);
    let mut g = two_pressers(("B", V89), ("A", V87));
    for who in ["A", "B", "C"] {
        let id = g.reviews(who)[0].id;
        g.answer(who, id, Answer::Take, false);
        g.settle();
    }
    level_on(&g, V87, &[7, 9], &[8, 10]);
    assert!(["A", "B", "C"].iter().all(|p| g.reviews(p).is_empty()));
}

/// An update pressed after a friend's version landed is just the newer move.
#[test]
fn an_update_pressed_after_a_friends_asks_nobody() {
    let mut g = Group::with(&["A", "B", "C"], &base());
    g.pack_version(V85, &[m(7), m(8)], &[]);
    g.pack_version(V87, &[m(7), m(9)], &[]);
    g.pack_version(V89, &[m(7), m(8), m(10)], &[]);
    g.update_pack_picking("A", V87, KEEP, &[]);
    g.settle();
    g.press_update("B");
    g.settle();
    g.update_pack_picking("B", V89, KEEP, &[]);
    g.settle();
    assert!(["A", "B", "C"].iter().all(|p| g.reviews(p).is_empty()));
    level_on(&g, V89, &[7, 8, 10], &[9]);
}

/// Two-PC test 2026-12-25: A moves the pack back and B, asked about it, moves
/// it to a version in between instead. What A's version lacks isn't taken
/// from B's.
#[test]
fn moving_the_pack_instead_of_answering_leaves_one_whole_version() {
    let mut g = Group::with(&["A", "B"], &base());
    g.pack_version(V89, &[m(7), m(8), m(10)], &[]);
    g.pack_version(V87, &[m(7), m(8)], &[]);
    g.pack_version(V85, &[m(7)], &[]);
    g.update_pack_picking("A", V85, KEEP, &[]);
    g.settle();
    assert_eq!(g.reviews("B")[0].risk, Risk::PackBack);
    g.update_pack_picking("B", V87, KEEP, &[]);
    g.settle();
    assert_eq!(g.value("B", &m(8)), Value::PackDefault);
    let id = g.reviews("A")[0].id;
    g.answer("A", id, Answer::Take, false);
    g.settle();
    for who in ["A", "B"] {
        assert_eq!(g.value(who, &Key::Pack), Value::Text(V87.into()), "{who}");
        assert_eq!(g.value(who, &m(8)), Value::PackDefault, "{who}");
        assert!(g.value(who, &m(10)).is_away(), "{who}");
        assert!(g.reviews(who).is_empty(), "{who}");
    }
}

/// Two-PC test 2026-12-25: the update panel said "Moves to 14.1.2" of a
/// friend already on it, as it named the version like CurseForge's.
#[test]
fn the_plan_says_who_is_already_on_a_modrinth_packs_version() {
    use hopper_core::{cf, instances::PackRef, modrinth, synccore::local};
    let on = |v: &str| PackRef { project_id: modrinth::num_id("PACK0001"), file_id: modrinth::num_id(v), mr_project: "PACK0001".into(), mr_version: v.into(), ..Default::default() };
    let offer = |v: &str| cf::File {
        id: modrinth::num_id(v),
        mod_id: modrinth::num_id("PACK0001"),
        modrinth: Some(modrinth::MrFile { project_id: "PACK0001".into(), version_id: v.into(), ..Default::default() }),
        ..Default::default()
    };
    let mut mods = base();
    mods.push((Key::Pack, Value::Text(local::pack_text(&on("VERS1411")).unwrap())));
    let mut g = Group::with(&["A", "B"], &mods);
    g.offline("A");
    let new = local::pack_file_text(&on("VERS1411"), &offer("VERS1412"));
    g.diverge("B", Key::Pack, Value::Text(local::pack_text(&on("VERS1412")).unwrap()));
    g.online("A");
    g.settle();
    let plan = g.pack_plan("A", &new, KEEP);
    assert!(plan.friends[0].says.starts_with("B: Already on "), "{}", plan.friends[0].says);
}
