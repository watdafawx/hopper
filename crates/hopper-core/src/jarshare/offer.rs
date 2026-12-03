//! The sender's side: choosing a jar, the guards before anything leaves the
//! PC, the offer that travels, and what the sender remembers.
//!
//! Nothing is shared by default. A jar is offered because the player picked
//! it, for the groups the player picked, and only after:
//!
//! 1. it is no bigger than the cap and is really a mod jar ([`prepare`]);
//! 2. no mod site knows it: CurseForge / Modrinth by fingerprint ([`SiteLookup`]).
//!    A known jar is never uploaded, the caller sends the site reference. If
//!    the check can't be made the answer is no, not "probably fine";
//! 3. its license is open, or the sender ticked "I'm allowed to share this"
//!    ([`ShareError::NeedsAck`]);
//! 4. the sender is under their cap on the host.

use super::host::{BlobHost, HostError, PutReq};
use super::shape::{self, JarInfo, LicenseKind, Refusal};
use super::Caps;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Where a mod site has a jar. The offer is replaced by this reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SiteRef {
    CurseForge { project: u64, file: u64, name: String },
    Modrinth { project: String, version: String, name: String },
}

impl SiteRef {
    pub fn site(&self) -> &'static str {
        match self {
            SiteRef::CurseForge { .. } => "CurseForge",
            SiteRef::Modrinth { .. } => "Modrinth",
        }
    }
}

/// Asks the mod sites whether they know a jar.
pub trait SiteLookup {
    /// `Ok(None)`: the sites were asked and don't know it. `Err`: couldn't be
    /// asked (offline, rate limited); callers treat that as "not known yet"
    /// and don't upload.
    fn find(&self, jar: &[u8]) -> anyhow::Result<Option<SiteRef>>;
}

/// CurseForge by murmur2 fingerprint, Modrinth by sha1 (as `backups` does).
pub struct OnlineLookup;

impl SiteLookup for OnlineLookup {
    fn find(&self, jar: &[u8]) -> anyhow::Result<Option<SiteRef>> {
        let fp = crate::cf::fingerprint(jar);
        let hits = crate::cf::match_fingerprints(&[fp])?;
        if let Some(m) = hits.iter().find(|m| m.file.file_fingerprint == u64::from(fp)) {
            return Ok(Some(SiteRef::CurseForge { project: m.id, file: m.file.id, name: m.file.display_name.clone() }));
        }
        let sha1 = crate::modrinth::sha1(jar);
        let found = crate::modrinth::versions_by_sha1(std::slice::from_ref(&sha1))?;
        Ok(found.get(&sha1).map(|v| SiteRef::Modrinth { project: v.project_id.clone(), version: v.id.clone(), name: v.name.clone() }))
    }
}

/// Why a jar isn't shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareError {
    /// Not a mod jar.
    Jar(Refusal),
    TooBig { size: u64, cap: u64 },
    /// A mod site has it: send the reference, not the file.
    OnSite(SiteRef),
    /// The mod sites couldn't be asked, so nothing was uploaded.
    SiteCheckFailed(String),
    /// The jar's license isn't an open one and the sender didn't tick
    /// "I'm allowed to share this file".
    NeedsAck(LicenseKind),
    SenderQuota { held: u64, cap: u64 },
    /// The sync service said no.
    Host(HostError),
    Unreadable(String),
    NoGroups,
}

impl std::fmt::Display for ShareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShareError::Jar(r) => write!(f, "{r}"),
            ShareError::TooBig { size, cap } => write!(f, "This file is {} MB; the most that can be sent is {} MB.", mb(*size), mb(*cap)),
            ShareError::OnSite(s) => write!(f, "{} has this mod. Share it as a link instead of sending the file.", s.site()),
            ShareError::SiteCheckFailed(e) => write!(f, "Hopper couldn't check whether this mod is on CurseForge or Modrinth, so nothing was sent ({e})."),
            ShareError::NeedsAck(_) => write!(f, "Tick \"I'm allowed to share this file\" to send it."),
            ShareError::SenderQuota { .. } => write!(f, "{}", HostError::SenderQuota),
            ShareError::Host(e) => write!(f, "{e}"),
            ShareError::Unreadable(e) => write!(f, "Couldn't read the file: {e}"),
            ShareError::NoGroups => write!(f, "Pick a group to share with."),
        }
    }
}

impl std::error::Error for ShareError {}

fn mb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0))
}

/// A jar read, checked and ready to offer.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub bytes: Vec<u8>,
    pub info: JarInfo,
    /// The file's name as the sender has it, cleaned ([`clean_file_name`]).
    pub file: String,
}

/// Reads and checks the jar at `path`. Size is judged from the file's length
/// before it is read.
pub fn prepare(path: &Path, lookup: &dyn SiteLookup, caps: &Caps) -> Result<Prepared, ShareError> {
    let len = std::fs::metadata(path).map_err(|e| ShareError::Unreadable(e.to_string()))?.len();
    if len > caps.per_jar && !super::weakened("cap") {
        return Err(ShareError::TooBig { size: len, cap: caps.per_jar });
    }
    let bytes = std::fs::read(path).map_err(|e| ShareError::Unreadable(e.to_string()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    prepare_bytes(bytes, &name, lookup, caps)
}

/// [`prepare`] for bytes already read.
pub fn prepare_bytes(bytes: Vec<u8>, file_name: &str, lookup: &dyn SiteLookup, caps: &Caps) -> Result<Prepared, ShareError> {
    if bytes.len() as u64 > caps.per_jar && !super::weakened("cap") {
        return Err(ShareError::TooBig { size: bytes.len() as u64, cap: caps.per_jar });
    }
    let info = shape::inspect(&bytes).map_err(ShareError::Jar)?;
    check_on_site(&bytes, lookup)?;
    let file = clean_file_name(file_name, &info);
    Ok(Prepared { bytes, info, file })
}

/// Never upload what a mod site knows. A lookup that fails is a refusal too.
pub fn check_on_site(bytes: &[u8], lookup: &dyn SiteLookup) -> Result<(), ShareError> {
    if super::weakened("site") {
        return Ok(());
    }
    match lookup.find(bytes) {
        Ok(None) => Ok(()),
        Ok(Some(site)) => Err(ShareError::OnSite(site)),
        Err(e) => Err(ShareError::SiteCheckFailed(format!("{e:#}"))),
    }
}

/// A file name that is safe to put in `mods/`: no folders, no odd
/// characters, ends in `.jar`. A name that leaves nothing is made from the
/// mod's own name.
pub fn clean_file_name(raw: &str, info: &JarInfo) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let base = base.strip_suffix(".disabled").unwrap_or(base);
    let stem = base.strip_suffix(".jar").or_else(|| base.strip_suffix(".JAR")).unwrap_or(base);
    let keep = |s: &str| -> String {
        let s: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '(' | ')' | ' ') { c } else { '_' }).collect();
        s.trim_matches(|c: char| c == '.' || c == ' ' || c == '_').chars().take(100).collect()
    };
    let mut stem = keep(stem);
    if stem.is_empty() {
        stem = keep(if info.mod_id.is_empty() { &info.name } else { &info.mod_id });
    }
    if stem.is_empty() {
        stem = format!("shared-mod-{}", &info.sha256[..8]);
    }
    format!("{stem}.jar")
}

/// What travels to the group (design: "the offer").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    /// "<sender>:<n>": one per send, so a replay is told from a new offer.
    pub id: String,
    pub from: String,
    pub from_name: String,
    pub group: String,
    /// The file's name as it will land in `mods/` (before a clash is settled).
    pub file: String,
    pub mod_name: String,
    pub version: String,
    pub sha256: String,
    pub size: u64,
    pub license: String,
    pub license_kind: LicenseKind,
    /// The sender said "I'm allowed to share this file".
    pub ack: bool,
    pub offered_at: u64,
    pub expires_at: u64,
}

impl Offer {
    /// Inbox key: one jar in one group is one card.
    pub fn key(&self) -> String {
        format!("{}/{}", self.group, self.sha256)
    }

    /// The name a player knows the mod by.
    pub fn title(&self) -> String {
        if !self.mod_name.trim().is_empty() { self.mod_name.trim().to_string() } else { self.file.trim_end_matches(".jar").to_string() }
    }
}

/// Who is sending.
pub struct Sender<'a> {
    pub id: &'a str,
    pub name: &'a str,
}

/// What the sender keeps: the offers still held on the host, and the
/// counter that numbers them. Saved by the caller (it is plain data).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outbox {
    pub next: u64,
    pub live: Vec<Offer>,
}

impl Outbox {
    /// Bytes held on the host for this sender now: a jar offered to two groups
    /// is one copy.
    pub fn held_bytes(&self, now: u64) -> u64 {
        let mut seen = std::collections::BTreeSet::new();
        self.live.iter().filter(|o| o.expires_at > now && seen.insert(o.sha256.clone())).map(|o| o.size).sum()
    }

    /// Offers still held for `sha256`.
    pub fn offers_of(&self, sha256: &str, now: u64) -> Vec<&Offer> {
        self.live.iter().filter(|o| o.sha256 == sha256 && o.expires_at > now).collect()
    }

    /// Whether `sha256` is shared with `group` already (the sender's choice,
    /// remembered by the jar's hash).
    pub fn shared_with(&self, group: &str, sha256: &str, now: u64) -> bool {
        self.live.iter().any(|o| o.group == group && o.sha256 == sha256 && o.expires_at > now)
    }

    /// Drops what the host has dropped.
    pub fn sweep(&mut self, now: u64) {
        self.live.retain(|o| o.expires_at > now);
    }
}

/// Offers `p` to `groups`: the checks, the upload, and the offers to send.
/// `ack` is the sender's tick. Nothing is uploaded when a check fails; a
/// jar already shared with a group gets no second offer for it.
#[allow(clippy::too_many_arguments)]
pub fn share(
    host: &dyn BlobHost,
    outbox: &mut Outbox,
    p: &Prepared,
    who: &Sender,
    groups: &[String],
    ack: bool,
    now: u64,
    caps: &Caps,
) -> Result<Vec<Offer>, ShareError> {
    if groups.is_empty() {
        return Err(ShareError::NoGroups);
    }
    if p.info.size > caps.per_jar && !super::weakened("cap") {
        return Err(ShareError::TooBig { size: p.info.size, cap: caps.per_jar });
    }
    if p.info.license_kind.needs_ack() && !ack && !super::weakened("ack") {
        return Err(ShareError::NeedsAck(p.info.license_kind));
    }
    outbox.sweep(now);
    let fresh: Vec<String> = groups.iter().filter(|g| !outbox.shared_with(g, &p.info.sha256, now)).cloned().collect();
    if fresh.is_empty() {
        return Ok(Vec::new());
    }
    // The same jar to another group adds no bytes on the host.
    let held = outbox.held_bytes(now);
    let new_bytes = if outbox.offers_of(&p.info.sha256, now).is_empty() { p.info.size } else { 0 };
    if held + new_bytes > caps.per_sender && !super::weakened("quota") {
        return Err(ShareError::SenderQuota { held, cap: caps.per_sender });
    }
    match host.supports_jars() {
        Ok(true) => {}
        Ok(false) => return Err(ShareError::Host(HostError::Unsupported)),
        Err(e) => return Err(ShareError::Host(e)),
    }
    let req = PutReq { sha256: p.info.sha256.clone(), size: p.info.size, groups: fresh.clone() };
    host.put(who.id, &req, &mut &p.bytes[..]).map_err(ShareError::Host)?;
    let mut out = Vec::new();
    for g in fresh {
        outbox.next += 1;
        let offer = Offer {
            id: format!("{}:{}", who.id, outbox.next),
            from: who.id.to_string(),
            from_name: who.name.to_string(),
            group: g,
            file: p.file.clone(),
            mod_name: p.info.name.clone(),
            version: p.info.version.clone(),
            sha256: p.info.sha256.clone(),
            size: p.info.size,
            license: p.info.license.clone(),
            license_kind: p.info.license_kind,
            ack,
            offered_at: now,
            expires_at: now + caps.hold_secs,
        };
        outbox.live.push(offer.clone());
        out.push(offer);
    }
    Ok(out)
}

/// "Stop sharing": takes the jar back from the host and forgets the offers.
/// Returns the offers that were live, so the groups can be told they are
/// withdrawn. A copy the host no longer holds is not an error.
pub fn stop_sharing(host: &dyn BlobHost, outbox: &mut Outbox, who: &Sender, sha256: &str) -> Result<Vec<Offer>, ShareError> {
    let gone: Vec<Offer> = outbox.live.iter().filter(|o| o.sha256 == sha256).cloned().collect();
    match host.withdraw(who.id, sha256) {
        Ok(()) | Err(HostError::NotFound) | Err(HostError::Gone) => {}
        Err(e) => return Err(ShareError::Host(e)),
    }
    outbox.live.retain(|o| o.sha256 != sha256);
    Ok(gone)
}

#[cfg(test)]
pub(crate) mod fakes {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// A mod site that knows some jars (by sha256) and may be unreachable.
    #[derive(Default)]
    pub struct FakeSites {
        pub known: RefCell<Vec<(String, SiteRef)>>,
        pub down: Cell<bool>,
        pub asked: Cell<usize>,
    }

    impl FakeSites {
        pub fn knows(&self, jar: &[u8], site: SiteRef) {
            self.known.borrow_mut().push((crate::javadl::sha256_hex(jar), site));
        }
    }

    impl SiteLookup for FakeSites {
        fn find(&self, jar: &[u8]) -> anyhow::Result<Option<SiteRef>> {
            self.asked.set(self.asked.get() + 1);
            if self.down.get() {
                anyhow::bail!("offline");
            }
            let h = crate::javadl::sha256_hex(jar);
            Ok(self.known.borrow().iter().find(|(k, _)| *k == h).map(|(_, s)| s.clone()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::FakeSites;
    use super::super::host::{Done, MemoryHost};
    use super::super::shape::{make_jar, make_zip};
    use super::*;

    fn caps() -> Caps {
        Caps { per_jar: 20_000, per_sender: 50_000, hold_secs: 7 * 86400 }
    }

    fn host() -> MemoryHost {
        let h = MemoryHost::new(caps());
        for m in ["mia", "noah"] {
            h.join("crew", m);
            h.join("pals", m);
        }
        h
    }

    fn mia() -> Sender<'static> {
        Sender { id: "mia", name: "Mia" }
    }

    fn prep(id: &str, license: &str, payload: &str) -> Prepared {
        prepare_bytes(make_jar(id, license, payload), &format!("{id}-1.2.jar"), &FakeSites::default(), &caps()).unwrap()
    }

    fn groups(g: &[&str]) -> Vec<String> {
        g.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn an_open_jar_is_offered_to_the_group_picked() {
        let (h, mut o) = (host(), Outbox::default());
        let p = prep("ancient_rings", "MIT", "x");
        let offers = share(&h, &mut o, &p, &mia(), &groups(&["crew"]), false, 1000, &caps()).unwrap();
        assert_eq!(offers.len(), 1);
        let of = &offers[0];
        assert_eq!((of.group.as_str(), of.from.as_str(), of.sha256.as_str()), ("crew", "mia", p.info.sha256.as_str()));
        assert_eq!((of.file.as_str(), of.size, of.expires_at), ("ancient_rings-1.2.jar", p.info.size, 1000 + 7 * 86400));
        assert!(!of.ack);
        assert!(h.holds(&p.info.sha256));
        assert_eq!(o.held_bytes(1000), p.info.size);
    }

    #[test]
    fn a_jar_a_mod_site_knows_is_never_uploaded() {
        let (h, o) = (host(), Outbox::default());
        let bytes = make_jar("jei", "MIT", "site");
        let sites = FakeSites::default();
        sites.knows(&bytes, SiteRef::CurseForge { project: 238222, file: 9, name: "JEI".into() });
        let err = prepare_bytes(bytes.clone(), "jei.jar", &sites, &caps()).unwrap_err();
        assert!(matches!(&err, ShareError::OnSite(SiteRef::CurseForge { project: 238222, .. })), "{err:?}");
        assert!(err.to_string().contains("CurseForge has this mod"));
        assert!(!h.holds(&crate::javadl::sha256_hex(&bytes)));
        assert_eq!(o, Outbox::default());
        // Modrinth the same way.
        sites.knows(&make_jar("sodium", "MIT", "mr"), SiteRef::Modrinth { project: "AANobbMI".into(), version: "v".into(), name: "Sodium".into() });
        assert!(matches!(prepare_bytes(make_jar("sodium", "MIT", "mr"), "s.jar", &sites, &caps()), Err(ShareError::OnSite(SiteRef::Modrinth { .. }))));
    }

    #[test]
    fn if_the_sites_cannot_be_asked_nothing_is_uploaded() {
        let sites = FakeSites::default();
        sites.down.set(true);
        let err = prepare_bytes(make_jar("a", "MIT", "x"), "a.jar", &sites, &caps()).unwrap_err();
        assert!(matches!(err, ShareError::SiteCheckFailed(_)), "{err:?}");
        assert_eq!(sites.asked.get(), 1);
    }

    #[test]
    fn a_jar_over_the_cap_is_refused_before_it_is_read_whole() {
        let big = vec![0u8; 20_001];
        let err = prepare_bytes(big, "big.jar", &FakeSites::default(), &caps()).unwrap_err();
        assert_eq!(err, ShareError::TooBig { size: 20_001, cap: 20_000 });
        // And from disk: judged by the file's length.
        let dir = std::env::temp_dir().join(format!("hopper-jarshare-big-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("big.jar"), vec![0u8; 20_001]).unwrap();
        let sites = FakeSites::default();
        assert!(matches!(prepare(&dir.join("big.jar"), &sites, &caps()), Err(ShareError::TooBig { .. })));
        assert_eq!(sites.asked.get(), 0, "no lookup for a file that is too big");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn something_that_is_not_a_jar_never_reaches_the_sites_or_the_host() {
        let sites = FakeSites::default();
        let err = prepare_bytes(b"MZ not a jar, just a program with a jar name".to_vec(), "x.jar", &sites, &caps()).unwrap_err();
        assert_eq!(err, ShareError::Jar(Refusal::NotAJar));
        let err = prepare_bytes(make_zip(&[("a.txt", b"hi")]), "x.jar", &sites, &caps()).unwrap_err();
        assert_eq!(err, ShareError::Jar(Refusal::NoModInfo));
        assert_eq!(sites.asked.get(), 0);
    }

    #[test]
    fn a_jar_that_is_not_open_needs_the_tick() {
        for lic in ["All Rights Reserved", ""] {
            let (h, mut o) = (host(), Outbox::default());
            let p = prep("custom", lic, "y");
            let err = share(&h, &mut o, &p, &mia(), &groups(&["crew"]), false, 1, &caps()).unwrap_err();
            assert!(matches!(err, ShareError::NeedsAck(_)), "{lic:?}: {err:?}");
            assert!(!h.holds(&p.info.sha256));
            let offers = share(&h, &mut o, &p, &mia(), &groups(&["crew"]), true, 1, &caps()).unwrap();
            assert!(offers[0].ack, "the tick travels with the offer");
            assert!(h.holds(&p.info.sha256));
        }
    }

    #[test]
    fn one_sender_cannot_go_over_their_total() {
        let (h, mut o) = (host(), Outbox::default());
        let c = Caps { per_sender: 2500, ..caps() };
        let mut sizes = Vec::new();
        for i in 0..3 {
            let jar = shape::make_zip(&[("fabric.mod.json", br#"{"id":"m","license":"MIT"}"#), ("pad.bin", &vec![i as u8; 900])]);
            let p = prepare_bytes(jar, &format!("m{i}.jar"), &FakeSites::default(), &c).unwrap();
            sizes.push(p.info.size);
            let r = share(&h, &mut o, &p, &mia(), &groups(&["crew"]), false, 5, &c);
            if i < 2 {
                r.unwrap();
            } else {
                assert!(matches!(r, Err(ShareError::SenderQuota { .. })), "{r:?} {sizes:?}");
            }
        }
        assert_eq!(o.live.len(), 2);
    }

    #[test]
    fn the_same_jar_to_another_group_adds_no_bytes() {
        let (h, mut o) = (host(), Outbox::default());
        let c = Caps { per_sender: 3000, ..caps() };
        let jar = shape::make_zip(&[("fabric.mod.json", br#"{"id":"m","license":"MIT"}"#), ("pad.bin", &vec![1u8; 2000])]);
        let p = prepare_bytes(jar, "m.jar", &FakeSites::default(), &c).unwrap();
        share(&h, &mut o, &p, &mia(), &groups(&["crew"]), false, 5, &c).unwrap();
        share(&h, &mut o, &p, &mia(), &groups(&["pals"]), false, 5, &c).unwrap();
        assert_eq!(o.held_bytes(5), p.info.size);
        assert_eq!(h.stored(), p.info.size);
        // Choosing the same group again is remembered: no second offer.
        assert!(share(&h, &mut o, &p, &mia(), &groups(&["crew", "pals"]), false, 6, &c).unwrap().is_empty());
        assert_eq!(o.live.len(), 2);
    }

    #[test]
    fn stopping_takes_it_off_the_host_and_out_of_the_outbox() {
        let (h, mut o) = (host(), Outbox::default());
        let p = prep("a", "MIT", "z");
        share(&h, &mut o, &p, &mia(), &groups(&["crew", "pals"]), false, 5, &caps()).unwrap();
        let gone = stop_sharing(&h, &mut o, &mia(), &p.info.sha256).unwrap();
        assert_eq!(gone.len(), 2);
        assert!(!h.holds(&p.info.sha256));
        assert!(o.live.is_empty());
        // Stopping twice is fine.
        assert!(stop_sharing(&h, &mut o, &mia(), &p.info.sha256).unwrap().is_empty());
        let _ = Done::Got;
    }

    #[test]
    fn an_old_relay_hides_sharing() {
        let (h, mut o) = (host().old_relay(), Outbox::default());
        let p = prep("a", "MIT", "z");
        let err = share(&h, &mut o, &p, &mia(), &groups(&["crew"]), false, 5, &caps()).unwrap_err();
        assert_eq!(err, ShareError::Host(HostError::Unsupported));
        assert!(o.live.is_empty());
    }

    #[test]
    fn file_names_are_made_safe() {
        let info = shape::inspect(&make_jar("my_mod", "MIT", "p")).unwrap();
        for (raw, want) in [
            ("ancient-rings-1.2.jar", "ancient-rings-1.2.jar"),
            ("..\\..\\evil.jar", "evil.jar"),
            ("a/b/c.jar", "c.jar"),
            ("weird name!@#$.jar", "weird name.jar"),
            ("a!b.jar", "a_b.jar"),
            ("mod.jar.disabled", "mod.jar"),
            ("noext", "noext.jar"),
            (".jar", "my_mod.jar"),
            ("   .jar", "my_mod.jar"),
        ] {
            assert_eq!(clean_file_name(raw, &info), want, "{raw}");
        }
        assert!(clean_file_name(&"x".repeat(500), &info).len() <= 104);
    }

    #[test]
    fn the_offer_names_the_mod_for_a_player() {
        let p = prep("ancient_rings", "MIT", "t");
        let (h, mut o) = (host(), Outbox::default());
        let offer = share(&h, &mut o, &p, &mia(), &groups(&["crew"]), false, 1, &caps()).unwrap().remove(0);
        assert_eq!(offer.title(), "ancient_rings mod");
        let bare = Offer { mod_name: String::new(), ..offer };
        assert_eq!(bare.title(), "ancient_rings-1.2");
    }
}
