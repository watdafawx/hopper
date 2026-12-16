//! Friends back after time away, and the gate for risky changes (design §4, §8).

use super::*;
use hopper_core::synccore::{Risk, Value};

/// Covers W11, R1, D2. B goes offline for three days and turns off mod 2
/// and updates mod 3 (nobody else touched them). On return A and C take both
/// in by themselves: pressing Play must be enough.
#[test]
fn w11_a_long_away_friends_changes_land() {
    let mut g = three();
    g.offline("B");
    g.advance(3 * DAY);
    g.edits("B", &[(m(2), off(21)), (m(3), f(32))]);
    g.online("B");
    g.settle();
    assert!(g.reviews("A").is_empty());
    assert_eq!(g.value("A", &m(2)), off(21));
    assert_eq!(g.value("A", &m(3)), f(32));
}

/// Covers R5. Any number of removals lands without a question, and History
/// can undo it.
#[test]
fn r5_many_removals_at_once_land() {
    let mut g = Group::with(&["A", "B", "C"], &(1..=12).map(|n| (m(n), f(n * 10 + 1))).collect::<Vec<_>>());
    let gone: Vec<_> = (1..=12).map(|n| (m(n), Value::Gone)).collect();
    g.edits("B", &gone);
    g.settle();
    assert!(g.reviews("A").is_empty());
    assert_eq!(g.value("A", &m(1)), Value::Gone);
}

/// Covers design §8. B is away two days while A makes 5 changes and C 2.
/// On return B gets a summary note naming both, and the changes land.
#[test]
fn back_from_away_shows_a_summary() {
    let mut g = three();
    g.offline("B");
    g.edits("A", &[(m(1), f(12)), (m(2), f(22)), (m(3), f(32)), (m(4), f(42)), (m(5), f(52))]);
    g.edits("C", &[(m(6), f(62)), (m(7), f(71))]);
    g.settle();
    g.advance(2 * DAY);
    g.online("B");
    g.settle();
    let notes = g.notes("B");
    assert!(notes.iter().any(|n| n.contains("A made 5 changes") && n.contains("C 2")));
    assert_eq!(g.value("B", &m(7)), f(71));
}

/// Covers R5. C sets B to "Ask me first": every record from B waits on C,
/// even a harmless add, while A gets it by itself.
#[test]
fn r5_ask_me_first_per_friend() {
    use hopper_core::synccore::Trust;
    let mut g = three();
    g.set_trust("C", "B", Trust::AskFirst);
    g.edit("B", m(7), f(71));
    g.settle();
    assert_eq!(g.value("A", &m(7)), f(71));
    assert_eq!(g.value("C", &m(7)), Value::Gone);
    assert_eq!(g.reviews("C")[0].risk, Risk::AskFirst);
}

/// Covers R1. A's own changes made offline are still A's when they go out
/// a day later, with A's name and the `seen` A had then (so receivers can
/// tell they were made before A saw B's newer change).
#[test]
fn r1_offline_changes_keep_what_their_author_had_seen() {
    let mut g = three();
    g.offline("A");
    g.edit("A", m(4), off(41));
    g.edit("B", m(4), f(42));
    g.settle();
    g.advance(DAY + 60);
    g.online("A");
    g.settle();
    for p in ["A", "B", "C"] {
        assert_eq!(g.value(p, &m(4)), f(42), "{p} keeps B's newer update");
        assert!(!g.reviews(p).is_empty(), "{p} is asked about A's old turn-off");
    }
}
