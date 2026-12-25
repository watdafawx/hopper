//! What this PC sent its friends lately, who has it, and how a change reads
//! in one line (the sync chip).

use super::cards::{What, what_between};
use super::engine::Engine;
use super::model::{Change, Dot, Key, Value};
use crate::groupkey::loader_label;
use std::collections::{BTreeMap, BTreeSet};

/// Changes made this close together are one send. A save in the app is
/// recorded one change at a time, so the records alone don't say.
const ONE_SEND_SECS: u64 = 10 * 60;

/// One lot of this PC's changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    /// Relay time of this PC's last contact before the latest of them.
    pub at: u64,
    /// What they came to: one per key, oldest first.
    pub changes: Vec<Change>,
    /// The highest record number in it.
    pub last: u64,
}

/// Where a friend is with a send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Has {
    Yes,
    /// Their PC has it and puts it in once the game closes.
    GameRunning,
    /// Their PC has it and is still putting it in.
    Taking,
    NotYet,
}

impl Engine {
    /// This PC's last `limit` sends, newest first. A send that was taken back
    /// within itself (a mod added and removed again) is not one. A send also
    /// ends where a friend's copy of this PC's changes does, so no row mixes
    /// what they have with what they don't. What a friend has changed since
    /// (they moved the pack back) is no longer this PC's doing and drops out.
    pub fn sends(&self, limit: usize) -> Vec<Sent> {
        // Ordered by record number: the log is keyed by (author, n).
        let mine: Vec<&Change> =
            self.log.changes.values().map(|(c, _)| c).filter(|c| c.dot.author == self.me && !matches!(c.key, Key::Unknown(_))).collect();
        let mut taken_over: BTreeMap<&Key, u64> = BTreeMap::new();
        for (c, _) in self.log.changes.values().filter(|(c, _)| c.dot.author != self.me) {
            if let Some(&n) = c.seen.0.get(&self.me) {
                let last = taken_over.entry(&c.key).or_default();
                *last = n.max(*last);
            }
        }
        let marks: BTreeSet<u64> = self.members.values().filter_map(|m| m.seen.0.get(&self.me).copied()).collect();
        let mut out = Vec::new();
        let mut end = mine.len();
        while end > 0 && out.len() < limit {
            let mut start = end - 1;
            while start > 0 && !marks.contains(&mine[start - 1].dot.n) && mine[start].online_at.saturating_sub(mine[start - 1].online_at) <= ONE_SEND_SECS {
                start -= 1;
            }
            let mut changes = net(&mine[start..end]);
            changes.retain(|c| taken_over.get(&c.key).is_none_or(|n| c.dot.n > *n));
            if !changes.is_empty() {
                out.push(Sent { at: mine[end - 1].online_at, last: mine[end - 1].dot.n, changes });
            }
            end = start;
        }
        out
    }

    /// Where `member` is with `sent`, as far as their last status says. Never
    /// `Yes` while anything still waits on their PC.
    pub fn has(&self, member: &str, sent: &Sent) -> Has {
        let last = Dot { author: self.me.clone(), n: sent.last };
        match self.members.get(member) {
            Some(m) if m.seen.covers(&last) && !self.outdated.contains(member) => {
                if m.settled {
                    Has::Yes
                } else if m.game_running {
                    Has::GameRunning
                } else {
                    Has::Taking
                }
            }
            _ => Has::NotYet,
        }
    }
}

/// One change per key: from what the first had to what the last made.
fn net(run: &[&Change]) -> Vec<Change> {
    let mut out: Vec<(Change, usize)> = Vec::new();
    for c in run {
        match out.iter_mut().find(|(o, _)| o.key == c.key) {
            Some((o, n)) => {
                let was = std::mem::take(&mut o.was);
                *o = (*c).clone();
                o.was = was;
                *n += 1;
            }
            None => out.push(((*c).clone(), 1)),
        }
    }
    out.into_iter().filter(|(c, n)| *n == 1 || c.was != c.now).map(|(c, _)| c).collect()
}

/// "NeoForge 21.1.268 → 21.1.250"; the new one alone for another loader.
fn loader_move(was: &Value, now: &Value) -> String {
    let (Value::Text(now), was) = (now, was) else { return "Mod loader".to_string() };
    let new = loader_label(now);
    match was {
        Value::Text(was) if !was.is_empty() => {
            let old = loader_label(was);
            match new.split_once(' ') {
                Some((kind, ver)) if old.split_once(' ').is_some_and(|(k, _)| k == kind) => format!("{old} → {ver}"),
                _ => new,
            }
        }
        _ => new,
    }
}

fn version_move(what: &str, was: &Value, now: &Value) -> String {
    match (was, now) {
        (Value::Text(a), Value::Text(b)) if !a.is_empty() => format!("{what} {a} → {b}"),
        (_, Value::Text(b)) => format!("{what} {b}"),
        _ => what.to_string(),
    }
}

/// The three Java settings' names, as the player knows them.
fn java_name(key: &Key) -> Option<&'static str> {
    match key {
        Key::JvmArgs => Some("Java arguments"),
        Key::Memory => Some("memory"),
        Key::Java => Some("Java version"),
        _ => None,
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// A change still to come in: "Add Jade", "NeoForge 21.1.268 → 21.1.250".
/// `name` is the mod's, used for a mod or a lock.
pub fn say_coming(key: &Key, from: &Value, to: &Value, name: &str) -> String {
    match key {
        Key::Mod(_) => {
            let verb = match what_between(from, to) {
                What::Added => "Add",
                What::Removed => "Remove",
                What::Updated => "Update",
                What::TurnedOff => "Turn off",
                What::TurnedOn => "Turn on",
                What::Differs | What::Other => "Change",
            };
            format!("{verb} {name}")
        }
        Key::Lock(_) if *to == Value::Gone => format!("Unlock {name}"),
        Key::Lock(_) => format!("Lock {name}"),
        Key::Loader => loader_move(from, to),
        // The record names a pack version by its site ids ("cf:925200/10130060"),
        // which mean nothing to a player.
        Key::Pack => "Update the pack".to_string(),
        Key::Game => version_move("Minecraft", from, to),
        k => java_name(k).map_or_else(|| "A setting".to_string(), capital),
    }
}

/// One line for a send: "Added Jade and 2 more, NeoForge 21.1.268 → 21.1.250".
pub fn say_sent(changes: &[Change], name: &dyn Fn(&Change) -> String) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mods: Vec<&Change> = changes.iter().filter(|c| matches!(c.key, Key::Mod(_))).collect();
    if let Some(first) = mods.first() {
        let what = what_between(&first.was, &first.now);
        let what = if mods.iter().all(|c| what_between(&c.was, &c.now) == what) { what } else { What::Other };
        let verb = match what {
            What::Added => "Added",
            What::Removed => "Removed",
            What::Updated => "Updated",
            What::TurnedOff => "Turned off",
            What::TurnedOn => "Turned on",
            What::Differs | What::Other => "Changed",
        };
        let more = if mods.len() > 1 { format!(" and {} more", mods.len() - 1) } else { String::new() };
        parts.push(format!("{verb} {}{more}", name(first)));
    }
    if changes.iter().any(|c| c.key == Key::Pack) {
        parts.push("Updated the pack".to_string());
    }
    for key in [Key::Loader, Key::Game] {
        if let Some(c) = changes.iter().find(|c| c.key == key) {
            parts.push(say_coming(&c.key, &c.was, &c.now, ""));
        }
    }
    let java: Vec<&str> = Key::JAVA.iter().filter(|k| changes.iter().any(|c| c.key == **k)).filter_map(java_name).collect();
    if let [rest @ .., last] = java.as_slice() {
        parts.push(capital(&if rest.is_empty() { last.to_string() } else { format!("{} and {last}", rest.join(", ")) }));
    }
    // Locks alone; beside other changes they are not worth the room.
    if parts.is_empty()
        && let Some(c) = changes.iter().find(|c| matches!(c.key, Key::Lock(_)))
    {
        let verb = if c.now == Value::Gone { "Unlocked" } else { "Locked" };
        parts.push(format!("{verb} {}", name(c)));
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synccore::model::{Edit, Why};
    use crate::synccore::wire::MemberStatus;

    fn file(f: &str) -> Value {
        Value::File { file: f.into(), on: true }
    }

    fn mk(id: &str) -> Key {
        Key::Mod(id.into())
    }

    fn me() -> Engine {
        Engine::new("copy", "me", "Me")
    }

    fn make(e: &mut Engine, key: Key, now: Value, at: u64) {
        e.record(Edit { key: key.clone(), now: now.clone(), why: Why::Player, batch: String::new() }, at);
        e.applied.insert(key, now);
    }

    fn name(c: &Change) -> String {
        match &c.key {
            Key::Mod(id) | Key::Lock(id) => id.clone(),
            _ => String::new(),
        }
    }

    #[test]
    fn changes_made_together_are_one_send_newest_first() {
        let mut e = me();
        e.applied.insert(Key::Loader, Value::Text("neoforge-21.1.268".into()));
        make(&mut e, mk("jade"), file("jade-1.jar"), 1_000);
        make(&mut e, mk("jei"), file("jei-1.jar"), 1_100);
        make(&mut e, Key::Loader, Value::Text("neoforge-21.1.250".into()), 5_000);
        let sends = e.sends(3);
        assert_eq!(sends.len(), 2);
        assert_eq!((sends[0].at, say_sent(&sends[0].changes, &name)), (5_000, "NeoForge 21.1.268 → 21.1.250".into()));
        assert_eq!(say_sent(&sends[1].changes, &name), "Added jade and 1 more");
        assert_eq!(e.sends(1).len(), 1);
    }

    #[test]
    fn a_send_ends_where_a_friends_copy_does() {
        let mut e = me();
        make(&mut e, mk("jade"), file("jade-1.jar"), 1_000);
        make(&mut e, mk("jei"), file("jei-1.jar"), 1_001);
        let mut mia = MemberStatus { member: "mia".into(), settled: true, ..MemberStatus::default() };
        mia.seen.0.insert("me".into(), 2);
        e.members.insert("mia".into(), mia);
        make(&mut e, mk("jei"), Value::Gone, 1_002);
        let sends = e.sends(3);
        assert_eq!(sends.len(), 2);
        assert_eq!((say_sent(&sends[0].changes, &name), e.has("mia", &sends[0])), ("Removed jei".into(), Has::NotYet));
        assert_eq!((say_sent(&sends[1].changes, &name), e.has("mia", &sends[1])), ("Added jade and 1 more".into(), Has::Yes));
    }

    #[test]
    fn what_a_friend_changed_since_is_not_a_send_any_more() {
        let mut e = me();
        make(&mut e, mk("jei"), file("jei-1.jar"), 1_000);
        make(&mut e, Key::Pack, Value::Text("cf:9/200".into()), 9_000);
        make(&mut e, mk("jade"), file("jade-2.jar"), 9_001);
        // Mia had both when she moved the pack back; jade she left alone.
        let mut seen = crate::synccore::Seen::default();
        seen.0.insert("me".into(), 3);
        let back = Change { dot: Dot { author: "mia".into(), n: 1 }, name: "Mia".into(), seen, was: Value::Text("cf:9/200".into()), now: Value::Text("cf:9/100".into()), ..e.sends(1)[0].changes[0].clone() };
        e.log.changes.insert(back.dot.clone(), (back.clone(), None));
        assert_eq!(e.sends(3).iter().map(|s| say_sent(&s.changes, &name)).collect::<Vec<_>>(), ["Added jade", "Added jei"]);
        // Jade too: the older send is the newest left.
        let jade = Change { dot: Dot { author: "mia".into(), n: 2 }, key: mk("jade"), was: file("jade-2.jar"), now: Value::Gone, ..back };
        e.log.changes.insert(jade.dot.clone(), (jade, None));
        assert_eq!(e.sends(3).iter().map(|s| say_sent(&s.changes, &name)).collect::<Vec<_>>(), ["Added jei"]);
        // Changed here again after hers: this PC's again.
        make(&mut e, mk("jade"), file("jade-3.jar"), 20_000);
        assert!(say_sent(&e.sends(1)[0].changes, &name).ends_with("jade"));
    }

    #[test]
    fn a_change_taken_back_in_the_same_send_is_not_shown() {
        let mut e = me();
        make(&mut e, mk("jade"), file("jade-1.jar"), 1_000);
        make(&mut e, mk("jade"), Value::Gone, 1_010);
        assert!(e.sends(3).is_empty());
        // Updated twice reads as one update, from where it started.
        e.applied.insert(mk("jei"), file("jei-1.jar"));
        make(&mut e, mk("jei"), file("jei-2.jar"), 9_000);
        make(&mut e, mk("jei"), file("jei-3.jar"), 9_010);
        let s = &e.sends(3)[0];
        assert_eq!((s.changes[0].was.clone(), say_sent(&s.changes, &name)), (file("jei-1.jar"), "Updated jei".into()));
    }

    #[test]
    fn java_settings_share_one_part_of_the_line() {
        let mut e = me();
        e.shared.extend(Key::JAVA);
        make(&mut e, Key::JvmArgs, Value::Text("-XX:+UseZGC".into()), 1_000);
        make(&mut e, Key::Java, Value::Text("graalvm 25".into()), 1_001);
        assert_eq!(say_sent(&e.sends(1)[0].changes, &name), "Java arguments and Java version");
    }

    /// A pack version travels as site ids ("cf:925200/10130060"): the line
    /// never shows them.
    #[test]
    fn a_pack_update_reads_as_words_not_ids() {
        let (from, to) = (Value::Text("cf:925200/9431424".into()), Value::Text("cf:925200/10130060".into()));
        assert_eq!(say_coming(&Key::Pack, &from, &to, "RIG"), "Update the pack");
        let mut e = me();
        make(&mut e, Key::Pack, to.clone(), 1_000);
        make(&mut e, mk("jade"), file("jade-1.jar"), 1_000);
        let lines: Vec<String> = e.sends(5).iter().map(|s| say_sent(&s.changes, &name)).collect();
        assert!(lines.iter().any(|l| l.contains("Updated the pack")) && lines.iter().all(|l| !l.contains("cf:")), "{lines:?}");
    }

    #[test]
    fn a_friend_has_it_only_when_nothing_waits_on_their_pc() {
        let mut e = me();
        make(&mut e, mk("jade"), file("jade-1.jar"), 1_000);
        let sent = e.sends(1).remove(0);
        assert_eq!(e.has("mia", &sent), Has::NotYet);
        let mut mia = MemberStatus { member: "mia".into(), ..MemberStatus::default() };
        e.members.insert("mia".into(), mia.clone());
        assert_eq!(e.has("mia", &sent), Has::NotYet);
        mia.seen.0.insert("me".into(), sent.last);
        e.members.insert("mia".into(), mia.clone());
        assert_eq!(e.has("mia", &sent), Has::Taking);
        mia.game_running = true;
        e.members.insert("mia".into(), mia.clone());
        assert_eq!(e.has("mia", &sent), Has::GameRunning);
        mia.settled = true;
        e.members.insert("mia".into(), mia);
        assert_eq!(e.has("mia", &sent), Has::Yes);
        e.outdated.insert("mia".into());
        assert_eq!(e.has("mia", &sent), Has::NotYet);
    }

    #[test]
    fn a_change_to_come_is_worded_as_an_order() {
        assert_eq!(say_coming(&mk("x"), &Value::Gone, &file("x.jar"), "Jade"), "Add Jade");
        assert_eq!(say_coming(&mk("x"), &file("x.jar"), &Value::Gone, "Jade"), "Remove Jade");
        assert_eq!(say_coming(&Key::Memory, &Value::Gone, &Value::Text("auto".into()), ""), "Memory");
        let text = |s: &str| Value::Text(s.into());
        assert_eq!(say_coming(&Key::Loader, &text("forge-47.2.0"), &text("neoforge-21.1.250"), ""), "NeoForge 21.1.250");
        assert_eq!(say_coming(&Key::Game, &text("1.21.1"), &text("1.21.4"), ""), "Minecraft 1.21.1 → 1.21.4");
    }
}
