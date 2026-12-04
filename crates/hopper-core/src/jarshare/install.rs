//! "Get it": from the player's yes to a jar in the mods folder.
//!
//! 1. The inbox lets a download start only for a card that is asking
//!    ([`Inbox::begin_get`]): the consent step.
//! 2. The bytes are streamed to `.hopper-sync/jars/<sha256>.part`, no more
//!    than the offer said. Size is checked, then the sha256, and the file is
//!    thrown away on a mismatch before anything is placed.
//! 3. The staged file must be a mod jar ([`shape::inspect`]) whose own
//!    license doesn't need a word the sender didn't give.
//! 4. A jar a mod site knows by fingerprint isn't placed: the site is the
//!    better source ([`Got::OnSite`]).
//! 5. It lands through the normal apply path: [`apply::run`], with its
//!    journal and crash recovery. The jar then gets an entry in the
//!    instance, saved as the sender's change, so History shows "Mia added
//!    Ancient Rings" and Undo removes it.
//!
//! Hopper never runs the jar. The game does, on its next start, because the
//! player pressed Get it.

use super::host::{BlobHost, Done, HostError};
use super::inbox::{Blocked, Inbox};
use super::offer::{clean_file_name, Offer, SiteLookup, SiteRef};
use super::shape::{self, Refusal};
use crate::instances::{self, Addon, Instance};
use crate::jobs::Job;
use crate::synccore::apply::{self, Fetch, Outcome};
use crate::synccore::model::{Dot, Key, Value, Why};
use crate::synccore::plan::{ApplyPlan, Step};
use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};

/// What a successful "Get it" did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Got {
    /// The jar is in the mods folder under this name.
    Installed { file: String },
    /// This PC had that exact file already; nothing was downloaded or placed.
    AlreadyHere { file: String },
    /// A mod site has it. Nothing was placed; the caller installs it from
    /// the site through the normal path.
    OnSite(SiteRef),
}

/// Why "Get it" didn't land. Nothing is in the mods folder when it fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GetError {
    Blocked(Blocked),
    Host(HostError),
    /// The bytes weren't the length the offer said.
    SizeMismatch,
    /// The bytes weren't the file the offer named.
    HashMismatch,
    Jar(Refusal),
    /// The jar's own license needs the sender's word and the offer has none.
    Unacknowledged,
    Cancelled,
    Io(String),
    /// The swap failed (the step's message).
    Apply(String),
}

impl GetError {
    /// What the card says, for a player; `from` is the sender's shown name.
    pub fn says(&self, from: &str) -> String {
        match self {
            GetError::Blocked(b) => b.to_string(),
            GetError::Host(HostError::NotFound | HostError::Gone) => format!("This file isn't kept any more. Ask {from} to send it again."),
            GetError::Host(e) => e.to_string(),
            GetError::SizeMismatch | GetError::HashMismatch => format!("The file didn't match what {from} sent, so Hopper threw it away."),
            GetError::Jar(r) => format!("{from}'s file was thrown away: {r}."),
            GetError::Unacknowledged => format!("{from} didn't say they may share this file, so Hopper threw it away."),
            GetError::Cancelled => "Cancelled.".to_string(),
            GetError::Io(e) => format!("Hopper couldn't save the file: {e}"),
            GetError::Apply(e) => format!("Hopper couldn't put the file in the mods folder: {e}"),
        }
    }
}

impl std::fmt::Display for GetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.says("the sender"))
    }
}

impl std::error::Error for GetError {}

/// What "Get it" needs.
pub struct Ctx<'a> {
    pub host: &'a dyn BlobHost,
    /// This PC's member id.
    pub me: &'a str,
    pub inst: &'a Instance,
    /// Asked after the file is checked: a site that has it wins.
    pub sites: &'a dyn SiteLookup,
    pub job: &'a Job,
    pub now: u64,
}

/// A staging folder that apply's own stage never touches.
fn stage_dir(root: &Path) -> PathBuf {
    root.join(".hopper-sync").join("jars")
}

/// Removes what a "Get it" cut short left in the staging folder.
pub fn clean_stage(root: &Path) {
    let _ = std::fs::remove_dir_all(stage_dir(root));
}

/// A writer that refuses more than `left` bytes (what the offer said).
struct Capped<W: Write> {
    inner: W,
    left: u64,
    over: Cell<bool>,
}

impl<W: Write> Write for Capped<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() as u64 > self.left && !super::weakened("size") {
            self.over.set(true);
            return Err(std::io::Error::other("more than announced"));
        }
        self.left = self.left.saturating_sub(buf.len() as u64);
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// "Get it" on the card `key`: the whole path above. The inbox row ends as
/// Got, Failed (with words for the card) or OnSite; the host is told the
/// answer when it landed.
pub fn get_it(inbox: &mut Inbox, key: &str, cx: &Ctx) -> Result<Got, GetError> {
    let offer = inbox.begin_get(key, cx.now).map_err(GetError::Blocked)?;
    clean_stage(&cx.inst.root);
    let result = fetch_and_place(&offer, cx);
    clean_stage(&cx.inst.root);
    match &result {
        Ok(Got::Installed { file } | Got::AlreadyHere { file }) => {
            inbox.finish_got(key, file, cx.now);
            // Best effort: the jar is here either way.
            if let Err(e) = cx.host.done(cx.me, &offer.group, &offer.sha256, Done::Got) {
                log::info!("local jar: couldn't tell the host a jar was got: {e}");
            }
        }
        Ok(Got::OnSite(site)) => {
            inbox.finish_on_site(key, site.site(), cx.now);
            let _ = cx.host.done(cx.me, &offer.group, &offer.sha256, Done::Got);
        }
        Err(e) => inbox.finish_failed(key, &e.says(&offer.from_name), cx.now),
    }
    result
}

/// "Not now": remembered, and the host told so it can let go of the copy.
pub fn not_now(inbox: &mut Inbox, key: &str, cx_host: &dyn BlobHost, me: &str, now: u64) -> bool {
    let Some(o) = inbox.decline(key, now) else { return false };
    if let Err(e) = cx_host.done(me, &o.group, &o.sha256, Done::Declined) {
        log::info!("local jar: couldn't tell the host a jar was declined: {e}");
    }
    true
}

/// The file of `inst`'s mods folder that is exactly this jar, if one is.
/// Only files of the same length are read.
pub fn have_by_hash(inst: &Instance, sha256: &str, size: u64) -> Option<String> {
    for e in std::fs::read_dir(inst.mods_dir()).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let low = name.to_ascii_lowercase();
        if !(low.ends_with(".jar") || low.ends_with(".jar.disabled")) {
            continue;
        }
        if e.metadata().ok()?.len() != size {
            continue;
        }
        if crate::javadl::sha256_file(&e.path()).is_ok_and(|h| h == sha256) {
            return Some(name.trim_end_matches(".disabled").to_string());
        }
    }
    None
}

fn fetch_and_place(offer: &Offer, cx: &Ctx) -> Result<Got, GetError> {
    let root = &cx.inst.root;
    if cx.job.is_cancelled() {
        return Err(GetError::Cancelled);
    }
    // Already here byte for byte: nothing to download.
    if !super::weakened("already")
        && let Some(file) = have_by_hash(cx.inst, &offer.sha256, offer.size)
    {
        return Ok(Got::AlreadyHere { file });
    }
    // 2. Stream to the staging file, no more than announced.
    let dir = stage_dir(root);
    std::fs::create_dir_all(&dir).map_err(|e| GetError::Io(e.to_string()))?;
    let part = dir.join(format!("{}.part", offer.sha256));
    let file = std::fs::File::create(&part).map_err(|e| GetError::Io(e.to_string()))?;
    let mut sink = Capped { inner: std::io::BufWriter::new(file), left: offer.size, over: Cell::new(false) };
    let got = cx.host.get(cx.me, &offer.group, &offer.sha256, &mut sink);
    let over = sink.over.get();
    let flushed = sink.inner.flush();
    drop(sink);
    match got {
        Err(_) if over => return Err(GetError::SizeMismatch),
        Err(e) => return Err(GetError::Host(e)),
        Ok(_) => {}
    }
    flushed.map_err(|e| GetError::Io(e.to_string()))?;
    // Size first (cheap), then the hash.
    let len = std::fs::metadata(&part).map_err(|e| GetError::Io(e.to_string()))?.len();
    if len != offer.size && !super::weakened("size") {
        return Err(GetError::SizeMismatch);
    }
    verify_hash(&part, &offer.sha256)?;
    // 3. A mod jar, and not under a license the sender didn't vouch for.
    let bytes = std::fs::read(&part).map_err(|e| GetError::Io(e.to_string()))?;
    let info = match shape::inspect(&bytes) {
        Ok(i) => i,
        Err(_) if super::weakened("shape") => unchecked(&bytes),
        Err(r) => return Err(GetError::Jar(r)),
    };
    if info.license_kind.needs_ack() && !offer.ack && !super::weakened("ack") {
        return Err(GetError::Unacknowledged);
    }
    // 4. A site that has it is the better source. A lookup that fails
    // doesn't block: the player already said yes to this sender's file.
    if !super::weakened("site")
        && let Ok(Some(site)) = cx.sites.find(&bytes)
    {
        return Ok(Got::OnSite(site));
    }
    if cx.job.is_cancelled() {
        return Err(GetError::Cancelled);
    }
    // 5. Placed through apply: journal, set-aside, crash recovery.
    let name = free_name(cx.inst, &clean_file_name(&offer.file, &info));
    let by = Dot { author: offer.from.clone(), n: offer.id.rsplit(':').next().and_then(|n| n.parse().ok()).unwrap_or(1) };
    let step = Step {
        key: Key::Mod(format!("src:{name}")),
        from: Value::Gone,
        to: Value::File { file: name.clone(), on: true },
        by,
        name: offer.from_name.clone(),
        why: Why::Player,
    };
    let plan = ApplyPlan { steps: vec![step], waits: Vec::new() };
    let fetch = JarFetch { staged: part.clone(), sha256: offer.sha256.clone() };
    let report = apply::run(root, &plan, &fetch, cx.job);
    match report.results.first().map(|r| &r.outcome) {
        Some(Outcome::Done) => {}
        Some(Outcome::Failed(m)) => return Err(GetError::Apply(m.clone())),
        Some(other) => return Err(GetError::Apply(format!("{other:?}"))),
        None => return Err(GetError::Apply("nothing was done".into())),
    }
    add_entry(root, offer, &info, &name).map_err(|e| GetError::Apply(format!("{e:#}")))?;
    Ok(Got::Installed { file: name })
}

/// What the shape check is replaced with when a test switches it off.
fn unchecked(bytes: &[u8]) -> shape::JarInfo {
    shape::JarInfo {
        size: bytes.len() as u64,
        sha256: crate::javadl::sha256_hex(bytes),
        kind: String::new(),
        mod_id: String::new(),
        name: String::new(),
        version: String::new(),
        license: "MIT".into(),
        license_kind: shape::LicenseKind::Open,
    }
}

/// The staged file is the file the offer named.
fn verify_hash(path: &Path, want: &str) -> Result<(), GetError> {
    let have = crate::javadl::sha256_file(path).map_err(|e| GetError::Io(e.to_string()))?;
    if have != want && !super::weakened("hash") {
        return Err(GetError::HashMismatch);
    }
    Ok(())
}

/// A name that isn't taken in the mods folder (on or off): "x.jar",
/// "x (2).jar", "x (3).jar".
pub fn free_name(inst: &Instance, name: &str) -> String {
    let taken = |n: &str| {
        let dir = inst.mods_dir();
        dir.join(n).exists() || dir.join(format!("{n}.disabled")).exists() || inst.addons.iter().any(|a| a.file_name.eq_ignore_ascii_case(n))
    };
    if !taken(name) {
        return name.to_string();
    }
    let stem = name.trim_end_matches(".jar");
    (2..)
        .map(|i| format!("{stem} ({i}).jar"))
        .find(|n| !taken(n))
        .expect("an unused number exists")
}

/// What `apply::run` fetches: the staged file, checked once more as it
/// moves into apply's own stage (the file can't change between the check and
/// the swap unnoticed).
struct JarFetch {
    staged: PathBuf,
    sha256: String,
}

impl Fetch for JarFetch {
    fn fetch(&self, _file: &str, into: &Path) -> anyhow::Result<()> {
        verify_hash(&self.staged, &self.sha256).map_err(|e| anyhow::anyhow!("{e}"))?;
        std::fs::copy(&self.staged, into)?;
        Ok(())
    }

    fn file_name(&self, _key: &Key, file: &str) -> String {
        file.to_string()
    }
}

/// Gives the placed jar its entry in the instance, as the sender's change:
/// History says "Mia added ...", and Undo removes it.
fn add_entry(root: &Path, offer: &Offer, info: &shape::JarInfo, name: &str) -> anyhow::Result<()> {
    let Some(mut inst) = instances::load(root) else { anyhow::bail!("the instance couldn't be read") };
    if inst.addons.iter().any(|a| a.file_name.eq_ignore_ascii_case(name)) {
        return Ok(());
    }
    let who = crate::actor::Who::friend(&offer.from_name, &offer.from, &offer.group, "");
    let _scope = crate::actor::begin(root, Some(who.clone()));
    let title = if !info.name.trim().is_empty() { info.name.trim().to_string() } else { offer.title() };
    let addon = Addon { file_name: name.to_string(), name: title, enabled: true, date_added: crate::time::now_iso(), ..Default::default() };
    crate::actor::claim(&crate::groupkey::addon_key(&addon), Some(name), &who);
    inst.addons.push(addon);
    inst.save()
}

#[cfg(test)]
mod tests {
    use super::super::host::{MemoryHost, PutReq};
    use super::super::inbox::{test_offer, Consent, Received};
    use super::super::offer::{fakes::FakeSites, prepare_bytes, share, Outbox, Sender};
    use super::super::shape::{make_jar, make_zip, LicenseKind};
    use super::super::Caps;
    use super::*;
    use crate::instances::FORMAT;
    use std::io::Read;

    struct Scratch(PathBuf);

    impl Scratch {
        /// A throwaway instance on disk with `n` jars it already tracks.
        fn new(tag: &str) -> Scratch {
            crate::actor::record_in_tests();
            let p = std::env::temp_dir().join(format!("hopper-jarshare-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(p.join("mods")).unwrap();
            let v = serde_json::json!({"name": "T", "format": FORMAT, "addons": []});
            std::fs::write(p.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
            Scratch(p)
        }

        fn inst(&self) -> Instance {
            instances::load(&self.0).unwrap()
        }

        fn mods(&self) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(self.0.join("mods")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        }

        fn left_over(&self) -> bool {
            self.0.join(".hopper-sync/journal.json").exists() || self.0.join(".hopper-sync/stage").exists() || self.0.join(".hopper-sync/jars").exists()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn job() -> Job {
        crate::jobs::Jobs::new(crate::waker::noop()).start_quiet("test")
    }

    const NOW: u64 = 1_000_000;

    /// Mia shares a jar to "crew"; Noah's PC holds the offer. Returns the
    /// pieces every test needs.
    struct World {
        host: MemoryHost,
        offer: Offer,
        inbox: Inbox,
        key: String,
        bytes: Vec<u8>,
    }

    fn world_with(bytes: Vec<u8>, ack: bool) -> World {
        let caps = Caps::default();
        let host = MemoryHost::new(caps);
        for m in ["mia", "noah"] {
            host.join("crew", m);
        }
        host.set_now(NOW);
        let p = prepare_bytes(bytes.clone(), "ancient-rings-1.2.jar", &FakeSites::default(), &caps).unwrap();
        let mut outbox = Outbox::default();
        let offer = share(&host, &mut outbox, &p, &Sender { id: "mia", name: "Mia" }, &["crew".to_string()], ack, NOW, &caps).unwrap().remove(0);
        let mut inbox = Inbox::default();
        let Received::Card(key) = inbox.receive(offer.clone(), "noah", NOW + 1, false, &caps) else { panic!("no card") };
        World { host, offer, inbox, key, bytes }
    }

    fn world() -> World {
        world_with(make_jar("ancient_rings", "MIT", "ring"), false)
    }

    fn get(w: &mut World, s: &Scratch, sites: &FakeSites) -> Result<Got, GetError> {
        let inst = s.inst();
        let j = job();
        let cx = Ctx { host: &w.host, me: "noah", inst: &inst, sites, job: &j, now: NOW + 10 };
        get_it(&mut w.inbox, &w.key, &cx)
    }

    #[test]
    fn get_it_lands_the_file_with_a_history_row_in_the_senders_name() {
        let s = Scratch::new("lands");
        let mut w = world();
        let r = get(&mut w, &s, &FakeSites::default()).unwrap();
        assert_eq!(r, Got::Installed { file: "ancient-rings-1.2.jar".into() });
        assert_eq!(s.mods(), vec!["ancient-rings-1.2.jar"]);
        assert_eq!(std::fs::read(s.0.join("mods/ancient-rings-1.2.jar")).unwrap(), w.bytes);
        assert!(!s.left_over(), "journal and stage cleared");
        // The mod is in the list, on.
        let inst = s.inst();
        let a = inst.addon_by_file("ancient-rings-1.2.jar").expect("an entry");
        assert!(a.enabled);
        assert_eq!(a.name, "ancient_rings mod");
        // The card is done; the host was told, and let go (Mia and Noah are the only members).
        assert!(matches!(&w.inbox.row(&w.key).unwrap().state, Consent::Got { file, .. } if file == "ancient-rings-1.2.jar"));
        assert!(!w.host.holds(&w.offer.sha256));
        // History names Mia.
        let added = crate::backups::history(&s.0).into_iter().flat_map(|set| set.files).find(|f| matches!(&f.record, Some((crate::actor::Did::Added, _))));
        let added = added.expect("an Added row in History");
        let who = added.who.expect("who");
        assert_eq!((who.name.as_str(), who.id.as_str(), who.group.as_str()), ("Mia", "mia", "crew"));
    }

    #[test]
    fn undo_removes_the_jar_again() {
        let s = Scratch::new("undo");
        let mut w = world();
        get(&mut w, &s, &FakeSites::default()).unwrap();
        let added = crate::backups::history(&s.0)
            .into_iter()
            .flat_map(|set| set.files)
            .find(|f| matches!(&f.record, Some((crate::actor::Did::Added, _))))
            .unwrap();
        let mut inst = s.inst();
        crate::undo::undo(&mut inst, &added).unwrap();
        assert!(s.mods().is_empty(), "{:?}", s.mods());
        assert!(s.inst().addon_by_file("ancient-rings-1.2.jar").is_none());
    }

    #[test]
    fn nothing_is_downloaded_until_get_it() {
        let s = Scratch::new("consent");
        let w = world();
        // The card exists; no staging, nothing in mods/.
        assert_eq!(w.inbox.cards(NOW + 5).len(), 1);
        assert!(s.mods().is_empty() && !s.left_over());
        assert!(w.host.holds(&w.offer.sha256));
    }

    #[test]
    fn a_declined_jar_is_not_downloaded() {
        let s = Scratch::new("declined");
        let mut w = world();
        assert!(not_now(&mut w.inbox, &w.key, &w.host, "noah", NOW + 5));
        let r = get(&mut w, &s, &FakeSites::default());
        assert_eq!(r, Err(GetError::Blocked(Blocked::Declined)));
        assert!(s.mods().is_empty() && !s.left_over());
        // The host was told, and (only two members) let go of the copy.
        assert!(!w.host.holds(&w.offer.sha256));
    }

    /// A host that hands out other bytes than it was given: a swapped file.
    struct Swap {
        inner: MemoryHost,
        bytes: Vec<u8>,
    }

    impl BlobHost for Swap {
        fn supports_jars(&self) -> Result<bool, HostError> {
            self.inner.supports_jars()
        }
        fn put(&self, me: &str, req: &PutReq, body: &mut dyn Read) -> Result<(), HostError> {
            self.inner.put(me, req, body)
        }
        fn get(&self, _me: &str, _group: &str, _sha: &str, out: &mut dyn Write) -> Result<u64, HostError> {
            out.write_all(&self.bytes).map_err(|e| HostError::Offline(e.to_string()))?;
            Ok(self.bytes.len() as u64)
        }
        fn done(&self, me: &str, group: &str, sha: &str, s: Done) -> Result<(), HostError> {
            self.inner.done(me, group, sha, s)
        }
        fn withdraw(&self, me: &str, sha: &str) -> Result<(), HostError> {
            self.inner.withdraw(me, sha)
        }
    }

    fn get_from(host: &dyn BlobHost, w: &mut World, s: &Scratch) -> Result<Got, GetError> {
        let inst = s.inst();
        let j = job();
        let sites = FakeSites::default();
        let cx = Ctx { host, me: "noah", inst: &inst, sites: &sites, job: &j, now: NOW + 10 };
        get_it(&mut w.inbox, &w.key, &cx)
    }

    #[test]
    fn a_swapped_file_with_the_right_length_is_thrown_away() {
        let s = Scratch::new("hash");
        let mut w = world();
        // Same length, different bytes (and still a fine jar).
        let mut other = w.bytes.clone();
        let last = other.len() - 1;
        other[last] ^= 0xff;
        let swap = Swap { inner: MemoryHost::new(Caps::default()), bytes: other };
        let r = get_from(&swap, &mut w, &s);
        assert_eq!(r, Err(GetError::HashMismatch));
        assert!(s.mods().is_empty() && !s.left_over());
        assert!(s.inst().addons.is_empty());
        let Consent::Failed { why, .. } = &w.inbox.row(&w.key).unwrap().state else { panic!() };
        assert_eq!(why, "The file didn't match what Mia sent, so Hopper threw it away.");
    }

    #[test]
    fn a_file_longer_or_shorter_than_announced_is_thrown_away() {
        for (tag, change) in [("long", 1i64), ("short", -1)] {
            let s = Scratch::new(tag);
            let mut w = world();
            let mut bytes = w.bytes.clone();
            if change > 0 {
                bytes.push(0);
            } else {
                bytes.pop();
            }
            let swap = Swap { inner: MemoryHost::new(Caps::default()), bytes };
            assert_eq!(get_from(&swap, &mut w, &s), Err(GetError::SizeMismatch), "{tag}");
            assert!(s.mods().is_empty() && !s.left_over(), "{tag}");
        }
    }

    #[test]
    fn a_host_that_streams_far_more_than_announced_is_cut_off() {
        let s = Scratch::new("flood");
        let mut w = world();
        let swap = Swap { inner: MemoryHost::new(Caps::default()), bytes: vec![0u8; 5 * 1024 * 1024] };
        assert_eq!(get_from(&swap, &mut w, &s), Err(GetError::SizeMismatch));
        assert!(!s.left_over());
    }

    #[test]
    fn a_file_that_is_not_a_jar_is_thrown_away_even_with_the_right_hash() {
        // The sender is honest about the hash of something that isn't a mod.
        let s = Scratch::new("notjar");
        let junk = b"MZ this is a program, not a jar, but long enough to look like a file".to_vec();
        let mut w = world();
        let sha = crate::javadl::sha256_hex(&junk);
        w.offer.sha256 = sha.clone();
        w.offer.size = junk.len() as u64;
        w.inbox = Inbox::default();
        let Received::Card(k) = w.inbox.receive(w.offer.clone(), "noah", NOW + 1, false, &Caps::default()) else { panic!() };
        w.key = k;
        let swap = Swap { inner: MemoryHost::new(Caps::default()), bytes: junk };
        assert_eq!(get_from(&swap, &mut w, &s), Err(GetError::Jar(Refusal::NotAJar)));
        assert!(s.mods().is_empty() && !s.left_over());
        let Consent::Failed { why, .. } = &w.inbox.row(&w.key).unwrap().state else { panic!() };
        assert!(why.contains("isn't a jar file"), "{why}");
    }

    #[test]
    fn a_zip_without_mod_information_is_thrown_away() {
        let s = Scratch::new("nometa");
        let zip = make_zip(&[("readme.txt", b"hello"), ("x.class", b"\xca\xfe\xba\xbe")]);
        let mut w = world();
        w.offer.sha256 = crate::javadl::sha256_hex(&zip);
        w.offer.size = zip.len() as u64;
        w.inbox = Inbox::default();
        let Received::Card(k) = w.inbox.receive(w.offer.clone(), "noah", NOW + 1, false, &Caps::default()) else { panic!() };
        w.key = k;
        let swap = Swap { inner: MemoryHost::new(Caps::default()), bytes: zip };
        assert_eq!(get_from(&swap, &mut w, &s), Err(GetError::Jar(Refusal::NoModInfo)));
        assert!(s.mods().is_empty());
    }

    #[test]
    fn a_reserved_license_jar_offered_as_open_is_refused() {
        // The offer says "MIT, no tick needed"; the jar's own metadata says
        // All Rights Reserved. The jar's word counts.
        let s = Scratch::new("lie");
        let mut w = world_with(make_jar("custom", "All Rights Reserved", "r"), true);
        w.offer.ack = false;
        w.offer.license_kind = LicenseKind::Open;
        w.inbox = Inbox::default();
        let Received::Card(k) = w.inbox.receive(w.offer.clone(), "noah", NOW + 1, false, &Caps::default()) else { panic!() };
        w.key = k;
        assert_eq!(get(&mut w, &s, &FakeSites::default()), Err(GetError::Unacknowledged));
        assert!(s.mods().is_empty());
    }

    #[test]
    fn a_reserved_license_jar_the_sender_vouched_for_lands() {
        let s = Scratch::new("vouched");
        let mut w = world_with(make_jar("custom", "All Rights Reserved", "r"), true);
        assert!(w.offer.ack);
        assert!(matches!(get(&mut w, &s, &FakeSites::default()), Ok(Got::Installed { .. })));
    }

    #[test]
    fn a_jar_already_in_the_folder_is_not_downloaded_again() {
        let s = Scratch::new("have");
        let mut w = world();
        // The same bytes under another name, turned off.
        std::fs::write(s.0.join("mods/rings-old.jar.disabled"), &w.bytes).unwrap();
        let sites = FakeSites::default();
        let r = get(&mut w, &s, &sites);
        assert_eq!(r, Ok(Got::AlreadyHere { file: "rings-old.jar".into() }));
        assert_eq!(s.mods(), vec!["rings-old.jar.disabled"]);
        assert_eq!(s.inst().addons.len(), 0);
        assert_eq!(sites.asked.get(), 0, "nothing asked, nothing fetched");
    }

    #[test]
    fn a_jar_a_site_knows_comes_from_the_site_not_from_the_sender() {
        let s = Scratch::new("site");
        let mut w = world();
        let sites = FakeSites::default();
        sites.knows(&w.bytes, SiteRef::Modrinth { project: "AANobbMI".into(), version: "v1".into(), name: "Ancient Rings".into() });
        let r = get(&mut w, &s, &sites).unwrap();
        assert!(matches!(r, Got::OnSite(SiteRef::Modrinth { .. })));
        assert!(s.mods().is_empty() && !s.left_over());
        assert!(matches!(&w.inbox.row(&w.key).unwrap().state, Consent::OnSite { site, .. } if site == "Modrinth"));
        assert_eq!(get(&mut w, &s, &sites), Err(GetError::Blocked(Blocked::OnSite)));
    }

    #[test]
    fn a_name_that_is_taken_gets_a_number_and_the_other_file_stays() {
        let s = Scratch::new("clash");
        std::fs::write(s.0.join("mods/ancient-rings-1.2.jar"), "someone else's file").unwrap();
        let mut w = world();
        let r = get(&mut w, &s, &FakeSites::default()).unwrap();
        assert_eq!(r, Got::Installed { file: "ancient-rings-1.2 (2).jar".into() });
        assert_eq!(std::fs::read_to_string(s.0.join("mods/ancient-rings-1.2.jar")).unwrap(), "someone else's file");
        assert_eq!(s.mods().len(), 2);
    }

    #[test]
    fn a_sender_cannot_aim_a_file_out_of_the_mods_folder() {
        // The offer's file name is hostile; the placed name is cleaned.
        let s = Scratch::new("path");
        let mut w = world();
        w.offer.file = "..\\..\\evil.jar".into();
        // validate() refuses such an offer on arrival...
        assert_eq!(super::super::inbox::validate(&w.offer, NOW, &Caps::default()), Err(super::super::inbox::BadOffer::BadFile));
        // ...and even if one got through, the name that lands is cleaned.
        let info = shape::inspect(&w.bytes).unwrap();
        assert_eq!(clean_file_name(&w.offer.file, &info), "evil.jar");
        assert!(s.mods().is_empty());
    }

    #[test]
    fn an_expired_or_withdrawn_offer_cannot_be_taken() {
        let s = Scratch::new("gone");
        let mut w = world();
        w.inbox.withdrawn("crew", "mia", &w.offer.sha256);
        assert_eq!(get(&mut w, &s, &FakeSites::default()), Err(GetError::Blocked(Blocked::Withdrawn)));
        let mut w = world();
        w.host.advance(8 * 86400);
        let inst = s.inst();
        let j = job();
        let sites = FakeSites::default();
        let cx = Ctx { host: &w.host, me: "noah", inst: &inst, sites: &sites, job: &j, now: NOW + 8 * 86400 };
        assert_eq!(get_it(&mut w.inbox, &w.key, &cx), Err(GetError::Blocked(Blocked::Expired)));
        assert!(s.mods().is_empty());
    }

    #[test]
    fn a_host_that_lost_the_file_fails_the_card_in_plain_words_and_can_be_tried_again() {
        let s = Scratch::new("lost");
        let mut w = world();
        w.host.withdraw("mia", &w.offer.sha256).unwrap();
        let r = get(&mut w, &s, &FakeSites::default());
        assert_eq!(r, Err(GetError::Host(HostError::NotFound)));
        let Consent::Failed { why, .. } = &w.inbox.row(&w.key).unwrap().state else { panic!() };
        assert_eq!(why, "This file isn't kept any more. Ask Mia to send it again.");
        assert!(s.mods().is_empty() && !s.left_over());
        // A fresh offer after it was put back works.
        let caps = Caps::default();
        let p = prepare_bytes(w.bytes.clone(), "ancient-rings-1.2.jar", &FakeSites::default(), &caps).unwrap();
        let mut outbox = Outbox::default();
        outbox.next = 10;
        w.host.advance(0);
        share(&w.host, &mut outbox, &p, &Sender { id: "mia", name: "Mia" }, &["crew".to_string()], false, NOW + 5, &caps).unwrap();
        assert!(matches!(get(&mut w, &s, &FakeSites::default()), Ok(Got::Installed { .. })));
    }

    #[test]
    fn a_swap_that_fails_leaves_the_folder_as_it_was() {
        // The mods folder is a file: the swap can't place anything.
        let s = Scratch::new("applyfail");
        std::fs::remove_dir_all(s.0.join("mods")).unwrap();
        std::fs::write(s.0.join("mods"), "not a folder").unwrap();
        let mut w = world();
        let r = get(&mut w, &s, &FakeSites::default());
        assert!(matches!(r, Err(GetError::Apply(_))), "{r:?}");
        assert!(!s.left_over());
        assert!(s.inst().addons.is_empty());
        assert!(matches!(w.inbox.row(&w.key).unwrap().state, Consent::Failed { .. }));
    }

    #[test]
    fn the_same_offer_replayed_after_landing_makes_no_second_card() {
        let s = Scratch::new("replay");
        let mut w = world();
        get(&mut w, &s, &FakeSites::default()).unwrap();
        assert_eq!(w.inbox.receive(w.offer.clone(), "noah", NOW + 20, false, &Caps::default()), Received::Replay);
        // A brand-new offer of the same jar finds it here by hash.
        let mut again = test_offer("mia", "crew", &w.offer.sha256, 99);
        again.size = w.offer.size;
        again.offered_at = NOW;
        again.expires_at = NOW + 1000;
        assert_eq!(w.inbox.receive(again, "noah", NOW + 21, true, &Caps::default()), Received::AlreadyHere);
        assert!(w.inbox.cards(NOW + 22).is_empty());
    }

    #[test]
    fn the_staging_folder_is_cleaned_before_a_try() {
        let s = Scratch::new("stale");
        std::fs::create_dir_all(s.0.join(".hopper-sync/jars")).unwrap();
        std::fs::write(s.0.join(".hopper-sync/jars/old.part"), "junk from a crash").unwrap();
        let mut w = world();
        get(&mut w, &s, &FakeSites::default()).unwrap();
        assert!(!s.left_over());
    }

    /// A group copy's engine that applied an empty instance, then looks at
    /// the instance as it is now.
    fn engine_before(s: &Scratch) -> crate::synccore::Engine {
        let mut e = crate::synccore::Engine::new("copy", "noah", "Noah");
        e.applied = crate::synccore::local::snapshot(&s.inst()).values;
        e
    }

    /// Receiving a shared jar: the group copy's compare sees nothing that
    /// differs. Before the fix the jar was a file nobody applied, and the
    /// copy read "added outside Hopper, only here" (live test, 2026-12-04).
    #[test]
    fn a_received_jar_is_not_a_difference_from_the_group() {
        let s = Scratch::new("recv-diff");
        let mut w = world();
        let mut e = engine_before(&s);
        get(&mut w, &s, &FakeSites::default()).unwrap();
        let snap = crate::synccore::local::snapshot(&s.inst());
        // The bug: without the group's jar list the file is "only here".
        assert_eq!(e.drift(&snap).len(), 1, "the jar reads as a difference until it is taken as the group's");
        let files = super::super::group_files(&w.inbox, &Outbox::default(), "crew");
        assert_eq!(files, vec!["ancient-rings-1.2.jar".to_string()]);
        assert!(e.adopt_jars(&files, &snap));
        assert!(e.drift(&snap).is_empty(), "{:?}", e.drift(&snap));
        assert!(e.missing(&snap).is_empty());
        // Said once: the second tick moves nothing.
        assert!(!e.adopt_jars(&files, &snap));
    }

    /// The sender's own copy: a jar it shares with the group is the group's.
    #[test]
    fn a_jar_the_sender_shares_is_not_a_difference_from_the_group() {
        let s = Scratch::new("send-diff");
        let mut e = engine_before(&s);
        let w = world();
        // Mia's loose jar sits in her mods folder.
        std::fs::write(s.0.join("mods/ancient-rings-1.2.jar"), &w.bytes).unwrap();
        let mut inst = s.inst();
        inst.addons.push(Addon { file_name: "ancient-rings-1.2.jar".into(), name: "Rings".into(), enabled: true, ..Default::default() });
        let snap = crate::synccore::local::snapshot(&inst);
        assert_eq!(e.drift(&snap).len(), 1, "before: her own jar is 'only here'");
        let outbox = Outbox { next: 1, live: vec![w.offer.clone()] };
        let files = super::super::group_files(&Inbox::default(), &outbox, "crew");
        assert!(e.adopt_jars(&files, &snap));
        assert!(e.drift(&snap).is_empty());
        // Another group's jar list says nothing about this copy.
        assert!(super::super::group_files(&Inbox::default(), &outbox, "other").is_empty());
    }

    #[test]
    fn a_jar_that_was_not_shared_still_reads_as_added_outside_hopper() {
        let s = Scratch::new("other-diff");
        let mut w = world();
        let mut e = engine_before(&s);
        get(&mut w, &s, &FakeSites::default()).unwrap();
        std::fs::write(s.0.join("mods/mine.jar"), b"x").unwrap();
        let mut inst = s.inst();
        inst.addons.push(Addon { file_name: "mine.jar".into(), name: "Mine".into(), enabled: true, ..Default::default() });
        let snap = crate::synccore::local::snapshot(&inst);
        let files = super::super::group_files(&w.inbox, &Outbox::default(), "crew");
        e.adopt_jars(&files, &snap);
        let d = e.drift(&snap);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].key, crate::synccore::Key::Mod("src:mine.jar".into()));
    }

    /// A jar taken out later (Undo, or by hand) is the player's change like
    /// any other mod: adopting never brings back a jar that isn't on disk.
    #[test]
    fn adopting_never_invents_a_jar_that_is_not_on_disk() {
        let s = Scratch::new("gone-diff");
        let mut w = world();
        let mut e = engine_before(&s);
        get(&mut w, &s, &FakeSites::default()).unwrap();
        let files = super::super::group_files(&w.inbox, &Outbox::default(), "crew");
        let mut inst = s.inst();
        inst.addons.clear();
        let snap = crate::synccore::local::snapshot(&inst);
        assert!(!e.adopt_jars(&files, &snap));
        assert!(e.applied.keys().all(|k| !matches!(k, crate::synccore::Key::Mod(m) if m.starts_with("src:"))));
    }

    #[test]
    fn free_names_count_up() {
        let s = Scratch::new("names");
        let inst = s.inst();
        assert_eq!(free_name(&inst, "a.jar"), "a.jar");
        std::fs::write(s.0.join("mods/a.jar.disabled"), "x").unwrap();
        assert_eq!(free_name(&s.inst(), "a.jar"), "a (2).jar");
        std::fs::write(s.0.join("mods/a (2).jar"), "x").unwrap();
        assert_eq!(free_name(&s.inst(), "a.jar"), "a (3).jar");
    }
}
