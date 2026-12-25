//! One member leads the group (design/friends-sync.md, "One lead"): their
//! changes reach everyone, nobody else's reach anyone. Pure.
//!
//! The relay numbers every choice of who leads (the `era`, an event number).
//! What counts then is a function of the records and of what the group says
//! about each reign, never of a PC's clock or of the order things came in:
//!
//! - A reign's `base` is what its maker had taken in when they read of the
//!   choice. Records in it were made before, by whoever, and go on counting.
//!   Others' records outside it don't, then or after the reign.
//! - A record says the newest era its author knew, so one made after the
//!   reign counts again. An older Hopper doesn't say: the reign's `end`, cut
//!   the same way, tells its later records apart.
//! - On a key the lead changed, everything older is settled: the lead's
//!   change stands whatever was made at the same time.
//!
//! A follower's own change makes no record at all, only a [`Pin`] on their
//! PC, so there is nothing that could go out to the group later. The pin goes
//! when the group's value of that mod moves on, or when the player sends it.

use super::digest;
use super::engine::Engine;
use super::local;
use super::model::{Change, Dot, Key, MemberId, Seen, Value, Why};
use super::plan::Step;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One time a member led the group, as the PCs tell each other.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reign {
    pub lead: MemberId,
    /// What was taken in when it began. None: not heard yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<Seen>,
    /// The same for when it ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<Seen>,
    /// The number of the choice that ended it, as far as known; 0: none yet.
    #[serde(skip_serializing_if = "is_zero")]
    pub until: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// The earlier of two numbers where 0 is "not known".
fn earlier(a: u64, b: u64) -> u64 {
    if a == 0 || b == 0 { a.max(b) } else { a.min(b) }
}

/// Something this PC has differently from the group, on purpose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    /// What the group has, for a key no record of the group is about.
    pub group: Value,
    /// The group's record it was set against: a newer one lands.
    pub by: Option<Dot>,
    /// The player asked to match the group again: the next plan does it.
    pub back: bool,
}

/// Who leads, as the group says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lead {
    /// Empty: everyone's changes count.
    pub lead: MemberId,
    /// The event number of that choice; 0: it was never chosen.
    pub era: u64,
    /// The group's maker, who says what had been taken in by then.
    pub maker: MemberId,
    /// This PC has read every event up to `era`.
    pub caught_up: bool,
}

/// One thing this PC has differently from its group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apart {
    pub key: Key,
    pub here: Value,
    pub group: Value,
}

fn join(have: &mut Option<Seen>, more: &Seen) -> bool {
    let s = have.get_or_insert_with(Seen::default);
    let was = s.clone();
    for (m, n) in &more.0 {
        let e = s.0.entry(m.clone()).or_default();
        *e = (*e).max(*n);
    }
    *s != was
}

impl Engine {
    /// Whether one member leads the group.
    pub fn led(&self) -> bool {
        !self.lead.is_empty()
    }

    /// Whether someone else leads it: changes made here stay here.
    pub fn follows(&self) -> bool {
        self.led() && self.lead != self.me
    }

    /// The group says who leads. No file moves because of it: what the new
    /// rule alone would change here (a question put aside, a friend whose
    /// changes were asked about first) is pinned as it is. Not to be called
    /// while a post is on its way: a change the relay never got is taken back
    /// here. Returns whether anything to save moved.
    pub fn set_lead(&mut self, now: &Lead) -> bool {
        // An older answer than one already read.
        if now.era < self.era {
            return false;
        }
        let was = (self.lead.clone(), self.era);
        if now.era > self.era {
            let before: BTreeSet<(Key, Dot)> = self.lands().into_iter().map(|s| (s.key, s.by)).collect();
            // A lead came and went while this PC was away.
            let missed = !self.led() && now.lead.is_empty();
            if let Some((_, r)) = self.reigns.range_mut(..now.era).next_back() {
                r.until = earlier(r.until, now.era);
            }
            self.lead = now.lead.clone();
            self.era = now.era;
            if self.led() {
                self.at_start = self.seen();
                self.reigns.entry(now.era).or_default().lead = now.lead.clone();
            }
            self.folded.clear();
            if !self.led() {
                // What landed without a question raises none now.
                let landed: Vec<Dot> =
                    self.registers().iter().filter(|(k, r)| self.applied_of(k, &r.winner.now) == r.winner.now).map(|(_, r)| r.winner.dot.clone()).collect();
                self.taken.extend(landed);
            }
            for s in self.lands() {
                if !before.contains(&(s.key.clone(), s.by.clone())) {
                    self.pins.insert(s.key, Pin { group: s.to, by: Some(s.by), back: false });
                }
            }
            if missed {
                let own = self.log.changes.values().map(|(c, _)| c).filter(|c| self.unsent_before(c, now.era)).cloned().collect();
                self.set_aside(own);
            }
        }
        let mut moved = was != (self.lead.clone(), self.era);
        if now.caught_up && self.era > self.stated {
            let maker = now.maker == self.me;
            let seen = self.seen();
            if let Some(r) = self.reigns.get_mut(&self.era)
                && (maker || (r.lead == self.me && r.base.is_none()))
            {
                join(&mut r.base, &seen);
            }
            if let Some((_, r)) = self.reigns.range_mut(..self.era).next_back()
                && (maker || (r.lead == self.me && r.end.is_none()))
            {
                join(&mut r.end, &seen);
            }
            self.stated = self.era;
            self.folded.clear();
            moved = true;
        }
        if moved {
            self.settle_pins();
        }
        moved
    }

    /// Takes in what a friend knows of the group's reigns. Said by a few PCs
    /// at most and only ever added to, so every PC ends with the same.
    pub(super) fn learn_reigns(&mut self, theirs: &BTreeMap<u64, Reign>) {
        let mut moved = false;
        for (era, r) in theirs.iter().filter(|(_, r)| !r.lead.is_empty()) {
            let mine = self.reigns.entry(*era).or_insert_with(|| {
                moved = true;
                Reign { lead: r.lead.clone(), ..Default::default() }
            });
            moved |= mine.until != earlier(mine.until, r.until);
            mine.until = earlier(mine.until, r.until);
            for (have, more) in [(&mut mine.base, &r.base), (&mut mine.end, &r.end)] {
                if let Some(more) = more {
                    moved |= have.is_none() | join(have, more);
                }
            }
        }
        if moved {
            self.folded.clear();
        }
    }

    /// Who led when, in the relay's numbers, for what doesn't travel as
    /// records (`configsync::Led`).
    pub fn led_times(&self) -> Vec<crate::configsync::Led> {
        self.reigns
            .iter()
            .map(|(era, r)| {
                let next = self.reigns.range(era + 1..).next().map_or(0, |(n, _)| *n);
                crate::configsync::Led { lead: r.lead.clone(), from: *era, to: earlier(r.until, next) }
            })
            .collect()
    }

    /// Whether a reign leaves `c` out: someone else's change, made while a
    /// member led.
    pub(super) fn left_out(&self, c: &Change) -> bool {
        self.reigns.iter().any(|(era, r)| {
            if c.dot.author == r.lead || c.era > *era || after(c, r) {
                return false;
            }
            // Until the maker's word is here, what this PC had when it read
            // of the choice stands in for it.
            match r.base.as_ref().or((*era == self.era).then_some(&self.at_start)) {
                Some(base) => !base.covers(&c.dot),
                None => false,
            }
        })
    }

    /// Whether `c` was made by the lead of its time: it lands like any change
    /// of a lead's, without a question, also after they stopped leading.
    pub(super) fn made_as_lead(&self, c: &Change) -> bool {
        self.reigns.get(&c.era).is_some_and(|r| r.lead == c.dot.author)
    }

    /// The records that count: not left out, and not older than a lead's
    /// change of the same key.
    pub(super) fn counted(&self) -> Vec<&Change> {
        let all = self.log.changes.values().map(|(c, _)| c);
        if self.reigns.is_empty() {
            return all.collect();
        }
        let mut led: BTreeMap<&Key, u64> = BTreeMap::new();
        for c in self.log.changes.values().map(|(c, _)| c).filter(|c| self.made_as_lead(c) && !self.left_out(c)) {
            let e = led.entry(&c.key).or_default();
            *e = (*e).max(c.era);
        }
        all.filter(|c| !self.left_out(c) && led.get(&c.key).is_none_or(|e| c.era >= *e || after(c, &self.reigns[e]))).collect()
    }

    /// An own change the relay hasn't taken, made before `era`.
    fn unsent_before(&self, c: &Change, era: u64) -> bool {
        c.dot.author == self.me && c.dot.n > self.posted && c.era < era
    }

    /// An own change made before this PC knew of the lead, kept back until the
    /// group says what was there before: then it goes out or is taken back.
    pub(super) fn waits_for_word(&self, c: &Change) -> bool {
        self.follows() && self.unsent_before(c, self.era) && self.reigns.get(&self.era).is_none_or(|r| r.base.is_none())
    }

    /// Pins `key` at `now`, a change a follower makes to their own copy.
    pub(super) fn pin(&mut self, key: &Key, now: &Value) {
        let winner = self.registers().get(key).map(|r| (r.winner.now.clone(), r.winner.dot.clone()));
        let (group, by) = match winner {
            Some((v, d)) => (v, Some(d)),
            None => (self.pins.get(key).map_or_else(|| self.applied_of(key, now), |p| p.group.clone()), None),
        };
        if group == *now {
            self.pins.remove(key);
        } else {
            self.pins.insert(key.clone(), Pin { group, by, back: false });
        }
    }

    /// Whether `key` stays as this PC has it, against the record `by`.
    pub(super) fn pinned(&self, key: &Key, by: &Dot) -> bool {
        self.pins.get(key).is_some_and(|p| !p.back && p.by.as_ref() == Some(by))
    }

    /// What the group has for a pinned key.
    fn pin_group(&self, key: &Key, pin: &Pin) -> Value {
        self.registers().get(key).map_or_else(|| pin.group.clone(), |r| r.winner.now.clone())
    }

    /// The steps back to the group's value where no record says it.
    pub(super) fn pins_back(&self) -> Vec<Step> {
        let regs = self.registers();
        self.pins
            .iter()
            .filter(|(k, p)| p.back && !regs.contains_key(k))
            .map(|(key, p)| Step {
                key: key.clone(),
                from: self.applied_of(key, &p.group),
                to: p.group.clone(),
                by: Dot { author: self.me.clone(), n: 0 },
                name: self.name.clone(),
                why: Why::Player,
            })
            .filter(|s| s.from != s.to)
            .collect()
    }

    /// The value a done step put on this PC.
    pub fn step_value(&self, key: &Key, by: &Dot) -> Option<Value> {
        match by.n {
            0 => self.pins.get(key).map(|p| p.group.clone()),
            // The register's say, for a key put back to what it was before a
            // pack move that lost ([`register::put_back`]).
            _ => (self.registers().get(key).filter(|r| r.winner.dot == *by).map(|r| r.winner.now.clone()))
                .or_else(|| self.log.changes.get(by).map(|(c, _)| c.now.clone())),
        }
    }

    /// After new records or reigns: what this PC has from a change that is
    /// left out, and pins that say nothing any more.
    pub(super) fn settle_pins(&mut self) {
        if self.reigns.is_empty() && self.pins.is_empty() {
            return;
        }
        let out = self.log.changes.values().map(|(c, _)| c).filter(|c| self.left_out(c)).cloned().collect();
        self.set_aside(out);
        let done: Vec<Key> = self.pins.iter().filter(|(k, p)| self.pin_group(k, p) == self.applied_of(k, &p.group)).map(|(k, _)| k.clone()).collect();
        for k in done {
            self.pins.remove(&k);
        }
    }

    /// `out` doesn't count. Own changes the relay never got go as if they
    /// weren't made, so they can never reach the group later. Where this PC
    /// still has one of them: its own stays as a pin unless the group's
    /// version was made without it (then that one lands), a friend's goes.
    fn set_aside(&mut self, out: Vec<Change>) {
        for c in &out {
            if c.dot.author == self.me && c.dot.n > self.posted {
                self.log.changes.remove(&c.dot);
            }
        }
        let mut by_key: BTreeMap<&Key, Vec<&Change>> = BTreeMap::new();
        for c in &out {
            by_key.entry(&c.key).or_default().push(c);
        }
        let regs = self.registers();
        for (key, mut list) in by_key {
            list.sort_by_key(|c| (c.lamport, &c.dot));
            let winner = regs.get(key).map(|r| &r.winner);
            let group = winner.map_or_else(|| list[0].was.clone(), |w| w.now.clone());
            let knew = |c: &Change| winner.is_none_or(|w| c.seen.covers(&w.dot));
            let by = winner.map(|w| w.dot.clone());
            if let Some(p) = self.pins.get_mut(key) {
                // Set against one of these: against what is under it now.
                if let Some(c) = list.iter().find(|c| p.by.as_ref() == Some(&c.dot)) {
                    (p.group, p.by) = (group, by.filter(|_| knew(c)));
                }
                continue;
            }
            let Some(here) = self.applied.get(key) else { continue };
            let Some(c) = list.iter().rev().find(|c| c.now == *here) else { continue };
            let own = c.dot.author == self.me && knew(c);
            if own || winner.is_none() {
                self.pins.insert(key.clone(), Pin { group, by, back: !own });
            }
        }
    }

    /// The keys never compared with a friend's: kept only here, or pinned.
    pub(super) fn uncompared(&self) -> BTreeSet<Key> {
        self.kept_here.iter().chain(self.pins.keys()).cloned().collect()
    }

    /// What this PC has differently from the group and keeps: the pins, and
    /// for a follower the mods the lead's list has otherwise though no change
    /// was ever made to them. In key order.
    pub fn apart(&self) -> Vec<Apart> {
        let mut out: Vec<Apart> = self
            .pins
            .iter()
            .filter(|(_, p)| !p.back)
            .map(|(key, p)| {
                let group = self.pin_group(key, p);
                Apart { key: key.clone(), here: self.applied_of(key, &group), group }
            })
            .collect();
        out.extend(self.unlike_lead().into_iter().map(|r| Apart { key: r.key, here: r.mine, group: r.theirs }));
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }

    fn unlike_lead(&self) -> Vec<digest::Row> {
        if !self.follows() {
            return Vec::new();
        }
        let Some(m) = self.members.get(&self.lead) else { return Vec::new() };
        let mine = digest::entries(&self.applied, &self.uncompared());
        match self.states.get(&self.lead) {
            Some((h, list)) if *h == m.state_hash && self.comparable(m, &digest::hash(&mine), &self.hash(), self.settled()) => {
                digest::rows(&mine, list, &self.explained()).into_iter().filter(|r| !local::same(&r.mine, &r.theirs)).collect()
            }
            _ => Vec::new(),
        }
    }

    /// "Match the lead": puts these keys back to the group's value with the
    /// next plan.
    pub fn match_group(&mut self, keys: &[Key]) {
        for r in self.unlike_lead() {
            if keys.contains(&r.key) {
                self.pins.insert(r.key, Pin { group: r.theirs, by: None, back: true });
            }
        }
        for k in keys {
            if let Some(p) = self.pins.get_mut(k) {
                p.back = true;
            }
            self.retry.remove(k);
        }
    }
}

/// An older Hopper's record from after the reign `r`.
fn after(c: &Change, r: &Reign) -> bool {
    c.era == 0 && r.end.as_ref().is_some_and(|e| !e.covers(&c.dot))
}

#[cfg(test)]
mod tests {
    use super::super::model::{Arrival, Edit};
    use super::super::store;
    use super::*;

    fn k(n: u64) -> Key {
        Key::Mod(format!("cf:{n}"))
    }

    fn on(n: u64) -> Value {
        Value::File { file: format!("cf:{n}"), on: true }
    }

    fn pc(name: &str) -> Engine {
        let mut e = Engine::new("pack", name, name);
        e.applied.insert(k(1), on(11));
        e
    }

    fn edit(e: &mut Engine, key: Key, now: Value) {
        e.record(Edit { key: key.clone(), now: now.clone(), why: Why::Player, batch: String::new() }, 0);
        e.applied.insert(key, now);
    }

    fn tell(from: &Engine, to: &mut Engine) {
        to.ingest(&from.me, from.unacked_by(&to.me), from.my_status(), Arrival { seq: 1, at: 1 });
    }

    fn apply(e: &mut Engine) {
        for s in e.plan().steps {
            let r = super::super::apply::StepResult { key: s.key, by: s.by, outcome: super::super::apply::Outcome::Done };
            e.applied(&super::super::apply::ApplyReport { results: vec![r] });
        }
    }

    fn led_by(who: &str, era: u64) -> Lead {
        Lead { lead: who.into(), era, maker: "a".into(), caught_up: true }
    }

    /// An older Hopper's change that landed before this PC heard of the lead
    /// goes again, also of a mod no other record is about.
    #[test]
    fn what_came_in_before_the_word_arrived_is_given_back() {
        let (mut a, mut b, mut c) = (pc("a"), pc("b"), pc("c"));
        a.set_lead(&led_by("a", 5));
        edit(&mut b, k(1), on(12));
        edit(&mut b, k(9), on(91));
        tell(&b, &mut c);
        apply(&mut c);
        assert_eq!(c.applied[&k(9)], on(91));
        tell(&a, &mut c);
        let mut c = store::decode(&store::encode(&c), "pack").unwrap();
        apply(&mut c);
        assert_eq!(c.applied[&k(9)], Value::Gone);
        assert_eq!(c.applied[&k(1)], on(11));
        assert!(c.pins.is_empty() && c.lands().is_empty());
    }

    #[test]
    fn an_older_answer_about_the_group_changes_nothing() {
        let mut b = pc("b");
        assert!(b.set_lead(&led_by("a", 5)));
        assert!(!b.set_lead(&Lead::default()), "a service without leads");
        assert!(!b.set_lead(&led_by("b", 4)));
        assert!(!b.set_lead(&led_by("a", 5)));
        assert_eq!((b.lead.as_str(), b.era), ("a", 5));
    }

    /// A change made before this PC heard of the lead waits for the word on
    /// what was there before, and then never goes out.
    #[test]
    fn an_unsent_change_is_held_and_then_taken_back() {
        let (mut a, mut b) = (pc("a"), pc("b"));
        edit(&mut b, k(1), on(12));
        assert_eq!(b.unacked_by("a").len(), 1);
        b.set_lead(&led_by("a", 5));
        assert!(b.unacked_by("a").is_empty());
        a.set_lead(&led_by("a", 5));
        tell(&a, &mut b);
        assert!(b.log.changes.is_empty());
        assert_eq!(b.apart(), [Apart { key: k(1), here: on(12), group: on(11) }]);
        // Its number is free again: nobody ever saw it.
        b.set_lead(&led_by("", 6));
        edit(&mut b, k(2), on(21));
        assert_eq!(b.unacked_by("a")[0].dot.n, 1);
        assert_eq!(b.unacked_by("a")[0].era, 6);
    }

    /// A change the relay has is not taken back: its number is used.
    #[test]
    fn a_sent_change_keeps_its_number_across_a_restart() {
        let mut b = pc("b");
        edit(&mut b, k(1), on(12));
        for o in b.outbox(&["a".to_string()], &Default::default(), 0) {
            b.sent(&o);
        }
        let mut b = store::decode(&store::encode(&b), "pack").unwrap();
        assert_eq!(b.posted, 1);
        b.set_lead(&led_by("a", 5));
        let mut a = pc("a");
        a.set_lead(&led_by("a", 5));
        tell(&a, &mut b);
        assert_eq!(b.log.changes.len(), 1);
        assert_eq!(b.apart().len(), 1);
    }

    /// The saved state of a Hopper from before leads loads, and its records
    /// count as sent.
    #[test]
    fn an_older_saved_state_loads() {
        let mut b = pc("b");
        edit(&mut b, k(1), on(12));
        let mut v: serde_json::Value = serde_json::from_slice(&store::encode(&b)).unwrap();
        for f in ["lead", "era", "reigns", "at_start", "stated", "pins", "posted"] {
            v.as_object_mut().unwrap().remove(f).unwrap();
        }
        let b = store::decode(&serde_json::to_vec(&v).unwrap(), "pack").unwrap();
        assert_eq!((b.posted, b.era, b.led()), (1, 0, false));
    }

    /// Without a lead nothing new goes over the wire, so older Hoppers see
    /// what they always saw.
    #[test]
    fn the_wire_is_as_before_until_someone_leads() {
        let mut b = pc("b");
        edit(&mut b, k(1), on(12));
        let c = serde_json::to_value(&b.unacked_by("a")[0]).unwrap();
        assert!(c.get("era").is_none());
        assert!(serde_json::to_value(b.my_status()).unwrap().get("reigns").is_none());
    }
}
