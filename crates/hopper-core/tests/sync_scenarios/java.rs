//! Java settings in group sync (design: Settings > Group sync, three
//! switches per member and pack: Java arguments, Memory, Java version).
//! What one member switches on, the others follow by themselves; only a
//! switched-on member's changes leave, and a switched-off one takes nothing.

use super::*;
use hopper_core::synccore::{Key, Status, Value};

fn t(s: &str) -> Value {
    Value::Text(s.into())
}

/// A and B, each with their own Java arguments and memory, every switch off.
fn pair() -> hopper_core::synccore::sim::Group {
    let mut g = Group::with(&["A", "B"], &base());
    g.diverge("A", Key::JvmArgs, t("-XX:+UseG1GC"));
    g.diverge("A", Key::Memory, t("6144/14336"));
    g.diverge("B", Key::JvmArgs, t("-XX:+UseZGC"));
    g.diverge("B", Key::Memory, t("8192/10240"));
    g
}

#[test]
fn a_friend_who_touched_nothing_gets_what_is_shared() {
    let mut g = pair();
    g.java_switch("A", &Key::JvmArgs, true);
    g.settle();
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseG1GC"));
    // Only what was shared, and nothing of B's goes out.
    assert_eq!(g.value("B", &Key::Memory), t("8192/10240"));
    assert_eq!(g.records_by("A", "B"), 0);
    assert_eq!(g.status("B"), Status::InSync);
}

/// The same when the group's value hasn't landed yet (the friend is playing).
#[test]
fn a_change_made_before_the_groups_lands_is_kept() {
    let mut g = pair();
    g.game("B", true);
    g.java_switch("A", &Key::JvmArgs, true);
    g.settle();
    g.edit("B", Key::JvmArgs, t("-XX:+UseSerialGC"));
    g.game("B", false);
    g.settle();
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseSerialGC"));
    assert_eq!(g.value("A", &Key::JvmArgs), t("-XX:+UseG1GC"));
}

/// The friend's own change stays theirs: it neither reaches the group nor is
/// replaced by the group's next one.
#[test]
fn a_follower_who_changes_theirs_keeps_it() {
    let mut g = pair();
    g.java_switch("A", &Key::JvmArgs, true);
    g.settle();
    g.edit("B", Key::JvmArgs, t("-XX:+UseSerialGC"));
    g.settle();
    g.edit("A", Key::JvmArgs, t("-XX:+UseShenandoahGC"));
    g.settle();
    assert_eq!(g.value("A", &Key::JvmArgs), t("-XX:+UseShenandoahGC"));
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseSerialGC"));
    assert_eq!(g.records_by("A", "B"), 0);
    assert_eq!(g.status("B"), Status::InSync);
}

#[test]
fn switched_off_nothing_leaves_or_lands() {
    let mut g = pair();
    g.java_switch("B", &Key::JvmArgs, false);
    g.edit("A", Key::JvmArgs, t("-XX:+UseShenandoahGC"));
    g.settle();
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseZGC"));
    assert_eq!(g.records_by("B", "A"), 0, "a switched-off change is no record");
    // Both PCs differ from each other and neither says so.
    assert_eq!(g.status("A"), Status::InSync);
    assert_eq!(g.status("B"), Status::InSync);
}

#[test]
fn the_first_to_switch_on_gives_the_group_theirs_and_memory_stays_apart() {
    let mut g = pair();
    // B keeps its own memory whatever is shared.
    g.java_switch("B", &Key::Memory, false);
    // Nobody has shared yet: A's become the group's.
    g.java_switch("A", &Key::JvmArgs, true);
    g.java_switch("A", &Key::Memory, true);
    g.settle();
    // B shares the arguments but keeps its own memory.
    assert!(g.engine("B").group_value(&Key::JvmArgs).is_some(), "B sees what switching on would bring");
    g.java_switch("B", &Key::JvmArgs, true);
    g.settle();
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseG1GC"));
    assert_eq!(g.value("B", &Key::Memory), t("8192/10240"));
    // Two ways: B's edit reaches A; B's memory edit stays on B.
    g.edit("B", Key::JvmArgs, t("-XX:+UseG1GC -XX:MaxGCPauseMillis=50"));
    g.edit("B", Key::Memory, t("4096/8192"));
    g.settle();
    assert_eq!(g.value("A", &Key::JvmArgs), t("-XX:+UseG1GC -XX:MaxGCPauseMillis=50"));
    assert_eq!(g.value("A", &Key::Memory), t("6144/14336"));
    assert_eq!(g.last_by("A", &Key::JvmArgs).as_deref(), Some("B"));
    for p in ["A", "B"] {
        assert_eq!(g.status(p), Status::InSync, "{p}");
    }
    assert_eq!(g.group_hash("A"), g.group_hash("B"));
}

#[test]
fn switching_off_keeps_this_pcs_value_and_stops_both_ways() {
    let mut g = pair();
    g.java_switch("A", &Key::JvmArgs, true);
    g.settle();
    g.java_switch("B", &Key::JvmArgs, true);
    g.settle();
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseG1GC"));
    g.java_switch("B", &Key::JvmArgs, false);
    g.edit("A", Key::JvmArgs, t("-XX:+UseZGC"));
    g.edit("B", Key::JvmArgs, t("-XX:+UseParallelGC"));
    g.settle();
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseParallelGC"));
    assert_eq!(g.value("A", &Key::JvmArgs), t("-XX:+UseZGC"));
    assert_eq!(g.status("B"), Status::InSync);
    // Back on: the group's value lands (the switch asked first in the app).
    g.java_switch("B", &Key::JvmArgs, true);
    g.settle();
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseZGC"));
}

#[test]
fn a_java_change_waits_while_the_game_runs() {
    let mut g = pair();
    g.java_switch("A", &Key::Java, true);
    g.diverge("B", Key::Java, t("temurin 21"));
    g.java_switch("B", &Key::Java, true);
    g.game("B", true);
    g.edit("A", Key::Java, t("graalvm 25"));
    g.settle();
    assert_ne!(g.value("B", &Key::Java), t("graalvm 25"));
    assert!(matches!(g.status("B"), Status::Behind(_)), "{:?}", g.status("B"));
    g.game("B", false);
    g.settle();
    assert_eq!(g.value("B", &Key::Java), t("graalvm 25"));
}

#[test]
fn ask_me_first_holds_java_changes_too() {
    let mut g = pair();
    g.java_switch("A", &Key::JvmArgs, true);
    g.settle();
    g.java_switch("B", &Key::JvmArgs, true);
    g.settle();
    g.set_trust("B", "A", hopper_core::synccore::Trust::AskFirst);
    g.edit("A", Key::JvmArgs, t("-XX:+UseZGC"));
    g.settle();
    assert_eq!(g.value("B", &Key::JvmArgs), t("-XX:+UseG1GC"));
    assert_eq!(g.reviews("B").len(), 1);
}

/// Two members switch on before either hears of the other: each one's text
/// is a record, the newest wins on both PCs, and they end the same.
#[test]
fn two_switching_on_at_once_end_the_same() {
    let mut g = pair();
    g.java_switch("A", &Key::JvmArgs, true);
    g.java_switch("B", &Key::JvmArgs, true);
    g.settle();
    assert_eq!(g.value("A", &Key::JvmArgs), g.value("B", &Key::JvmArgs));
    assert_eq!(g.group_hash("A"), g.group_hash("B"));
    for p in ["A", "B"] {
        assert_eq!(g.status(p), Status::InSync, "{p}");
    }
}
