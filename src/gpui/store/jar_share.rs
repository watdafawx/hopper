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

use super::{Msg, Store, StoreEvent};
use gpui_kit::*;
use hopper::instances::Addon;
use hopper::jarshare::host::{BlobHost, Done, HostError, PutReq};
use hopper::jarshare::inbox::{Consent, Inbox, Received};
use hopper::jarshare::install::{self, Got};
use hopper::jarshare::offer::{self, Offer, Outbox, Sender, ShareError, SiteLookup};
use hopper::jarshare::shape::LicenseKind;
use hopper::jarshare::Caps;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub mod fake;

/// How often an offer that came by the service is looked for.
const POLL_EVERY: Duration = Duration::from_secs(3);
/// How long a finished card ("Ancient Rings is in your mods") stays up.
const DONE_SHOWN_SECS: u64 = 24 * 3600;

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
}

impl Saved {
    fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec_pretty(&serde_json::json!({
            "inbox": self.inbox,
            "outbox": self.outbox,
            "dismissed": self.dismissed,
            "asked": self.asked,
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
    Shared { slot: String, title: String, groups: Vec<String>, result: Result<Vec<Offer>, ShareFail> },
    Stopped { title: String, sha: String, result: Result<(), String> },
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

    /// The real sync service for jars. It plugs in here once the relay has
    /// the jar routes (design/local-jar-sharing.md, phase 2): a service
    /// that talks to `hopper_mailbox.py` and knows the mailbox's groups.
    /// Until then a normal run has no service, so no screen shows.
    fn jar_service_real(&self) -> Option<Arc<dyn JarService>> {
        None
    }


    /// Whether files can be sent right now (the screens hide their buttons
    /// and say the old words when not).
    pub fn jar_sharing(&self) -> bool {
        self.jar.service.as_ref().is_some_and(|s| s.host().supports_jars().unwrap_or(false))
    }

    /// Reads the saved books and starts looking for offers. Called once,
    /// after the store is made.
    pub fn jar_start(&mut self, cx: &mut Context<Self>) {
        if self.jar.started {
            return;
        }
        self.jar.started = true;
        self.jar.service = self.jar_service_real().or_else(|| fake::from_env(&self.instances_for_fake()));
        if self.jar.service.is_none() {
            return;
        }
        if let Some(p) = save_path() {
            self.jar.saved = std::fs::read(&p).map(|b| Saved::from_json(&b)).unwrap_or_default();
            self.jar.saved.inbox.recover();
        }
        let now = now_secs();
        self.jar.saved.inbox.tidy(now);
        self.jar.saved.outbox.sweep(now);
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
        let Some(svc) = self.jar.service.clone() else { return };
        self.spawn(move || Msg::Jar(Box::new(JarMsg::Polled(svc.poll()))));
        let now = now_secs();
        let (a, b) = (self.jar.saved.inbox.rows.len(), self.jar.saved.outbox.live.len());
        self.jar.saved.inbox.tidy(now);
        self.jar.saved.outbox.sweep(now);
        if (a, b) != (self.jar.saved.inbox.rows.len(), self.jar.saved.outbox.live.len()) {
            self.jar_save();
            cx.notify();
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

    /// Whether the menu offers "Share with ..." for this mod: files can be
    /// sent, the mod is a jar on no site, and a group is there to get it.
    pub fn jar_can_share(&self, a: &Addon) -> bool {
        self.jar_sharing() && is_local_jar(a) && !self.jar_groups().is_empty()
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

    /// [`Self::jar_shared_with`] for the jar `file` of `root`.
    pub fn jar_shared_with_file(&self, root: &Path, file: &str) -> Vec<(String, String, Offer)> {
        match self.instance(root).and_then(|i| i.addon_by_file(file)) {
            Some(a) => self.jar_shared_with(a),
            None => Vec::new(),
        }
    }

    /// What the share dialog says about a jar: read from the file itself,
    /// the way the sender's checks will read it.
    pub fn jar_facts(&self, root: &Path, file: &str) -> Option<JarFacts> {
        let svc = self.jar.service.as_ref()?;
        let inst = self.instance(root)?;
        let a = inst.addon_by_file(file)?;
        let bytes = std::fs::read(inst.addon_path(a)).ok()?;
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

    /// The left-out rows of a follow, with what the inbox knows. Without a
    /// service they read as before ([`hopper::leftout::JarState::NoService`]).
    pub fn jar_rows(&self, f: &hopper::settings::FollowedRecipe, root: &Path) -> Vec<hopper::leftout::JarRow> {
        let mut f = f.clone();
        if let Some(inst) = self.instance(root) {
            hopper::leftout::drop_here(&mut f, inst);
        }
        hopper::leftout::jar_rows(&f, &self.jar.saved.inbox, now_secs(), self.jar_sharing())
    }

    /// The same for the hand-added jars `names` of a pack that `from` (a
    /// friend's id) shares, on a page that has no follow to hand.
    pub fn jar_rows_for(&self, from: &str, names: &[String], root: Option<&Path>) -> Vec<hopper::leftout::JarRow> {
        let f = hopper::settings::FollowedRecipe { peer_id: from.to_string(), left_out: names.to_vec(), ..Default::default() };
        match root {
            Some(r) => self.jar_rows(&f, r),
            None => hopper::leftout::jar_rows(&f, &self.jar.saved.inbox, now_secs(), self.jar_sharing()),
        }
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
        // The offer needs a copy to land in; one for a group this PC has no
        // copy of isn't kept.
        let Some(root) = self.jar_root_for(&o.group, &o.from) else { return };
        let have = self.instance(&root).is_some_and(|i| install::have_by_hash(i, &o.sha256, o.size).is_some());
        let got = self.jar.saved.inbox.receive(o, &me, now, have, &svc.caps());
        match got {
            Received::Card(_) | Received::AlreadyHere => {
                self.jar_save();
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
        self.spawn_instance_job(&root.clone(), format!("Getting {title} from {from}"), move |job| {
            let mut own = Inbox::default();
            own.rows.insert(key2.clone(), hopper::jarshare::inbox::Row { offer, state: Consent::Asking });
            let counting = Counting { inner: svc.host(), done };
            let cx = install::Ctx { host: &counting, me: &me, inst: &inst, sites: svc.sites(), job, now };
            let result = install::get_it(&mut own, &key2, &cx);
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
        let Some(svc) = self.jar.service.clone() else { return };
        let Some(o) = self.jar.saved.inbox.decline(key, now_secs()) else { return };
        self.jar_save();
        cx.notify();
        if let Some((me, _)) = svc.me() {
            self.spawn(move || {
                if let Err(e) = svc.host().done(&me, &o.group, &o.sha256, Done::Declined) {
                    log::info!("local jar: couldn't tell the service about a Not now: {e}");
                }
                Msg::Jar(Box::new(JarMsg::Polled(Vec::new())))
            });
        }
    }

    /// Takes "Not now" back: the card returns while the offer lives.
    pub fn jar_undo_not_now(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.jar.saved.inbox.undo_decline(key, now_secs()) {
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
        let Some(inst) = self.instance(root) else { return };
        let Some(a) = inst.addon_by_file(file) else { return };
        let path = inst.addon_path(a);
        let (title, disk_name) = (if a.name.trim().is_empty() { file.trim_end_matches(".jar").to_string() } else { a.name.clone() }, a.file_name.clone());
        let Some((id, name)) = svc.me() else { return };
        let slot = slot_of(root, file);
        if !self.jar.sharing.insert(slot.clone()) {
            return;
        }
        let mut outbox = self.jar.saved.outbox.clone();
        let (g2, t2) = (groups.clone(), title.clone());
        self.spawn(move || {
            let caps = svc.caps();
            let result = (|| {
                let mut p = offer::prepare(&path, svc.sites(), &caps).map_err(|e| ShareFail(e.to_string()))?;
                p.file = offer::clean_file_name(&disk_name, &p.info);
                let who = Sender { id: &id, name: &name };
                let offers = offer::share(svc.host(), &mut outbox, &p, &who, &g2, ack, now_secs(), &caps).map_err(|e: ShareError| ShareFail(e.to_string()))?;
                svc.send(&offers).map_err(ShareFail)?;
                Ok(offers)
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
            let result = offer::stop_sharing(svc.host(), &mut outbox, &who, &sha).map_err(|e| e.to_string()).and_then(|gone| svc.withdraw(&gone));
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
                        Incoming::Offer(o) => self.jar_receive(o, cx),
                        Incoming::Withdrawn { group, from, sha256 } => {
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
                    Ok(offers) => {
                        if let Some(last) = offers.iter().map(|o| o.id.rsplit(':').next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0)).max() {
                            self.jar.saved.outbox.next = self.jar.saved.outbox.next.max(last);
                        }
                        self.jar.saved.outbox.live.extend(offers.iter().cloned());
                        self.jar_save();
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
                    Ok(()) => {
                        self.jar.saved.outbox.live.retain(|o| o.sha256 != sha);
                        self.jar_save();
                        cx.emit(StoreEvent::Notice(format!("Stopped sharing {title}. Hopper deleted its copy."), false));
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
                if let Ok(Got::OnSite(site)) = &result {
                    cx.emit(StoreEvent::Notice(format!("{title} is on {}, so Hopper doesn't need {from}'s file. Add it from there.", site.site()), false));
                }
                if matches!(result, Ok(Got::Installed { .. })) {
                    self.handle(Msg::InstanceChanged(root), cx);
                }
                cx.notify();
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
