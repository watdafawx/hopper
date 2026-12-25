//! An in-memory friends group for the scenario tests
//! (`tests/sync_scenarios/`): one [`Engine`] per person, a fake mods folder
//! each, and a relay that keeps only the newest event per sender and key,
//! with its per-sender queue limit and body cap. Relay time moves only with
//! [`Group::advance`]; nothing sleeps.
//!
//! People are named by a short string ("A", "B"), which is also their
//! member id and shown name. Built in P3 (engine) and P4 (relay limits).
//!
//! Events carry real wire bodies (`wire::encode`, in parts over the cap),
//! so size limits, part sets, hashes and version refusals are the real
//! ones. The relay is [`SimRelay`]: one event per (recipient, sender), the
//! newest replacing the older (every event is cumulative, so nothing is
//! lost), with a body cap and an up/down switch. A new event replaces the
//! sender's whole slot (the app deletes its old part keys when it posts).
//! The engine models one copy; more copies of a group are only names that
//! travel in the packet (`share_copy`), enough to show that they all arrive
//! in one event.

use super::apply::{self, Fetch, FetchError, Fs, Outcome, RealFs};
use super::engine::{Answer, Engine, Review, Status};
use super::gate::Trust;
use super::lead::Lead;
use super::local::{self, Drift, Snapshot};
use super::model::{Arrival, Change, ConfigMode, Dot, Edit, Key, PackMode, Seen, Value, Why};
use super::plan::{PackPlan, Step, Wait};
use super::store;
use super::wire::{self, Body, MemberStatus, Packet, RelayLimits, RelayQueue, WireError, WIRE_VERSION};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Relay time when a group starts (so "never online" is 0, never "now").
const START: u64 = 1_000_000;

/// One History row as a person's History would show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRow {
    pub key: Key,
    /// "Removed by A".
    pub says: String,
    /// Who made it.
    pub by: String,
}

/// What one sender has for one recipient on the relay: the bodies of its
/// newest packet (one, or the parts of a big one).
#[derive(Clone, Debug)]
pub struct Event {
    pub seq: u64,
    /// Relay time it was posted.
    pub at: u64,
    pub from: String,
    pub queue: RelayQueue,
}

/// The group's relay key for a sender's event.
const GROUP: &str = "group";

/// Something the relay tells a PC besides records.
#[derive(Clone, Debug)]
enum Notice {
    Removed { by: String },
    Deleted { by: String },
    Told(String),
}

/// Who leads, as the relay has it (the first member made the group).
#[derive(Clone, Debug, Default)]
struct Leads {
    maker: String,
    lead: String,
    seq: u64,
}

/// The relay between the PCs.
#[derive(Default)]
pub struct SimRelay {
    pub seq: u64,
    /// The newest event per (recipient, sender).
    pub events: BTreeMap<(String, String), Event>,
    notices: BTreeMap<String, Vec<Notice>>,
    leads: Leads,
    pub limits: RelayLimits,
    /// Nobody can post or read.
    pub down: bool,
}

impl SimRelay {
    /// Stores `bodies` as the sender's event for this recipient, replacing
    /// its older one. Refused (`false`) while the relay is down or when a
    /// body is over the cap; the sender keeps its older event then.
    pub fn post(&mut self, to: &str, from: &str, at: u64, bodies: &[String]) -> bool {
        if self.down {
            return false;
        }
        let mut queue = RelayQueue::default();
        for (i, body) in bodies.iter().enumerate() {
            if !queue.put(&wire::part_key(GROUP, i, bodies.len()), body.clone(), &self.limits) {
                return false;
            }
        }
        self.seq += 1;
        let event = Event { seq: self.seq, at, from: from.to_string(), queue };
        self.events.insert((to.to_string(), from.to_string()), event);
        true
    }

    /// Takes everything waiting for `to`, in `order` (senders named first
    /// come first), else by sender name.
    pub fn take(&mut self, to: &str, order: Option<&[String]>) -> Vec<Event> {
        let mut froms: Vec<String> =
            self.events.keys().filter(|(t, _)| t == to).map(|(_, f)| f.clone()).collect();
        if let Some(order) = order {
            froms.sort_by_key(|f| order.iter().position(|o| o == f).unwrap_or(usize::MAX));
        }
        froms.into_iter().filter_map(|f| self.events.remove(&(to.to_string(), f))).collect()
    }
}

/// One person's PC.
struct Pc {
    engine: Engine,
    disk: BTreeMap<Key, Value>,
    online: bool,
    /// Relay time it went offline.
    offline_since: u64,
    /// It has talked to the relay at least once (a joiner hasn't yet).
    ever_contacted: bool,
    following: bool,
    /// Only stored: nothing may read a PC clock (that is the point of the test).
    #[allow(dead_code)]
    skew: i64,
    push_by_hand: bool,
    push_pending: bool,
    /// The instance can't be read (folder locked).
    unreadable: bool,
    /// The group's copies this PC has (the engine models "pack").
    copies: BTreeSet<String>,
    /// The wire version it sends.
    wire_version: u8,
    only_here: BTreeSet<Key>,
    notes: Vec<String>,
    told_loader: BTreeSet<Dot>,
    /// Came back from a long absence: counts what arrives for a summary.
    returning: bool,
    away: BTreeMap<String, usize>,
    order: Option<Vec<String>>,
    settings: BTreeMap<(String, String), String>,
    settings_read: usize,
    worlds: BTreeSet<String>,
    /// The instance's name; renaming it changes nothing in sync.
    #[allow(dead_code)]
    instance: String,
    /// A real scratch folder: the PC's instance, so `apply::run` swaps real
    /// files (removed when the group is dropped).
    root: PathBuf,
    /// Config files changed on this PC (never shared).
    configs: BTreeSet<String>,
    /// The next download of a key ends like this (once).
    fail: BTreeMap<Key, Outcome>,
    /// Downloads tried per key.
    tries: BTreeMap<Key, usize>,
    /// The PC dies after this many file swaps of its next apply.
    crash_after: Option<usize>,
    /// Died mid-apply: nothing runs until `Group::recover_apply`.
    crashed: bool,
    /// The keys each apply run landed, in order.
    runs: Vec<Vec<Key>>,
    /// It has read every event up to this number.
    cursor: u64,
    /// Its pack update runs: what it had seen when the player pressed Update.
    updating: Option<Seen>,
    /// It read the group since it came online: it posts nothing before.
    read_group: bool,
    /// Who leads, as it read it last (`slow_group`: it reads no newer answer).
    leads: Leads,
    slow_group: bool,
}

impl Pc {
    fn snapshot(&self) -> Snapshot {
        Snapshot { values: self.disk.clone(), unreadable: self.unreadable, ..Default::default() }
    }

    /// The register hash of everything this PC holds.
    fn hash(&self) -> String {
        self.engine.hash()
    }

    /// The packet to a member: `body`, the status, and one empty entry for
    /// each more copy (they all ride in the one event).
    fn packet(&self, body: Body, status: MemberStatus) -> Packet {
        let hash = self.hash();
        let mut copies = BTreeMap::new();
        for c in self.copies.iter().filter(|c| **c != self.engine.copy) {
            copies.insert(c.clone(), (Body::Tail(Vec::new()), status.clone(), hash.clone()));
        }
        copies.insert(self.engine.copy.clone(), (body, status, hash));
        Packet { version: self.wire_version, from: self.engine.me.clone(), group: GROUP.into(), copies }
    }

    /// This PC's status for a packet to `r`.
    fn status_for(&self, r: &str) -> MemberStatus {
        self.engine.status_for(r, &self.snapshot())
    }

    fn disk_value(&self, key: &Key) -> Value {
        self.disk.get(key).cloned().unwrap_or_default()
    }

    /// Puts a value on disk and records that it was applied.
    fn land(&mut self, key: &Key, value: Value) {
        self.put_files(key, &value);
        self.disk_put(key, value.clone());
        self.engine.applied.insert(key.clone(), value);
    }

    /// The scan's value of `key`. A scan names a mod by what it is now, so a
    /// mod also known by its old text is one entry, not two.
    fn disk_put(&mut self, key: &Key, value: Value) {
        let jar = file_prefix(key);
        self.disk.retain(|k, _| k == key || file_prefix(k) != jar);
        self.disk.insert(key.clone(), value);
    }

    /// The real files of `key` match `value` (a file, or none).
    fn put_files(&self, key: &Key, value: &Value) {
        if !matches!(value, Value::File { .. } | Value::Gone) {
            return;
        }
        let dir = self.root.join(apply::folder_of(key));
        let prefix = file_prefix(key);
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        if let Value::File { file, on } = value {
            let _ = std::fs::create_dir_all(&dir);
            let name = format!("{prefix}{}.jar{}", safe(&jar_text(file)), if *on { "" } else { ".disabled" });
            let _ = std::fs::write(dir.join(name), "jar");
        }
    }

    /// A pack update landed here: its stated config handling, for this PC.
    /// (Pack mods turned off stay off: the sim never resets them.)
    fn pack_moved(&mut self, mode: &PackMode, mine: bool) {
        if (if mine { mode.here } else { mode.friends }) == ConfigMode::Clean {
            self.configs.clear();
        }
    }

    /// Runs the engine's steps through `apply::run` on this PC's real
    /// folder. Returns whether anything landed.
    fn apply_steps(&mut self, steps: Vec<Step>, versions: &BTreeMap<String, SimPack>) -> bool {
        let ships_now = versions.get(self.engine.applied.get(&Key::Pack).map_or("", Value::text)).map(|p| p.mods.clone());
        let fetch = SimFetch {
            ships_now,
            keys: steps
                .iter()
                .filter_map(|s| match &s.to {
                    Value::File { file, .. } => Some((file.clone(), s.key.clone())),
                    _ => None,
                })
                .collect(),
            fail: RefCell::new(std::mem::take(&mut self.fail)),
            tries: RefCell::new(std::mem::take(&mut self.tries)),
        };
        let plan = super::plan::ApplyPlan { steps, waits: Vec::new() };
        let jobs = crate::jobs::Jobs::new(crate::waker::noop());
        let job = jobs.start_quiet("sim apply");
        let cut = self.crash_after.take().map(|n| CutFs { swaps: Cell::new(n), dead: Cell::new(false) });
        let report = match &cut {
            Some(fs) => apply::run_with(fs, &self.root, &plan, &fetch, &job),
            None => apply::run_with(&RealFs, &self.root, &plan, &fetch, &job),
        };
        self.fail = fetch.fail.into_inner();
        self.tries = fetch.tries.into_inner();
        if cut.is_some_and(|fs| fs.dead.get()) {
            // Power gone: nothing was told to the engine.
            self.crashed = true;
            return true;
        }
        self.took(&report, versions)
    }

    /// Takes a report in: the engine, the disk map and a pack update's mode.
    fn took(&mut self, report: &apply::ApplyReport, versions: &BTreeMap<String, SimPack>) -> bool {
        let mut moved = false;
        let mut run = Vec::new();
        let mut dropped = None;
        let old_pack = self.engine.applied.get(&Key::Pack).map_or_else(String::new, |v| v.text().to_string());
        for r in &report.results {
            if r.outcome != Outcome::Done {
                continue;
            }
            let Some(now) = self.engine.step_value(&r.key, &r.by) else { continue };
            let (why, mine) = self.engine.log.changes.get(&r.by).map_or((Why::Player, true), |(c, _)| (c.why.clone(), c.dot.author == self.engine.me));
            self.disk_put(&r.key, now.clone());
            run.push(r.key.clone());
            // The app updates the pack whatever the record's reason (a card's
            // answer states no mode or picks).
            let (mode, picks) = match why {
                Why::PackUpdate { mode, picks, .. } => {
                    self.pack_moved(&mode, mine);
                    (mode, picks)
                }
                _ => Default::default(),
            };
            if r.key == Key::Pack
                && let (Some(old), Some(new)) = (versions.get(&old_pack), versions.get(now.text()))
            {
                dropped = Some(self.pack_landed(old, new, &mode, &picks));
            }
            moved = true;
        }
        self.runs.push(run);
        self.engine.applied(report);
        // The app's tick: what the pack dropped isn't missing.
        if let Some(dropped) = dropped {
            let snap = self.snapshot();
            self.engine.pack_landed(&dropped, &snap);
        }
        moved
    }

    /// A friend's pack update landed here (`update_group_pack`): the new
    /// version's mods come in and the dropped ones go, and each file the
    /// update decides follows the updater's picks, through the real
    /// decision code. Returns the dropped mods.
    fn pack_landed(&mut self, old: &SimPack, new: &SimPack, mode: &PackMode, picks: &super::model::PackPicks) -> Vec<Key> {
        let plan = file_plan(&self.root, old, new);
        let mut o = plan.keep_decisions(mode.keep_off);
        plan.follow_picks(&self.root, &mut o, picks);
        write_files(&self.root, new, &o);
        self.pack_mods(old, new)
    }

    /// The new version's mods on disk, the dropped ones gone. Returns the
    /// dropped ones.
    fn pack_mods(&mut self, old: &SimPack, new: &SimPack) -> Vec<Key> {
        for k in &new.mods {
            if self.disk_value(k).is_away() {
                self.disk_put(k, Value::PackDefault);
            }
        }
        let dropped: Vec<Key> = old.mods.iter().filter(|k| !new.mods.contains(k)).cloned().collect();
        for k in &dropped {
            self.disk.remove(k);
        }
        dropped
    }

    /// A change the player makes here: a record, unless the mod stays on
    /// this PC.
    fn make(&mut self, key: &Key, now: &Value, why: Why, batch: &str, at: u64) {
        if !self.only_here.contains(key) {
            let edit = Edit { key: key.clone(), now: now.clone(), why, batch: batch.into() };
            self.engine.record_since(edit, at, self.updating.as_ref());
        }
        self.land(key, now.clone());
    }
}

/// A group of people, their PCs and the relay between them.
pub struct Group {
    now: u64,
    relay: SimRelay,
    pcs: BTreeMap<String, Pc>,
    members: BTreeSet<String>,
    /// What a new PC starts on.
    base: Vec<(Key, Value)>,
    batches: u64,
    shared: BTreeSet<String>,
    /// Shared settings changes: (who, mod, setting, value).
    setting_log: Vec<(String, String, String, String)>,
    /// What each pack version ships: every PC's lookups know it, and a
    /// pack move removes none of it (the sim removes nothing on a move).
    #[allow(dead_code)]
    ships: BTreeMap<String, Vec<Key>>,
    /// Pack versions with their mods and files ([`Group::pack_version`]):
    /// moving between two of them installs and drops their mods and updates
    /// their files the way a real pack update does.
    versions: BTreeMap<String, SimPack>,
}

/// One pack version as [`Group::pack_version`] defines it.
#[derive(Clone, Debug, Default)]
pub struct SimPack {
    pub mods: Vec<Key>,
    /// Path -> text of the pack's files (config, scripts).
    pub files: BTreeMap<String, String>,
}

impl Drop for Group {
    fn drop(&mut self) {
        for pc in self.pcs.values() {
            let _ = std::fs::remove_dir_all(&pc.root);
        }
    }
}

impl Group {
    // ── setup ────────────────────────────────────────────────────────

    /// `names` in one group, all online, every PC on `mods` and in step.
    pub fn with(names: &[&str], mods: &[(Key, Value)]) -> Group {
        let mut g = Group {
            now: START,
            relay: SimRelay::default(),
            pcs: BTreeMap::new(),
            members: BTreeSet::new(),
            base: mods.to_vec(),
            batches: 0,
            shared: BTreeSet::new(),
            setting_log: Vec::new(),
            ships: BTreeMap::new(),
            versions: BTreeMap::new(),
        };
        g.relay.leads.maker = names.first().map(|n| n.to_string()).unwrap_or_default();
        for n in names {
            g.add_pc(n, true);
            g.members.insert(n.to_string());
        }
        g
    }
    /// Relay time now (seconds).
    pub fn now(&self) -> u64 {
        self.now
    }
    pub fn advance(&mut self, secs: u64) {
        self.now += secs;
    }
    /// Delivers and applies until nothing moves.
    pub fn settle(&mut self) {
        let now = self.now;
        let up = !self.relay.down;
        for pc in self.pcs.values_mut() {
            if pc.online && up {
                pc.ever_contacted = true;
                pc.engine.touch(now);
            }
        }
        for _ in 0..200 {
            let mut moved = self.read_groups();
            moved |= self.post_all();
            moved |= self.deliver_all();
            moved |= self.read_groups();
            moved |= self.deliver_notices();
            moved |= self.apply_all();
            moved |= self.settings_all();
            if !moved {
                self.summarise();
                return;
            }
        }
        panic!("the group did not settle in 200 rounds");
    }

    // ── what a player does in Hopper ─────────────────────────────────

    pub fn edit(&mut self, who: &str, key: Key, now: Value) {
        self.edits(who, &[(key, now)]);
    }
    /// Several changes as one action (one batch).
    pub fn edits(&mut self, who: &str, edits: &[(Key, Value)]) {
        let at = self.contact(who);
        let batch = self.new_batch(who);
        let pc = self.pc_mut(who);
        for (key, now) in edits {
            pc.make(key, now, Why::Player, &batch, at);
        }
    }
    /// History undo of the last row for `key`.
    pub fn undo_last(&mut self, who: &str, key: &Key) {
        let at = self.contact(who);
        let batch = self.new_batch(who);
        let pc = self.pc_mut(who);
        let last = pc
            .engine
            .log
            .changes
            .values()
            .map(|(c, _)| c)
            .filter(|c| &c.key == key)
            .max_by_key(|c| (c.lamport, c.dot.clone()))
            .cloned();
        if let Some(last) = last {
            pc.make(key, &last.was, Why::Undo { of: last.dot }, &batch, at);
        }
    }
    /// History's Undo as the app makes it: the instance's save only knows
    /// "undo" and what the mod is now; the engine finds what it undoes.
    pub fn history_undo(&mut self, who: &str, key: &Key, back_to: Value) {
        let at = self.contact(who);
        let batch = self.new_batch(who);
        self.pc_mut(who).make(key, &back_to, Why::undo_of_last(), &batch, at);
    }
    /// "Put back `member`'s changes" since relay time `since`.
    pub fn undo_member(&mut self, who: &str, member: &str, since: u64) {
        let at = self.contact(who);
        let pc = self.pc_mut(who);
        let (edits, left) = pc.engine.undo_member_plan(member, since);
        for e in edits {
            pc.make(&e.key, &e.now, e.why, &e.batch, at);
        }
        if !left.is_empty() {
            pc.notes.push(format!("Left {} as is: changed since {member}'s change.", left.len()));
        }
    }
    pub fn answer(&mut self, who: &str, review: u64, answer: Answer, all: bool) {
        let at = self.contact(who);
        let pc = self.pc_mut(who);
        pc.engine.touch(at);
        pc.engine.answer(review, answer, all);
    }
    pub fn set_trust(&mut self, who: &str, member: &str, trust: Trust) {
        self.pc_mut(who).engine.set_trust(member, trust);
    }
    pub fn push_by_hand(&mut self, who: &str, on: bool) {
        self.pc_mut(who).push_by_hand = on;
    }
    pub fn push(&mut self, who: &str) {
        self.pc_mut(who).push_pending = true;
    }
    pub fn only_here(&mut self, who: &str, key: &Key) {
        let pc = self.pc_mut(who);
        pc.only_here.insert(key.clone());
        pc.engine.kept_here.insert(key.clone());
    }
    /// The mods this PC keeps only here are exactly `keys` now (a mark an
    /// Undo took off or put back).
    pub fn only_here_are(&mut self, who: &str, keys: BTreeSet<Key>) {
        let pc = self.pc_mut(who);
        pc.engine.kept_here = keys.clone();
        pc.only_here = keys;
    }
    /// This PC's pack ships these mods twice (the app's
    /// `local::pack_twins`): sync never removes them here, nor shares
    /// their removal.
    pub fn pack_twins(&mut self, who: &str, keys: &[Key]) {
        let pc = self.pc_mut(who);
        let snap = pc.snapshot();
        pc.engine.keep_pack_jars(keys.iter().cloned().collect(), &snap);
    }
    pub fn allow_source(&mut self, who: &str, key: &Key) {
        self.pc_mut(who).engine.allow_source(key);
    }
    /// "Put them back": the disk goes back to what was applied; nothing is
    /// sent (the real one is an apply plan).
    pub fn put_back(&mut self, who: &str) {
        let pc = self.pc_mut(who);
        let drifts = pc.engine.drift(&pc.snapshot());
        for (key, value) in local::put_back(&drifts) {
            pc.disk.insert(key, value);
        }
    }
    /// "Remove for everyone": the mods missing from this PC's folder become
    /// this player's removals.
    pub fn share_drift(&mut self, who: &str) {
        let at = self.contact(who);
        let batch = self.new_batch(who);
        let pc = self.pc_mut(who);
        let drifts = pc.engine.drift(&pc.snapshot());
        for e in local::share_edits(&drifts, &batch) {
            pc.make(&e.key, &e.now, e.why, &e.batch, at);
        }
    }
    /// "Use mine for everyone": the other files on this PC's disk become this
    /// player's changes.
    pub fn use_mine(&mut self, who: &str) {
        let at = self.contact(who);
        let batch = self.new_batch(who);
        let pc = self.pc_mut(who);
        let drifts = pc.engine.drift(&pc.snapshot());
        for e in local::mine_edits(&drifts, &batch) {
            pc.make(&e.key, &e.now, e.why, &e.batch, at);
        }
    }
    /// What pressing Update would do, as `who` is shown it.
    pub fn pack_plan(&self, who: &str, version: &str, mode: PackMode) -> PackPlan {
        self.pc(who).engine.pack_plan(version, version.rsplit('/').next().unwrap_or(version), mode, false)
    }
    /// `who` presses Update: one record carrying the stated mode.
    pub fn update_pack(&mut self, who: &str, version: &str, mode: PackMode) {
        let at = self.contact(who);
        let batch = self.new_batch(who);
        let now = Value::Text(version.to_string());
        let pc = self.pc_mut(who);
        pc.make(&Key::Pack, &now, Why::PackUpdate { mode, picks: Default::default(), back: false, to: String::new() }, &batch, at);
        pc.pack_moved(&mode, true);
    }
    /// A pack version with its mods and files. Every PC starts with the
    /// first one defined on disk (files and mods), as if installed from it.
    pub fn pack_version(&mut self, version: &str, mods: &[Key], files: &[(&str, &str)]) {
        let pack = SimPack { mods: mods.to_vec(), files: files.iter().map(|(r, t)| (r.to_string(), t.to_string())).collect() };
        if self.versions.is_empty() {
            for pc in self.pcs.values_mut() {
                for k in &pack.mods {
                    pc.disk_put(k, Value::PackDefault);
                    pc.engine.applied.insert(k.clone(), Value::PackDefault);
                }
                write_files(&pc.root, &pack, &Default::default());
                pc.disk_put(&Key::Pack, Value::Text(version.to_string()));
                pc.engine.applied.insert(Key::Pack, Value::Text(version.to_string()));
            }
        }
        self.versions.insert(version.to_string(), pack);
    }
    /// A file of this PC's instance, as Hopper or the player wrote it.
    pub fn write_file(&mut self, who: &str, rel: &str, text: &str) {
        let path = self.pc(who).root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    /// A file of this PC's instance (None: not there).
    pub fn file(&self, who: &str, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.pc(who).root.join(rel)).ok()
    }
    /// The settings files whose settings the group shares (configsync), on
    /// every PC: a pack update reads them as the group's.
    pub fn share_settings_files(&mut self, rels: &[&str]) {
        for pc in self.pcs.values() {
            let local = crate::configsync::Local { shared: rels.iter().map(|r| r.to_string()).collect(), ..Default::default() };
            local.save(&pc.root).unwrap();
        }
    }
    /// The keys each apply run on this PC landed, in order.
    pub fn apply_runs(&self, who: &str) -> Vec<Vec<Key>> {
        self.pc(who).runs.clone()
    }
    /// Whether the update dialog on this PC, moving to `version`, would have
    /// to ask: settings both the player and the pack changed (the real
    /// `setting_diffs` and `needs_say`, shared files read as the group's).
    pub fn update_would_ask(&self, who: &str, version: &str) -> bool {
        let pc = self.pc(who);
        let (Some(old), Some(new)) = (self.versions.get(pc.engine.applied.get(&Key::Pack).map_or("", Value::text)), self.versions.get(version)) else {
            return false;
        };
        let mut plan = file_plan(&pc.root, old, new);
        let shared = crate::configsync::shared_files(&pc.root);
        for f in plan.files.iter().filter(|f| f.action == crate::packdiff::FileAction::Conflict) {
            let yours = std::fs::read_to_string(pc.root.join(&f.rel)).unwrap_or_default();
            if let Some((d, _)) = crate::packdiff::setting_diffs(&f.rel, old.files.get(&f.rel).map(String::as_str), &yours, &new.files[&f.rel], shared.contains(&f.rel)) {
                plan.settings.insert(f.rel.clone(), d);
            }
        }
        plan.needs_say()
    }
    /// `who` presses Update and it runs until [`Group::update_pack_picking`]
    /// finishes it: friends' changes still come in, none is applied.
    pub fn press_update(&mut self, who: &str) {
        let pc = self.pc_mut(who);
        pc.updating = Some(pc.engine.seen());
    }
    /// `who` updates the pack between two [`Group::pack_version`]s in the
    /// update dialog, keeping their own copy of the files in `mine` where
    /// both changed it and taking the pack's elsewhere. Like the app: the
    /// new version's mods and the dropped ones are this player's records in
    /// the update's batch, and the pack record carries the picks.
    pub fn update_pack_picking(&mut self, who: &str, version: &str, mode: PackMode, mine: &[&str]) {
        let at = self.contact(who);
        let batch = self.new_batch(who);
        let old = self.versions.get(self.pc(who).engine.applied.get(&Key::Pack).map_or("", Value::text)).cloned().expect("a pack version the sim knows");
        let new = self.versions.get(version).cloned().expect("a pack version the sim knows");
        let pc = self.pc_mut(who);
        let plan = file_plan(&pc.root, &old, &new);
        let take: std::collections::HashSet<String> =
            plan.conflicts().filter(|f| !mine.contains(&f.rel.as_str())).map(|f| f.rel.clone()).collect();
        let o = plan.decisions_with(&take, &Default::default());
        let picks = plan.picks(&pc.root, &o);
        write_files(&pc.root, &new, &o);
        for k in new.mods.iter().filter(|k| !old.mods.contains(k)) {
            pc.make(k, &Value::PackDefault, Why::Player, &batch, at);
        }
        for k in old.mods.iter().filter(|k| !new.mods.contains(k)) {
            let why = Why::PackUpdate { mode: Default::default(), picks: Default::default(), back: false, to: String::new() };
            pc.make(k, &Value::PackRemoved, why, &batch, at);
            pc.disk.remove(k);
        }
        pc.engine.record_kept_from_move(&Default::default(), &batch, at, pc.updating.as_ref());
        let now = Value::Text(version.to_string());
        pc.make(&Key::Pack, &now, Why::PackUpdate { mode, picks, back: false, to: String::new() }, &batch, at);
        pc.updating = None;
        pc.pack_moved(&mode, true);
    }
    /// What a pack version ships, for every PC's lookups.
    pub fn pack_ships(&mut self, version: &str, keys: &[Key]) {
        self.ships.insert(version.to_string(), keys.to_vec());
    }
    /// A config file changed on this PC (not shared).
    pub fn edit_config(&mut self, who: &str, file: &str) {
        self.pc_mut(who).configs.insert(file.to_string());
    }
    /// Shares a mod's settings with the group (configsync, which rides
    /// along unchanged: settings travel beside the records).
    pub fn share_settings(&mut self, who: &str, mod_id: &str) {
        let _ = who;
        self.shared.insert(mod_id.to_string());
    }
    pub fn set_setting(&mut self, who: &str, mod_id: &str, setting: &str, value: &str) {
        self.pc_mut(who).settings.insert((mod_id.into(), setting.into()), value.into());
        if self.shared.contains(mod_id) {
            self.setting_log.push((who.into(), mod_id.into(), setting.into(), value.into()));
        }
    }
    pub fn make_world(&mut self, who: &str, name: &str) {
        self.pc_mut(who).worlds.insert(name.to_string());
    }
    pub fn rename(&mut self, who: &str, name: &str) {
        self.pc_mut(who).instance = name.to_string();
    }
    /// Shares one more pack copy in the group.
    pub fn share_copy(&mut self, who: &str, copy: &str) {
        self.pc_mut(who).copies.insert(copy.to_string());
    }

    // ── the PC ───────────────────────────────────────────────────────

    /// This PC's first start after an upgrade: it began from its own disk
    /// with an empty log, and `key` is `now` there (on disk and as what was
    /// applied), whatever the friends have. No record, nothing posted.
    pub fn diverge(&mut self, who: &str, key: Key, now: Value) {
        let pc = self.pc_mut(who);
        pc.put_files(&key, &now);
        pc.disk.insert(key.clone(), now.clone());
        pc.engine.applied.insert(key, now);
    }
    /// A change on disk Hopper didn't make (Explorer, another launcher).
    pub fn outside(&mut self, who: &str, key: Key, now: Value) {
        self.pc_mut(who).disk.insert(key, now);
    }
    pub fn unreadable(&mut self, who: &str, on: bool) {
        self.pc_mut(who).unreadable = on;
    }
    pub fn game(&mut self, who: &str, running: bool) {
        self.pc_mut(who).engine.game_running = running;
    }
    /// The next download of `key`'s file on this PC ends with `how`.
    pub fn fail_fetch(&mut self, who: &str, key: &Key, how: Outcome) {
        self.pc_mut(who).fail.insert(key.clone(), how);
    }
    /// The PC dies after `after_steps` file swaps of its next apply, and
    /// stays dead until its restart runs [`Group::recover_apply`].
    pub fn crash_mid_apply(&mut self, who: &str, after_steps: usize) {
        self.pc_mut(who).crash_after = Some(after_steps);
    }
    /// The start-up half of a restart: finishes the swap a crash cut short
    /// and tells the engine (what `apply::recover` returns).
    pub fn recover_apply(&mut self, who: &str) {
        let versions = self.versions.clone();
        let pc = self.pc_mut(who);
        if let Some(report) = apply::recover(&pc.root).expect("the journal can be recovered") {
            pc.took(&report, &versions);
        }
        pc.crashed = false;
    }
    /// Hopper restarts: state saved and loaded again, journal recovered.
    pub fn restart(&mut self, who: &str) {
        let pc = self.pc_mut(who);
        let copy = pc.engine.copy.clone();
        let posting = std::mem::take(&mut pc.engine.posting);
        pc.engine = store::decode(&store::encode(&pc.engine), &copy).expect("saved state loads again");
        // What was posted isn't saved yet; the sim keeps it across a restart.
        pc.engine.posting = posting;
        self.recover_apply(who);
    }
    /// The PC's own clock is off by `secs`. Nothing reads it: only relay
    /// time orders or gates anything.
    pub fn clock_skew(&mut self, who: &str, secs: i64) {
        self.pc_mut(who).skew = secs;
    }
    /// Turns one of this PC's Java switches on or off (Settings > Group
    /// sync), with what this PC has for it now.
    pub fn java_switch(&mut self, who: &str, key: &Key, on: bool) {
        let pc = self.pc_mut(who);
        let here = pc.disk_value(key);
        pc.engine.switch(key, on, here);
    }
    /// Damages saved state: drops `author`'s record `n`.
    pub fn forget_record(&mut self, who: &str, author: &str, n: u64) {
        let dot = Dot { author: author.to_string(), n };
        self.pc_mut(who).engine.log.changes.remove(&dot);
    }
    /// The group's maker says who leads ("": everyone).
    pub fn lead(&mut self, lead: &str) {
        self.relay.seq += 1;
        self.relay.leads.lead = lead.to_string();
        self.relay.leads.seq = self.relay.seq;
    }
    /// This PC gets no newer answer about the group for now: it goes on as if
    /// nothing was chosen (a Hopper from before leads never gets one).
    pub fn slow_group(&mut self, who: &str, on: bool) {
        self.pc_mut(who).slow_group = on;
    }
    /// "Match the lead": everything this PC has differently.
    pub fn match_lead(&mut self, who: &str) {
        let pc = self.pc_mut(who);
        let keys: Vec<Key> = pc.engine.apart().into_iter().map(|a| a.key).collect();
        pc.engine.match_group(&keys);
    }
    /// Everything on this PC's disk, and how many files it applied so far.
    pub fn disk(&self, who: &str) -> (BTreeMap<Key, Value>, usize) {
        let pc = self.pc(who);
        (pc.disk.clone(), pc.runs.iter().map(Vec::len).sum())
    }
    /// This PC sends packets of another wire version from now on.
    pub fn old_hopper(&mut self, who: &str) {
        self.pc_mut(who).wire_version = WIRE_VERSION + 1;
    }

    // ── the network and the group ────────────────────────────────────

    pub fn offline(&mut self, who: &str) {
        let now = self.now;
        let pc = self.pc_mut(who);
        if pc.online {
            pc.online = false;
            pc.offline_since = now;
        }
    }
    pub fn online(&mut self, who: &str) {
        // A day away gets a "while you were away" note.
        let (now, away) = (self.now, 24 * 3600);
        let pc = self.pc_mut(who);
        if !pc.online {
            if pc.ever_contacted && now.saturating_sub(pc.offline_since) > away {
                pc.returning = true;
                pc.away.clear();
            }
            pc.online = true;
            pc.read_group = false;
        }
    }
    /// The order senders' waiting events reach `who` next time.
    pub fn deliver_order(&mut self, who: &str, senders: &[&str]) {
        self.pc_mut(who).order = Some(senders.iter().map(|s| s.to_string()).collect());
    }
    pub fn relay_down(&mut self) {
        self.relay.down = true;
    }
    pub fn relay_up(&mut self) {
        self.relay.down = false;
    }
    /// The largest body the relay takes.
    pub fn relay_body_cap(&mut self, bytes: usize) {
        self.relay.limits.max_body = bytes;
    }
    /// A new person: starts on the group's first state, as a share code
    /// gives it, and is sent a checkpoint by everyone.
    pub fn join(&mut self, name: &str) {
        self.add_pc(name, false);
        for m in self.members.clone() {
            self.pc_mut(&m).engine.new_member(name);
        }
        self.members.insert(name.to_string());
    }
    pub fn remove(&mut self, by: &str, member: &str) {
        self.members.remove(member);
        self.relay.events.retain(|(to, _), _| to != member);
        if self.relay.leads.lead == member {
            let maker = self.relay.leads.maker.clone();
            self.lead(&maker);
        }
        self.relay.notices.entry(member.to_string()).or_default().push(Notice::Removed { by: by.into() });
        for m in self.members.clone() {
            if m != by {
                let told = Notice::Told(format!("{by} removed {member} from the group."));
                self.relay.notices.entry(m).or_default().push(told);
            }
        }
        self.pc_mut(by).notes.push(format!("{member} was removed from the group."));
    }
    pub fn delete_group(&mut self, by: &str) {
        for m in std::mem::take(&mut self.members) {
            if m != by {
                self.relay.notices.entry(m).or_default().push(Notice::Deleted { by: by.into() });
            }
        }
        self.relay.events.clear();
        let pc = self.pc_mut(by);
        pc.following = false;
        pc.notes.push("The group was deleted.".into());
    }

    // ── reading ──────────────────────────────────────────────────────

    /// What this PC's disk has.
    pub fn value(&self, who: &str, key: &Key) -> Value {
        self.pc(who).disk_value(key)
    }
    /// What this PC's engine says the group agrees.
    pub fn group_value(&self, who: &str, key: &Key) -> Value {
        self.pc(who).engine.value(key)
    }
    pub fn group_hash(&self, who: &str) -> String {
        self.pc(who).hash()
    }
    /// The shown name of who changed `key` last, as this PC knows it.
    pub fn last_by(&self, who: &str, key: &Key) -> Option<String> {
        self.pc(who).engine.last_change(key).map(|c| c.name.clone())
    }
    pub fn history(&self, who: &str) -> Vec<HistoryRow> {
        let mut all: Vec<&Change> = self.pc(who).engine.log.changes.values().map(|(c, _)| c).collect();
        all.sort_by_key(|c| (c.lamport, c.dot.clone()));
        all.into_iter()
            .map(|c| HistoryRow { key: c.key.clone(), says: says(c), by: c.name.clone() })
            .collect()
    }
    pub fn reviews(&self, who: &str) -> Vec<Review> {
        self.pc(who).engine.reviews()
    }
    /// The engine of `who`, to read (the cards, the members' statuses).
    pub fn engine(&self, who: &str) -> &Engine {
        &self.pc(who).engine
    }
    /// Sentences this PC was told (notes, summaries).
    pub fn notes(&self, who: &str) -> Vec<String> {
        self.pc(who).notes.clone()
    }
    pub fn status(&self, who: &str) -> Status {
        let pc = self.pc(who);
        pc.engine.status(&pc.snapshot())
    }
    pub fn drift(&self, who: &str) -> Vec<Drift> {
        let pc = self.pc(who);
        pc.engine.drift(&pc.snapshot())
    }
    /// The keys `member` reported missing on their disk, as `who` sees it.
    pub fn member_missing(&self, who: &str, member: &str) -> Vec<Key> {
        self.pc(who).engine.members.get(member).map(|m| m.missing.clone()).unwrap_or_default()
    }
    /// Keys waiting for the player to download by hand.
    pub fn by_hand(&self, who: &str) -> Vec<Key> {
        let waits = self.pc(who).engine.plan().waits;
        waits.into_iter().filter(|(_, w)| *w == Wait::ByHand).map(|(k, _)| k).collect()
    }
    /// How many times this PC tried to download `key`'s file.
    pub fn fetch_tries(&self, who: &str, key: &Key) -> usize {
        self.pc(who).tries.get(key).copied().unwrap_or(0)
    }
    /// How many files of `key` are on this PC's disk.
    pub fn files_of(&self, who: &str, key: &Key) -> usize {
        let pc = self.pc(who);
        let prefix = file_prefix(key);
        std::fs::read_dir(pc.root.join(apply::folder_of(key)))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .count()
    }
    /// The folder `key`'s file sits in ("mods", "shaderpacks").
    pub fn folder(&self, who: &str, key: &Key) -> Option<String> {
        let Key::Mod(k) = key else { return None };
        if self.pc(who).disk_value(key) == Value::Gone {
            return None;
        }
        let folder = match k.split(':').next() {
            Some("shader") => "shaderpacks",
            Some("rp") => "resourcepacks",
            Some("dp") => "datapacks",
            _ => "mods",
        };
        Some(folder.to_string())
    }
    pub fn setting(&self, who: &str, mod_id: &str, setting: &str) -> Option<String> {
        self.pc(who).settings.get(&(mod_id.to_string(), setting.to_string())).cloned()
    }
    pub fn edited_config(&self, who: &str, file: &str) -> bool {
        self.pc(who).configs.contains(file)
    }
    pub fn has_world(&self, who: &str, name: &str) -> bool {
        self.pc(who).worlds.contains(name)
    }
    pub fn following(&self, who: &str) -> bool {
        self.pc(who).following
    }
    /// Copies this PC follows.
    pub fn copies(&self, who: &str) -> usize {
        self.pc(who).copies.len()
    }
    /// Bodies waiting for `who` on the relay (an event is one, or its parts).
    pub fn relay_events(&self, who: &str) -> usize {
        self.relay.events.iter().filter(|((to, _), _)| to == who).map(|(_, e)| e.queue.len()).sum()
    }
    /// Size on the wire of the packet this PC would send a friend now.
    pub fn outbox_bytes(&self, who: &str) -> usize {
        let pc = self.pc(who);
        let Some(r) = self.members.iter().find(|m| *m != who) else { return 0 };
        let packet = pc.packet(Body::Tail(pc.engine.unacked_by(r)), pc.status_for(r));
        wire::encode(&packet).iter().map(String::len).sum()
    }
    /// Records made by `author` that `who` holds.
    pub fn records_by(&self, who: &str, author: &str) -> usize {
        self.pc(who).engine.log.changes.keys().filter(|d| d.author == author).count()
    }

    // ── inside ───────────────────────────────────────────────────────

    fn pc(&self, who: &str) -> &Pc {
        self.pcs.get(who).unwrap_or_else(|| panic!("no PC named {who}"))
    }

    fn pc_mut(&mut self, who: &str) -> &mut Pc {
        self.pcs.get_mut(who).unwrap_or_else(|| panic!("no PC named {who}"))
    }

    fn add_pc(&mut self, name: &str, ever_contacted: bool) {
        let mut engine = Engine::new("pack", name, name);
        let mut disk = BTreeMap::new();
        for (k, v) in &self.base {
            disk.insert(k.clone(), v.clone());
            engine.applied.insert(k.clone(), v.clone());
        }
        let settings_read = self.setting_log.len();
        static ROOTS: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir()
            .join(format!("hopper-sim-{}-{}", std::process::id(), ROOTS.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&root);
        self.pcs.insert(
            name.to_string(),
            Pc {
                engine,
                disk,
                online: true,
                offline_since: 0,
                ever_contacted,
                following: true,
                skew: 0,
                push_by_hand: false,
                push_pending: false,
                unreadable: false,
                copies: BTreeSet::from(["pack".to_string()]),
                wire_version: WIRE_VERSION,
                only_here: BTreeSet::new(),
                notes: Vec::new(),
                told_loader: BTreeSet::new(),
                returning: false,
                away: BTreeMap::new(),
                order: None,
                settings: BTreeMap::new(),
                settings_read,
                worlds: BTreeSet::new(),
                instance: "Our pack".into(),
                root,
                configs: BTreeSet::new(),
                fail: BTreeMap::new(),
                tries: BTreeMap::new(),
                crash_after: None,
                crashed: false,
                runs: Vec::new(),
                cursor: 0,
                read_group: false,
                updating: None,
                leads: Leads::default(),
                slow_group: false,
            },
        );
        let pc = &self.pcs[name];
        for (k, v) in &self.base {
            pc.put_files(k, v);
        }
    }

    fn new_batch(&mut self, who: &str) -> String {
        self.batches += 1;
        format!("{who}#{}", self.batches)
    }

    /// The relay time of this PC's last contact (0: never had any).
    fn contact(&self, who: &str) -> u64 {
        let pc = self.pc(who);
        if !pc.ever_contacted {
            0
        } else if pc.online {
            self.now
        } else {
            pc.offline_since
        }
    }

    /// Every online PC reads who leads its group.
    fn read_groups(&mut self) -> bool {
        if self.relay.down {
            return false;
        }
        let (leads, mut moved) = (self.relay.leads.clone(), false);
        for pc in self.pcs.values_mut().filter(|p| p.online && p.following) {
            if !pc.slow_group {
                pc.leads = leads.clone();
            }
            pc.read_group = true;
            let Leads { maker, lead, seq } = pc.leads.clone();
            moved |= pc.engine.set_lead(&Lead { lead, era: seq, maker, caught_up: pc.cursor >= seq });
        }
        moved
    }

    /// Every online PC posts what each member hasn't acked, a checkpoint to
    /// a new member or one that asked for it, or its status when that
    /// changed. One event per member, however many copies it holds.
    fn post_all(&mut self) -> bool {
        if self.relay.down {
            return false;
        }
        let members: Vec<String> = self.members.iter().cloned().collect();
        let mut moved = false;
        for s in &members {
            let at = self.now;
            let pc = self.pc_mut(s);
            if !pc.online || !pc.following || !pc.read_group || (pc.push_by_hand && !pc.push_pending) {
                continue;
            }
            let extra = pc.copies.len() - 1;
            let snapshot = pc.snapshot();
            let events: Vec<_> = pc
                .engine
                .outbox(&members, &snapshot, extra)
                .into_iter()
                .map(|o| {
                    let bodies = wire::encode(&pc.packet(o.body.clone(), o.status.clone()));
                    (o, bodies)
                })
                .collect();
            pc.push_pending = false;
            for (o, bodies) in events {
                if self.relay.post(&o.to, s, at, &bodies) {
                    self.pc_mut(s).engine.sent(&o);
                    moved = true;
                }
            }
        }
        moved
    }

    /// Every online PC takes in what waits for it.
    fn deliver_all(&mut self) -> bool {
        if self.relay.down {
            return false;
        }
        let names: Vec<String> = self.pcs.keys().cloned().collect();
        let mut moved = false;
        for p in &names {
            let seq = self.relay.seq;
            let pc = self.pc_mut(p);
            if pc.online && pc.following {
                moved |= pc.cursor < pc.leads.seq;
                pc.cursor = seq;
            }
            if !pc.online || !pc.following || !self.relay.events.keys().any(|(to, _)| to == p) {
                continue;
            }
            let order = self.pc_mut(p).order.take();
            let events = self.relay.take(p, order.as_deref());
            let pc = self.pc_mut(p);
            for e in events {
                let at = Arrival { seq: e.seq, at: e.at };
                match wire::decode(&e.queue.bodies()) {
                    Ok(packet) => {
                        pc.copies.extend(packet.copies.keys().cloned());
                        let got = pc.engine.receive(packet, at);
                        pc.notes.extend(got.notes);
                        if pc.returning {
                            for (name, n) in got.by_author {
                                *pc.away.entry(name).or_default() += n;
                            }
                        }
                    }
                    Err(err) => {
                        if let Some(WireError::OutOfDate { .. }) = err.downcast_ref::<WireError>() {
                            pc.engine.note_out_of_date(&e.from);
                        }
                    }
                }
                moved = true;
            }
        }
        moved
    }

    fn deliver_notices(&mut self) -> bool {
        if self.relay.down {
            return false;
        }
        let names: Vec<String> = self.pcs.keys().cloned().collect();
        let mut moved = false;
        for p in &names {
            if !self.pc(p).online {
                continue;
            }
            let Some(list) = self.relay.notices.remove(p) else { continue };
            let pc = self.pc_mut(p);
            for n in list {
                match n {
                    Notice::Removed { by } => {
                        pc.following = false;
                        pc.notes.push(format!("{by} removed you from the group. Your copy stays as it is."));
                    }
                    Notice::Deleted { by } => {
                        pc.following = false;
                        pc.notes.push(format!("{by} deleted the group. Your copy stays as it is."));
                    }
                    Notice::Told(s) => pc.notes.push(s),
                }
                moved = true;
            }
        }
        moved
    }

    /// Every PC puts what the engine's plan allows on its disk, through
    /// `apply::run`.
    fn apply_all(&mut self) -> bool {
        let mut moved = false;
        for pc in self.pcs.values_mut() {
            // Nothing goes in while its own pack update runs.
            if pc.crashed || pc.updating.is_some() {
                continue;
            }
            let steps: Vec<Step> =
                pc.engine.plan().steps.into_iter().filter(|s| !pc.only_here.contains(&s.key)).collect();
            if !steps.is_empty() {
                moved |= pc.apply_steps(steps, &self.versions);
            }
            for (dot, note) in pc.engine.not_followed() {
                if pc.told_loader.insert(dot) {
                    pc.notes.push(note);
                    moved = true;
                }
            }
        }
        moved
    }

    /// Shared settings reach everyone else, online ones first come first.
    fn settings_all(&mut self) -> bool {
        let mut moved = false;
        for (name, pc) in self.pcs.iter_mut() {
            if !pc.online || !pc.following {
                continue;
            }
            for (from, m, s, v) in &self.setting_log[pc.settings_read..] {
                if from != name {
                    pc.settings.insert((m.clone(), s.clone()), v.clone());
                    moved = true;
                }
            }
            pc.settings_read = self.setting_log.len();
        }
        moved
    }

    /// A PC back from a long absence is told what happened, once.
    fn summarise(&mut self) {
        for pc in self.pcs.values_mut() {
            if pc.returning {
                if let Some(s) = Engine::away_summary(&pc.away) {
                    pc.notes.push(s);
                    pc.returning = false;
                    pc.away.clear();
                }
            }
        }
    }
}

/// Downloads files of a plan into the staging folder, naming each file by
/// its key so the sim can count a mod's files.
struct SimFetch {
    /// The mods the PC's pack version ships, when the sim knows them: a pack
    /// mod is only found in the version that has it.
    ships_now: Option<Vec<Key>>,
    /// File id to the key it is for.
    keys: BTreeMap<String, Key>,
    fail: RefCell<BTreeMap<Key, Outcome>>,
    tries: RefCell<BTreeMap<Key, usize>>,
}

impl Fetch for SimFetch {
    fn fetch(&self, file: &str, into: &Path) -> anyhow::Result<()> {
        let key = self.keys[file].clone();
        *self.tries.borrow_mut().entry(key.clone()).or_default() += 1;
        match self.fail.borrow_mut().remove(&key) {
            Some(Outcome::Blocked) => Err(FetchError::Blocked.into()),
            Some(Outcome::Retry { after_secs }) => Err(FetchError::Retry { after_secs }.into()),
            Some(Outcome::Failed(why)) => anyhow::bail!("{why}"),
            Some(Outcome::Done) | None => Ok(std::fs::write(into, "jar")?),
        }
    }

    fn file_name(&self, key: &Key, file: &str) -> String {
        format!("{}{}.jar", file_prefix(key), safe(&jar_text(file)))
    }

    fn apply_other(&self, step: &Step) -> anyhow::Result<()> {
        if step.to == Value::PackDefault && self.ships_now.as_ref().is_some_and(|s| !s.contains(&step.key)) {
            anyhow::bail!("that mod isn't in this pack version here yet");
        }
        Ok(())
    }
}

/// The files of a pack update from `old` to `new` on the instance at `root`,
/// the way `packdiff::plan` sorts them (the installed version known).
fn file_plan(root: &Path, old: &SimPack, new: &SimPack) -> crate::packdiff::UpdatePlan {
    use crate::packdiff::{FileAction, FileChange};
    let mut plan = crate::packdiff::UpdatePlan::sample(0, 0);
    plan.mods.clear();
    plan.base_known = true;
    plan.compared = true;
    plan.files = new
        .files
        .iter()
        .filter_map(|(rel, theirs)| {
            let action = match std::fs::read_to_string(root.join(rel)).ok() {
                None => FileAction::Add,
                Some(y) if y == *theirs => return None,
                Some(y) if old.files.get(rel) == Some(&y) => FileAction::Update,
                Some(_) if old.files.get(rel) == Some(theirs) => FileAction::KeepYours,
                Some(_) => FileAction::Conflict,
            };
            Some(FileChange { rel: rel.clone(), action })
        })
        .collect();
    plan
}

/// Writes a pack update's files as `o` says: its texts, the pack's copy, or
/// the file left as it is.
fn write_files(root: &Path, new: &SimPack, o: &crate::modpack::Overrides) {
    let mut rels: BTreeSet<&String> = new.files.keys().collect();
    rels.extend(o.write.iter().map(|(r, _)| r));
    for rel in rels {
        let text = match o.write.iter().find(|(r, _)| r == rel) {
            Some((_, b)) => String::from_utf8_lossy(b).into_owned(),
            None if o.skip.contains(rel) => continue,
            None => new.files[rel].clone(),
        };
        let path = root.join(rel);
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(root));
        let _ = std::fs::write(path, text);
    }
}

/// The real disk until `swaps` file swaps are made, then dead: every change
/// fails, like a power cut. The journal's own saves don't count.
struct CutFs {
    swaps: Cell<usize>,
    dead: Cell<bool>,
}

impl CutFs {
    fn alive(&self) -> io::Result<()> {
        if self.dead.get() {
            Err(io::Error::other("power cut"))
        } else {
            Ok(())
        }
    }
}

impl Fs for CutFs {
    fn create_dir_all(&self, p: &Path) -> io::Result<()> {
        self.alive()?;
        RealFs.create_dir_all(p)
    }
    fn write(&self, p: &Path, bytes: &[u8]) -> io::Result<()> {
        self.alive()?;
        RealFs.write(p, bytes)
    }
    fn read(&self, p: &Path) -> io::Result<Vec<u8>> {
        RealFs.read(p)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.alive()?;
        let journal = to.file_name().is_some_and(|n| n.to_string_lossy().starts_with("journal.json"));
        if !journal {
            if self.swaps.get() == 0 {
                self.dead.set(true);
                return Err(io::Error::other("power cut"));
            }
            self.swaps.set(self.swaps.get() - 1);
        }
        RealFs.rename(from, to)
    }
    fn remove_file(&self, p: &Path) -> io::Result<()> {
        self.alive()?;
        RealFs.remove_file(p)
    }
    fn remove_dir_all(&self, p: &Path) -> io::Result<()> {
        self.alive()?;
        RealFs.remove_dir_all(p)
    }
    fn exists(&self, p: &Path) -> bool {
        RealFs.exists(p)
    }
}

fn safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

/// Every file of a key starts with this.
fn file_prefix(key: &Key) -> String {
    let key = match key {
        Key::Mod(t) => Key::Mod(jar_text(t)),
        Key::Lock(t) => Key::Lock(jar_text(t)),
        k => k.clone(),
    };
    format!("{}__", safe(&format!("{key:?}")))
}

/// A Modrinth mod's old text ("cf:<num_id>", before records named Modrinth
/// mods by their ids) as its jar is named on disk: "mr:<id>". The jar is the
/// same file whichever text a record used, as in the app, where a jar's name
/// comes from the mod's entry, not from the record's key.
fn jar_text(t: &str) -> String {
    let (head, id) = t.rsplit_once("cf:").unwrap_or(("", t));
    match id.parse::<u64>() {
        Ok(n) if crate::modrinth::is_mr(n) => match crate::modrinth::real_id(n) {
            Ok(real) => format!("{head}mr:{real}"),
            Err(_) => t.to_string(),
        },
        _ => t.to_string(),
    }
}

/// A History row's sentence.
fn says(c: &Change) -> String {
    let by = &c.name;
    match &c.why {
        Why::Undo { .. } => return format!("Put back by {by}"),
        Why::Answer { .. } if c.was == c.now => return format!("Kept by {by}"),
        _ => {}
    }
    let verb = match (&c.was, &c.now) {
        (_, Value::Gone | Value::PackRemoved) => "Removed",
        (Value::File { file: a, on: false }, Value::File { file: b, on: true }) if a == b => "Turned on",
        (_, Value::File { on: false, .. } | Value::PackOff) => "Turned off",
        (Value::Gone, Value::File { .. }) => "Added",
        (Value::File { .. }, Value::File { .. }) => "Updated",
        _ => "Changed",
    };
    format!("{verb} by {by}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(n: u64) -> Key {
        Key::Mod(format!("cf:{n}"))
    }

    fn on(n: u64) -> Value {
        Value::File { file: format!("cf:{n}"), on: true }
    }

    fn group() -> Group {
        Group::with(&["A", "B"], &[(k(1), on(11))])
    }

    fn body() -> Vec<String> {
        vec!["1.0000000000000000.0.1.x".to_string()]
    }

    #[test]
    fn the_relay_keeps_only_the_newest_event_per_sender() {
        let mut r = SimRelay::default();
        assert!(r.post("B", "A", 1, &body()));
        assert!(r.post("B", "A", 2, &body()));
        assert!(r.post("C", "A", 3, &body()));
        let got = r.take("B", None);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].at, 2);
        assert!(r.take("B", None).is_empty());
        assert_eq!(r.take("C", None).len(), 1);
    }

    #[test]
    fn take_follows_the_order_asked_for() {
        let mut r = SimRelay::default();
        for from in ["A", "B", "C"] {
            r.post("D", from, 1, &body());
        }
        let order = vec!["C".to_string(), "A".to_string()];
        let froms: Vec<String> = r.take("D", Some(&order)).into_iter().map(|e| e.from).collect();
        assert_eq!(froms, ["C", "A", "B"]);
    }

    #[test]
    fn a_change_reaches_the_friend_and_settling_goes_quiet() {
        let mut g = group();
        g.edit("A", k(1), on(12));
        assert_eq!(g.value("B", &k(1)), on(11), "nothing travels before a settle");
        g.settle();
        assert_eq!(g.value("B", &k(1)), on(12));
        // A second settle with nothing to do changes nothing and doesn't hang.
        g.settle();
        assert_eq!(g.relay.events.len(), 0);
    }

    #[test]
    fn an_offline_pc_gets_the_newest_event_with_everything_in_it() {
        let mut g = group();
        g.offline("B");
        g.edit("A", k(1), Value::File { file: "cf:11".into(), on: false });
        g.settle();
        g.edit("A", k(1), on(11));
        g.settle();
        assert_eq!(g.relay.events.len(), 1, "one event for B, the newest");
        g.online("B");
        g.settle();
        assert_eq!(g.records_by("B", "A"), 2);
    }

    #[test]
    fn a_checkpoint_over_the_cap_goes_in_parts_and_folds_only_whole() {
        let mut g = Group::with(&["A"], &[]);
        // Names that don't compress, so 3000 of them don't fit one part.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut word = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            format!("{x:016x}")
        };
        let edits: Vec<(Key, Value)> = (0..3000)
            .map(|_| (Key::Mod(format!("src:{}{}", word(), word())), Value::File { file: format!("{}{}", word(), word()), on: true }))
            .collect();
        g.edits("A", &edits);
        g.join("B");
        g.offline("B");
        g.settle();
        assert!(g.relay_events("B") > 1, "{} bodies", g.relay_events("B"));
        assert_eq!(g.records_by("B", "A"), 0);
        g.online("B");
        g.settle();
        assert_eq!(g.records_by("B", "A"), 3000);
        assert_eq!(g.group_hash("A"), g.group_hash("B"));
    }

    #[test]
    fn a_body_over_the_cap_is_refused_and_tried_again_later() {
        let mut g = group();
        g.relay_body_cap(100);
        g.edit("A", k(1), on(12));
        g.settle();
        assert_eq!(g.relay_events("B"), 0);
        assert_eq!(g.value("B", &k(1)), on(11));
        g.relay_body_cap(64 * 1024);
        g.settle();
        assert_eq!(g.value("B", &k(1)), on(12));
    }

    #[test]
    fn a_relay_that_is_down_holds_everything_back_both_ways() {
        let mut g = group();
        g.relay_down();
        g.edit("A", k(1), on(12));
        g.settle();
        assert_eq!(g.relay_events("B"), 0);
        g.relay_up();
        g.settle();
        assert_eq!(g.value("B", &k(1)), on(12));
    }

    #[test]
    fn many_copies_ride_in_one_event() {
        let mut g = group();
        g.offline("B");
        for i in 0..151 {
            g.share_copy("A", &format!("pack-{i}"));
        }
        g.settle();
        assert_eq!(g.relay_events("B"), 1);
        g.online("B");
        g.settle();
        assert_eq!(g.copies("B"), 152);
    }

    #[test]
    fn a_restart_keeps_the_engine_as_it_was() {
        let mut g = group();
        g.edit("A", k(1), on(12));
        g.settle();
        let before = g.pc("B").engine.clone();
        g.restart("B");
        assert_eq!(g.pc("B").engine, before);
        g.edit("A", k(1), on(13));
        g.settle();
        assert_eq!(g.value("B", &k(1)), on(13));
    }

    #[test]
    fn a_missing_mod_is_reported_to_friends_not_sent_as_a_removal() {
        let mut g = Group::with(&["A", "B"], &[(k(1), on(11)), (k(2), on(21))]);
        g.outside("B", k(2), Value::Gone);
        g.settle();
        assert_eq!(g.member_missing("A", "B"), [k(2)]);
        assert_eq!(g.value("A", &k(2)), on(21));
        g.put_back("B");
        g.settle();
        assert!(g.member_missing("A", "B").is_empty());
    }

    #[test]
    fn a_stale_status_never_hangs_the_group_in_checkpoints() {
        let mut g = group();
        g.edit("A", k(1), on(12));
        g.settle();
        g.forget_record("B", "A", 1);
        g.edit("A", k(2), on(22));
        g.settle();
        g.settle();
        assert_eq!(g.group_hash("A"), g.group_hash("B"));
        let posted = g.pc("A").engine.posting.publishes;
        g.settle();
        assert_eq!(g.pc("A").engine.posting.publishes, posted, "nothing more is sent once they agree");
    }

    #[test]
    fn relay_time_only_moves_with_advance() {
        let mut g = group();
        let t = g.now();
        g.settle();
        assert_eq!(g.now(), t);
        g.advance(90);
        assert_eq!(g.now(), t + 90);
    }

    #[test]
    fn history_sentences() {
        let mut g = group();
        g.edit("A", k(1), Value::File { file: "cf:11".into(), on: false });
        g.edit("A", k(1), on(11));
        g.edit("A", k(1), on(12));
        g.edit("A", k(1), Value::Gone);
        g.edit("A", k(1), on(13));
        let says: Vec<String> = g.history("A").into_iter().map(|h| h.says).collect();
        assert_eq!(
            says,
            ["Turned off by A", "Turned on by A", "Updated by A", "Removed by A", "Added by A"]
        );
    }

    #[test]
    fn a_pc_that_dies_mid_swap_finishes_it_on_the_next_start() {
        let mut g = Group::with(&["A", "B"], &[(k(1), on(11)), (k(2), on(21)), (k(3), on(31))]);
        g.crash_mid_apply("B", 1);
        g.edits("A", &[(k(1), on(12)), (k(2), on(22)), (k(3), on(32))]);
        g.settle();
        // Dead: B's disk map didn't move and nothing was told to its engine.
        assert_eq!(g.value("B", &k(1)), on(11));
        g.recover_apply("B");
        g.settle();
        for n in 1..=3 {
            assert_eq!(g.value("B", &k(n)), on(n * 10 + 2));
            assert_eq!(g.files_of("B", &k(n)), 1);
        }
        assert!(g.history("B").iter().all(|h| h.by == "A"));
    }
}
