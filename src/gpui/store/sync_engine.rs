//! Friends group sync on this PC, over the new core (`hopper::synccore`,
//! design/sync-rewrite.md). One engine per group copy: it records what the
//! player does (the `actor` hook queues the edits, this drains them), takes
//! in what friends send, posts what they haven't got, and applies what
//! landed with `synccore::apply`. Nothing here guesses a change from two mod
//! lists; the screens only read [`Store::sync_status`] and the reviews.

use super::{Msg, Store, StoreEvent, jobs::IfStopped};
use gpui_kit::*;
use hopper::groupstatus::Status as Chip;
use hopper::mailbox::{Event, Kind};
use hopper::synccore::{
    self, Answer, ApplyPlan, Arrival, ConfigMode, Dot, Edit, Engine, Key, PackMode, PackPicks, Snapshot, Status, Step, Trust, Value, Why,
    apply::{self, ApplyReport, Outcome, StepResult},
    bridge, local, wire,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The instance id of a sync event: the copy's id after this, then (when it
/// went in parts) `#part-<i>`.
pub const PREFIX: &str = "~sync:";
/// The relay keeps an event's code in a field of 20 000 bytes; "HOP-" and
/// the part's header are inside this.
const PART_BYTES: usize = 19_000;
/// A post that failed waits this long.
const POST_RETRY: Duration = Duration::from_secs(10);
/// Events that came before their copy was set up, kept this many.
const EARLY_MAX: usize = 64;

/// The group side of a copy's Java settings ([`Store::sync_java`]).
pub struct SyncJava {
    /// The group's name.
    pub group: String,
    /// The keys switched on: shared from here, or followed.
    pub on: BTreeSet<Key>,
    /// Who leads the group, when that is someone else.
    pub lead: Option<String>,
    /// The ones this PC's changes go out for: none under someone's lead.
    pub shares: BTreeSet<Key>,
    /// Each Java key's group value, when someone shared one.
    pub theirs: Vec<(Key, Option<hopper::java_sync::Theirs>)>,
    /// Friends whose Hopper is too old to get these changes.
    pub old: Vec<String>,
}

impl SyncJava {
    pub fn theirs(&self, key: &Key) -> Option<hopper::java_sync::Theirs> {
        self.theirs.iter().find(|(k, _)| k == key).and_then(|(_, t)| t.clone())
    }
}

/// What `Msg::SyncApplied` carries: an apply job's end.
pub struct SyncApplied {
    pub local: String,
    pub report: ApplyReport,
    /// Put back from drift: the steps aren't the register's.
    pub put_back: bool,
}

struct Slot {
    engine: Engine,
    root: PathBuf,
    group: String,
    dirty: bool,
    posting: bool,
    applying: bool,
    /// The disk as the last tick read it.
    snap: Snapshot,
    /// Each jar this copy has had (its name, lower case, without `.disabled`)
    /// with the mod it is and the group's file id for it, so a History row
    /// finds the change behind it even after the jar is gone. Kept beside the
    /// engine's file, so the reason lines are still there after a restart.
    jars: synccore::store::Jars,
    /// The memory has something the saved file doesn't.
    jars_dirty: bool,
    /// Members seen in the group so far (a new one gets a checkpoint).
    known: HashSet<String>,
    /// Failures said once.
    said: HashSet<String>,
    /// How often the relay said "too much" to a post: each time halves what
    /// this copy tries to keep there, until it goes in (`wire::fit`).
    shrink: u32,
    /// How the player's next pack update was made (its mode and the
    /// player's picks of the files it decided), for its record; none means
    /// the everyday one with no picks.
    pack_mode: Option<(PackMode, PackPicks)>,
    /// The player's pack update that is waiting or running: what this copy had
    /// seen when they pressed Update. A friend's version that comes in
    /// meanwhile was no part of their choice.
    pressed: Option<synccore::Seen>,
    /// Members whose newer Hopper sends what this one can't read (a subset of
    /// `engine.outdated`; the rest are friends whose Hopper is older).
    newer: BTreeSet<String>,
    /// Cards the player put aside ("Not now"), by card id: the highest record
    /// number they held. A card shows again when its friend sends more, and
    /// on the next start (this is not saved).
    hidden: HashMap<u64, u64>,
    /// "While you were away" notes, one per friend, until the player is done.
    away: Vec<AwayNote>,
    /// This PC's last contact when the feed answer being taken in came (or
    /// when the copy was opened): what "while you were away" is measured
    /// from. Taking in one friend's changes moves the engine's own contact on.
    before: u64,
    /// How many of this PC's own changes the friends service has not taken
    /// yet (`Engine::unsent`), as of the last tick or post. Read by the chip
    /// and by the close dialog.
    unsent: usize,
    /// The friends this copy posts to, as the last tick saw them.
    to: Vec<String>,
    /// What the instance was when `snap` was read from it.
    seen: Option<Seen>,
}

/// The instance as a tick read it, and what it found besides the snapshot.
/// While the instance stays the same, ticks reuse them rather than go through
/// every mod (and read the pack's list) twice a second.
struct Seen {
    addons: Vec<hopper::instances::Addon>,
    pack: Option<hopper::instances::PackRef>,
    loader: String,
    game_version: String,
    unreadable: Option<String>,
    only_here: Vec<String>,
    kept: BTreeSet<Key>,
    twins: BTreeSet<Key>,
}

impl Seen {
    /// Everything [`local::snapshot`], [`only_here_keys`] and
    /// [`local::pack_twins`] read is as it was.
    fn is(&self, inst: &hopper::instances::Instance) -> bool {
        self.addons == inst.addons
            && self.pack == inst.pack
            && self.loader == inst.loader
            && self.game_version == inst.game_version
            && self.unreadable == inst.unreadable
            && self.only_here.iter().eq(inst.only_here.keys())
    }
}

/// A tick's fresh read of the instance.
struct Fresh {
    snap: Snapshot,
    /// Each jar's name (lower case, without `.disabled`), mod and file.
    jars: Vec<(String, (Key, String))>,
    seen: Seen,
}

impl Fresh {
    fn of(inst: &hopper::instances::Instance) -> Self {
        let seen = Seen {
            addons: inst.addons.clone(),
            pack: inst.pack.clone(),
            loader: inst.loader.clone(),
            game_version: inst.game_version.clone(),
            unreadable: inst.unreadable.clone(),
            only_here: inst.only_here.keys().cloned().collect(),
            kept: only_here_keys(inst),
            twins: local::pack_twins(inst),
        };
        let jars = inst.addons.iter().map(|a| (a.file_name.trim_end_matches(".disabled").to_lowercase(), (local::key_of(a), local::file_of(a)))).collect();
        Fresh { snap: local::snapshot(inst), jars, seen }
    }
}

/// What one friend changed while this PC was away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwayNote {
    pub id: String,
    pub name: String,
    pub changes: usize,
    /// Relay time of this PC's last contact before them: "Since you were away".
    pub since: u64,
}

/// Takes a friend's packet in. After a day or more out of contact (`before`:
/// when that was) what it brings is a note for the player, with a way to put
/// it back.
fn take_in(engine: &mut Engine, away: &mut Vec<AwayNote>, before: u64, packet: wire::Packet, at: Arrival) -> synccore::engine::Received {
    let got = engine.receive(packet, at);
    if before == 0 || at.at <= before + AWAY_SECS {
        return got;
    }
    let people = synccore::cards::authors(engine);
    for (name, n) in &got.by_author {
        let Some((id, _)) = people.iter().find(|(_, shown)| shown == name) else { continue };
        // Nothing of the others' came in here.
        if engine.led() && *id != engine.lead {
            continue;
        }
        match away.iter_mut().find(|a| a.id == *id) {
            Some(a) => a.changes += n,
            None => away.push(AwayNote { id: id.clone(), name: name.clone(), changes: *n, since: before }),
        }
    }
    got
}

/// The feed is asked again at least once a minute: an answer older than this
/// (the PC slept, or the first one hasn't come) is no contact now.
const HEARD_SECS: u64 = 120;

/// How long this PC must have been out of contact for what arrives to be a
/// "while you were away" note (the same 24 hours as a friend's away card).
const AWAY_SECS: u64 = 86_400;

#[derive(Default)]
pub struct SyncCore {
    /// By the local instance's id.
    slots: HashMap<String, Slot>,
    parts: HashMap<(String, String), wire::Reassembly>,
    early: Vec<Event>,
    post_failed_at: Option<Instant>,
    ticks: u64,
    /// "Send now": the next tick posts even while the service looked down,
    /// and without waiting out the back-off of a failed post.
    force: bool,
    /// Website-only download pages the download window already opened by
    /// itself for a group copy, this run (see [`Store::sync_fetch_by_hand`]).
    fetched: HashSet<String>,
    /// When each Java was last fetched for a group: a download that failed
    /// is tried again, but not every few seconds.
    java_fetched: HashMap<hopper::jvm_share::Get, std::time::Instant>,
}

impl SyncCore {
    fn by_copy(&mut self, copy: &str) -> Option<&mut Slot> {
        self.slots.values_mut().find(|s| s.engine.copy == copy)
    }
}

/// The copy id and the part of an event's `inst`, when it is a sync event.
fn parse_inst(inst: &str) -> Option<&str> {
    let rest = inst.strip_prefix(PREFIX)?;
    Some(rest.split("#part-").next().unwrap_or(rest))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn only_here_keys(inst: &hopper::instances::Instance) -> BTreeSet<Key> {
    inst.addons.iter().filter(|a| hopper::onlyhere::is_kept(inst, a)).map(local::key_of).collect()
}

impl Store {
    // ---- Setting up ---------------------------------------------------------

    /// Whether the instance at `root` is a group copy run by the sync core.
    pub fn is_sync_copy(&self, root: &Path) -> bool {
        self.sync.slots.values().any(|s| s.root == root)
    }

    fn sync_dir() -> Option<PathBuf> {
        hopper::paths::dirs().map(|d| d.data_dir().to_path_buf())
    }

    /// The engine of a copy: saved state when it reads, else a new one that
    /// starts from the disk (so nothing already there is fetched again).
    fn sync_open(&self, copy: &str, me: &str, name: &str, snap: &Snapshot) -> Engine {
        let loaded = Self::sync_dir().and_then(|dir| match synccore::store::load(&dir, copy) {
            Ok(e) => e,
            Err(e) => {
                log::warn!("sync state of {copy} couldn't be read, starting clean: {e:#}");
                None
            }
        });
        match loaded {
            Some(mut e) if e.me == me => {
                e.name = name.to_string();
                e
            }
            _ => {
                let mut e = Engine::new(copy, me, name);
                e.applied = snap.values.clone();
                e
            }
        }
    }

    fn sync_save(slot: &mut Slot) {
        // Also when the engine changed: a new record makes the jars of its mod
        // worth keeping (the file holds only those of mods with a change).
        let jars = slot.jars_dirty || slot.dirty;
        let state = slot.dirty;
        slot.jars_dirty = false;
        slot.dirty = false;
        let Some(dir) = Self::sync_dir().filter(|_| jars || state) else { return };
        // Made and written off the UI thread, from a copy: the files run to
        // hundreds of KB.
        let engine = std::sync::Arc::new(slot.engine.clone());
        if jars {
            let (e, list) = (engine.clone(), slot.jars.clone());
            synccore::store::save_later(synccore::store::jars_path(&dir, &engine.copy), move || synccore::store::jars_bytes(&e, &list));
        }
        if state {
            let e = engine.clone();
            synccore::store::save_later(synccore::store::path(&dir, &engine.copy), move || synccore::store::encode(&e));
        }
    }

    // ---- The tick -----------------------------------------------------------

    /// Twice a second: sets up engines for the group copies, takes in what the
    /// player did, posts, and applies. Cheap when nothing changed.
    pub fn sync_tick(&mut self, cx: &mut Context<Self>) {
        self.sync.ticks += 1;
        let Some(mb) = self.mailbox.clone() else { return };
        let (me, my_name) = (mb.account().id.clone(), mb.account().name.clone());
        if me.is_empty() {
            return;
        }
        // The copies this PC keeps both ways, with their instances.
        let wanted: Vec<(String, String, String)> = self
            .settings
            .group_copies
            .iter()
            .filter(|c| self.instances.iter().any(|i| i.id == c.local))
            .map(|c| (c.local.clone(), synccore::copy_id(&c.group, &c.inst), c.group.clone()))
            .collect();
        let gone: Vec<String> = self.sync.slots.keys().filter(|l| !wanted.iter().any(|(w, ..)| w == *l)).cloned().collect();
        for l in gone {
            if let Some(s) = self.sync.slots.remove(&l) {
                local::unwatch(&s.root);
            }
        }
        let healthy = self.mailbox_error.is_none();
        // Send now tries even when the last answer was an error: a post that
        // goes through is the proof the service is back.
        let force = std::mem::take(&mut self.sync.force);
        let now = unix_now();
        let heard = self.mailbox_checked.is_some_and(|t| now.saturating_sub(t) < HEARD_SECS);
        for (local_id, copy, group) in wanted {
            let Some(inst) = self.instances.iter().find(|i| i.id == local_id) else { continue };
            let root = inst.root.clone();
            // Read the instance again only when it changed since the last tick.
            let same = self.sync.slots.get(&local_id).and_then(|s| s.seen.as_ref()).is_some_and(|s| s.is(inst));
            let fresh = (!same).then(|| Fresh::of(inst));
            let playing = self.running(&root).is_some();
            if !self.sync.slots.contains_key(&local_id) {
                let Some(f) = &fresh else { continue };
                let engine = self.sync_open(&copy, &me, &my_name, &f.snap);
                local::watch(&root);
                let jars = Self::sync_dir().map(|dir| synccore::store::load_jars(&dir, &copy)).unwrap_or_default();
                let mut slot = Slot { before: engine.contact, engine, root: root.clone(), group: group.clone(), dirty: true, posting: false, applying: false, snap: f.snap.clone(), jars, jars_dirty: false, known: HashSet::new(), said: HashSet::new(), shrink: 0, pack_mode: None, pressed: None, newer: BTreeSet::new(), hidden: HashMap::new(), away: Vec::new(), unsent: 0, to: Vec::new(), seen: None };
                // A swap the last run stopped in the middle is finished now.
                match apply::recover(&root) {
                    Ok(Some(report)) => slot.engine.applied(&report),
                    Ok(None) => {}
                    Err(e) => log::warn!("finishing an interrupted sync apply at {}: {e:#}", root.display()),
                }
                self.sync.slots.insert(local_id.clone(), slot);
                // Events that came before this copy existed.
                let early: Vec<Event> = std::mem::take(&mut self.sync.early);
                for e in early {
                    self.sync_receive(e, cx);
                }
            }
            let members: Vec<(String, String)> = self
                .mailbox_groups()
                .iter()
                .find(|g| g.id == group)
                .map(|g| g.members.iter().filter(|m| m.joined && m.id != me).map(|m| (m.id.clone(), m.name.clone())).collect())
                .unwrap_or_default();
            let only = self.settings.friend_groups.iter().find(|g| g.id == group).and_then(|g| g.only_from(&me).map(str::to_string));
            let allow_sources = self.settings.allow_sources;
            let push_wait = self.settings.push_by_hand && !self.push_now.contains(&local_id);
            let busy = self.follow_busy(&root);
            // A task of this PC's still changing the instance (a Minecraft
            // change, an update of many mods): what it did so far waits for
            // the rest, so the friends get it as one change, not one pass for
            // each tick it ran over. A quick change ends before the next tick.
            let working = self.is_busy(&root);
            let jar_files = self.jar_group_files(&group);
            let fresh_groups = self.groups_fresh();
            let led = self.settings.friend_groups.iter().find(|g| g.id == group).map(|g| synccore::Lead {
                lead: g.lead.clone(),
                era: g.lead_seq,
                maker: g.owner.clone(),
                caught_up: self.mailbox_seq >= g.lead_seq,
            });
            let Some(slot) = self.sync.slots.get_mut(&local_id) else { continue };
            slot.group = group.clone();
            // Who leads, before anything made here is taken in or sent. Not
            // under a post or an apply: what they carry was made before.
            if let Some(led) = led.as_ref().filter(|_| fresh_groups && !slot.posting && !slot.applying)
                && slot.engine.set_lead(led)
            {
                slot.dirty = true;
                // What was asked under the old rule isn't asked any more.
                slot.hidden.clear();
            }
            let knows_lead = fresh_groups && led.is_none_or(|l| slot.engine.era >= l.era);
            if let Some(f) = fresh {
                slot.snap = f.snap;
                for (jar, v) in f.jars {
                    if slot.jars.get(&jar) != Some(&v) {
                        slot.jars.insert(jar, v);
                        slot.jars_dirty = true;
                    }
                }
                slot.seen = Some(f.seen);
            }
            let Some(seen) = &slot.seen else { continue };
            let (kept, twins) = (seen.kept.clone(), seen.twins.clone());
            let to_version = seen.pack.as_ref().map(|p| hopper::instance_ops::pack_version_label(&p.file_name)).unwrap_or_default();
            let snap = &slot.snap;
            // A save the app hasn't read in yet (a pack update that just
            // ended): its versions aren't recorded from the stale copy, and
            // nothing goes out until they are, with the mods.
            let ahead = local::disk_ahead(&root, snap);
            if healthy && heard {
                slot.engine.touch(now);
            }
            slot.engine.game_running = playing;
            // Copies the pack ships twice: never removed or shared as removed.
            // The engine keeps the list (saved) while the pack version stays.
            if slot.engine.keep_pack_jars(twins, snap) {
                slot.dirty = true;
            }
            // Jars got from the group or shared with it (jar sharing) are the
            // group's: with no record of theirs they would read as added
            // outside Hopper.
            if slot.engine.adopt_jars(&jar_files, &snap) {
                slot.dirty = true;
            }
            // Mods a friend's pack update dropped here: the pack took them,
            // they aren't missing.
            // Once the app has read the update's last save in.
            if !slot.applying
                && !ahead
                && let Some(dropped) = local::take_dropped(&root)
                && slot.engine.pack_landed(&dropped, snap)
            {
                slot.dirty = true;
            }
            // What the player did here since the last tick.
            // Not while an apply runs: what it writes is the friend's, and the
            // register moves only when it is done. Edits wait their turn.
            // Nor while the player's own pack update runs: the copy is
            // between two versions until it ends.
            let moving = local::is_pack_moving(&root);
            let edits = if slot.applying || moving { Vec::new() } else { local::take(&root) };
            let dropped_in = edits.iter().find(|e| matches!(e.why, Why::PackUpdate { .. })).map(|e| e.batch.clone());
            for edit in edits {
                // The disk already matched this at the last apply: nothing
                // here changed, so there is no change of the player's to send
                // (a friend's removal read back as a second, silent removal).
                if slot.engine.applied.get(&edit.key) == Some(&edit.now) {
                    continue;
                }
                if kept.contains(&edit.key) {
                    slot.engine.applied.insert(edit.key.clone(), edit.now.clone());
                    continue;
                }
                slot.engine.record_since(edit.clone(), 0, slot.pressed.as_ref());
                slot.engine.applied.insert(edit.key, edit.now);
                slot.dirty = true;
            }
            // The pack's version, the loader and the Minecraft version have no
            // hook of their own: a change of them here, not made by an apply,
            // is the player's.
            if !slot.applying && !ahead && !moving {
                // The pack's version and its loader go out as the action its
                // mods came in: a friend who is asked about the move waits
                // with all of it.
                let pack_moved = matches!((slot.engine.applied.get(&Key::Pack), snap.values.get(&Key::Pack)), (Some(v), Some(now)) if v != now);
                let mut moved = pack_moved.then(|| local::take_pack_moved(&root)).flatten().unwrap_or_default();
                if pack_moved && moved.batch.is_empty() {
                    moved.batch = dropped_in.unwrap_or_else(|| format!("{me}:pack:{now}"));
                }
                if pack_moved {
                    slot.engine.record_kept_from_move(&snap.values, &moved.batch, 0, slot.pressed.as_ref());
                }
                for key in local::VERSION_KEYS {
                    let Some(now_v) = snap.values.get(&key).cloned() else { continue };
                    match slot.engine.applied.get(&key) {
                        None => {
                            slot.engine.applied.insert(key, now_v);
                            slot.dirty = true;
                        }
                        Some(v) if *v != now_v => {
                            let why = if key == Key::Pack {
                                let (mode, picks) = slot.pack_mode.take().unwrap_or_default();
                                Why::PackUpdate { mode, picks, back: moved.back, to: to_version.clone() }
                            } else {
                                Why::Player
                            };
                            slot.engine.record_since(Edit { key: key.clone(), now: now_v.clone(), why, batch: moved.batch.clone() }, 0, slot.pressed.as_ref());
                            slot.engine.applied.insert(key, now_v);
                            slot.dirty = true;
                        }
                        Some(_) => {}
                    }
                }
                // The update is over: recorded just now, or it failed or was
                // cancelled and left the version as it was.
                if pack_moved || !working {
                    slot.pressed = None;
                }
            }
            // "Take changes from": the others wait for the player's yes.
            for (id, _) in &members {
                let trust = match &only {
                    Some(maker) if maker != id => Trust::AskFirst,
                    _ => Trust::Auto,
                };
                if slot.engine.trust.get(id).copied().unwrap_or_default() != trust {
                    slot.engine.set_trust(id, trust);
                    slot.dirty = true;
                }
                if slot.known.insert(id.clone()) && !slot.engine.members.contains_key(id) {
                    slot.engine.new_member(id);
                }
            }
            // Mods from a link: the setting that allows them all answers the
            // card by itself.
            if allow_sources {
                for r in slot.engine.reviews().into_iter().filter(|r| r.risk == synccore::Risk::NewSource) {
                    for k in &r.keys {
                        slot.engine.allow_source(k);
                    }
                    slot.engine.answer(r.id, Answer::Take, false);
                    slot.dirty = true;
                }
            }
            // Post what the group hasn't got.
            let to: Vec<String> = members.iter().map(|(id, _)| id.clone()).collect();
            let post = (healthy || force)
                && knows_lead
                && !push_wait
                && !((working || ahead) && !slot.applying && slot.engine.unsent(&to) > 0)
                && !slot.posting
                && !to.is_empty()
                && self.sync.post_failed_at.is_none_or(|t| t.elapsed() >= POST_RETRY);
            // Mods this PC keeps only here are never compared with a friend's.
            slot.engine.kept_here = kept.clone();
            let outs = if post { slot.engine.outbox(&to, &snap, 0) } else { Vec::new() };
            slot.unsent = slot.engine.unsent(&to);
            slot.to = to;
            let apply_now = !slot.applying && !ahead && !busy && root.is_dir() && (self.sync.ticks % 4 == 0 || slot.dirty);
            let plan = if apply_now {
                let mut p = slot.engine.plan();
                p.steps.retain(|s| !kept.contains(&s.key));
                p
            } else {
                ApplyPlan::default()
            };
            Self::sync_save(slot);
            if !outs.is_empty() {
                self.sync_post(&local_id, outs, cx);
            }
            if !plan.steps.is_empty() {
                self.sync_apply(&local_id, plan, false, cx);
            }
            // Files a group change left to download from the website, also
            // ones from before this start of Hopper.
            self.sync_fetch_by_hand(&root);
        }
        if self.sync.ticks % 4 == 0 {
            self.sync_java_follow();
        }
    }

    /// Opens Hopper's download window by itself for the group copy's
    /// website-only files. The player keeps the copy the same as the group,
    /// so they already said yes to the change; before, the change stopped at
    /// "Download by hand" until they found the button. The window opens
    /// behind Hopper without taking focus, and the download watcher puts
    /// each file in place as it lands. Each page opens once per run: one that
    /// doesn't come keeps the Retry button. Not while the game runs (the
    /// files wait for it to close anyway), and not without the window
    /// (Linux, macOS): browser tabs opening on their own would surprise.
    pub(super) fn sync_fetch_by_hand(&mut self, root: &Path) {
        if !cfg!(windows) || self.hold_reason(root).is_some() {
            return;
        }
        let pending = self.sync_group_pending(root);
        if pending.is_empty() {
            return;
        }
        // A page the player already started from the button is the window's.
        let busy: HashSet<String> = self.fetching.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|f| f.url.clone()).collect();
        let mut tried = self.sync.fetched.clone();
        tried.extend(busy);
        let pages = hopper::modpack::pages_to_fetch(&pending, &tried);
        if pages.is_empty() {
            return;
        }
        log::info!("group sync: opening the download window for {} website-only file(s) at {}", pages.len(), root.display());
        self.sync.fetched.extend(pages.iter().cloned());
        self.fetch_pages(root, pages, None);
    }

    // ---- Network ------------------------------------------------------------

    /// Posts one event (in parts when big) to the whole group: everyone gets
    /// the same records, each takes in only what is new to them.
    fn sync_post(&mut self, local_id: &str, outs: Vec<synccore::engine::Outgoing>, cx: &mut Context<Self>) {
        let Some(mb) = self.mailbox.clone() else { return };
        let Some(group_id) = self.sync.slots.get(local_id).map(|s| s.group.clone()) else { return };
        let in_group = self.sync.slots.values().filter(|s| s.group == group_id).count().max(1);
        let Some(slot) = self.sync.slots.get_mut(local_id) else { return };
        let mut changes: Vec<synccore::Change> = Vec::new();
        let mut full = false;
        let mut status = outs[0].status.clone();
        for o in &outs {
            let list = match &o.body {
                wire::Body::Tail(c) => c,
                wire::Body::Checkpoint(c) => {
                    full = true;
                    c
                }
            };
            for c in list {
                if !changes.iter().any(|x| x.dot == c.dot) {
                    changes.push(c.clone());
                }
            }
            status.needs_full |= o.status.needs_full;
            status.needs_state |= o.status.needs_state;
            // The list goes to whoever asked; one packet reaches the whole group.
            if status.state.is_empty() && !o.status.state.is_empty() {
                status.state = o.status.state.clone();
            }
        }
        let body = if full { wire::Body::Checkpoint(changes) } else { wire::Body::Tail(changes) };
        let mut copies = BTreeMap::new();
        copies.insert(slot.engine.copy.clone(), (body, status, outs[0].hash.clone()));
        let packet = wire::Packet { version: wire::WIRE_VERSION, from: slot.engine.me.clone(), group: slot.group.clone(), copies };
        // What the relay keeps per sender is capped: cut the post to this
        // copy's share, the rest follows once the friends have acked this.
        let limits = wire::RelayLimits::default();
        let copies = in_group << slot.shrink.min(8);
        let Some(fitted) = wire::fit(&packet, &limits, PART_BYTES, copies) else {
            log::warn!("a sync packet of {} is too big for the relay", slot.engine.copy);
            self.sync.post_failed_at = Some(Instant::now());
            let text = "This group has more to share than Hopper can send at once. Remove a few mods you don't need to share, or stop sharing another pack in this group.".to_string();
            if self.publish_said.as_deref() != Some(text.as_str()) {
                cx.emit(StoreEvent::Notice(text.clone(), true));
                self.publish_said = Some(text);
            }
            return;
        };
        if fitted.kept < fitted.of {
            log::info!("sending {} of {} sync records of {} now, the rest after the friends have taken these", fitted.kept, fitted.of, slot.engine.copy);
        }
        let parts = fitted.parts;
        slot.posting = true;
        let (gid, copy, name) = (slot.group.clone(), slot.engine.copy.clone(), slot.engine.name.clone());
        let local_id = local_id.to_string();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let n = parts.len();
                    for (i, p) in parts.iter().enumerate() {
                        let inst = wire::part_key(&format!("{PREFIX}{copy}"), i, n);
                        mb.publish_with(&[], std::slice::from_ref(&gid), &inst, "~sync", &name, &format!("HOP-{p}"), &[], &BTreeMap::new(), "")?;
                    }
                    Ok::<(), anyhow::Error>(())
                })
                .await;
            this.update(cx, |s, cx| s.sync_posted(&local_id, outs, r, cx)).ok();
        })
        .detach();
    }

    fn sync_posted(&mut self, local_id: &str, outs: Vec<synccore::engine::Outgoing>, r: anyhow::Result<()>, cx: &mut Context<Self>) {
        let Some(slot) = self.sync.slots.get_mut(local_id) else { return };
        slot.posting = false;
        match r {
            Ok(()) => {
                for o in &outs {
                    slot.engine.sent(o);
                }
                slot.unsent = slot.engine.unsent(&slot.to);
                slot.shrink = slot.shrink.saturating_sub(1);
                slot.dirty = true;
                Self::sync_save(slot);
                // A Push by hand went out.
                self.push_now.remove(local_id);
                self.to_push.remove(local_id);
                self.publish_said = None;
                // It went through, so the service is there.
                self.mailbox_error = None;
            }
            Err(e) => {
                log::warn!("sending changes to the group: {e:#}");
                self.sync.post_failed_at = Some(Instant::now());
                // The relay's storage caps: try again with half as much.
                let full = e.downcast_ref::<hopper::mailbox::MailboxError>().is_some_and(|m| m.status == 409 && matches!(m.code.as_str(), "storage_full" | "group_packs_full"));
                if full && slot.shrink < 8 {
                    slot.shrink += 1;
                    cx.notify();
                    return;
                }
                let text = hopper::mailbox::says(&e);
                if self.publish_said.as_deref() != Some(text.as_str()) {
                    cx.emit(StoreEvent::Notice(text.clone(), true));
                    self.publish_said = Some(text);
                }
            }
        }
        cx.notify();
    }

    /// The feed answered: every event of this answer is measured from the
    /// contact before it.
    pub(super) fn sync_feed_answered(&mut self) {
        for s in self.sync.slots.values_mut() {
            s.before = s.engine.contact;
        }
    }

    /// An event of the feed: a part of a friend's packet for one of the
    /// copies here. Taken in at once; what it changes lands on the next tick.
    pub(super) fn sync_receive(&mut self, e: Event, cx: &mut Context<Self>) {
        // A group member's list of shared jars rides the same channel; it is
        // not a sync packet (design/local-jar-sharing.md).
        if hopper::jarshare::announce::is_list(&e.inst) {
            self.jar_got_list(&e, cx);
            return;
        }
        let Some(copy) = parse_inst(&e.inst).map(str::to_string) else { return };
        if e.from == self.mailbox_id() {
            return;
        }
        if !self.sync.slots.values().any(|s| s.engine.copy == copy) {
            self.sync.early.retain(|x| !(x.from == e.from && x.inst == e.inst));
            if self.sync.early.len() < EARLY_MAX {
                self.sync.early.push(e);
            }
            return;
        }
        let part = e.code.strip_prefix("HOP-").unwrap_or(&e.code);
        let asm = self.sync.parts.entry((e.from.clone(), copy.clone())).or_default();
        let packet = match asm.push(part) {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(wire::WireError::OutOfDate { version }) => {
                if let Some(slot) = self.sync.by_copy(&copy) {
                    // Newer than this Hopper reads: this one must update. Older:
                    // the friend must (their Friends row says so).
                    if version > wire::WIRE_VERSION {
                        slot.newer.insert(e.from.clone());
                    } else {
                        slot.newer.remove(&e.from);
                    }
                    slot.engine.note_out_of_date(&e.from);
                    slot.dirty = true;
                    Self::sync_save(slot);
                }
                cx.notify();
                return;
            }
            Err(err) => {
                log::warn!("a damaged sync packet from {}: {err}", e.from);
                return;
            }
        };
        let mb_id = self.mailbox_id();
        let Some(slot) = self.sync.by_copy(&copy) else { return };
        if packet.from == mb_id {
            return;
        }
        let got = take_in(&mut slot.engine, &mut slot.away, slot.before, packet, Arrival { seq: e.seq, at: e.at });
        slot.newer.retain(|m| slot.engine.outdated.contains(m));
        slot.dirty = true;
        Self::sync_save(slot);
        let notes = got.notes;
        for n in notes {
            cx.emit(StoreEvent::Notice(n, false));
        }
        cx.notify();
    }

    /// A member's copy event sent the old way: a real recipe code where this
    /// build sends only the settings carrier. Their Hopper is older than the
    /// sync core and can't read the group's changes, so their row says "Out
    /// of date" (the event was dropped without a word before, and the row
    /// read "Not heard from yet" for good).
    pub(super) fn sync_legacy_copy(&mut self, e: &Event, cx: &mut Context<Self>) {
        let mut said = false;
        for slot in self.sync.slots.values_mut() {
            if !e.groups.contains(&slot.group) || slot.engine.copy != synccore::copy_id(&slot.group, &e.inst) {
                continue;
            }
            slot.newer.remove(&e.from);
            slot.engine.note_out_of_date(&e.from);
            slot.dirty = true;
            Self::sync_save(slot);
            said = true;
        }
        if said {
            cx.notify();
        }
    }

    /// Pull now: reads everyone's latest events from the relay and takes
    /// them in. Says what it found when done.
    pub(super) fn sync_pull(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(mb) = self.mailbox_or_say(cx) else { return };
        let Some(local_id) = self.sync.slots.iter().find(|(_, s)| s.root == root).map(|(l, _)| l.clone()) else { return };
        self.group_pulling.insert(local_id.clone(), true);
        self.group_pulled.remove(&local_id);
        cx.notify();
        let root = root.to_path_buf();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { mb.feed(0, 0, "") }).await;
            this.update(cx, |s, cx| {
                match r {
                    Ok(feed) => {
                        s.mailbox_checked = Some(unix_now());
                        s.sync_feed_answered();
                        for e in feed.events.into_iter().filter(|e| e.kind() == Kind::Recipe && e.inst.starts_with(PREFIX)) {
                            s.sync_receive(e, cx);
                        }
                    }
                    Err(e) => {
                        log::warn!("Pull now couldn't reach the group: {e:#}");
                        s.group_pulling.insert(local_id.clone(), false);
                    }
                }
                s.sync_tick(cx);
                s.sync_pulled(&local_id, &root, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Pull now's end: the copy's chip says what happened.
    fn sync_pulled(&mut self, local_id: &str, root: &Path, cx: &mut Context<Self>) {
        let Some(reached) = self.group_pulling.remove(local_id) else { return };
        let Some(after) = self.group_status(root) else { return };
        let (text, bad) = hopper::groupstatus::pull_says(reached, 0, &[], &after, unix_now());
        self.group_pulled.insert(local_id.to_string(), (text.clone(), bad, Instant::now()));
        cx.emit(StoreEvent::Notice(text, bad));
        cx.notify();
    }

    // ---- Applying -----------------------------------------------------------

    /// Runs `plan` on the instance, off the UI thread. A put back is the same
    /// swap with the steps made from the drift.
    fn sync_apply(&mut self, local_id: &str, plan: ApplyPlan, put_back: bool, cx: &mut Context<Self>) {
        let _ = cx;
        let Some(gid) = self.sync.slots.get(local_id).map(|s| s.group.clone()) else { return };
        let group = self.mailbox_groups().iter().find(|g| g.id == gid).map(|g| g.name.clone()).unwrap_or_default();
        let Some(slot) = self.sync.slots.get_mut(local_id) else { return };
        if slot.applying {
            return;
        }
        slot.applying = true;
        let (root, copy) = (slot.root.clone(), slot.engine.copy.clone());
        let pack_keeps = slot.engine.pack_keeps.clone();
        let allow = self.settings.allow_sources;
        let name = self.instance(&root).map(|i| i.name.clone()).unwrap_or_default();
        let javas = self.javas().map(<[_]>::to_vec).unwrap_or_default();
        let who: Vec<String> = {
            let mut w: Vec<String> = plan.steps.iter().map(|s| s.name.clone()).filter(|n| !n.is_empty()).collect();
            w.dedup();
            w
        };
        let title = match who.as_slice() {
            [one] if !put_back => format!("Updating {name} from {one}"),
            _ if put_back => format!("Putting {name} back as the group has it"),
            _ => format!("Updating {name} from the group"),
        };
        let local_id = local_id.to_string();
        let _ = copy;
        // Cancelled while it waited its turn: as when it's cancelled while it
        // runs, or this copy would never take in a change again.
        let cancelled = SyncApplied { local: local_id.clone(), report: failed(&plan, "Cancelled."), put_back };
        let stopped = IfStopped::new(self.tx.clone(), Msg::SyncApplied(Box::new(cancelled)));
        self.spawn_instance_job_quiet(&root.clone(), title, move |job| {
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Until `finish` has saved what `run` swapped.
                let _edit = hopper::instances::edit_lock(&root);
                let Some(inst) = hopper::instances::load(&root) else {
                    return failed(&plan, "the instance couldn't be read");
                };
                // A copy the pack ships twice is never removed, even when the
                // engine's list of them is a tick old.
                let mut plan = plan.clone();
                bridge::prepare_plan(&inst, &pack_keeps, &mut plan);
                let fetch = bridge::InstFetch::prepare(&inst, &plan, allow, &group, job).with_javas(javas);
                let since = unix_now();
                let report = apply::run(&root, &plan, &fetch, job);
                if let Err(e) = fetch.finish(&plan, &report) {
                    log::warn!("updating the instance's records after a sync apply: {e:#}");
                }
                // A friend's move to another Minecraft: its mods' files are
                // the ones for that version, which History says.
                if let Some(mc) = apply::minecraft_mark(&plan, &report) {
                    hopper::backups::mark_minecraft(&root, since, &mc);
                }
                if let Some(line) = apply::done_line(&plan, &report) {
                    job.detail(line);
                }
                report
            }));
            let report = run.unwrap_or_else(|_| failed(&plan, "Hopper hit a bug and stopped this task."));
            stopped.ended();
            Ok(Msg::SyncApplied(Box::new(SyncApplied { local: local_id, report, put_back })))
        });
    }

    pub(super) fn on_sync_applied(&mut self, a: SyncApplied, cx: &mut Context<Self>) {
        let Some(slot) = self.sync.slots.get_mut(&a.local) else { return };
        slot.applying = false;
        if !a.put_back {
            slot.engine.applied(&a.report);
        }
        slot.dirty = true;
        let root = slot.root.clone();
        let mut done = 0;
        let mut loader = false;
        let mut said: Vec<String> = Vec::new();
        for r in &a.report.results {
            match &r.outcome {
                Outcome::Done => {
                    done += 1;
                    loader |= matches!(r.key, Key::Loader | Key::Game);
                }
                Outcome::Failed(why) => {
                    log::warn!("a synced change didn't go in ({:?}): {why}", r.key);
                    // The friend's shown name, never their mailbox id.
                    let who = slot.engine.log.changes.get(&r.by).map(|(c, _)| c.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "a friend".into());
                    // Number 0 is no friend's change: the player matched the lead.
                    let line = if r.by.n == 0 { format!("Couldn't match the group. {why} Hopper tries again.") } else { format!("Couldn't take in {who}'s change. {why} Hopper tries again.") };
                    if slot.said.insert(format!("{:?}|{}", r.key, r.by.n)) {
                        said.push(line);
                    }
                }
                Outcome::Blocked | Outcome::Retry { .. } => {}
            }
        }
        Self::sync_save(slot);
        // The loader the group moved to is installed like a change in Settings.
        if loader && self.running(&root).is_none()
            && let Some(inst) = hopper::instances::load(&root)
        {
            self.install_loader(inst);
        }
        if done > 0 || a.report.results.iter().any(|r| r.outcome == Outcome::Blocked) {
            self.want_group_needs(&root);
            self.handle(Msg::InstanceChanged(root.clone()), cx);
        } else if let Some(inst) = self.instance(&root).cloned() {
            // A change that only left website-only files still listed them.
            self.read_pending(&inst);
        }
        self.sync_fetch_by_hand(&root);
        for line in said.into_iter().take(1) {
            cx.emit(StoreEvent::Notice(line, true));
        }
        if let Some(id) = self.group_copy(&root).map(|c| c.local.clone()) {
            self.group_pulled.remove(&id);
        }
        cx.notify();
    }

    // ---- The chip and the cards ---------------------------------------------

    /// Whether the instance with this id is a group copy run by the sync core.
    pub(super) fn sync_has_copy(&self, id: &str) -> bool {
        self.sync.slots.contains_key(id)
    }

    /// The browser-download files at `root` that this group copy still has to
    /// have by hand: the ones the group wants (its copy of the mod is the
    /// file waiting, or the pack's own), not what the player keeps only here
    /// or the group removed.
    pub(super) fn sync_group_pending(&self, root: &Path) -> Vec<hopper::modpack::Pending> {
        let Some(slot) = self.sync.slots.values().find(|s| s.root == root) else { return Vec::new() };
        let Some(inst) = self.instance(root) else { return Vec::new() };
        self.pending(root)
            .iter()
            .filter(|p| {
                if p.project_id == 0 || inst.only_here.contains_key(&format!("p:{}", p.project_id)) {
                    return false;
                }
                match slot.engine.value(&Key::Mod(format!("cf:{}", p.project_id))) {
                    Value::File { file, .. } => p.file_id != 0 && file == format!("cf:{}", p.file_id),
                    Value::Gone | Value::PackRemoved => false,
                    _ => p.addon.as_ref().is_some_and(|a| a.from_pack),
                }
            })
            .cloned()
            .collect()
    }

    /// The ids of the copies that hold changes back for Push.
    pub(super) fn sync_copy_ids(&self) -> impl Iterator<Item = &String> {
        self.sync.slots.keys().filter(|id| self.sync_held(id).is_some())
    }

    /// How many of its own changes the copy holds back for Push.
    pub(super) fn sync_held(&self, id: &str) -> Option<usize> {
        let s = self.sync.slots.get(id)?;
        // A friend's older Hopper is theirs to fix: it doesn't hide what this copy holds back.
        match s.engine.status_counting(&s.snap, s.engine.reviews().len(), |m| s.newer.contains(m)) {
            Status::Sending(n) if self.settings.push_by_hand && !self.push_now.contains(id) => Some(n),
            _ => None,
        }
    }

    /// The chip's state for a group copy, from the engine's status and the
    /// words the screens already have.
    pub(super) fn sync_chip(&self, root: &Path, connected: bool) -> Option<Chip> {
        let (local_id, slot) = self.sync.slots.iter().find(|(_, s)| s.root == root)?;
        // Only a friend whose Hopper is newer than this one can make this PC's state "out of date";
        // a friend with an older Hopper shows on their own row and the pack update's lines.
        let status = slot.engine.status_counting(&slot.snap, slot.engine.reviews().len(), |m| slot.newer.contains(m));
        let by_hand: Vec<String> = self.group_pending(root).into_iter().map(|p| p.name).collect();
        let playing = self.running(root).is_some();
        let checked = self.mailbox_checked;
        if let Status::OutOfDate(who) = &status {
            let who = if who.is_empty() { "A friend".to_string() } else { who.clone() };
            return Some(Chip::Cant { why: format!("{who}'s Hopper is newer and sends changes this one can't read. Update Hopper to keep up with the group."), again: false, mods: Vec::new() });
        }
        if !connected {
            return Some(Chip::Offline { checked });
        }
        if !by_hand.is_empty() {
            return Some(Chip::ByHand { mods: by_hand });
        }
        let waiting = slot.engine.plan();
        let retry = waiting.waits.iter().any(|(_, w)| matches!(w, synccore::Wait::Retry { .. }));
        Some(match status {
            Status::NeedsYou(n) => {
                let reviews = slot.engine.reviews();
                let only_asks = !reviews.is_empty() && reviews.iter().all(|r| r.risk == synccore::Risk::AskFirst);
                if only_asks {
                    let mut from: Vec<hopper::syncmode::Parked> = Vec::new();
                    for r in &reviews {
                        let id = r.changes.first().map(|d| d.author.clone()).unwrap_or_default();
                        match from.iter_mut().find(|p| p.id == id) {
                            Some(p) => p.changes += r.changes.len(),
                            None => from.push(hopper::syncmode::Parked { id, name: r.who.clone(), changes: r.changes.len() }),
                        }
                    }
                    let only = self.only_from_group(&slot.group).map(|(_, n)| n).unwrap_or_default();
                    Chip::Parked { from, only }
                } else {
                    let title = if n == 1 { "A change waits for your answer".to_string() } else { format!("{n} changes wait for your answer") };
                    Chip::WaitsForYou { title }
                }
            }
            Status::Differs(n) => Chip::Behind { mods: n, missing: slot.engine.missing(&slot.snap).len() == n },
            Status::Behind(n) if retry => Chip::Cant { why: format!("{n} of the group's changes didn't go in."), again: true, mods: Vec::new() },
            Status::Behind(n) if playing && slot.engine.game_running => Chip::WaitsForGame { what: vec![if n == 1 { "1 change".to_string() } else { format!("{n} changes") }] },
            Status::Behind(n) => {
                let mut from: Vec<String> = waiting.steps.iter().map(|s| s.name.clone()).filter(|n| !n.is_empty()).collect();
                from.sort();
                from.dedup();
                Chip::Updating { changes: n, from }
            }
            Status::Sending(n) if self.settings.push_by_hand && !self.push_now.contains(local_id) => Chip::ToPush { changes: n, after: None },
            Status::Sending(_) => Chip::Sending,
            Status::InSync => {
                let needs = self.group_needs(root);
                if needs.is_empty() { Chip::InStep { checked } } else { Chip::NeedsMod { needs: needs.to_vec() } }
            }
            Status::OutOfDate(_) => unreachable!("handled above"),
        })
    }

    /// "Pull from Mia": answers every card of hers with yes.
    pub(super) fn sync_take_from(&mut self, root: &Path, who: &str, cx: &mut Context<Self>) {
        let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root) else { return };
        let ids: Vec<u64> = slot
            .engine
            .reviews()
            .into_iter()
            .filter(|r| r.risk == synccore::Risk::AskFirst && r.changes.iter().any(|d| d.author == who))
            .map(|r| r.id)
            .collect();
        for id in ids {
            slot.engine.answer(id, Answer::Take, false);
        }
        slot.dirty = true;
        Self::sync_save(slot);
        self.sync_tick(cx);
    }

    /// Who changed the mod last, when it wasn't this PC: "Turned off by Mia".
    pub fn sync_mark(&self, root: &Path, a: &hopper::instances::Addon) -> Option<String> {
        let slot = self.sync.slots.values().find(|s| s.root == root)?;
        let key = local::key_of(a);
        let c = slot.engine.last_change(&key)?;
        if c.dot.author == slot.engine.me || c.name.is_empty() {
            return None;
        }
        // Changed here since: the mark is out of date.
        if slot.engine.applied.get(&key) != Some(&c.now) && !matches!(c.now, Value::PackDefault) {
            return None;
        }
        let who = &c.name;
        Some(match (&c.was, &c.now) {
            (_, Value::Gone | Value::PackRemoved) => format!("Removed by {who}"),
            (_, Value::PackOff | Value::File { on: false, .. }) => format!("Turned off by {who}"),
            (Value::PackOff | Value::File { on: false, .. }, Value::PackDefault | Value::File { on: true, .. }) => format!("Turned on by {who}"),
            (Value::Gone, Value::File { .. }) => format!("Added by {who}"),
            (_, Value::File { .. } | Value::PackDefault) => format!("Updated by {who}"),
            _ => return None,
        })
    }

    /// Who changed the group pack last, and how: ("Mia turned off 2 mods",
    /// when in unix seconds). Their latest change that still stands counts,
    /// with the others of its batch the same way. Changes this PC made aren't
    /// news, and neither is what others did to a mod kept only on this PC.
    /// The third part is a mod key only a site can name: the screen asks for
    /// it (`modnames::lookup`) and the line reads by name once it is in.
    pub fn sync_changed_by(&self, root: &Path) -> Option<(String, u64, Option<String>)> {
        let slot = self.sync.slots.values().find(|s| s.root == root)?;
        let inst = self.instance(root)?;
        let kept = only_here_keys(inst);
        let eng = &slot.engine;
        let verb = |c: &synccore::Change| -> &'static str {
            match (&c.key, &c.was, &c.now) {
                (Key::Lock(_), _, Value::Gone) => "unlocked",
                (Key::Lock(_), _, _) => "locked",
                (Key::Loader, _, _) => "changed",
                (Key::Pack | Key::Game, _, _) => "updated",
                (_, _, Value::Gone | Value::PackRemoved) => "took out",
                (_, _, Value::PackOff | Value::File { on: false, .. }) => "turned off",
                (_, Value::PackOff | Value::File { on: false, .. }, Value::PackDefault | Value::File { on: true, .. }) => "turned on",
                (_, Value::Gone, Value::File { .. }) => "added",
                _ => "updated",
            }
        };
        // The changes that still stand: the register's winners.
        let standing: Vec<(&synccore::Change, u64)> = eng
            .log
            .changes
            .values()
            .filter(|(c, _)| c.dot.author != eng.me && !c.name.is_empty() && !kept.contains(&c.key))
            .filter(|(c, _)| eng.last_change(&c.key).is_some_and(|w| w.dot == c.dot))
            .map(|(c, a)| (c, a.map_or(0, |a| a.at)))
            .collect();
        let (last, at) = standing.iter().max_by_key(|(c, at)| (*at, c.lamport)).copied()?;
        let v = verb(last);
        let n = standing
            .iter()
            .filter(|(c, _)| matches!(c.key, Key::Mod(_) | Key::Lock(_)) && c.dot.author == last.dot.author && c.batch == last.batch && verb(c) == v)
            .count();
        let mut ask = None;
        let what = match &last.key {
            Key::Loader => "the loader".to_string(),
            Key::Pack | Key::Game => "the pack".to_string(),
            Key::Mod(k) | Key::Lock(k) if n == 1 => {
                // The file the change names, from either side: a removed mod's
                // file is only in what it was.
                let file = [&last.now, &last.was].into_iter().find_map(|v| if let Value::File { file, .. } = v { Some(file.as_str()) } else { None });
                let past = hopper::modnames::names().past(root, Instant::now());
                let (name, wants) = mod_name(k, file, &inst.addons, &past, hopper::modnames::names());
                if wants {
                    ask = Some(k.clone());
                }
                name.unwrap_or_else(|| "a mod".to_string())
            }
            _ => format!("{n} mods"),
        };
        Some((format!("{} {v} {what}", last.name), at, ask))
    }

    /// Who locked the mod last (a lock record's author), when it wasn't this PC.
    pub fn sync_lock_mark(&self, root: &Path, a: &hopper::instances::Addon) -> Option<String> {
        let slot = self.sync.slots.values().find(|s| s.root == root)?;
        let Key::Mod(k) = local::key_of(a) else { return None };
        let c = slot.engine.last_change(&Key::Lock(k))?;
        if c.dot.author == slot.engine.me || c.name.is_empty() || matches!(c.now, Value::Gone) {
            return None;
        }
        (a.locked || !a.locked_version.is_empty()).then(|| format!("Locked by {}", c.name))
    }

    // ---- The seven states, the cards and the notes ---------------------------

    /// Where the copy at `root` stands, for the one function that words it
    /// ([`hopper::syncchip::group_look`]). A friend's out-of-date Hopper is not
    /// in it (that is their Friends row's and the pack update's line); this
    /// Hopper being too old is.
    pub fn sync_state(&self, root: &Path, connected: bool) -> Option<hopper::syncchip::SyncState> {
        use hopper::syncchip::{SyncIn, sync_state};
        let (local_id, slot) = self.sync.slots.iter().find(|(_, s)| s.root == root)?;
        let cards = self.sync_cards(root).len();
        let waiting = slot.engine.plan();
        let retry = waiting.waits.iter().any(|(_, w)| matches!(w, synccore::Wait::Retry { .. }));
        let mut from: Vec<String> = waiting.steps.iter().map(|s| s.name.clone()).filter(|n| !n.is_empty()).collect();
        from.sort();
        from.dedup();
        let too_old = slot.newer.iter().find(|m| slot.engine.outdated.contains(*m)).map(|m| self.sync_member_name(slot, m));
        // Who could still take this PC's changes in: friends of the group on an
        // older Hopper never will; a current one that hasn't acked yet may.
        let me = self.mailbox_id();
        let (mut friends_old, mut current_unacked, mut friends_current) = (Vec::new(), false, false);
        let others = self.mailbox_groups().iter().find(|g| g.id == slot.group).map(|g| g.members.as_slice()).unwrap_or_default();
        for m in others.iter().filter(|m| m.joined && m.id != me && !slot.newer.contains(&m.id)) {
            if slot.engine.outdated.contains(&m.id) {
                friends_old.push(if m.name.is_empty() { self.sync_member_name(slot, &m.id) } else { m.name.clone() });
            } else {
                friends_current = true;
                current_unacked |= !slot.engine.acked_by(&m.id);
            }
        }
        Some(sync_state(&SyncIn {
            // Hidden cards don't hold the chip at "Needs you"; every
            // friend's out-of-date Hopper is left out here too.
            status: slot.engine.status_counting(&slot.snap, cards, |_| false),
            cards,
            too_old,
            friends_old,
            current_unacked,
            friends_current,
            connected,
            unsent: slot.unsent,
            applying: slot.applying || self.group_pulling(root),
            pack: waiting.steps.iter().any(|s| s.key == Key::Pack) || waiting.waits.iter().any(|(k, _)| *k == Key::Pack),
            game: self.running(root).is_some() && slot.engine.game_running,
            failing: retry || self.group_pulled(root).is_some_and(|(_, bad)| bad),
            from,
            push_by_hand: self.settings.push_by_hand && !self.push_now.contains(local_id),
            checked: self.mailbox_checked,
            follows: slot.engine.follows().then(|| {
                let name = self.lead_followed(root).unwrap_or_else(|| "the lead".into());
                (name, self.sync_drift_rows(root).len() + self.settings_apart(root).iter().map(|(_, n)| n).sum::<usize>())
            }),
        }))
    }

    /// Whether the copy of the instance `id` has something another way than
    /// its group that isn't a change on its way.
    pub(super) fn sync_differs_on_purpose(&self, id: &str) -> bool {
        self.sync.slots.get(id).is_some_and(|s| !s.engine.pins.is_empty())
    }

    /// Who led the copy's group when, for its shared settings, with who does
    /// now and the number of that choice. None: not settled here yet.
    pub(super) fn sync_led(&self, id: &str, lead_seq: u64) -> Option<(String, u64, Vec<hopper::configsync::Led>)> {
        let e = &self.sync.slots.get(id)?.engine;
        (self.groups_fresh() && e.era == lead_seq).then(|| (e.lead.clone(), e.era, e.led_times()))
    }

    /// This PC's own group changes the friends service has not taken yet,
    /// per pack (its name, how many). Changes held back for Push are not in
    /// it: the player decides when those go. Empty when friends sync is off.
    pub fn sync_unsent(&self) -> Vec<(String, usize)> {
        if self.mailbox.is_none() || !self.settings.peer_sync {
            return Vec::new();
        }
        let mut out: Vec<(String, usize)> = self
            .sync
            .slots
            .iter()
            .filter(|(id, s)| s.unsent > 0 && !(self.settings.push_by_hand && !self.push_now.contains(*id)))
            .map(|(id, s)| (self.instances.iter().find(|i| &i.id == id).map(|i| i.name.clone()).unwrap_or_default(), s.unsent))
            .collect();
        out.sort();
        out
    }

    /// "Send now": posts what hasn't gone out, at once, whatever the last
    /// answer of the service was.
    pub fn sync_send_now(&mut self, cx: &mut Context<Self>) {
        self.sync.post_failed_at = None;
        self.sync.force = true;
        self.sync_tick(cx);
        cx.notify();
    }

    /// The friends service answers (the chip says Offline when it doesn't).
    pub fn sync_connected(&self) -> bool {
        matches!(self.sync_status(), super::friends::SyncStatus::Ok)
    }

    /// A group member's name for a line about them: their friend name, else
    /// the name they sent the group, else the group's own list; a member none
    /// of those name is "A member of <group>", never a bare "a friend".
    fn sync_member_name(&self, slot: &Slot, id: &str) -> String {
        let group = self.mailbox_groups().iter().find(|g| g.id == slot.group);
        hopper::syncchip::member_name(
            self.mailbox_friends().iter().find(|f| f.id == id).map(|f| f.name.as_str()),
            slot.engine.members.get(id).map(|m| m.name.as_str()),
            group.and_then(|g| g.members.iter().find(|m| m.id == id)).map(|m| m.name.as_str()),
            group.map_or("", |g| g.name.as_str()),
        )
    }

    /// The friends whose Hopper is older than this one (they can't send what
    /// this one reads, or read what it sends): for their Friends row and the
    /// pack update's lines.
    pub fn sync_old_friends(&self, root: &Path) -> Vec<String> {
        let Some(slot) = self.sync.slots.values().find(|s| s.root == root) else { return Vec::new() };
        slot.engine.outdated.iter().filter(|m| !slot.newer.contains(*m)).map(|m| self.sync_member_name(slot, m)).collect()
    }

    /// This PC's last `limit` sends from the copy at `root` and who has each:
    /// the group's name, the rows, and what the newest one comes to for the
    /// chip. `None` when nothing was sent from here.
    pub fn sync_sent(&self, root: &Path, limit: usize) -> Option<(String, Vec<crate::sync_cards::SentRow>, hopper::syncchip::SentNews)> {
        use synccore::sent::Has;
        let slot = self.sync.slots.values().find(|s| s.root == root)?;
        let sends = slot.engine.sends(limit);
        let group = self.mailbox_groups().iter().find(|g| g.id == slot.group)?;
        let me = self.mailbox_id();
        // A friend on a newer Hopper sends nothing this one can read, so it
        // can't tell what they have.
        let friends: Vec<_> = group.members.iter().filter(|m| m.joined && m.id != me && !slot.newer.contains(&m.id)).collect();
        let mut news = None;
        let rows: Vec<_> = sends
            .into_iter()
            .map(|sent| {
                let (mut have, mut waiting, mut arriving) = (Vec::new(), Vec::new(), false);
                for m in &friends {
                    let name = self.sync_member_name(slot, &m.id);
                    match slot.engine.has(&m.id, &sent) {
                        Has::Yes => have.push((m.mc_id.clone(), name)),
                        h => {
                            arriving |= h != Has::NotYet;
                            waiting.push(name);
                        }
                    }
                }
                news.get_or_insert_with(|| hopper::syncchip::SentNews {
                    have: have.iter().map(|(_, n)| n.clone()).collect(),
                    waiting: waiting.clone(),
                    arriving,
                    at: sent.at,
                });
                crate::sync_cards::SentRow { sent, have, waiting }
            })
            .collect();
        Some((group.name.clone(), rows, news?))
    }

    /// What is still to come into the copy at `root`, for "Behind".
    pub fn sync_coming(&self, root: &Path) -> Vec<synccore::Step> {
        self.sync.slots.values().find(|s| s.root == root).map(|s| s.engine.lands()).unwrap_or_default()
    }

    /// The "Needs you" cards of the copy, without the ones put aside.
    pub fn sync_cards(&self, root: &Path) -> Vec<synccore::cards::Card> {
        let Some(slot) = self.sync.slots.values().find(|s| s.root == root) else { return Vec::new() };
        synccore::cards::cards(&slot.engine).into_iter().filter(|c| slot.hidden.get(&c.id).is_none_or(|latest| c.latest > *latest)).collect()
    }

    /// "Not now" / "Stay here": the card goes until its friend sends more.
    pub fn sync_hide_card(&mut self, root: &Path, card: &synccore::cards::Card, cx: &mut Context<Self>) {
        if let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root) {
            slot.hidden.insert(card.id, card.latest);
        }
        cx.notify();
    }

    /// The card's answer, and the same answer for the other cards of its kind
    /// when `others` is set ("Do the same for the other 3").
    pub fn sync_answer_card(&mut self, root: &Path, card: &synccore::cards::Card, answer: Answer, others: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root) else { return };
        let mut ids = vec![card.id];
        if others {
            let rank = card.risk.clone();
            ids.extend(slot.engine.reviews().into_iter().filter(|r| r.id != card.id && r.risk == rank).map(|r| r.id));
        }
        for id in ids {
            if answer == Answer::Take {
                for r in slot.engine.reviews().into_iter().filter(|r| r.id == id && r.risk == synccore::Risk::NewSource) {
                    for k in &r.keys {
                        slot.engine.allow_source(k);
                    }
                }
            }
            slot.engine.answer(id, answer, false);
        }
        slot.dirty = true;
        Self::sync_save(slot);
        self.sync_tick(cx);
        cx.notify();
    }

    /// The rows of "This PC differs": mods Hopper keeps only here are not in it.
    pub fn sync_drift_rows(&self, root: &Path) -> Vec<synccore::cards::DriftRow> {
        let Some(slot) = self.sync.slots.values().find(|s| s.root == root) else { return Vec::new() };
        let kept = self.instance(root).map(only_here_keys).unwrap_or_default();
        synccore::cards::drift_rows(&slot.engine, &slot.snap).into_iter().filter(|r| !kept.contains(&r.drift.key)).collect()
    }

    /// Remove (or add) these mods for everyone: their differences become this
    /// player's changes, once. `keys`: only these mods (a row's button, which
    /// removes whatever differs about the mod); none is all of them (only
    /// what is missing or added here).
    pub fn sync_share_keys(&mut self, root: &Path, keys: Option<Vec<Key>>, cx: &mut Context<Self>) {
        let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root) else { return };
        let drifts: Vec<_> = slot.engine.drift(&slot.snap).into_iter().filter(|d| keys.as_ref().is_none_or(|k| k.contains(&d.key))).collect();
        let batch = format!("{}:drift:{}", slot.engine.me, unix_now());
        let mut edits = if keys.is_some() { local::row_edits(&drifts, &batch) } else { local::share_edits(&drifts, &batch) };
        // What was kept here under a lead goes out as it is here: done in
        // Hopper, so as the player's own change, not one made outside it.
        edits.extend(slot.engine.apart().into_iter().filter(|a| keys.as_ref().is_some_and(|k| k.contains(&a.key))).map(|a| {
            let why = if a.key == Key::Pack { Why::PackUpdate { mode: PackMode::default(), picks: PackPicks::default(), back: false, to: String::new() } } else { Why::Player };
            Edit { key: a.key, now: a.here, why, batch: batch.clone() }
        }));
        for e in edits {
            let (key, now) = (e.key.clone(), e.now.clone());
            slot.engine.record(e, 0);
            slot.engine.applied.insert(key, now);
        }
        slot.dirty = true;
        Self::sync_save(slot);
        self.sync_tick(cx);
        cx.notify();
    }

    /// Mods that were kept only on this PC are shared again: how they are
    /// on disk now becomes this player's change, where the group has them
    /// another way. Nothing for an instance that isn't a group copy.
    pub fn sync_share_kept(&mut self, root: &Path, keys: &[Key], cx: &mut Context<Self>) {
        let Some(inst) = self.instance(root) else { return };
        let snap = local::snapshot(inst);
        let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root) else { return };
        for k in keys {
            slot.engine.kept_here.remove(k);
        }
        let batch = format!("{}:share:{}", slot.engine.me, unix_now());
        slot.engine.share_here(&snap, keys, &batch);
        slot.snap = snap;
        slot.dirty = true;
        Self::sync_save(slot);
        self.sync_tick(cx);
        cx.notify();
    }

    /// "Use mine for everyone": the file this PC has of these mods, another
    /// one than the group's, becomes this player's change, so every PC gets
    /// it (a friend who never allowed a link's mod is asked first, as for
    /// "Add for everyone").
    pub fn sync_use_mine_keys(&mut self, root: &Path, keys: Vec<Key>, cx: &mut Context<Self>) {
        let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root) else { return };
        let drifts: Vec<_> = slot.engine.drift(&slot.snap).into_iter().filter(|d| keys.contains(&d.key)).collect();
        let batch = format!("{}:mine:{}", slot.engine.me, unix_now());
        for e in local::mine_edits(&drifts, &batch) {
            let (key, now) = (e.key.clone(), e.now.clone());
            slot.engine.record(e, 0);
            slot.engine.applied.insert(key, now);
        }
        slot.dirty = true;
        Self::sync_save(slot);
        self.sync_tick(cx);
        cx.notify();
    }

    /// "While you were away" notes of the copy.
    pub fn sync_away_notes(&self, root: &Path) -> Vec<AwayNote> {
        self.sync.slots.values().find(|s| s.root == root).map(|s| s.away.clone()).unwrap_or_default()
    }

    /// What putting back `member`'s changes since `since` would do, in words.
    pub fn sync_undo_plan(&self, root: &Path, member: &str, since: u64) -> synccore::cards::UndoPlan {
        match self.sync.slots.values().find(|s| s.root == root) {
            Some(slot) => synccore::cards::undo_plan(&slot.engine, member, since),
            None => synccore::cards::UndoPlan { rows: Vec::new(), left: Vec::new(), removes: 0 },
        }
    }

    /// "Put back": the changes `member` made since `since` become one batch of
    /// this player's Undo records, which every PC follows.
    pub fn sync_undo_member(&mut self, root: &Path, member: &str, since: u64, cx: &mut Context<Self>) {
        // A follower can't put it back for the others; their own copy changes
        // like any mod of theirs.
        let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root && !s.engine.follows()) else { return };
        for e in slot.engine.undo_member(member, since) {
            slot.engine.record(e, 0);
        }
        slot.away.retain(|a| a.id != member);
        slot.dirty = true;
        Self::sync_save(slot);
        self.sync_tick(cx);
        cx.notify();
    }

    /// The "Why" line of a History row, only when Hopper made the change for
    /// someone. `file`: the jar's name in the row; `author`: the friend's id
    /// (empty is this player); `row`: what the row says happened, so an older
    /// row of the same mod (the turn-off before an answer's turn-on) does not
    /// borrow the answer's reason.
    pub fn sync_why_file(&self, root: &Path, file: &str, now: Option<&str>, author: &str, row: hopper::backups::Change) -> Option<String> {
        use hopper::backups::Change as Row;
        let slot = self.sync.slots.values().find(|s| s.root == root)?;
        let author = if author.is_empty() { slot.engine.me.as_str() } else { author };
        let bare = file.trim_end_matches(".disabled");
        let is_file = |v: &Value| matches!(v, Value::File { file, .. } if file.trim_end_matches(".disabled").eq_ignore_ascii_case(bare));
        // The jar's name is not the group's file id: find the mod it is.
        // The row's jar may be gone and never seen by this run: the jar that
        // replaced it is the same mod.
        let key = slot.jars.get(&bare.to_lowercase()).or_else(|| now.and_then(|n| slot.jars.get(&n.trim_end_matches(".disabled").to_lowercase()))).map(|(k, _)| k);
        // A row that swaps one file for another (an update, a roll back) is
        // one change of the mod, not any later one: the files it names tell
        // which, and an Undo or "Use mine" of the same mod must not lend it
        // its line. A jar this copy never had gives no file, and so no line.
        let file_id = |j: &str| slot.jars.get(&j.trim_end_matches(".disabled").to_lowercase()).map(|(_, f)| f.as_str());
        let swaps = matches!(row, Row::Updated | Row::RolledBack | Row::Switched);
        let (old_file, new_file) = (file_id(file), now.and_then(file_id));
        let found: Vec<&synccore::Change> = slot
            .engine
            .log
            .changes
            .values()
            .map(|(c, _)| c)
            .filter(|c| c.dot.author == author && (key.is_some_and(|k| *k == c.key) || is_file(&c.now) || is_file(&c.was)))
            .filter(|c| match row {
                // A removal that an answer later undid (Keep) still carries
                // that answer: the mod is back, the row is the removal.
                Row::Removed => matches!(c.now, Value::Gone | Value::PackRemoved) || matches!(c.why, Why::Answer { .. }),
                Row::TurnedOff => matches!(c.now, Value::PackOff | Value::File { on: false, .. }),
                Row::TurnedOn => matches!(c.now, Value::File { on: true, .. } | Value::PackDefault),
                _ => true,
            })
            .collect();
        synccore::cards::row_change(found, swaps, old_file, new_file).and_then(|c| synccore::cards::why_line_with(&slot.engine, c, now))
    }

    // ---- Differences on this PC ---------------------------------------------

    /// "Make my copy match": the mods folder goes back to what was applied
    /// (`keys`: only these; a row of "This PC differs"). Nothing is sent.
    /// What was changed here under a lead goes back to the group's with the
    /// next plan.
    pub fn sync_put_back_keys(&mut self, root: &Path, keys: Option<Vec<Key>>, cx: &mut Context<Self>) {
        if keys.is_none() {
            self.settings_match(root);
        }
        if let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root) {
            let back: Vec<Key> = slot.engine.apart().into_iter().map(|a| a.key).filter(|k| keys.as_ref().is_none_or(|keys| keys.contains(k))).collect();
            if !back.is_empty() {
                slot.engine.match_group(&back);
                slot.dirty = true;
                Self::sync_save(slot);
                cx.notify();
            }
        }
        let Some((local_id, slot)) = self.sync.slots.iter().find(|(_, s)| s.root == root) else { return };
        let local_id = local_id.clone();
        let drifts = slot.engine.drift(&slot.snap);
        let kept = self.instance(root).map(only_here_keys).unwrap_or_default();
        let mut steps = Vec::new();
        for d in drifts {
            if kept.contains(&d.key) {
                continue;
            }
            if keys.as_ref().is_some_and(|keys| !keys.contains(&d.key)) {
                continue;
            }
            let (from, to) = (d.found, d.expected);
            // A pack mod is put back as the pack ships it: a state, not a file.
            steps.push(Step { key: d.key, from, to, by: Dot { author: slot.engine.me.clone(), n: 0 }, name: slot.engine.name.clone(), why: Why::Player });
        }
        if steps.is_empty() {
            return;
        }
        self.sync_apply(&local_id, ApplyPlan { steps, waits: Vec::new() }, true, cx);
    }

    /// What moving this copy's pack to `file` (shown as `to`) does on each
    /// friend's PC, one line per friend from what their Hopper last said.
    pub fn sync_pack_friends(&self, root: &Path, file: &hopper::cf::File, to: &str, wipe: bool, back: bool) -> Vec<String> {
        let Some(pack) = self.instance(root).and_then(|i| i.pack.as_ref()) else { return Vec::new() };
        let version = local::pack_file_text(pack, file);
        let mode = PackMode { here: if wipe { ConfigMode::Clean } else { ConfigMode::Keep }, friends: ConfigMode::Keep, keep_off: true };
        // A copy shared into two groups: each friend once.
        let mut friends = BTreeMap::new();
        for slot in self.sync.slots.values().filter(|s| s.root == root) {
            for f in slot.engine.pack_plan(&version, to, mode, back).friends {
                friends.insert((f.name, f.member), f.says);
            }
        }
        friends.into_values().collect()
    }

    /// The player pressed Update on this copy's pack.
    pub(super) fn sync_pack_pressed(&mut self, root: &Path) {
        for slot in self.sync.slots.values_mut().filter(|s| s.root == root) {
            slot.pressed = Some(slot.engine.seen());
        }
    }

    /// Sets how the next pack update of this copy is recorded: its mode and
    /// the player's picks, which every friend applies the same.
    pub fn sync_note_pack_mode(&mut self, root: &Path, mode: PackMode, picks: PackPicks) {
        if let Some(slot) = self.sync.slots.values_mut().find(|s| s.root == root) {
            slot.pack_mode = Some((mode, picks));
        }
    }


    // ---- Java settings --------------------------------------------------------

    /// Whether one of this copy's Java settings is the group's: shared from
    /// here, or followed.
    pub fn sync_shares(&self, root: &Path, key: &Key) -> bool {
        self.sync.slots.values().any(|s| s.root == root && (s.engine.shared.contains(key) || s.engine.applied.contains_key(key) && s.engine.counts_here(key)))
    }

    /// The group side of a copy's Java settings, for the Group sync block:
    /// None for an instance that isn't a group copy.
    pub fn sync_java(&self, root: &Path) -> Option<SyncJava> {
        let slot = self.sync.slots.values().find(|s| s.root == root)?;
        let group = self.mailbox_groups().iter().find(|g| g.id == slot.group).map(|g| g.name.clone()).unwrap_or_default();
        let values = slot.engine.group_values(&Key::JAVA);
        let theirs = Key::JAVA
            .iter()
            .zip(values)
            .map(|(k, c)| {
                let t = c.map(|c| hopper::java_sync::Theirs { value: c.now.text().to_string(), by: (c.dot.author != slot.engine.me).then(|| c.name.clone()) });
                (k.clone(), t)
            })
            .collect();
        let lead = slot.engine.follows().then(|| self.lead_followed(root)).flatten();
        let shares = if lead.is_some() { BTreeSet::new() } else { slot.engine.shared.clone() };
        Some(SyncJava { group, on: slot.engine.java_on(), shares, lead, theirs, old: self.sync_old_friends(root) })
    }

    /// The friend whose change `key` of the group copy at `root` holds now,
    /// for the quiet "Updated by Mia" under a Settings field that took it.
    /// None when it's this PC's own, nobody's yet, or no group copy.
    pub fn sync_by(&self, root: &Path, key: &Key) -> Option<String> {
        let slot = self.sync.slots.values().find(|s| s.root == root)?;
        let c = slot.engine.group_values(std::slice::from_ref(key)).into_iter().next()??;
        (c.dot.author != slot.engine.me).then(|| c.name.clone())
    }

    /// The Java at `path` in the list Hopper found (none while it looks).
    fn java_listed(&self, path: &str) -> Option<hopper::java::JavaInstall> {
        let path = path.trim();
        (!path.is_empty()).then_some(())?;
        self.javas()?.iter().find(|j| j.exe.to_string_lossy().eq_ignore_ascii_case(path)).cloned()
    }

    /// Turns a Java switch of the instance's group copies on or off. On takes
    /// the group's value when it has one (the player already said yes to
    /// losing theirs); with none yet, this PC's becomes the group's.
    pub fn sync_java_switch(&mut self, root: &Path, key: Key, on: bool, cx: &mut Context<Self>) {
        let Some(inst) = self.instance(root) else { return };
        let path = inst.settings.java_path.trim();
        let install = if key == Key::Java && !path.is_empty() { self.java_listed(path).or_else(|| hopper::java::inspect(Path::new(path))) } else { None };
        let here = local::java_value(&key, &inst.settings, install.as_ref());
        for slot in self.sync.slots.values_mut().filter(|s| s.root == root) {
            if on && !slot.engine.shared.contains(&key) {
                local::discard_before_sharing(root, &key);
            }
            match &here {
                Some(v) => {
                    slot.engine.switch(&key, on, v.clone());
                }
                // This PC's Java can't be read: nothing of it is shared, the
                // group's still lands.
                None if on => {
                    slot.engine.opted_out.remove(&key);
                    slot.engine.shared.insert(key.clone());
                }
                None => {
                    slot.engine.switch(&key, false, Value::Gone);
                }
            }
            slot.dirty = true;
            Self::sync_save(slot);
        }
        if key == Key::Java {
            self.want_javas();
        }
        self.sync_tick(cx);
        cx.notify();
    }

    /// Group copies that share or follow their Java move to the group's Java,
    /// downloading it first when this PC lacks it (the player plays with
    /// their own meanwhile), and
    /// back to Hopper's own pick for "Automatic". Never while the game runs
    /// or to a Java that can't run it; a Java the player picked instead of a
    /// download ("Use my Java") stays. Saved quietly: no History row, no
    /// change of the player's.
    pub(super) fn sync_java_follow(&mut self) {
        let Some(javas) = self.javas() else {
            // A follower never opened the switches, so nobody looked yet.
            if self.sync.slots.values().any(|s| s.engine.applied.contains_key(&Key::Java) && s.engine.counts_here(&Key::Java)) {
                self.want_javas();
            }
            return;
        };
        let mut moves: Vec<(PathBuf, String)> = Vec::new();
        let mut gets = Vec::new();
        for slot in self.sync.slots.values().filter(|s| s.engine.counts_here(&Key::Java) && !s.applying) {
            let Some(spec) = slot.engine.applied.get(&Key::Java).and_then(|v| hopper::jvm_share::JavaSpec::parse(v.text())) else { continue };
            let Some(inst) = self.instance(&slot.root) else { continue };
            if self.running(&slot.root).is_some() || moves.iter().any(|(r, _)| *r == slot.root) {
                continue;
            }
            let path = inst.settings.java_path.trim();
            let install = javas.iter().find(|j| !path.is_empty() && j.exe.to_string_lossy().eq_ignore_ascii_case(path));
            // A Java picked by hand from somewhere Hopper doesn't look.
            let unknown = !path.is_empty() && install.is_none();
            if !unknown && hopper::jvm_share::JavaSpec::of(path, install) == Some(spec) {
                continue;
            }
            let req = hopper::java::requirement(&inst.game_version, hopper::java::Side::Client);
            let have = install.map_or(req.major, |j| j.major);
            let to = match hopper::jvm_share::pick_java(spec, javas, &req) {
                hopper::jvm_share::JavaPick::Download { get, .. } => {
                    if !(unknown && hopper::java::inspect(Path::new(path)).is_some_and(|j| hopper::jvm_share::JavaSpec::of(path, Some(&j)) == Some(spec))) {
                        gets.push(get);
                    }
                    continue;
                }
                _ if unknown => continue,
                hopper::jvm_share::JavaPick::Auto => String::new(),
                hopper::jvm_share::JavaPick::Use { exe, same_kind: true } => exe.to_string_lossy().into_owned(),
                // Another build of the group's version beats another version.
                hopper::jvm_share::JavaPick::Use { exe, same_kind: false } if matches!(spec, hopper::jvm_share::JavaSpec::Of { major, .. } if major != have) => exe.to_string_lossy().into_owned(),
                _ => continue,
            };
            if to != path {
                moves.push((slot.root.clone(), to));
            }
        }
        for (root, to) in moves {
            let Some(mut inst) = self.instance(&root).cloned() else { continue };
            inst.settings.java_path = to;
            let _quiet = hopper::actor::quiet(&root);
            match inst.save() {
                Ok(()) => self.put_instance(inst),
                Err(e) => log::warn!("moving {} to the group's Java: {e:#}", root.display()),
            }
        }
        for get in gets {
            if self.sync.java_fetched.get(&get).is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(600)) {
                self.sync.java_fetched.insert(get, std::time::Instant::now());
                match get {
                    hopper::jvm_share::Get::Temurin(major) => self.download_java(major),
                    hopper::jvm_share::Get::OracleGraal(major) => self.download_graalvm(major),
                }
            }
        }
    }

    /// "Use my Java 25": the copy starts with this PC's own Java of the
    /// group's version until theirs is downloaded. Saved quietly: the group's
    /// Java stays what it is.
    pub fn sync_use_my_java(&mut self, root: &Path, exe: &Path, cx: &mut Context<Self>) {
        let Some(mut inst) = self.instance(root).cloned() else { return };
        inst.settings.java_path = exe.to_string_lossy().into_owned();
        let _quiet = hopper::actor::quiet(root);
        match inst.save() {
            Ok(()) => self.put_instance(inst),
            Err(e) => cx.emit(StoreEvent::Notice(format!("Couldn't change the Java: {e:#}"), true)),
        }
        cx.notify();
    }

    /// The arguments a copy that shares them starts with: the group's text
    /// minus what the instance's Java can't use (GraalVM-only flags on
    /// another Java). The saved text keeps them for the friends who can.
    pub(super) fn sync_launch_args(&self, inst: &hopper::instances::Instance) -> Option<String> {
        if !self.sync_shares(&inst.root, &Key::JvmArgs) {
            return None;
        }
        // "Automatic" is Mojang's own Java, never a GraalVM: a friend who
        // only follows the group must still be able to press Play.
        let path = inst.settings.java_path.trim();
        let target = if path.is_empty() {
            let major = hopper::java::requirement(&inst.game_version, hopper::java::Side::Client).major;
            hopper::jvm_args::Target { major: Some(major), graalvm: false, oracle: false }
        } else {
            // Play can come before anything looked for Javas.
            hopper::jvm_args::Target::of(&self.java_listed(path).or_else(|| hopper::java::inspect(Path::new(path)))?)
        };
        let fit = hopper::jvm_share::for_java(&inst.settings.java_args, target);
        (!fit.skipped.is_empty()).then(|| fit.kept.join(" "))
    }

    /// The members whose changes wait for the player to take: (id, name).
    pub(super) fn only_from_group(&self, group: &str) -> Option<(String, String)> {
        let me = self.mailbox_id();
        let g = self.settings.friend_groups.iter().find(|g| g.id == group)?;
        let id = g.only_from(&me)?.to_string();
        let name = self.mailbox_friends().iter().find(|f| f.id == id).map(|f| f.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "the group's maker".to_string());
        Some((id, name))
    }
}

/// A mod's name by its key's text: this copy's list, History (a mod taken
/// out is there), or what a site already said this session; else the words of
/// the file the change names (a removed mod's jar). `None` when nothing names
/// it. The flag says a site could still name it, so the caller asks.
fn mod_name(key: &str, file: Option<&str>, live: &[hopper::instances::Addon], past: &[hopper::instances::Addon], names: &hopper::modnames::Names) -> (Option<String>, bool) {
    use hopper::modnames::{Who, resolve_file, resolve_key, stem};
    let of = |who: Who<'_>| match who {
        Who::Here(a) | Who::Past(a) => Some(if a.name.is_empty() { stem(&a.file_name) } else { a.name.clone() }),
        Who::Site(f) => Some(f.name),
        Who::Nothing { words, .. } if !words.is_empty() => Some(words),
        Who::Asking | Who::Nothing { .. } => None,
    };
    let by_key = resolve_key(key, live, past, names);
    let wants = matches!(by_key, Who::Asking | Who::Nothing { site: Some(_), .. });
    let name = of(by_key).or_else(|| file.and_then(|f| of(resolve_file(f.trim_end_matches(".disabled"), live, past))));
    (name, wants)
}

fn failed(plan: &ApplyPlan, why: &str) -> ApplyReport {
    ApplyReport { results: plan.steps.iter().map(|s| StepResult { key: s.key.clone(), by: s.by.clone(), outcome: Outcome::Failed(why.to_string()) }).collect() }
}

#[cfg(test)]
mod tests {
    // Named imports: the glob would bring in gpui's own `test` attribute.
    use super::{AWAY_SECS, Fresh, PREFIX, mod_name, parse_inst, take_in};
    use hopper::instances::Addon;
    use hopper::modnames::{Found, Names};
    use hopper::synccore;

    fn jar(project: u64, name: &str, file: &str) -> Addon {
        Addon { project_id: project, name: name.into(), file_name: file.into(), enabled: true, ..Default::default() }
    }

    #[test]
    fn a_tick_reads_the_instance_again_only_when_it_changed() {
        let mut inst = hopper::instances::Instance { addons: vec![jar(1, "A", "a.jar"), jar(2, "B", "b.jar")], loader: "neoforge".into(), ..Default::default() };
        let seen = Fresh::of(&inst).seen;
        assert!(seen.is(&inst));
        inst.addons[1].enabled = false;
        assert!(!seen.is(&inst));
        let seen = Fresh::of(&inst).seen;
        inst.only_here.insert("p:1".into(), Default::default());
        assert!(!seen.is(&inst));
        let seen = Fresh::of(&inst).seen;
        assert_eq!(seen.kept.len(), 1);
        inst.game_version = "1.21.1".into();
        assert!(!seen.is(&inst));
    }

    /// Two friends changed things while this PC was off for five days: each
    /// gets a note, though the first one's changes are taken in first.
    #[test]
    fn every_friend_gets_a_while_you_were_away_note() {
        use synccore::{Arrival, Edit, Engine, Key, Value, Why};
        let day = AWAY_SECS;
        let now = 100 * day;
        let packet = |who: &str, mod_key: &str| {
            let mut e = Engine::new("c", who, who);
            e.record(Edit { key: Key::Mod(mod_key.into()), now: Value::Gone, why: Why::Player, batch: String::new() }, 0);
            let body = synccore::wire::Body::Tail(e.unacked_by("me"));
            let copies = [("c".to_string(), (body, e.my_status(), e.hash()))].into();
            synccore::wire::Packet { version: synccore::wire::WIRE_VERSION, from: who.into(), group: "g".into(), copies }
        };
        let (mut me, mut away) = (Engine::new("c", "me", "Me"), Vec::new());
        me.touch(now - 5 * day);
        let before = me.contact;
        take_in(&mut me, &mut away, before, packet("mia", "cf:1"), Arrival { seq: 1, at: now - 3 * day });
        take_in(&mut me, &mut away, before, packet("noah", "cf:2"), Arrival { seq: 2, at: now - 5 * day / 2 });
        let notes: Vec<_> = away.iter().map(|a| (a.id.as_str(), a.changes, a.since)).collect();
        assert_eq!(notes, [("mia", 1, before), ("noah", 1, before)]);
        // In contact all along: no note.
        away.clear();
        take_in(&mut me, &mut away, now, packet("sam", "cf:3"), Arrival { seq: 3, at: now + 60 });
        assert!(away.is_empty());
    }

    #[test]
    fn a_removed_mod_is_named_from_history() {
        let past = [jar(7, "Sodium", "sodium-1.jar")];
        assert_eq!(mod_name("cf:7", None, &[], &past, &Names::default()), (Some("Sodium".into()), false));
    }

    #[test]
    fn a_removed_mod_only_a_site_knows_is_asked_then_named() {
        let names = Names::default();
        assert_eq!(mod_name("cf:9", None, &[], &[], &names), (None, true));
        names.put("cf:9", Found { name: "Lithium".into(), icon: String::new(), project: 9 });
        assert_eq!(mod_name("cf:9", None, &[], &[], &names), (Some("Lithium".into()), false));
    }

    #[test]
    fn a_removed_mod_with_no_name_anywhere_reads_by_its_jar() {
        assert_eq!(mod_name("cf:9", Some("lithium-2.jar"), &[], &[], &Names::default()), (Some("lithium-2".into()), true));
        assert_eq!(mod_name("src:jade-1.2.jar", None, &[], &[], &Names::default()), (Some("jade-1.2".into()), false));
        assert_eq!(mod_name("cf:9", None, &[], &[], &Names::default()).0, None);
    }

    #[test]
    fn one_instance_in_two_groups_is_two_copies_with_their_own_events() {
        let a = format!("{PREFIX}{}", synccore::copy_id("g1", "inst"));
        let b = format!("{PREFIX}{}", synccore::copy_id("g2", "inst"));
        assert_ne!(parse_inst(&a), parse_inst(&b));
        // The parts of one event belong to the same copy.
        assert_eq!(parse_inst(&format!("{a}#part-2")), parse_inst(&a));
        assert_eq!(parse_inst("not-a-sync-event"), None);
    }

    #[test]
    fn a_jar_list_is_never_a_copy_of_ours() {
        let inst = hopper::jarshare::announce::inst_for("g1");
        assert!(hopper::jarshare::announce::is_list(&inst));
        // No real copy id looks like it.
        let copy = parse_inst(&inst).unwrap();
        assert_ne!(copy, synccore::copy_id("g1", "inst"));
        assert!(copy.starts_with('~'));
    }
}
