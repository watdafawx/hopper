//! Sharing a jar that is on no mod site: this app's side of it
//! (`hopper::jarshare`, design/local-jar-sharing.md). The core decides what
//! is allowed; this keeps the sender's and the receiver's books on disk,
//! runs the transfers off the UI thread and tells the screens.
//!
//! The sync service is a seam: [`JarService`]. The real one (a relay blob
//! route and an offer message) plugs into [`Store::jar_service_real`]; until
//! it does, nothing here shows in a normal run. `HOPPER_JARSHARE_FAKE=1`
//! (any build) swaps in [`fake::FakeService`], an in-memory service with a
//! made-up group, so the screens can be run and measured without a friend.

use super::{Msg, Store, StoreEvent, jobs::IfStopped};
use gpui_kit::*;
use hopper::instances::Addon;
use hopper::jarshare::host::{BlobHost, Done, HostError, MemberAnswer, PutReq};
use hopper::jarshare::inbox::{Consent, Inbox, Received};
use hopper::jarshare::announce;
use hopper::jarshare::install::{self, Got};
use hopper::jarshare::offer::{self, Offer, Outbox, Sender, ShareError, SiteLookup};
use hopper::jarshare::shape::LicenseKind;
use hopper::jarshare::status::{self, Row};
use hopper::jarshare::Caps;
use hopper::mailbox::Event;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub mod fake;
pub mod real;

/// How often an offer that came by the service is looked for.
const POLL_EVERY: Duration = Duration::from_secs(3);
/// How long a finished card ("Ancient Rings is in your mods") stays up.
const DONE_SHOWN_SECS: u64 = 24 * 3600;
/// How soon a jar just sent, or one whose answers just changed, is looked at
/// again. Each look that finds nothing new doubles the wait, up to
/// [`STATUS_MAX_WAIT`]: a jar nobody has answered costs a dozen small reads
/// an hour, not one every few seconds.
const STATUS_FIRST_WAIT: u64 = 15;
const STATUS_MAX_WAIT: u64 = 300;
/// The most jars looked at in one round (the service allows 600 reads an hour).
const STATUS_PER_ROUND: usize = 8;
/// An opened dialog looks again if the last look is older than this.
const STATUS_NUDGE_AFTER: u64 = 10;

/// What the sync service must do for shared jars, beyond the blob routes
/// of [`BlobHost`]: carry the offer to the group, and bring theirs back.
pub trait JarService: Send + Sync {
    /// The blob routes (upload, fetch, "got it", withdraw).
    fn host(&self) -> &dyn BlobHost;
    /// Asks the mod sites whether they know a jar.
    fn sites(&self) -> &dyn SiteLookup;
    /// This PC's member id and shown name.
    fn me(&self) -> Option<(String, String)>;
    /// The groups a jar can go to, when the service says (the fake does).
    /// `None`: the mailbox's own list.
    fn groups(&self) -> Option<Vec<JarGroup>> {
        None
    }
    /// The instance that is this PC's copy of `group` (the fake says; the
    /// real lookup goes through the group copies and follows).
    fn copy_root(&self, _group: &str, _instances: &[hopper::instances::Instance]) -> Option<PathBuf> {
        None
    }
    fn caps(&self) -> Caps {
        Caps::default()
    }
    /// Tells the groups about new offers.
    fn send(&self, offers: &[Offer]) -> Result<(), String>;
    /// Tells the groups these offers are taken back.
    fn withdraw(&self, offers: &[Offer]) -> Result<(), String>;
    /// This PC's live offers as saved, handed over when the service is made
    /// (the real service publishes the whole list each time).
    fn adopt(&self, _live: &[Offer]) {}
    /// Tells these groups again what this PC offers (a send or a withdraw
    /// that didn't get through).
    fn announce(&self, _groups: &[String]) -> Result<(), String> {
        Ok(())
    }
    /// "Ask Mia": a nudge she sees as a card. `false`: the service can't.
    fn can_ask(&self) -> bool {
        false
    }
    fn ask(&self, _group: &str, _to: &str, _name: &str) -> Result<(), String> {
        Err("The sync service can't pass that on yet.".into())
    }
    /// What arrived since the last call.
    fn poll(&self) -> Vec<Incoming>;
}

/// What the service brings.
#[derive(Clone, Debug)]
pub enum Incoming {
    Offer(Offer),
    Withdrawn { group: String, from: String, sha256: String },
}

/// A group a jar can go to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarGroup {
    pub id: String,
    pub name: String,
    /// The other members who are in (id, shown name).
    pub members: Vec<(String, String)>,
}

/// What is saved: both books, in one file in the data folder.
#[derive(Clone, Debug, Default)]
struct Saved {
    inbox: Inbox,
    outbox: Outbox,
    /// Finished cards the player closed.
    dismissed: BTreeSet<String>,
    /// "Ask Mia" sent, by `group/from/name`.
    asked: BTreeSet<String>,
    /// Answers ("got it", "not now") the service hasn't heard yet.
    owed: Vec<Owed>,
    /// Groups whose list of offers didn't get through; sent again.
    announce_due: BTreeSet<String>,
}

/// An answer to tell the service, kept until it has been told.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Owed {
    group: String,
    sha: String,
    declined: bool,
    at: u64,
}

/// Longest an answer is kept: the service forgets a jar after a week.
const OWED_KEEP_SECS: u64 = 8 * 24 * 3600;

impl Owed {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "group": self.group, "sha": self.sha, "declined": self.declined, "at": self.at })
    }

    fn from_json(v: &serde_json::Value) -> Option<Owed> {
        Some(Owed { group: v["group"].as_str()?.to_string(), sha: v["sha"].as_str()?.to_string(), declined: v["declined"].as_bool().unwrap_or(false), at: v["at"].as_u64().unwrap_or(0) })
    }
}

/// What the service said about files, as the screens need it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Avail {
    /// Not asked yet (or asking again after the account changed).
    #[default]
    Checking,
    /// The service takes files.
    Yes,
    /// The service answered and doesn't have the file routes (an older
    /// one, or the maintainer switched them off).
    NeedsUpdate,
    /// Couldn't ask.
    Offline(String),
}

impl Saved {
    fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec_pretty(&serde_json::json!({
            "inbox": self.inbox,
            "outbox": self.outbox,
            "dismissed": self.dismissed,
            "asked": self.asked,
            "owed": self.owed.iter().map(Owed::to_json).collect::<Vec<_>>(),
            "announce_due": self.announce_due,
        }))
    }

    /// What a file said; a part that doesn't read is left empty.
    fn from_json(bytes: &[u8]) -> Saved {
        let v: serde_json::Value = serde_json::from_slice(bytes).unwrap_or_default();
        let part = |k: &str| v.get(k).cloned().unwrap_or_default();
        Saved {
            inbox: serde_json::from_value(part("inbox")).unwrap_or_default(),
            outbox: serde_json::from_value(part("outbox")).unwrap_or_default(),
            dismissed: serde_json::from_value(part("dismissed")).unwrap_or_default(),
            asked: serde_json::from_value(part("asked")).unwrap_or_default(),
            owed: part("owed").as_array().map(|a| a.iter().filter_map(Owed::from_json).collect()).unwrap_or_default(),
            announce_due: serde_json::from_value(part("announce_due")).unwrap_or_default(),
        }
    }
}

/// The state kept in the store.
#[derive(Default)]
pub struct JarShare {
    service: Option<Arc<dyn JarService>>,
    started: bool,
    saved: Saved,
    /// "Get it" running: bytes got so far, by card key.
    getting: HashMap<String, Arc<AtomicU64>>,
    /// Sends running, by `root|file`.
    sharing: HashSet<String>,
    /// `HOPPER_JARSHARE_FAKE` made the service; the real one isn't built.
    fake: bool,
    /// The mailbox account the real service is for.
    real_for: Option<(String, String)>,
    /// Counts services made, so a late answer for an old one is ignored.
    generation: u64,
    avail: Avail,
    health_at: Option<Instant>,
    health_busy: bool,
    owed_at: Option<Instant>,
    owed_busy: bool,
    announce_at: Option<Instant>,
    announce_busy: bool,
    /// The newest event number read per (group, sender), so an older list
    /// that comes late doesn't take a newer one back.
    list_seq: HashMap<(String, String), u64>,
    /// The service tells a sender who answered (its health says so).
    status_ok: bool,
    /// What is known of the jars this PC sent, by (group, sha256). Not saved:
    /// the service keeps the answers a day and they are read again at start.
    watch: HashMap<(String, String), Watch>,
    status_busy: bool,
}

/// What one jar this PC sent has heard back, and when to look again.
#[derive(Clone, Debug)]
struct Watch {
    /// `None` until a look found them (or after the service stopped knowing).
    rows: Option<Vec<MemberAnswer>>,
    next_at: Instant,
    checked_at: Option<Instant>,
    wait: u64,
    /// Everyone answered: no more looks.
    all_in: bool,
}

impl Watch {
    fn new() -> Watch {
        Watch { rows: None, next_at: Instant::now(), checked_at: None, wait: STATUS_FIRST_WAIT, all_in: false }
    }
}

/// How a look changes what is known of a jar and when the next one is.
fn after_look(w: &mut Watch, got: Result<Vec<MemberAnswer>, HostError>, at: Instant) {
    w.checked_at = Some(at);
    match got {
        Ok(rows) => {
            let changed = w.rows.as_ref() != Some(&rows);
            w.wait = if changed { STATUS_FIRST_WAIT } else { (w.wait * 2).min(STATUS_MAX_WAIT) };
            w.all_in = !rows.is_empty() && rows.iter().all(|m| m.state != hopper::jarshare::host::Answer::Pending);
            w.rows = Some(rows);
        }
        // The service doesn't know this jar (any more): the old words, and
        // a slow second look in case it was a blip.
        Err(HostError::NotFound | HostError::Gone) => {
            w.rows = None;
            w.wait = STATUS_MAX_WAIT;
        }
        // Couldn't ask (offline, too many reads): what was known stays, the
        // wait grows.
        Err(_) => w.wait = (w.wait * 2).min(STATUS_MAX_WAIT),
    }
    w.next_at = at + Duration::from_secs(w.wait);
}

/// What the share dialog shows about one jar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarFacts {
    pub title: String,
    pub file: String,
    pub size: u64,
    pub license: String,
    pub kind: LicenseKind,
    /// The file reads as a mod jar.
    pub is_jar: bool,
    /// The biggest file the service takes.
    pub cap: u64,
    pub hold_days: u64,
}

/// A card for an offer that waits for the player.
#[derive(Clone, Debug, PartialEq)]
pub struct JarCard {
    pub key: String,
    pub from: String,
    pub title: String,
    pub file: String,
    pub size: u64,
    pub license: String,
    pub kind: LicenseKind,
    /// The first 8 characters of the jar's fingerprint.
    pub print: String,
    pub state: CardState,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CardState {
    Asking,
    /// Bytes got, of `JarCard::size`.
    Getting(u64),
    Failed(String),
}

/// A jar that landed lately: the green card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarDone {
    pub key: String,
    pub from: String,
    pub title: String,
    pub file: String,
}

/// A jar this PC sent, for the group chip: who answered how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarSent {
    pub key: String,
    pub title: String,
    pub group: String,
    pub rows: Vec<Row>,
}

/// A "Not now" that can still be taken back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarNotNow {
    pub key: String,
    pub from: String,
    pub title: String,
}

/// Messages back from the threads.
pub enum JarMsg {
    Polled(Vec<Incoming>),
    /// Offers made, and the words for why the group wasn't told yet (the
    /// file is on the service either way).
    Shared { slot: String, title: String, groups: Vec<String>, result: Result<(Vec<Offer>, Option<String>), ShareFail> },
    Stopped { title: String, sha: String, result: Result<(Vec<Offer>, Option<String>), String> },
    /// The service's answer about files (`generation` of the service asked).
    Health { generation: u64, result: Result<bool, String>, status: bool },
    /// Who answered the jars this PC sent (`generation` of the service asked):
    /// (group, sha256, what the service said).
    Status { generation: u64, looks: Vec<(String, String, Result<Vec<MemberAnswer>, HostError>)> },
    /// Answers the service has now heard.
    Owed(Vec<(String, String)>),
    Announced { generation: u64, groups: Vec<String>, result: Result<(), String> },
    Got { key: String, root: PathBuf, from: String, title: String, result: Result<Got, install::GetError> },
    Asked { key: String, who: String, title: String, result: Result<(), String> },
}

/// Why a share didn't go, with the words for the player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareFail(pub String);

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A jar that is on no mod site: no project, no Modrinth version, no link.
/// (The pack's own override jars aren't the player's to share.)
pub fn is_local_jar(a: &Addon) -> bool {
    a.project_id == 0 && a.mr_project.is_empty() && a.mr_version.is_empty() && a.source.is_none() && !a.from_pack && a.file_name.to_ascii_lowercase().ends_with(".jar")
}

fn save_path() -> Option<PathBuf> {
    hopper::paths::dirs().map(|d| d.data_dir().join("jar-share.json"))
}

/// "1.2 MB", "340 KB".
pub fn size_text(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

/// The host as "Get it" sees it, counting the bytes that come through.
struct Counting<'a> {
    inner: &'a dyn BlobHost,
    done: Arc<AtomicU64>,
}

struct CountWrite<'a> {
    out: &'a mut dyn Write,
    done: &'a AtomicU64,
}

impl Write for CountWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.out.write(buf)?;
        self.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

impl BlobHost for Counting<'_> {
    fn supports_jars(&self) -> Result<bool, HostError> {
        self.inner.supports_jars()
    }

    fn supports_status(&self) -> Result<bool, HostError> {
        self.inner.supports_status()
    }

    fn status(&self, me: &str, group: &str, sha256: &str) -> Result<Vec<MemberAnswer>, HostError> {
        self.inner.status(me, group, sha256)
    }

    fn put(&self, me: &str, req: &PutReq, body: &mut dyn Read) -> Result<(), HostError> {
        self.inner.put(me, req, body)
    }

    fn get(&self, me: &str, group: &str, sha256: &str, out: &mut dyn Write) -> Result<u64, HostError> {
        self.done.store(0, Ordering::Relaxed);
        self.inner.get(me, group, sha256, &mut CountWrite { out, done: &self.done })
    }

    fn done(&self, me: &str, group: &str, sha256: &str, state: Done) -> Result<(), HostError> {
        self.inner.done(me, group, sha256, state)
    }

    fn withdraw(&self, me: &str, sha256: &str) -> Result<(), HostError> {
        self.inner.withdraw(me, sha256)
    }
}

impl Store {
    // ---- The service ------------------------------------------------------

    /// The real sync service for jars: the signed-in mailbox account's own
    /// address and token for the file routes, and the group's offer list as
    /// a group pack event (design/local-jar-sharing.md, phase 4). `None`
    /// while friends are off or the account isn't ready.
    fn jar_service_real(&self) -> Option<Arc<dyn JarService>> {
        let svc = real::RealService::new(self.mailbox()?)?;
        svc.adopt(&self.jar.saved.outbox.live);
        Some(svc)
    }

    /// Makes (or drops, or remakes) the real service to match the mailbox
    /// account. The made-up one (`HOPPER_JARSHARE_FAKE`) is left alone.
    fn jar_ensure_service(&mut self) {
        if self.jar.fake {
            return;
        }
        let want = self.mailbox().map(|m| (m.account().id.clone(), m.account().token.clone())).filter(|(i, t)| !i.is_empty() && !t.is_empty());
        if want == self.jar.real_for && (want.is_none() || self.jar.service.is_some()) {
            return;
        }
        self.jar.generation += 1;
        self.jar.real_for = want;
        self.jar.avail = Avail::Checking;
        self.jar.health_at = None;
        self.jar.health_busy = false;
        self.jar.status_ok = false;
        self.jar.status_busy = false;
        self.jar.watch.clear();
        self.jar.owed_busy = false;
        self.jar.announce_busy = false;
        self.jar.service = self.jar_service_real();
    }

    /// Whether files can be sent right now (the screens hide their buttons
    /// and say the old words when not). Read from what the service last
    /// said about itself, never asked while drawing.
    pub fn jar_sharing(&self) -> bool {
        self.jar.service.is_some() && self.jar.avail == Avail::Yes
    }

    /// Why a jar on no mod site can't be shared though groups are there, in
    /// words for the menu. `None` when it can, or when there is nothing to
    /// say (friends off, still checking, or the service just unreachable).
    pub fn jar_unavailable(&self, a: &Addon) -> Option<String> {
        if self.jar.service.is_none() || !is_local_jar(a) || self.jar_groups().is_empty() {
            return None;
        }
        match self.jar.avail {
            Avail::NeedsUpdate => Some("Sharing a file isn't available yet: the sync service can't take files".to_string()),
            _ => None,
        }
    }

    /// Reads the saved books and starts looking for offers. Called once,
    /// after the store is made.
    pub fn jar_start(&mut self, cx: &mut Context<Self>) {
        if self.jar.started {
            return;
        }
        self.jar.started = true;
        if let Some(p) = save_path() {
            self.jar.saved = std::fs::read(&p).map(|b| Saved::from_json(&b)).unwrap_or_default();
            self.jar.saved.inbox.recover();
        }
        let now = now_secs();
        self.jar.saved.inbox.tidy(now);
        self.jar.saved.outbox.sweep(now);
        self.jar.saved.owed.retain(|o| now.saturating_sub(o.at) < OWED_KEEP_SECS);
        if let Some(svc) = fake::from_env(&self.instances_for_fake()) {
            self.jar.fake = true;
            self.jar.avail = if svc.host().supports_jars().unwrap_or(false) { Avail::Yes } else { Avail::NeedsUpdate };
            self.jar.status_ok = svc.host().supports_status().unwrap_or(false);
            self.jar.service = Some(svc);
        }
        cx.spawn(async move |this, cx| {
            loop {
                let ok = this.update(cx, |s, cx| s.jar_poll(cx)).is_ok();
                if !ok {
                    return;
                }
                cx.background_executor().timer(POLL_EVERY).await;
            }
        })
        .detach();
    }

    fn instances_for_fake(&self) -> Vec<hopper::instances::Instance> {
        self.instances().to_vec()
    }

    fn jar_save(&self) {
        let Some(p) = save_path() else { return };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = p.with_extension("json.tmp");
            std::fs::write(&tmp, self.jar.saved.to_json().map_err(std::io::Error::other)?)?;
            std::fs::rename(&tmp, &p)
        };
        if let Err(e) = write() {
            log::warn!("local jar: couldn't save the books: {e}");
        }
    }

    fn jar_poll(&mut self, cx: &mut Context<Self>) {
        let before = self.jar.avail.clone();
        self.jar_ensure_service();
        if before != self.jar.avail {
            cx.notify();
        }
        let Some(svc) = self.jar.service.clone() else { return };
        if self.jar.fake {
            self.spawn({
                let svc = svc.clone();
                move || Msg::Jar(Box::new(JarMsg::Polled(svc.poll())))
            });
        }
        let now = now_secs();
        let (a, b) = (self.jar.saved.inbox.rows.len(), self.jar.saved.outbox.live.len());
        self.jar.saved.inbox.tidy(now);
        self.jar.saved.outbox.sweep(now);
        if (a, b) != (self.jar.saved.inbox.rows.len(), self.jar.saved.outbox.live.len()) {
            self.jar_save();
            cx.notify();
        }
        if !self.jar.fake {
            self.jar_check_health(&svc);
            self.jar_pay_owed(&svc);
            self.jar_announce_again(&svc);
        }
        self.jar_look_at_answers(&svc);
        self.jar_reoffer(cx);
    }

    /// Asks the service who answered the jars this PC sent, for the ones that
    /// are due: a new one at once, then a little later each time nothing new
    /// was found (see [`after_look`]). Nothing runs without a live offer, on
    /// a service that can't say, or while one round is still out.
    fn jar_look_at_answers(&mut self, svc: &Arc<dyn JarService>) {
        if self.jar.status_busy || !self.jar.status_ok || self.jar.avail != Avail::Yes {
            return;
        }
        let now = now_secs();
        let live: Vec<(String, String)> = self.jar.saved.outbox.live.iter().filter(|o| o.expires_at > now).map(|o| (o.group.clone(), o.sha256.clone())).collect();
        self.jar.watch.retain(|k, _| live.contains(k));
        for k in live {
            self.jar.watch.entry(k).or_insert_with(Watch::new);
        }
        let at = Instant::now();
        let mut due: Vec<(Instant, (String, String))> = self.jar.watch.iter().filter(|(_, w)| !w.all_in && w.next_at <= at).map(|(k, w)| (w.next_at, k.clone())).collect();
        if due.is_empty() {
            return;
        }
        due.sort();
        due.truncate(STATUS_PER_ROUND);
        let Some((me, _)) = svc.me() else { return };
        self.jar.status_busy = true;
        let (svc, generation) = (svc.clone(), self.jar.generation);
        self.spawn(move || {
            let mut looks = Vec::new();
            for (_, (group, sha)) in due {
                let got = svc.host().status(&me, &group, &sha);
                // Offline or too many reads: the rest waits for the next round.
                let stop = matches!(got, Err(HostError::Offline(_) | HostError::Rate));
                looks.push((group, sha, got));
                if stop {
                    break;
                }
            }
            Msg::Jar(Box::new(JarMsg::Status { generation, looks }))
        });
    }

    /// Brings the card back for a jar the player took out of the mods folder
    /// while the sender still offers it (`hopper::leftout::reoffer_taken_out`).
    fn jar_reoffer(&mut self, cx: &mut Context<Self>) {
        let now = now_secs();
        let mut groups = BTreeSet::new();
        let mut back = false;
        for (key, _, group) in self.jar.saved.inbox.got_and_offered(now) {
            if !groups.insert(group.clone()) {
                continue;
            }
            let from = self.jar.saved.inbox.row(&key).map(|r| r.offer.from.clone()).unwrap_or_default();
            let Some(dir) = self.jar_root_for(&group, &from).and_then(|r| self.instance(&r).map(|i| i.mods_dir())) else { continue };
            back |= !hopper::leftout::reoffer_taken_out(&mut self.jar.saved.inbox, &dir, &group, now).is_empty();
        }
        if back {
            self.jar_save();
            cx.notify();
        }
    }

    /// The share dialog was opened: look again soon, so what it shows is
    /// fresh (never more than one look every few seconds per jar).
    pub fn jar_status_nudge(&mut self) {
        let at = Instant::now();
        for w in self.jar.watch.values_mut() {
            if !w.all_in && w.checked_at.is_none_or(|c| c.elapsed() >= Duration::from_secs(STATUS_NUDGE_AFTER)) {
                w.next_at = at;
                w.wait = STATUS_FIRST_WAIT;
            }
        }
    }

    /// Asks the service whether it takes files: often while it is unknown or
    /// down, now and then once it said yes.
    fn jar_check_health(&mut self, svc: &Arc<dyn JarService>) {
        let every = match self.jar.avail {
            Avail::Yes => Duration::from_secs(120),
            Avail::NeedsUpdate => Duration::from_secs(60),
            Avail::Checking | Avail::Offline(_) => Duration::from_secs(10),
        };
        if self.jar.health_busy || self.jar.health_at.is_some_and(|t| t.elapsed() < every) {
            return;
        }
        self.jar.health_busy = true;
        self.jar.health_at = Some(Instant::now());
        let (svc, generation) = (svc.clone(), self.jar.generation);
        self.spawn(move || {
            let result = svc.host().supports_jars().map_err(|e| e.to_string());
            // The status route is asked about only where the files are.
            let status = matches!(result, Ok(true)) && svc.host().supports_status().unwrap_or(false);
            Msg::Jar(Box::new(JarMsg::Health { generation, result, status }))
        });
    }

    /// Tells the service the answers it hasn't heard ("got it", "not now").
    fn jar_pay_owed(&mut self, svc: &Arc<dyn JarService>) {
        if self.jar.owed_busy || self.jar.saved.owed.is_empty() || self.jar.avail != Avail::Yes {
            return;
        }
        if self.jar.owed_at.is_some_and(|t| t.elapsed() < Duration::from_secs(15)) {
            return;
        }
        let Some((me, _)) = svc.me() else { return };
        self.jar.owed_busy = true;
        self.jar.owed_at = Some(Instant::now());
        let (svc, list) = (svc.clone(), self.jar.saved.owed.clone());
        self.spawn(move || {
            let mut settled = Vec::new();
            for o in list {
                let state = if o.declined { Done::Declined } else { Done::Got };
                match svc.host().done(&me, &o.group, &o.sha, state) {
                    // It heard, or it let go of the jar already (everyone
                    // answered, it ran out, or it was taken back).
                    Ok(()) | Err(HostError::NotFound | HostError::Gone | HostError::Unsupported | HostError::BadBytes) => settled.push((o.group, o.sha)),
                    Err(e) => {
                        log::info!("local jar: couldn't tell the service an answer yet: {e}");
                        break;
                    }
                }
            }
            Msg::Jar(Box::new(JarMsg::Owed(settled)))
        });
    }

    /// Sends the groups the list of offers again when a send or a withdraw
    /// didn't get through.
    fn jar_announce_again(&mut self, svc: &Arc<dyn JarService>) {
        if self.jar.announce_busy || self.jar.saved.announce_due.is_empty() || self.jar.avail != Avail::Yes {
            return;
        }
        if self.jar.announce_at.is_some_and(|t| t.elapsed() < Duration::from_secs(20)) {
            return;
        }
        self.jar.announce_busy = true;
        self.jar.announce_at = Some(Instant::now());
        let (svc, generation, groups) = (svc.clone(), self.jar.generation, self.jar.saved.announce_due.iter().cloned().collect::<Vec<_>>());
        self.spawn(move || {
            let result = svc.announce(&groups);
            Msg::Jar(Box::new(JarMsg::Announced { generation, groups, result }))
        });
    }

    /// A group's list of offers arrived (the mailbox feed's pack event of a
    /// member): new offers make cards, and a jar that is no longer on the
    /// list is taken back. Offers are never read from anywhere else.
    pub(super) fn jar_got_list(&mut self, e: &Event, cx: &mut Context<Self>) {
        self.jar_ensure_service();
        if self.jar.service.is_none() || e.from == self.mailbox_id() {
            return;
        }
        let Some(group) = announce::group_of(&e.inst) else { return };
        // The service says which groups an event came through; a list for a
        // group it didn't come through isn't that group's.
        if !e.groups.iter().any(|g| g == group) {
            return;
        }
        let k = (group.to_string(), e.from.clone());
        if self.jar.list_seq.get(&k).is_some_and(|s| *s > e.seq) {
            return;
        }
        let offers = match announce::decode(&e.code, &e.from, &e.from_name, group) {
            Ok(o) => o,
            Err(why) => {
                log::info!("local jar: a list of offers from {} wasn't read: {why}", e.from);
                return;
            }
        };
        self.jar.list_seq.insert(k, e.seq);
        let live: HashSet<&str> = offers.iter().map(|o| o.sha256.as_str()).collect();
        let gone: Vec<String> = self
            .jar
            .saved
            .inbox
            .rows
            .values()
            .filter(|r| r.offer.group == group && r.offer.from == e.from && !live.contains(r.offer.sha256.as_str()))
            .map(|r| r.offer.sha256.clone())
            .collect();
        let mut changed = false;
        for sha in gone {
            changed |= self.jar.saved.inbox.withdrawn(group, &e.from, &sha);
        }
        // What this sender still offers: a jar the player later takes out of
        // the mods folder gets its card back while it is here.
        let live_before = self.jar.saved.inbox.live.clone();
        self.jar.saved.inbox.note_list(group, &e.from, offers.iter().map(|o| o.sha256.as_str()));
        changed |= live_before != self.jar.saved.inbox.live;
        if changed {
            self.jar_save();
            cx.notify();
        }
        for o in offers {
            self.jar_receive(o, cx);
        }
    }

    /// Remembers an answer to tell the service, and tries at once.
    fn jar_owe(&mut self, group: &str, sha: &str, declined: bool) {
        let (group, sha) = (group.to_string(), sha.to_string());
        self.jar.saved.owed.retain(|o| !(o.group == group && o.sha == sha));
        self.jar.saved.owed.push(Owed { group, sha, declined, at: now_secs() });
        self.jar.owed_at = None;
        self.jar_save();
        if let Some(svc) = self.jar.service.clone() {
            self.jar_pay_owed(&svc);
        }
    }

    // ---- What the screens read --------------------------------------------

    /// The groups a jar can go to: joined ones, with who is in them.
    pub fn jar_groups(&self) -> Vec<JarGroup> {
        let Some(svc) = &self.jar.service else { return Vec::new() };
        if let Some(g) = svc.groups() {
            return g;
        }
        let me = self.mailbox_id();
        self.mailbox_groups()
            .iter()
            .filter(|g| g.me.joined)
            .map(|g| JarGroup {
                id: g.id.clone(),
                name: g.name.clone(),
                members: g.members.iter().filter(|m| m.joined && m.id != me).map(|m| (m.id.clone(), m.name.clone())).collect(),
            })
            .collect()
    }

    /// The ones this PC can send a jar to: not those another member leads.
    pub fn jar_groups_open(&self) -> Vec<JarGroup> {
        let mut g = self.jar_groups();
        g.retain(|g| self.group_followed(&g.id).is_none());
        g
    }

    /// Who answered the jar this PC sent to `group`, with the names the
    /// player knows. `None` when that isn't known: the service can't say (an
    /// older one), or hasn't been asked yet, or doesn't have the jar any more.
    pub fn jar_answers(&self, group: &str, sha: &str) -> Option<Vec<Row>> {
        if !self.jar.status_ok {
            return None;
        }
        let rows = self.jar.watch.get(&(group.to_string(), sha.to_string()))?.rows.as_ref()?;
        let known = self.jar_groups().into_iter().find(|g| g.id == group).map(|g| g.members).unwrap_or_default();
        Some(status::rows(rows, &known))
    }

    /// The jars this PC sent to the groups copied at `root`, with who
    /// answered how, for the group chip. Only the ones the service has said
    /// something about.
    pub fn jar_sent(&self, root: &Path) -> Vec<JarSent> {
        let now = now_secs();
        let groups = self.jar_groups();
        self.jar
            .saved
            .outbox
            .live
            .iter()
            .filter(|o| o.expires_at > now && self.jar_offer_here(o, root))
            .filter_map(|o| {
                let rows = self.jar_answers(&o.group, &o.sha256).filter(|r| !r.is_empty())?;
                let group = groups.iter().find(|g| g.id == o.group).map_or_else(String::new, |g| g.name.clone());
                Some(JarSent { key: o.key(), title: o.title(), group, rows })
            })
            .collect()
    }

    /// Whether the menu offers "Share with ..." for this mod: files can be
    /// sent, the mod is a jar on no site, and a group is there to get it.
    pub fn jar_can_share(&self, a: &Addon) -> bool {
        self.jar_sharing() && is_local_jar(a) && !self.jar_groups_open().is_empty()
    }

    /// The groups this jar is shared with now (by the name it lands under).
    pub fn jar_shared_with(&self, a: &Addon) -> Vec<(String, String, Offer)> {
        let now = now_secs();
        let file = offer::clean_file_name(&a.file_name, &fallback_info());
        let groups = self.jar_groups();
        self.jar
            .saved
            .outbox
            .live
            .iter()
            .filter(|o| o.file == file && o.expires_at > now)
            .map(|o| (o.group.clone(), groups.iter().find(|g| g.id == o.group).map_or_else(|| o.group.clone(), |g| g.name.clone()), o.clone()))
            .collect()
    }

    /// The mod entry and path of the jar `file` of `root`: the instance's own
    /// entry, or for a jar Hopper doesn't track (a loose file in the mods
    /// folder, the usual jar on no site) one made from the file.
    fn jar_addon(&self, root: &Path, file: &str) -> Option<(Addon, PathBuf)> {
        let inst = self.instance(root)?;
        if let Some(a) = inst.addon_by_file(file) {
            return Some((a.clone(), inst.addon_path(a)));
        }
        if file.contains(['/', '\\']) || file.contains("..") || !file.to_ascii_lowercase().ends_with(".jar") {
            return None;
        }
        let path = root.join("mods").join(file);
        path.is_file().then(|| (Addon { file_name: file.to_string(), enabled: true, ..Default::default() }, path))
    }

    /// [`Self::jar_shared_with`] for the jar `file` of `root`.
    pub fn jar_shared_with_file(&self, root: &Path, file: &str) -> Vec<(String, String, Offer)> {
        match self.jar_addon(root, file) {
            Some((a, _)) => self.jar_shared_with(&a),
            None => Vec::new(),
        }
    }

    /// What the share dialog says about a jar: read from the file itself,
    /// the way the sender's checks will read it.
    pub fn jar_facts(&self, root: &Path, file: &str) -> Option<JarFacts> {
        let svc = self.jar.service.as_ref()?;
        let (a, path) = self.jar_addon(root, file)?;
        let bytes = std::fs::read(path).ok()?;
        let info = hopper::jarshare::shape::inspect(&bytes).ok();
        let caps = svc.caps();
        let title = if a.name.trim().is_empty() { file.trim_end_matches(".jar").to_string() } else { a.name.clone() };
        Some(JarFacts {
            title,
            file: offer::clean_file_name(&a.file_name, info.as_ref().unwrap_or(&fallback_info())),
            size: bytes.len() as u64,
            license: info.as_ref().map(|i| i.license.clone()).unwrap_or_default(),
            kind: info.as_ref().map_or(LicenseKind::Unknown, |i| i.license_kind),
            is_jar: info.is_some(),
            cap: caps.per_jar,
            hold_days: (caps.hold_secs / 86_400).max(1),
        })
    }

    /// Whether a share of this jar is running.
    pub fn jar_sharing_now(&self, root: &Path, file: &str) -> bool {
        self.jar.sharing.contains(&slot_of(root, file))
    }

    /// The instance a group's offers land in on this PC.
    fn jar_root_for(&self, group: &str, from: &str) -> Option<PathBuf> {
        if let Some(r) = self.jar.service.as_ref().and_then(|s| s.copy_root(group, self.instances())) {
            return Some(r);
        }
        if let Some(c) = self.settings.group_copies.iter().find(|c| c.group == group)
            && let Some(i) = self.instances().iter().find(|i| i.id == c.local)
        {
            return Some(i.root.clone());
        }
        self.settings
            .followed_recipes
            .iter()
            .find(|f| f.peer_id == from && f.ended.is_empty() && (f.group.is_empty() || f.group == group))
            .map(|f| PathBuf::from(&f.root))
    }

    fn jar_offer_here(&self, o: &Offer, root: &Path) -> bool {
        // With a lead, a jar of anyone else's is no question for the others.
        let me = self.mailbox_id();
        let led = self.settings.friend_groups.iter().find(|g| g.id == o.group).map_or("", |g| g.lead.as_str());
        if !led.is_empty() && o.from != led && o.from != me {
            return false;
        }
        self.jar_root_for(&o.group, &o.from).is_some_and(|r| r == root)
    }

    /// The cards that wait at `root`, oldest first (with progress for the
    /// one that is being got).
    pub fn jar_cards(&self, root: &Path) -> Vec<JarCard> {
        let now = now_secs();
        self.jar
            .saved
            .inbox
            .cards(now)
            .into_iter()
            .filter(|r| self.jar_offer_here(&r.offer, root))
            .map(|r| {
                let key = r.offer.key();
                let state = match &r.state {
                    Consent::Getting { .. } => CardState::Getting(self.jar.getting.get(&key).map_or(0, |d| d.load(Ordering::Relaxed))),
                    Consent::Failed { why, .. } => CardState::Failed(why.clone()),
                    _ => CardState::Asking,
                };
                JarCard {
                    key,
                    from: r.offer.from_name.clone(),
                    title: r.offer.title(),
                    file: r.offer.file.clone(),
                    size: r.offer.size,
                    license: r.offer.license.clone(),
                    kind: r.offer.license_kind,
                    print: r.offer.sha256.chars().take(8).collect(),
                    state,
                }
            })
            .collect()
    }

    /// Jars that landed lately (and haven't been closed).
    pub fn jar_done(&self, root: &Path) -> Vec<JarDone> {
        let now = now_secs();
        self.jar
            .saved
            .inbox
            .rows
            .iter()
            .filter_map(|(k, r)| match &r.state {
                Consent::Got { at, file } if now.saturating_sub(*at) < DONE_SHOWN_SECS && !self.jar.saved.dismissed.contains(k) && self.jar_offer_here(&r.offer, root) => {
                    Some(JarDone { key: k.clone(), from: r.offer.from_name.clone(), title: r.offer.title(), file: file.clone() })
                }
                _ => None,
            })
            .collect()
    }

    /// "Not now" answers that can still be taken back.
    pub fn jar_not_now_list(&self, root: &Path) -> Vec<JarNotNow> {
        let now = now_secs();
        self.jar
            .saved
            .inbox
            .rows
            .iter()
            .filter(|(_, r)| matches!(r.state, Consent::Declined { .. }) && r.offer.expires_at > now && self.jar_offer_here(&r.offer, root))
            .map(|(k, r)| JarNotNow { key: k.clone(), from: r.offer.from_name.clone(), title: r.offer.title() })
            .collect()
    }


    pub fn jar_asked(&self, group: &str, from: &str, name: &str) -> bool {
        self.jar.saved.asked.contains(&format!("{group}/{from}/{}", name.to_ascii_lowercase()))
    }

    /// What a page says about the hand-added jars `names` of a pack that
    /// `from` (a friend's id) shares: a row per jar that still needs
    /// something (a jar that came in is not one), or, when files can't be
    /// sent, the old line's names. `root` is this PC's copy of the pack; with
    /// none, what was offered waits for one.
    pub fn left_out_view_for(&self, from: &str, names: &[String], root: Option<&Path>) -> hopper::leftout::LeftOut {
        let f = hopper::settings::FollowedRecipe { peer_id: from.to_string(), left_out: names.to_vec(), ..Default::default() };
        let inst = root.and_then(|r| self.instance(r));
        hopper::leftout::left_out_view(&f, inst, root.is_some(), &self.jar.saved.inbox, now_secs(), self.jar_sharing())
    }

    /// The jars of `group` that are the group's through jar sharing here (got
    /// from it, or shared with it): its copy takes them as applied.
    pub(super) fn jar_group_files(&self, group: &str) -> Vec<String> {
        hopper::jarshare::group_files(&self.jar.saved.inbox, &self.jar.saved.outbox, group)
    }

    /// The group `from` is in with this PC (the one an "Ask" goes to).
    pub fn jar_group_with(&self, from: &str) -> Option<String> {
        self.jar_groups().into_iter().find(|g| g.members.iter().any(|(id, _)| id == from)).map(|g| g.id)
    }

    /// Whether "Ask Mia" can be sent from here.
    pub fn jar_can_ask(&self) -> bool {
        self.jar.service.as_ref().is_some_and(|s| s.can_ask())
    }

    // ---- Receiving --------------------------------------------------------

    fn jar_receive(&mut self, o: Offer, cx: &mut Context<Self>) {
        let (Some(svc), now) = (self.jar.service.clone(), now_secs()) else { return };
        let Some((me, _)) = svc.me() else { return };
        // An offer for a group this PC has no copy of yet is kept: its card
        // shows once there is a copy to put the jar in (until then the group
        // page says to get the pack first).
        let root = self.jar_root_for(&o.group, &o.from);
        let have = root.as_ref().and_then(|r| self.instance(r)).is_some_and(|i| install::have_by_hash(i, &o.sha256, o.size).is_some());
        let (group, sha) = (o.group.clone(), o.sha256.clone());
        let got = self.jar.saved.inbox.receive(o, &me, now, have, &svc.caps());
        match got {
            Received::Card(_) => {
                self.jar_save();
                cx.notify();
            }
            // Here byte for byte: no card, but the service waits to hear it.
            Received::AlreadyHere => {
                self.jar_owe(&group, &sha, false);
                cx.notify();
            }
            Received::Rejected(why) => log::info!("local jar: an offer was thrown away: {why}"),
            Received::Replay | Received::Quiet | Received::Own => {}
        }
    }

    /// "Get it": downloads, checks, and places the jar. The card shows the
    /// progress; the result lands as History's "Mia added ...".
    pub fn jar_get(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(svc) = self.jar.service.clone() else { return };
        let Some(row) = self.jar.saved.inbox.row(key).cloned() else { return };
        let Some(root) = self.jar_root_for(&row.offer.group, &row.offer.from) else { return };
        let Some(inst) = self.instance(&root).cloned() else { return };
        let Some((me, _)) = svc.me() else { return };
        let now = now_secs();
        // The inbox is told "Get it" here (the card turns to progress at
        // once); the thread repeats it on its own copy of the row.
        if let Err(b) = self.jar.saved.inbox.begin_get(key, now) {
            cx.emit(StoreEvent::Notice(b.to_string(), true));
            return;
        }
        let done = Arc::new(AtomicU64::new(0));
        self.jar.getting.insert(key.to_string(), done.clone());
        let (key2, from, title) = (key.to_string(), row.offer.from_name.clone(), row.offer.title());
        let offer = row.offer.clone();
        // Cancelled while it waited its turn: the card says so and offers
        // "Try again", instead of getting it forever.
        let cancelled = JarMsg::Got { key: key2.clone(), root: root.clone(), from: from.clone(), title: title.clone(), result: Err(install::GetError::Cancelled) };
        let stopped = IfStopped::new(self.tx.clone(), Msg::Jar(Box::new(cancelled)));
        self.spawn_instance_job(&root.clone(), format!("Getting {title} from {from}"), move |job| {
            let counting = Counting { inner: svc.host(), done };
            let cx = install::Ctx { host: &counting, me: &me, inst: &inst, sites: svc.sites(), job, now };
            // A line that dropped at once is tried again a couple of times;
            // anything else (or a slow failure) shows on the card, which has
            // "Try again".
            let mut tries = 0;
            let result = loop {
                let mut own = Inbox::default();
                own.rows.insert(key2.clone(), hopper::jarshare::inbox::Row { offer: offer.clone(), state: Consent::Asking });
                let t0 = Instant::now();
                let r = install::get_it(&mut own, &key2, &cx);
                match &r {
                    Err(install::GetError::Host(HostError::Offline(_))) if tries < 2 && t0.elapsed() < Duration::from_secs(30) && !job.is_cancelled() => {
                        tries += 1;
                        std::thread::sleep(Duration::from_secs(2 * tries));
                    }
                    _ => break r,
                }
            };
            stopped.ended();
            Ok(Msg::Jar(Box::new(JarMsg::Got { key: key2, root: inst.root.clone(), from, title, result })))
        });
        cx.notify();
        self.start_tick(cx);
    }

    /// Repaints while a transfer runs, so the bar moves.
    fn start_tick(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                let more = this
                    .update(cx, |s, cx| {
                        cx.notify();
                        !s.jar.getting.is_empty()
                    })
                    .unwrap_or(false);
                if !more {
                    return;
                }
            }
        })
        .detach();
    }

    /// "Not now": remembered for the jar; the service is told off the UI
    /// thread so it can let go of its copy.
    pub fn jar_not_now(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.jar.service.is_none() {
            return;
        }
        let Some(o) = self.jar.saved.inbox.decline(key, now_secs()) else { return };
        cx.notify();
        // Told to the service now, and again until it has heard.
        self.jar_owe(&o.group, &o.sha256, true);
    }

    /// Takes "Not now" back: the card returns while the offer lives.
    pub fn jar_undo_not_now(&mut self, key: &str, cx: &mut Context<Self>) {
        // A "Not now" the service hasn't heard yet is simply not sent.
        let offer = self.jar.saved.inbox.row(key).map(|r| (r.offer.group.clone(), r.offer.sha256.clone()));
        if self.jar.saved.inbox.undo_decline(key, now_secs()) {
            if let Some((g, s)) = offer {
                self.jar.saved.owed.retain(|o| !(o.group == g && o.sha == s && o.declined));
            }
            self.jar_save();
            cx.notify();
        }
    }

    /// Closes a finished card.
    pub fn jar_dismiss(&mut self, key: &str, cx: &mut Context<Self>) {
        self.jar.saved.dismissed.insert(key.to_string());
        self.jar_save();
        cx.notify();
    }

    // ---- Sending ----------------------------------------------------------

    /// Shares the jar `file` of `root` with `groups` (ids). `ack` is the
    /// "I'm allowed to share this file" tick. The checks and the upload run
    /// off the UI thread; the answer is a notice.
    pub fn jar_share(&mut self, root: &Path, file: &str, groups: Vec<String>, ack: bool, cx: &mut Context<Self>) {
        let Some(svc) = self.jar.service.clone() else { return };
        let Some((a, path)) = self.jar_addon(root, file) else { return };
        let (title, disk_name) = (if a.name.trim().is_empty() { file.trim_end_matches(".jar").to_string() } else { a.name.clone() }, a.file_name.clone());
        let Some((id, name)) = svc.me() else { return };
        let slot = slot_of(root, file);
        if !self.jar.sharing.insert(slot.clone()) {
            return;
        }
        let outbox = self.jar.saved.outbox.clone();
        let (g2, t2) = (groups.clone(), title.clone());
        self.spawn(move || {
            let caps = svc.caps();
            let result = (|| {
                let mut p = offer::prepare(&path, svc.sites(), &caps).map_err(|e| ShareFail(e.to_string()))?;
                p.file = offer::clean_file_name(&disk_name, &p.info);
                let who = Sender { id: &id, name: &name };
                // A line that dropped at once is tried again a couple of
                // times; a slow failure or any other answer is said as it is.
                let mut tries = 0;
                let offers = loop {
                    let t0 = Instant::now();
                    let mut attempt = outbox.clone();
                    match offer::share(svc.host(), &mut attempt, &p, &who, &g2, ack, now_secs(), &caps) {
                        Ok(o) => break o,
                        Err(ShareError::Host(HostError::Offline(_))) if tries < 2 && t0.elapsed() < Duration::from_secs(30) => {
                            tries += 1;
                            std::thread::sleep(Duration::from_secs(2 * tries));
                        }
                        Err(e) => return Err(ShareFail(e.to_string())),
                    }
                };
                // The file is on the service now. If the groups can't be told
                // yet, the offers are kept and told again by themselves.
                let told = if offers.is_empty() { None } else { svc.send(&offers).err() };
                Ok((offers, told))
            })();
            Msg::Jar(Box::new(JarMsg::Shared { slot, title: t2, groups: g2, result }))
        });
        cx.notify();
    }

    /// "Stop sharing": takes the jar back from the service and the groups.
    pub fn jar_stop(&mut self, sha: &str, title: &str, cx: &mut Context<Self>) {
        let Some(svc) = self.jar.service.clone() else { return };
        let Some((id, name)) = svc.me() else { return };
        let (sha, title) = (sha.to_string(), title.to_string());
        let mut outbox = self.jar.saved.outbox.clone();
        self.spawn(move || {
            let who = Sender { id: &id, name: &name };
            // The file is deleted first; if the groups can't be told yet the
            // list is sent again by itself (their copy of the card can't be
            // fetched in the meantime: the service says it is gone).
            let result = offer::stop_sharing(svc.host(), &mut outbox, &who, &sha).map_err(|e| e.to_string()).map(|gone| {
                let told = svc.withdraw(&gone).err();
                (gone, told)
            });
            Msg::Jar(Box::new(JarMsg::Stopped { title, sha, result }))
        });
        cx.notify();
    }

    /// "Ask Mia": a nudge she sees as a card.
    pub fn jar_ask(&mut self, group: &str, to: &str, to_name: &str, name: &str, _cx: &mut Context<Self>) {
        let Some(svc) = self.jar.service.clone() else { return };
        let key = format!("{group}/{to}/{}", name.to_ascii_lowercase());
        if !svc.can_ask() || self.jar.saved.asked.contains(&key) {
            return;
        }
        let (g, t, n, w) = (group.to_string(), to.to_string(), name.to_string(), to_name.to_string());
        self.spawn(move || {
            let result = svc.ask(&g, &t, &n);
            Msg::Jar(Box::new(JarMsg::Asked { key: format!("{g}/{t}/{}", n.to_ascii_lowercase()), who: w, title: n, result }))
        });
    }

    // ---- Answers from the threads ----------------------------------------

    pub(super) fn on_jar_msg(&mut self, m: JarMsg, cx: &mut Context<Self>) {
        match m {
            JarMsg::Polled(items) => {
                for i in items {
                    match i {
                        Incoming::Offer(o) => {
                            self.jar.saved.inbox.live.insert(o.key(), o.from.clone());
                            self.jar_receive(o, cx)
                        }
                        Incoming::Withdrawn { group, from, sha256 } => {
                            self.jar.saved.inbox.note_gone(&group, &from, &sha256);
                            if self.jar.saved.inbox.withdrawn(&group, &from, &sha256) {
                                self.jar_save();
                                cx.notify();
                            }
                        }
                    }
                }
            }
            JarMsg::Shared { slot, title, groups, result } => {
                self.jar.sharing.remove(&slot);
                match result {
                    Ok((offers, told)) => {
                        if let Some(last) = offers.iter().map(|o| o.id.rsplit(':').next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0)).max() {
                            self.jar.saved.outbox.next = self.jar.saved.outbox.next.max(last);
                        }
                        self.jar.saved.outbox.live.extend(offers.iter().cloned());
                        if told.is_some() {
                            self.jar.saved.announce_due.extend(offers.iter().map(|o| o.group.clone()));
                        }
                        self.jar_save();
                        if let Some(why) = told {
                            cx.emit(StoreEvent::Notice(format!("{title} is uploaded, but the group isn't told yet ({why}). Hopper keeps trying."), true));
                            cx.notify();
                            return;
                        }
                        let names: Vec<String> = self.jar_groups().into_iter().filter(|g| groups.contains(&g.id)).map(|g| g.name).collect();
                        let to = if names.is_empty() { "the group".to_string() } else { names.join(" and ") };
                        let text = if offers.is_empty() { format!("{title} is already shared with {to}.") } else { format!("Shared {title} with {to}. They each choose whether to get it.") };
                        cx.emit(StoreEvent::Notice(text, false));
                    }
                    Err(ShareFail(why)) => cx.emit(StoreEvent::Notice(why, true)),
                }
                cx.notify();
            }
            JarMsg::Stopped { title, sha, result } => {
                match result {
                    Ok((gone, told)) => {
                        self.jar.saved.outbox.live.retain(|o| o.sha256 != sha);
                        if told.is_some() {
                            self.jar.saved.announce_due.extend(gone.iter().map(|o| o.group.clone()));
                        }
                        self.jar_save();
                        let text = match told {
                            None => format!("Stopped sharing {title}. Hopper deleted its copy."),
                            Some(_) => format!("Stopped sharing {title}. Hopper deleted its copy; the group hears about it as soon as the sync service is back."),
                        };
                        cx.emit(StoreEvent::Notice(text, false));
                    }
                    Err(e) => cx.emit(StoreEvent::Notice(format!("Couldn't stop sharing {title}: {e}"), true)),
                }
                cx.notify();
            }
            JarMsg::Got { key, root, from, title, result } => {
                self.jar.getting.remove(&key);
                let now = now_secs();
                match &result {
                    Ok(Got::Installed { file } | Got::AlreadyHere { file }) => self.jar.saved.inbox.finish_got(&key, file, now),
                    Ok(Got::OnSite(site)) => self.jar.saved.inbox.finish_on_site(&key, site.site(), now),
                    Err(e) => self.jar.saved.inbox.finish_failed(&key, &e.says(&from), now),
                }
                self.jar_save();
                // The sender hears "got it" (it counts toward letting go of
                // its copy) once the jar is here, or isn't needed.
                if matches!(result, Ok(_)) && !self.jar.fake {
                    if let Some((group, sha)) = key.split_once('/') {
                        self.jar_owe(group, sha, false);
                    }
                }
                if let Ok(Got::OnSite(site)) = &result {
                    cx.emit(StoreEvent::Notice(format!("{title} is on {}, so Hopper doesn't need {from}'s file. Add it from there.", site.site()), false));
                }
                if matches!(result, Ok(Got::Installed { .. })) {
                    self.handle(Msg::InstanceChanged(root), cx);
                }
                cx.notify();
            }
            JarMsg::Health { generation, result, status } => {
                if generation != self.jar.generation {
                    return;
                }
                self.jar.health_busy = false;
                // A blip keeps what was known; an answer settles it.
                if result.is_ok() {
                    self.jar.status_ok = status;
                }
                let before = self.jar.avail.clone();
                self.jar.avail = match result {
                    Ok(true) => Avail::Yes,
                    Ok(false) => Avail::NeedsUpdate,
                    // A blip doesn't hide what worked a minute ago.
                    Err(_) if before == Avail::Yes => Avail::Yes,
                    Err(why) => Avail::Offline(why),
                };
                if before != self.jar.avail {
                    cx.notify();
                }
            }
            JarMsg::Status { generation, looks } => {
                if generation != self.jar.generation {
                    return;
                }
                self.jar.status_busy = false;
                let at = Instant::now();
                let mut changed = false;
                for (group, sha, got) in looks {
                    if matches!(got, Err(HostError::Unsupported)) {
                        // The route went away (an older relay behind the same
                        // address): the old words, and no more looks.
                        self.jar.status_ok = false;
                        changed = true;
                        continue;
                    }
                    if let Some(w) = self.jar.watch.get_mut(&(group, sha)) {
                        let before = w.rows.clone();
                        after_look(w, got, at);
                        changed |= before != w.rows;
                    }
                }
                if changed {
                    cx.notify();
                }
            }
            JarMsg::Owed(settled) => {
                self.jar.owed_busy = false;
                if !settled.is_empty() {
                    self.jar.saved.owed.retain(|o| !settled.iter().any(|(g, s)| *g == o.group && *s == o.sha));
                    self.jar_save();
                }
            }
            JarMsg::Announced { generation, groups, result } => {
                if generation != self.jar.generation {
                    return;
                }
                self.jar.announce_busy = false;
                if result.is_ok() {
                    for g in &groups {
                        self.jar.saved.announce_due.remove(g);
                    }
                    self.jar_save();
                }
            }
            JarMsg::Asked { key, who, title, result } => match result {
                Ok(()) => {
                    self.jar.saved.asked.insert(key);
                    self.jar_save();
                    cx.emit(StoreEvent::Notice(format!("Asked {who} to share {title}."), false));
                    cx.notify();
                }
                Err(e) => cx.emit(StoreEvent::Notice(e, true)),
            },
        }
    }
}

fn slot_of(root: &Path, file: &str) -> String {
    format!("{}|{file}", root.display())
}

/// Only the name of a mod matters to [`offer::clean_file_name`] when the
/// file's own name has something in it.
fn fallback_info() -> hopper::jarshare::shape::JarInfo {
    hopper::jarshare::shape::JarInfo {
        size: 0,
        sha256: "00000000".repeat(8),
        kind: String::new(),
        mod_id: String::new(),
        name: String::new(),
        version: String::new(),
        license: String::new(),
        license_kind: LicenseKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addon(file: &str) -> Addon {
        Addon { file_name: file.into(), enabled: true, ..Default::default() }
    }

    fn answer(id: &str, state: hopper::jarshare::host::Answer) -> MemberAnswer {
        MemberAnswer { id: id.into(), name: id.into(), state }
    }

    #[core::prelude::v1::test]
    fn looks_back_off_when_nothing_changes_and_reset_when_something_does() {
        use hopper::jarshare::host::Answer::*;
        let at = Instant::now();
        let mut w = Watch::new();
        after_look(&mut w, Ok(vec![answer("ava", Pending)]), at);
        // The first look is news: the next one is soon.
        assert_eq!(w.wait, STATUS_FIRST_WAIT);
        after_look(&mut w, Ok(vec![answer("ava", Pending)]), at);
        assert_eq!(w.wait, STATUS_FIRST_WAIT * 2);
        for _ in 0..10 {
            after_look(&mut w, Ok(vec![answer("ava", Pending)]), at);
        }
        // Never hot, never past the cap.
        assert_eq!(w.wait, STATUS_MAX_WAIT);
        // An answer is news again.
        after_look(&mut w, Ok(vec![answer("ava", Got)]), at);
        assert_eq!(w.wait, STATUS_FIRST_WAIT);
        assert!(w.all_in);
    }

    #[core::prelude::v1::test]
    fn a_service_that_forgot_the_jar_gives_back_the_old_words_and_looks_slowly() {
        use hopper::jarshare::host::Answer::*;
        let at = Instant::now();
        let mut w = Watch::new();
        after_look(&mut w, Ok(vec![answer("ava", Pending)]), at);
        after_look(&mut w, Err(HostError::NotFound), at);
        assert!(w.rows.is_none(), "no rows means the dialog says 'Sent to ...' as before");
        assert_eq!(w.wait, STATUS_MAX_WAIT);
        assert!(w.next_at >= at + Duration::from_secs(STATUS_MAX_WAIT));
    }

    #[core::prelude::v1::test]
    fn a_failed_look_keeps_what_was_known_and_waits_longer() {
        use hopper::jarshare::host::Answer::*;
        let at = Instant::now();
        let mut w = Watch::new();
        after_look(&mut w, Ok(vec![answer("ava", Got), answer("kit", Pending)]), at);
        let before = w.wait;
        after_look(&mut w, Err(HostError::Offline("down".into())), at);
        assert_eq!(w.rows.as_ref().map(|r| r.len()), Some(2));
        assert_eq!(w.wait, before * 2);
        assert!(!w.all_in);
    }

    #[core::prelude::v1::test]
    fn answers_and_unsent_lists_survive_a_restart() {
        let mut s = Saved::default();
        s.owed.push(Owed { group: "g1".into(), sha: "ab".repeat(32), declined: true, at: 77 });
        s.owed.push(Owed { group: "g2".into(), sha: "cd".repeat(32), declined: false, at: 78 });
        s.announce_due.insert("g1".into());
        let back = Saved::from_json(&s.to_json().unwrap());
        assert_eq!(back.owed, s.owed);
        assert_eq!(back.announce_due, s.announce_due);
        // A file from before this existed reads as empty, and one with a
        // broken entry keeps the good ones.
        assert!(Saved::from_json(b"{}").owed.is_empty());
        let odd = Saved::from_json(br#"{"owed":[{"nope":1},{"group":"g","sha":"s","declined":true,"at":5}]}"#);
        assert_eq!(odd.owed.len(), 1);
    }

    #[core::prelude::v1::test]
    fn only_a_jar_on_no_site_can_be_shared() {
        assert!(is_local_jar(&addon("ancient-rings-1.4.jar")));
        assert!(!is_local_jar(&addon("notes.txt")));
        assert!(!is_local_jar(&Addon { project_id: 5, ..addon("jei.jar") }));
        assert!(!is_local_jar(&Addon { mr_project: "AANobbMI".into(), ..addon("sodium.jar") }));
        assert!(!is_local_jar(&Addon { from_pack: true, ..addon("override.jar") }));
    }

    #[core::prelude::v1::test]
    fn sizes_read_like_the_cards() {
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(340 * 1024), "340 KB");
        assert_eq!(size_text(1_258_291), "1.2 MB");
    }

    #[core::prelude::v1::test]
    fn the_saved_books_come_back_and_a_bad_file_comes_back_empty() {
        let mut s = Saved::default();
        s.dismissed.insert("crew/abc".into());
        s.asked.insert("crew/mia/ancient-rings.jar".into());
        let back = Saved::from_json(&s.to_json().unwrap());
        assert_eq!(back.dismissed, s.dismissed);
        assert_eq!(back.asked, s.asked);
        let empty = Saved::from_json(b"not json at all");
        assert!(empty.dismissed.is_empty() && empty.inbox.rows.is_empty());
        // One part that doesn't read doesn't take the others with it.
        let part = Saved::from_json(br#"{"inbox": 7, "asked": ["crew/mia/x.jar"]}"#);
        assert!(part.inbox.rows.is_empty());
        assert_eq!(part.asked.len(), 1);
    }
}
