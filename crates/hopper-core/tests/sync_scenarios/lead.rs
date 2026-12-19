//! One member leads the group: their changes reach everyone, nobody else's
//! do. Letters name the invariants of the feature (a to g).

use super::*;
use hopper_core::synccore::{PackMode, Risk, Status, Trust};

/// A, B and C with a past: B added mod 7, C updated mod 2, A removed mod 3.
/// A made the group.
fn with_a_past() -> Group {
    let mut g = three();
    g.edit("B", m(7), f(71));
    g.settle();
    g.edit("C", m(2), f(22));
    g.settle();
    g.edit("A", m(3), Value::Gone);
    g.settle();
    g
}

fn everyones_disk(g: &Group) -> Vec<(std::collections::BTreeMap<Key, Value>, usize)> {
    ["A", "B", "C"].iter().map(|w| g.disk(w)).collect()
}

fn same(g: &Group, key: &Key, v: Value) {
    for who in ["A", "B", "C"] {
        assert_eq!(g.value(who, key), v, "{who}");
    }
}

fn quiet(g: &Group) {
    for who in ["A", "B", "C"] {
        assert!(g.reviews(who).is_empty(), "{who}: {:?}", g.reviews(who));
    }
}

/// (key, here, group) of what `who` has differently.
fn apart(g: &Group, who: &str) -> Vec<(Key, Value, Value)> {
    g.engine(who).apart().into_iter().map(|a| (a.key, a.here, a.group)).collect()
}

// ── a: the switch itself moves nothing ───────────────────────────────────

#[test]
fn turning_it_on_handing_over_and_off_moves_no_file() {
    let mut g = with_a_past();
    let before = everyones_disk(&g);
    for lead in ["A", "B", "C", "", "B", ""] {
        g.lead(lead);
        g.settle();
        assert_eq!(everyones_disk(&g), before, "lead {lead:?}");
        quiet(&g);
        for who in ["A", "B", "C"] {
            assert!(apart(&g, who).is_empty(), "{who} with lead {lead:?}");
            g.restart(who);
        }
        g.settle();
        assert_eq!(everyones_disk(&g), before, "lead {lead:?}, after a restart");
    }
    // What B and C changed before still counts: a newcomer gets it.
    g.lead("A");
    g.join("D");
    g.settle();
    assert_eq!(g.value("D", &m(7)), f(71));
    assert_eq!(g.value("D", &m(2)), f(22));
    assert_eq!(g.value("D", &m(3)), Value::Gone);
}

#[test]
fn a_member_who_was_away_finds_the_same_files_too() {
    let mut g = with_a_past();
    g.offline("C");
    let before = g.disk("C");
    for lead in ["B", "A", ""] {
        g.lead(lead);
        g.settle();
    }
    g.online("C");
    g.settle();
    assert_eq!(g.disk("C"), before);
    quiet(&g);
}

#[test]
fn a_question_that_waited_moves_nothing_and_goes() {
    let mut g = three();
    // B asks before taking C's changes.
    g.set_trust("B", "C", Trust::AskFirst);
    g.edit("C", m(1), f(12));
    g.settle();
    assert_eq!(g.reviews("B").len(), 1);
    let before = everyones_disk(&g);
    g.lead("A");
    g.settle();
    assert_eq!(everyones_disk(&g), before);
    quiet(&g);
    assert_eq!(apart(&g, "B"), [(m(1), f(11), f(12))]);
    // The lead's own change of it lands.
    g.edit("A", m(1), f(13));
    g.settle();
    same(&g, &m(1), f(13));
    // And the choice B made for their PC is back with everyone in charge,
    // asking nothing about what the lead did.
    g.lead("C");
    g.settle();
    g.edit("C", m(2), f(22));
    g.settle();
    same(&g, &m(2), f(22));
    g.lead("");
    g.settle();
    quiet(&g);
    g.edit("C", m(2), f(23));
    g.settle();
    assert_eq!(g.reviews("B").len(), 1);
    assert_eq!(g.value("B", &m(2)), f(22));
}

#[test]
fn someone_who_ignores_a_friend_keeps_their_files_on_and_off() {
    let mut g = three();
    g.set_trust("B", "C", Trust::Ignore);
    g.edit("C", m(1), f(12));
    g.settle();
    let before = everyones_disk(&g);
    for lead in ["A", "C", ""] {
        g.lead(lead);
        g.settle();
        assert_eq!(everyones_disk(&g), before, "lead {lead:?}");
    }
    g.lead("C");
    g.settle();
    g.edit("C", m(2), f(22));
    g.settle();
    let before = everyones_disk(&g);
    g.lead("");
    g.settle();
    assert_eq!(everyones_disk(&g), before, "what the lead did stays");
}

// ── the lead's changes, and the followers' ───────────────────────────────

#[test]
fn the_leads_changes_reach_everyone_and_a_followers_reach_nobody() {
    let mut g = with_a_past();
    g.lead("A");
    g.settle();
    g.edits("A", &[(m(8), f(81)), (m(1), f(12)), (m(4), Value::Gone), (m(5), off(51)), (Key::Lock("cf:6".into()), Value::Text("cf:61".into()))]);
    g.settle();
    same(&g, &m(8), f(81));
    same(&g, &m(1), f(12));
    same(&g, &m(4), Value::Gone);
    same(&g, &m(5), off(51));
    same(&g, &Key::Lock("cf:6".into()), Value::Text("cf:61".into()));

    let (a, c) = (g.disk("A"), g.disk("C"));
    let records = g.records_by("A", "B");
    g.edits(
        "B",
        &[
            (m(1), f(13)),
            (m(2), Value::Gone),
            (m(6), off(61)),
            (m(9), f(91)),
            (Key::Lock("cf:1".into()), Value::Text("cf:13".into())),
            (Key::Loader, Value::Text("neoforge-21.1.99".into())),
            (Key::Game, Value::Text("1.21.4".into())),
            (Key::Pack, Value::Text("cf:1/20".into())),
        ],
    );
    g.settle();
    assert_eq!((g.disk("A"), g.disk("C")), (a, c));
    assert_eq!(g.records_by("A", "B"), records, "nothing even went out");
    assert_eq!(apart(&g, "B").len(), 8);
    assert_eq!(g.value("B", &m(1)), f(13), "it stays on B's PC");
    assert_eq!(g.status("B"), Status::InSync);
    quiet(&g);

    // The lead changes one of them: theirs wins, the rest stays.
    g.edit("A", m(1), f(14));
    g.settle();
    same(&g, &m(1), f(14));
    assert_eq!(g.value("B", &m(9)), f(91));
    assert_eq!(apart(&g, "B").len(), 7);
}

#[test]
fn match_puts_a_followers_copy_back() {
    let mut g = with_a_past();
    g.lead("A");
    g.settle();
    let was = g.disk("B").0;
    // A mod with records of the group and one without, both ways.
    g.edits("B", &[(m(2), Value::Gone), (m(1), Value::Gone), (m(9), f(91)), (m(5), off(51))]);
    g.settle();
    assert_eq!(apart(&g, "B").len(), 4);
    g.restart("B");
    g.match_lead("B");
    g.settle();
    assert!(apart(&g, "B").is_empty());
    let mut now = g.disk("B").0;
    now.retain(|_, v| *v != Value::Gone);
    let was: std::collections::BTreeMap<_, _> = was.into_iter().filter(|(_, v)| *v != Value::Gone).collect();
    assert_eq!(now, was);
    assert_eq!(g.files_of("B", &m(9)), 0);
}

#[test]
fn putting_it_back_by_hand_leaves_nothing_apart() {
    let mut g = three();
    g.lead("A");
    g.settle();
    g.edit("B", m(1), off(11));
    assert_eq!(apart(&g, "B"), [(m(1), off(11), f(11))]);
    g.edit("B", m(1), f(12));
    assert_eq!(apart(&g, "B"), [(m(1), f(12), f(11))]);
    g.edit("B", m(1), f(11));
    assert!(apart(&g, "B").is_empty());
}

#[test]
fn a_copy_that_differed_all_along_shows_and_matches() {
    let mut g = three();
    g.diverge("B", m(1), f(19));
    g.lead("A");
    g.settle();
    quiet(&g);
    assert_eq!(apart(&g, "B"), [(m(1), f(19), f(11))]);
    assert!(apart(&g, "A").is_empty());
    g.match_lead("B");
    g.settle();
    assert_eq!(g.value("B", &m(1)), f(11));
    assert!(apart(&g, "B").is_empty());
}

// ── b: nothing floods out afterwards ─────────────────────────────────────

#[test]
fn a_followers_changes_stay_theirs_after_it_goes_back_to_everyone() {
    let mut g = with_a_past();
    g.lead("A");
    g.settle();
    g.edits("B", &[(m(1), f(13)), (m(2), Value::Gone), (m(9), f(91))]);
    g.settle();
    let before = everyones_disk(&g);
    for lead in ["", "C", "B", ""] {
        g.lead(lead);
        g.settle();
        g.restart("B");
        g.settle();
        assert_eq!(everyones_disk(&g), before, "lead {lead:?}");
        quiet(&g);
        assert_eq!(apart(&g, "B").len(), 3);
    }
    // Changed again, one goes out like any change. The others still don't.
    g.edit("B", m(1), f(14));
    g.settle();
    same(&g, &m(1), f(14));
    assert_eq!(g.value("A", &m(9)), Value::Gone);
    assert_eq!(apart(&g, "B").len(), 2);
    // And a friend's change of another lands on B.
    g.edit("C", m(2), f(23));
    g.settle();
    same(&g, &m(2), f(23));
}

#[test]
fn a_follower_who_becomes_lead_sends_only_what_they_change_from_then_on() {
    let mut g = three();
    g.lead("A");
    g.settle();
    g.edits("B", &[(m(1), f(13)), (m(9), f(91))]);
    g.settle();
    g.lead("B");
    g.settle();
    assert_eq!(g.value("A", &m(9)), Value::Gone);
    g.edit("B", m(2), f(22));
    g.settle();
    same(&g, &m(2), f(22));
    assert_eq!(g.value("A", &m(1)), f(11));
    // The one who led follows now.
    g.edit("A", m(3), Value::Gone);
    g.settle();
    assert_eq!(g.value("B", &m(3)), f(31));
    assert_eq!(apart(&g, "A"), [(m(3), Value::Gone, f(31))]);
}

#[test]
fn a_member_away_for_a_whole_reign_sends_nothing_they_did_meanwhile() {
    let mut g = three();
    g.offline("B");
    g.lead("A");
    g.settle();
    g.edit("A", m(1), f(12));
    g.edits("B", &[(m(1), f(13)), (m(2), Value::Gone)]);
    g.settle();
    g.lead("");
    g.settle();
    g.advance(7 * DAY);
    g.online("B");
    g.settle();
    same(&g, &m(1), f(12));
    assert_eq!(g.value("A", &m(2)), f(21));
    assert_eq!(apart(&g, "B"), [(m(2), Value::Gone, f(21))]);
    quiet(&g);
}

// ── c: the lead wins, whatever the order ─────────────────────────────────

#[test]
fn a_change_made_at_the_same_time_loses_to_the_leads() {
    // The follower's is a removal, an update to a newer file, a turn-off;
    // with a higher lamport; before or after they hear of the lead.
    for theirs in [Value::Gone, f(19), off(11)] {
        for knows in [true, false] {
            let mut g = three();
            g.slow_group("B", !knows);
            g.lead("A");
            g.settle();
            g.offline("B");
            for n in 2..=5 {
                g.edit("B", m(n), off(n * 10 + 1));
            }
            g.edit("B", m(1), theirs.clone());
            g.edit("A", m(1), f(12));
            g.settle();
            g.online("B");
            g.settle();
            same(&g, &m(1), f(12));
            quiet(&g);
            g.slow_group("B", false);
            g.settle();
            same(&g, &m(1), f(12));
            assert_eq!(g.value("C", &m(2)), f(21), "knows: {knows}");
            assert_eq!(g.value("A", &m(2)), f(21));
            assert_eq!(apart(&g, "B").len(), 4, "B's own stay on B's PC");
            quiet(&g);
        }
    }
}

#[test]
fn a_change_from_before_that_the_lead_had_not_seen_loses_too() {
    let mut g = three();
    g.offline("B");
    g.edit("C", m(1), Value::Gone);
    g.settle();
    g.lead("B");
    g.settle();
    // B leads, offline, and updates what C removed before.
    g.edit("B", m(1), f(12));
    g.online("B");
    g.settle();
    same(&g, &m(1), f(12));
    quiet(&g);
}

// ── d: away for a week ───────────────────────────────────────────────────

#[test]
fn a_follower_back_after_a_week_gets_the_leads_state_and_no_question() {
    let mut g = with_a_past();
    g.offline("B");
    // Made before B could hear of the lead.
    g.edits("B", &[(m(1), f(19)), (m(2), Value::Gone), (m(5), off(51))]);
    g.lead("A");
    g.settle();
    g.edits("A", &[(m(1), f(12)), (m(2), f(23)), (m(6), Value::Gone)]);
    g.settle();
    g.advance(7 * DAY);
    g.online("B");
    g.settle();
    same(&g, &m(1), f(12));
    same(&g, &m(2), f(23));
    same(&g, &m(6), Value::Gone);
    assert_eq!(g.value("A", &m(5)), f(51));
    assert_eq!(g.value("C", &m(5)), f(51));
    assert_eq!(apart(&g, "B"), [(m(5), off(51), f(51))]);
    quiet(&g);
    // Back to everyone later: still only B's.
    g.lead("");
    g.settle();
    assert_eq!(g.value("A", &m(5)), f(51));
}

#[test]
fn a_change_sent_just_before_the_choice_counts() {
    let mut g = three();
    g.offline("C");
    g.edit("B", m(1), f(12));
    g.settle();
    g.lead("A");
    g.settle();
    g.online("C");
    g.settle();
    same(&g, &m(1), f(12));
}

// ── e: any order, twice, across restarts ─────────────────────────────────

#[test]
fn every_order_of_arrival_ends_the_same() {
    let orders = [["A", "B", "C"], ["C", "B", "A"], ["B", "A", "C"]];
    let mut ends = Vec::new();
    for order in &orders {
        for restarts in [false, true] {
            let mut g = three();
            // B never hears who leads until the end (an older Hopper).
            g.slow_group("B", true);
            g.offline("C");
            g.edit("B", m(1), f(12));
            g.settle();
            g.lead("A");
            g.settle();
            g.edit("B", m(2), Value::Gone);
            g.edit("B", m(8), f(81));
            g.settle();
            g.edit("A", m(3), f(32));
            g.edit("A", m(2), f(22));
            g.settle();
            g.lead("");
            g.settle();
            g.edit("B", m(4), f(42));
            g.settle();
            if restarts {
                for who in ["A", "B", "C"] {
                    g.restart(who);
                }
            }
            g.deliver_order("C", order);
            g.online("C");
            g.settle();
            g.slow_group("B", false);
            g.settle();
            g.settle();
            assert_eq!(g.value("C", &m(1)), f(12));
            assert_eq!(g.value("C", &m(2)), f(22));
            assert_eq!(g.value("C", &m(3)), f(32));
            assert_eq!(g.value("C", &m(4)), f(42), "made after the lead went");
            assert_eq!(g.value("C", &m(8)), Value::Gone);
            assert_eq!(g.value("A", &m(8)), Value::Gone);
            assert_eq!(g.group_hash("A"), g.group_hash("C"));
            assert_eq!(g.group_hash("A"), g.group_hash("B"));
            quiet(&g);
            ends.push(g.disk("C").0);
        }
    }
    assert!(ends.iter().all(|e| *e == ends[0]));
}

/// Forty made-up weeks: people go away and come back, the lead changes,
/// an older Hopper sends along, everyone changes everything. Files are named
/// after who made them and whether they were allowed to then.
#[test]
fn whatever_happens_everyone_ends_with_the_same_and_nothing_slips_in() {
    for seed in 1..=40u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut roll = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut g = Group::with(&["A", "B", "C", "D"], &base());
        let people = ["A", "B", "C", "D"];
        // D is on an older Hopper in half of them.
        let old = roll(2) == 0;
        g.slow_group("D", old);
        let (mut lead, mut file) = ("", 1000);
        let mut away = std::collections::BTreeSet::new();
        let mut banned = std::collections::BTreeSet::new();
        for _ in 0..40 {
            match roll(10) {
                0 | 1 => {
                    let who = people[roll(4) as usize];
                    if away.remove(who) {
                        g.online(who);
                    } else if who != "A" {
                        away.insert(who);
                        g.offline(who);
                    }
                }
                2 => {
                    // The maker chooses, so they are there.
                    lead = ["", "A", "B", "C"][roll(4) as usize];
                    g.lead(lead);
                    g.settle();
                }
                3 => g.settle(),
                4 => g.restart(people[roll(4) as usize]),
                _ => {
                    let who = people[roll(4) as usize];
                    let key = m(1 + roll(8));
                    file += 1;
                    let v = match roll(4) {
                        0 => Value::Gone,
                        1 => off(file),
                        _ => f(file),
                    };
                    g.edit(who, key, v);
                    // Someone away may not know who leads: then theirs may
                    // count or not, as long as everyone agrees.
                    if !lead.is_empty() && lead != who && !away.contains(who) {
                        banned.insert(format!("cf:{file}"));
                    }
                    if roll(2) == 0 {
                        g.settle();
                    }
                }
            }
        }
        for who in people {
            g.online(who);
        }
        g.settle();
        g.slow_group("D", false);
        g.settle();
        g.settle();
        let hash = g.group_hash("A");
        for who in people {
            assert_eq!(g.group_hash(who), hash, "seed {seed}: {who}");
            let apart: Vec<Key> = apart(&g, who).into_iter().map(|a| a.0).collect();
            for n in 1..=8 {
                let key = m(n);
                let group = g.group_value("A", &key);
                assert_eq!(g.group_value(who, &key), group, "seed {seed}: {who} on {key:?}");
                if let Value::File { file, .. } = &group {
                    assert!(!banned.contains(file), "seed {seed}: {file} was only theirs");
                }
                if !apart.contains(&key) && !g.engine(who).reviews().iter().any(|r| r.keys.contains(&key)) {
                    assert_eq!(g.value(who, &key), group, "seed {seed}: {who} on {key:?}");
                }
            }
        }
    }
}

// ── f: an older Hopper in the group ──────────────────────────────────────

#[test]
fn an_older_hopper_still_sends_and_is_not_followed() {
    let mut g = with_a_past();
    g.slow_group("B", true);
    g.lead("A");
    g.settle();
    g.edit("B", m(1), Value::Gone);
    g.edit("B", m(9), f(91));
    g.settle();
    for who in ["A", "C"] {
        assert_eq!(g.value(who, &m(1)), f(11));
        assert_eq!(g.value(who, &m(9)), Value::Gone);
        assert_ne!(g.status(who), Status::Behind(1));
    }
    quiet(&g);
    // The lead's change wins on the older one as well: it was made after.
    g.edit("A", m(1), f(12));
    g.settle();
    same(&g, &m(1), f(12));
    // With everyone in charge again their next change counts, the ones made
    // meanwhile don't.
    g.lead("");
    g.settle();
    g.edit("B", m(2), f(23));
    g.settle();
    same(&g, &m(2), f(23));
    assert_eq!(g.value("A", &m(9)), Value::Gone);
}

// ── g: pack updates and newcomers ────────────────────────────────────────

#[test]
fn the_leads_pack_update_lands_with_their_picks_and_no_question() {
    let mut g = Group::with(&["A", "B", "C"], &[]);
    g.pack_version("cf:1/10", &[m(1), m(2)], &[("config/a.toml", "x = 1\n")]);
    g.pack_version("cf:1/20", &[m(1), m(3)], &[("config/a.toml", "x = 2\n")]);
    g.lead("A");
    g.settle();
    g.write_file("A", "config/a.toml", "x = 9\n");
    g.edit("B", m(9), f(91));
    g.update_pack_picking("A", "cf:1/20", PackMode::default(), &["config/a.toml"]);
    g.settle();
    for who in ["B", "C"] {
        assert_eq!(g.value(who, &Key::Pack), Value::Text("cf:1/20".into()));
        assert_eq!(g.value(who, &m(3)), Value::PackDefault);
        assert_eq!(g.file(who, "config/a.toml").as_deref(), Some("x = 9\n"));
    }
    quiet(&g);
    assert_eq!(g.value("B", &m(9)), f(91));
}

#[test]
fn the_lead_may_go_back_a_version_and_nobody_is_asked() {
    let mut g = Group::with(&["A", "B", "C"], &[]);
    g.pack_version("cf:1/20", &[m(1)], &[]);
    g.pack_version("cf:1/10", &[m(1)], &[]);
    g.edit("B", m(2), f(21));
    g.settle();
    g.lead("A");
    g.settle();
    g.update_pack("A", "cf:1/10", PackMode::default());
    g.settle();
    quiet(&g);
    same(&g, &Key::Pack, Value::Text("cf:1/10".into()));
    g.offline("C");
    g.edit("A", m(2), f(22));
    g.settle();
    g.edit("A", m(2), f(21));
    g.settle();
    g.lead("");
    g.online("C");
    g.settle();
    quiet(&g);
    same(&g, &m(2), f(21));
}

#[test]
fn a_new_member_gets_the_leads_copy() {
    let mut g = with_a_past();
    g.lead("A");
    g.settle();
    g.edit("A", m(1), f(12));
    g.edit("B", m(1), f(19));
    g.edit("B", m(9), f(91));
    g.settle();
    g.join("D");
    g.settle();
    let here = |g: &Group, who: &str| -> Vec<(Key, Value)> { g.disk(who).0.into_iter().filter(|(_, v)| *v != Value::Gone).collect() };
    assert_eq!(here(&g, "D"), here(&g, "A"));
    assert!(g.reviews("D").is_empty());
}

// ── the rest ─────────────────────────────────────────────────────────────

#[test]
fn a_lead_who_goes_hands_it_to_the_maker() {
    let mut g = with_a_past();
    g.lead("B");
    g.settle();
    g.edit("B", m(1), f(12));
    g.settle();
    let before = (g.disk("A"), g.disk("C"));
    g.remove("A", "B");
    g.settle();
    assert_eq!((g.disk("A"), g.disk("C")), before);
    g.edit("C", m(2), Value::Gone);
    g.settle();
    assert_eq!(g.value("A", &m(2)), f(22));
    g.edit("A", m(1), f(13));
    g.settle();
    assert_eq!(g.value("C", &m(1)), f(13));
}

#[test]
fn a_link_this_pc_has_not_allowed_still_asks() {
    let mut g = three();
    g.lead("A");
    g.settle();
    let key = Key::Mod("src:https://example.com/x.jar".into());
    g.edit("A", key.clone(), Value::File { file: "src:https://example.com/x.jar".into(), on: true });
    g.settle();
    assert_eq!(g.value("B", &key), Value::Gone);
    assert_eq!(g.reviews("B")[0].risk, Risk::NewSource);
}

#[test]
fn a_followers_java_setting_is_their_own_until_the_lead_changes_it() {
    let mut g = three();
    let t = |s: &str| Value::Text(s.into());
    g.edit("A", Key::Memory, t("4096"));
    g.java_switch("A", &Key::Memory, true);
    g.settle();
    g.lead("A");
    g.settle();
    g.edit("B", Key::Memory, t("8192"));
    g.settle();
    assert_eq!(g.value("A", &Key::Memory), t("4096"));
    assert_eq!(g.value("B", &Key::Memory), t("8192"));
    g.edit("A", Key::Memory, t("6144"));
    g.settle();
    assert_eq!(g.value("B", &Key::Memory), t("6144"));
}
