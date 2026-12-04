//! The blob protocol: what the sync service must do for a shared jar, as a
//! trait, and an in-memory fake that obeys the same rules for tests.
//!
//! The real service is `relay/hopper_mailbox.py` (phase 2, by hand deploy).
//! Nothing here talks to it. The wire sketch the trait follows:
//!
//! ```text
//! GET  /v1/health                    { jars: true, jar_status: true } on a relay that has these
//! GET  /v1/jars/<sha256>/status?group=<g>   the sender only: who answered how
//! POST /v1/jars                      body = the bytes; id = sha256; groups[]
//! GET  /v1/jars/<sha256>?group=<g>   a joined member of <g>, streamed
//! POST /v1/jars/<sha256>/done        { group, state: got | declined }
//! POST /v1/jars/<sha256>/withdraw    the sender only
//! ```

use super::{Caps, UPLOADS_PER_HOUR};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

/// Why the host said no, in words a player can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    /// An old relay: no jar routes. The desktop hides Share.
    Unsupported,
    TooBig,
    /// The sender has too much held already.
    SenderQuota,
    /// The whole service is full.
    ServiceFull,
    /// Too many uploads this hour.
    Rate,
    /// The host refuses this file (its takedown list).
    Blocked,
    /// The bytes weren't the size or the sha256 said.
    BadBytes,
    /// No such jar for this member and group. The same answer a group a
    /// member isn't in gives, so nobody learns what exists.
    NotFound,
    /// It was here: it expired, was withdrawn or was fetched by everyone.
    Gone,
    /// The network or the service failed.
    Offline(String),
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::Unsupported => write!(f, "The sync service needs an update before it can send files."),
            HostError::TooBig => write!(f, "This file is too big to send."),
            HostError::SenderQuota => write!(f, "You already have too many files waiting to be picked up. Wait for friends to get them, or stop sharing one."),
            HostError::ServiceFull => write!(f, "The sync service is full right now. Try again later."),
            HostError::Rate => write!(f, "You've sent a lot of files this hour. Try again later."),
            HostError::Blocked => write!(f, "The sync service won't take this file."),
            HostError::BadBytes => write!(f, "The file wasn't the one that was announced."),
            HostError::NotFound => write!(f, "This file isn't available any more."),
            HostError::Gone => write!(f, "This file isn't kept any more."),
            // The raw cause (an OS error text, an HTTP status) stays in the
            // variant for logs and tests; players get one plain sentence.
            HostError::Offline(_) => write!(f, "Couldn't reach the sync service. Check your connection and try again."),
        }
    }
}

#[cfg(test)]
mod offline_text_tests {
    use super::HostError;

    #[test]
    fn offline_text_hides_the_raw_cause() {
        let shown = HostError::Offline("os error 10061: connection refused".into()).to_string();
        assert!(!shown.contains("os error") && !shown.contains("refused"), "{shown}");
        assert!(shown.starts_with("Couldn't reach the sync service"));
    }
}

impl std::error::Error for HostError {}

/// What the sender tells the host about an upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PutReq {
    /// The blob's id: the sha256 of the bytes.
    pub sha256: String,
    pub size: u64,
    /// The groups that may fetch it (the sender is in all of them).
    pub groups: Vec<String>,
}

/// How a recipient answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    Got,
    Declined,
}

/// How one member answered a jar the asker sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Got,
    Declined,
    /// Hasn't said yet.
    Pending,
}

/// One member's line in the sender's status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberAnswer {
    pub id: String,
    /// The name the service has for them (the app prefers the group's own).
    pub name: String,
    pub state: Answer,
}

/// The service's side of a shared jar. `me` is the signed-in member's id.
pub trait BlobHost {
    /// Whether this relay has the jar routes (`/v1/health` `jars: true`).
    fn supports_jars(&self) -> Result<bool, HostError>;
    /// Whether this relay tells a sender who answered (`/v1/health`
    /// `jar_status: true`). A relay without it still shares jars.
    fn supports_status(&self) -> Result<bool, HostError> {
        Ok(false)
    }
    /// Who answered the jar `me` sent to `group`. Only the sender gets an
    /// answer; anyone else, a wrong group or a wrong hash is `NotFound`, the
    /// same as for a jar that isn't there. The service keeps the answers a
    /// day after the jar is gone.
    fn status(&self, _me: &str, _group: &str, _sha256: &str) -> Result<Vec<MemberAnswer>, HostError> {
        Err(HostError::Unsupported)
    }
    /// Uploads the bytes. The host checks the size and the sha256 itself.
    fn put(&self, me: &str, req: &PutReq, body: &mut dyn Read) -> Result<(), HostError>;
    /// Streams the bytes to `out`; returns how many. Only a joined member of
    /// `group`, while the jar is held for that group.
    fn get(&self, me: &str, group: &str, sha256: &str, out: &mut dyn Write) -> Result<u64, HostError>;
    /// "I got it" / "not now". The host deletes the jar once every recipient
    /// has answered.
    fn done(&self, me: &str, group: &str, sha256: &str, state: Done) -> Result<(), HostError>;
    /// The sender takes the jar back, from every group they offered it to.
    fn withdraw(&self, me: &str, sha256: &str) -> Result<(), HostError>;
}

/// One group's hold on a jar.
#[derive(Clone, Debug)]
struct Hold {
    owner: String,
    /// Members who haven't answered yet.
    pending: BTreeSet<String>,
}

struct Blob {
    bytes: Vec<u8>,
    expires: u64,
    holds: BTreeMap<String, Hold>,
}

/// What the sender can read back about one jar sent to one group.
struct Note {
    /// Who was asked, in the order they were.
    asked: Vec<String>,
    answers: BTreeMap<String, Answer>,
    /// When everyone had answered (0 while someone hasn't).
    done_at: u64,
}

/// How long the answers outlive the jar.
const NOTE_KEEP_SECS: u64 = 24 * 3600;

#[derive(Default)]
struct State {
    now: u64,
    members: BTreeMap<String, BTreeSet<String>>,
    blobs: BTreeMap<String, Blob>,
    uploads: Vec<(String, u64)>,
    blocked: BTreeSet<String>,
    /// (sender, group, sha256) -> the answers so far.
    notes: BTreeMap<(String, String, String), Note>,
    names: BTreeMap<String, String>,
}

/// The service, in memory. Same rules as the design's guards: group-only,
/// content-addressed, per-jar / per-sender / service caps, an hourly upload
/// limit, seven days, a takedown list.
pub struct MemoryHost {
    st: RefCell<State>,
    caps: Caps,
    service_cap: u64,
    jars: bool,
    status: bool,
}

impl MemoryHost {
    pub fn new(caps: Caps) -> MemoryHost {
        MemoryHost { st: RefCell::new(State::default()), caps, service_cap: 2 * 1024 * 1024 * 1024, jars: true, status: true }
    }

    /// A host that doesn't have the jar routes yet.
    pub fn old_relay(mut self) -> MemoryHost {
        self.jars = false;
        self
    }

    /// A host with the jar routes but not the status one (the relay of
    /// 0.98.0 to 0.98.4).
    pub fn without_status(mut self) -> MemoryHost {
        self.status = false;
        self
    }

    /// The name the service shows for a member.
    pub fn name(&self, member: &str, name: &str) {
        self.st.borrow_mut().names.insert(member.into(), name.into());
    }

    pub fn with_service_cap(mut self, bytes: u64) -> MemoryHost {
        self.service_cap = bytes;
        self
    }

    pub fn set_now(&self, now: u64) {
        self.st.borrow_mut().now = now;
    }

    pub fn advance(&self, secs: u64) {
        self.st.borrow_mut().now += secs;
    }

    pub fn join(&self, group: &str, member: &str) {
        self.st.borrow_mut().members.entry(group.into()).or_default().insert(member.into());
    }

    /// A member leaves (or is removed from) a group: their pending jars go,
    /// and what they offered to that group is taken back.
    pub fn leave(&self, group: &str, member: &str) {
        let mut st = self.st.borrow_mut();
        if let Some(m) = st.members.get_mut(group) {
            m.remove(member);
        }
        // What they sent to the group is taken back, notes and all.
        st.notes.retain(|(o, g, _), _| !(o == member && g == group));
        for b in st.blobs.values_mut() {
            if let Some(h) = b.holds.get_mut(group) {
                if h.owner == member {
                    b.holds.remove(group);
                } else {
                    h.pending.remove(member);
                }
            }
        }
        prune(&mut st);
    }

    /// The takedown list: this hash is refused and removed.
    pub fn block(&self, sha256: &str) {
        let mut st = self.st.borrow_mut();
        st.blocked.insert(sha256.into());
        st.blobs.remove(sha256);
    }

    /// Whether a copy is held (after dropping the expired ones).
    pub fn holds(&self, sha256: &str) -> bool {
        let mut st = self.st.borrow_mut();
        sweep(&mut st);
        st.blobs.contains_key(sha256)
    }

    /// Bytes held in all.
    pub fn stored(&self) -> u64 {
        let mut st = self.st.borrow_mut();
        sweep(&mut st);
        st.blobs.values().map(|b| b.bytes.len() as u64).sum()
    }

    /// The bytes one sender has held (a jar offered to two groups counts once).
    fn held_by(st: &State, member: &str) -> u64 {
        st.blobs.values().filter(|b| b.holds.values().any(|h| h.owner == member)).map(|b| b.bytes.len() as u64).sum()
    }
}

fn sweep(st: &mut State) {
    let now = st.now;
    st.blobs.retain(|_, b| b.expires > now);
    st.uploads.retain(|(_, at)| at + 3600 > now);
    // A note whose hold is gone unanswered (taken back, expired, the sender
    // left) goes with it; an answered one stays a day.
    let blobs = &st.blobs;
    st.notes.retain(|(owner, group, sha), n| {
        if n.done_at > 0 {
            n.done_at + NOTE_KEEP_SECS > now
        } else {
            blobs.get(sha).and_then(|b| b.holds.get(group)).is_some_and(|h| &h.owner == owner)
        }
    });
}

/// Drops jars no group holds any more, and answered ones. A hold nobody is
/// waiting on any more starts the clock on its note first.
fn prune(st: &mut State) {
    let now = st.now;
    for (sha, b) in &st.blobs {
        for (group, h) in &b.holds {
            if h.pending.is_empty() {
                if let Some(n) = st.notes.get_mut(&(h.owner.clone(), group.clone(), sha.clone())) {
                    if n.done_at == 0 {
                        n.done_at = now.max(1);
                    }
                }
            }
        }
    }
    st.blobs.retain(|_, b| !b.holds.is_empty() && b.holds.values().any(|h| !h.pending.is_empty()));
}

impl BlobHost for MemoryHost {
    fn supports_jars(&self) -> Result<bool, HostError> {
        Ok(self.jars)
    }

    fn put(&self, me: &str, req: &PutReq, body: &mut dyn Read) -> Result<(), HostError> {
        if !self.jars {
            return Err(HostError::Unsupported);
        }
        let mut st = self.st.borrow_mut();
        sweep(&mut st);
        if !super::is_sha256(&req.sha256) || req.groups.is_empty() {
            return Err(HostError::BadBytes);
        }
        if st.blocked.contains(&req.sha256) {
            return Err(HostError::Blocked);
        }
        if req.size > self.caps.per_jar {
            return Err(HostError::TooBig);
        }
        // Only a member of every group named.
        if req.groups.iter().any(|g| !st.members.get(g).is_some_and(|m| m.contains(me))) {
            return Err(HostError::NotFound);
        }
        if st.uploads.iter().filter(|(m, _)| m == me).count() >= UPLOADS_PER_HOUR {
            return Err(HostError::Rate);
        }
        // Read at most one byte past the cap: a longer body is refused
        // without being kept whole.
        let mut bytes = Vec::new();
        body.take(self.caps.per_jar + 1).read_to_end(&mut bytes).map_err(|e| HostError::Offline(e.to_string()))?;
        if bytes.len() as u64 > self.caps.per_jar {
            return Err(HostError::TooBig);
        }
        if bytes.len() as u64 != req.size || crate::javadl::sha256_hex(&bytes) != req.sha256 {
            return Err(HostError::BadBytes);
        }
        let have = st.blobs.contains_key(&req.sha256);
        let mine = have && st.blobs[&req.sha256].holds.values().any(|h| h.owner == me);
        if !mine && Self::held_by(&st, me) + req.size > self.caps.per_sender {
            return Err(HostError::SenderQuota);
        }
        let stored: u64 = st.blobs.values().map(|b| b.bytes.len() as u64).sum();
        if !have && stored + req.size > self.service_cap {
            return Err(HostError::ServiceFull);
        }
        let now = st.now;
        let recipients: BTreeMap<String, BTreeSet<String>> = req
            .groups
            .iter()
            .map(|g| (g.clone(), st.members[g].iter().filter(|m| m.as_str() != me).cloned().collect()))
            .collect();
        st.uploads.push((me.to_string(), now));
        let expires = now + self.caps.hold_secs;
        // Content-addressed: the same jar to two groups is one copy.
        let blob = st.blobs.entry(req.sha256.clone()).or_insert_with(|| Blob { bytes, expires, holds: BTreeMap::new() });
        blob.expires = expires;
        for (g, pending) in &recipients {
            blob.holds.insert(g.clone(), Hold { owner: me.to_string(), pending: pending.clone() });
        }
        // A send starts the note again (a re-send asks everyone again).
        for (g, pending) in recipients {
            let note = Note { asked: pending.into_iter().collect(), answers: BTreeMap::new(), done_at: 0 };
            st.notes.insert((me.to_string(), g, req.sha256.clone()), note);
        }
        Ok(())
    }

    fn get(&self, me: &str, group: &str, sha256: &str, out: &mut dyn Write) -> Result<u64, HostError> {
        let mut st = self.st.borrow_mut();
        sweep(&mut st);
        // Not a member: the same answer as a group that doesn't exist. A jar
        // that was here and is gone looks the same (the real service may
        // say `Gone`; the receiver words both alike).
        if !st.members.get(group).is_some_and(|m| m.contains(me)) {
            return Err(HostError::NotFound);
        }
        let Some(b) = st.blobs.get(sha256) else { return Err(HostError::NotFound) };
        if !b.holds.contains_key(group) {
            return Err(HostError::NotFound);
        }
        out.write_all(&b.bytes).map_err(|e| HostError::Offline(e.to_string()))?;
        Ok(b.bytes.len() as u64)
    }

    fn done(&self, me: &str, group: &str, sha256: &str, state: Done) -> Result<(), HostError> {
        let mut st = self.st.borrow_mut();
        sweep(&mut st);
        if !st.members.get(group).is_some_and(|m| m.contains(me)) {
            return Err(HostError::NotFound);
        }
        let owner = st.blobs.get(sha256).and_then(|b| b.holds.get(group)).map(|h| h.owner.clone());
        if let Some(owner) = owner {
            // The last word counts, but only from someone who was asked.
            if let Some(n) = st.notes.get_mut(&(owner, group.to_string(), sha256.to_string())) {
                if n.asked.iter().any(|a| a == me) {
                    n.answers.insert(me.to_string(), if state == Done::Got { Answer::Got } else { Answer::Declined });
                }
            }
        }
        if let Some(h) = st.blobs.get_mut(sha256).and_then(|b| b.holds.get_mut(group)) {
            h.pending.remove(me);
        }
        prune(&mut st);
        Ok(())
    }

    fn withdraw(&self, me: &str, sha256: &str) -> Result<(), HostError> {
        let mut st = self.st.borrow_mut();
        sweep(&mut st);
        let Some(b) = st.blobs.get_mut(sha256) else { return Err(HostError::NotFound) };
        let before = b.holds.len();
        b.holds.retain(|_, h| h.owner != me);
        if b.holds.len() == before {
            return Err(HostError::NotFound);
        }
        st.notes.retain(|(o, _, s), _| !(o == me && s == sha256));
        prune(&mut st);
        Ok(())
    }

    fn supports_status(&self) -> Result<bool, HostError> {
        Ok(self.jars && self.status)
    }

    fn status(&self, me: &str, group: &str, sha256: &str) -> Result<Vec<MemberAnswer>, HostError> {
        if !self.jars || !self.status {
            return Err(HostError::Unsupported);
        }
        let mut st = self.st.borrow_mut();
        sweep(&mut st);
        // Not in the group, not the sender, or no such jar: one answer.
        let joined = st.members.get(group);
        if !joined.is_some_and(|m| m.contains(me)) {
            return Err(HostError::NotFound);
        }
        let own = st.notes.get(&(me.to_string(), group.to_string(), sha256.to_string()));
        // Test switch: reading any sender's note of the group (the check
        // that only the sender reads, off).
        let found = if super::weakened("status_sender") { own.or_else(|| st.notes.iter().find(|((_, g, s), _)| g == group && s == sha256).map(|(_, n)| n)) } else { own };
        let Some(n) = found else {
            return Err(HostError::NotFound);
        };
        Ok(n
            .asked
            .iter()
            // Someone who left isn't asked any more.
            .filter(|m| m.as_str() != me && joined.is_some_and(|j| j.contains(*m)))
            .map(|m| MemberAnswer {
                id: m.clone(),
                name: st.names.get(m).cloned().unwrap_or_else(|| m.clone()),
                state: n.answers.get(m).copied().unwrap_or(Answer::Pending),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(b: &[u8]) -> String {
        crate::javadl::sha256_hex(b)
    }

    fn req(b: &[u8], groups: &[&str]) -> PutReq {
        PutReq { sha256: sha(b), size: b.len() as u64, groups: groups.iter().map(|g| g.to_string()).collect() }
    }

    fn host() -> MemoryHost {
        let h = MemoryHost::new(Caps { per_jar: 1000, per_sender: 2500, hold_secs: 7 * 86400 });
        for m in ["mia", "noah", "kit"] {
            h.join("crew", m);
        }
        h.join("other", "mia");
        h.join("other", "zed");
        h
    }

    fn fetch(h: &MemoryHost, me: &str, g: &str, b: &[u8]) -> Result<Vec<u8>, HostError> {
        let mut out = Vec::new();
        h.get(me, g, &sha(b), &mut out).map(|_| out)
    }

    #[test]
    fn a_member_of_the_named_group_gets_the_bytes() {
        let h = host();
        let b = vec![7u8; 300];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        assert_eq!(fetch(&h, "noah", "crew", &b).unwrap(), b);
    }

    #[test]
    fn only_members_of_the_named_group_can_fetch() {
        let h = host();
        let b = vec![1u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        // A stranger, and a member of another group asking under their own.
        assert_eq!(fetch(&h, "zed", "crew", &b), Err(HostError::NotFound));
        assert_eq!(fetch(&h, "zed", "other", &b), Err(HostError::NotFound));
        // A member of a group the jar was never offered to.
        h.join("other", "kit");
        assert_eq!(fetch(&h, "kit", "other", &b), Err(HostError::NotFound));
        // The id alone is no key: wrong hash, same group.
        let mut out = Vec::new();
        assert_eq!(h.get("noah", "crew", &sha(b"nope"), &mut out), Err(HostError::NotFound));
    }

    #[test]
    fn a_member_who_left_gets_nothing() {
        let h = host();
        let b = vec![2u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        h.leave("crew", "noah");
        assert_eq!(fetch(&h, "noah", "crew", &b), Err(HostError::NotFound));
        assert!(fetch(&h, "kit", "crew", &b).is_ok());
    }

    #[test]
    fn the_sender_cannot_offer_to_a_group_they_are_not_in() {
        let h = host();
        let b = vec![3u8; 10];
        assert_eq!(h.put("zed", &req(&b, &["crew"]), &mut &b[..]), Err(HostError::NotFound));
        assert!(!h.holds(&sha(&b)));
    }

    #[test]
    fn a_jar_over_the_cap_is_refused_even_if_the_size_lies() {
        let h = host();
        let big = vec![0u8; 1001];
        assert_eq!(h.put("mia", &req(&big, &["crew"]), &mut &big[..]), Err(HostError::TooBig));
        // Declares small, sends big: not kept.
        let r = PutReq { sha256: sha(&big), size: 10, groups: vec!["crew".into()] };
        assert_eq!(h.put("mia", &r, &mut &big[..]), Err(HostError::TooBig));
        assert_eq!(h.stored(), 0);
    }

    #[test]
    fn bytes_that_do_not_match_their_hash_are_refused() {
        let h = host();
        let b = vec![5u8; 50];
        let mut r = req(&b, &["crew"]);
        r.sha256 = sha(b"something else");
        assert_eq!(h.put("mia", &r, &mut &b[..]), Err(HostError::BadBytes));
        let mut r = req(&b, &["crew"]);
        r.size = 49;
        assert_eq!(h.put("mia", &r, &mut &b[..]), Err(HostError::BadBytes));
        assert!(!h.holds(&sha(&b)));
    }

    #[test]
    fn one_sender_may_not_hold_more_than_the_cap() {
        let h = host();
        for i in 0..2u8 {
            let b = vec![i; 1000];
            h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        }
        let b = vec![9u8; 1000];
        assert_eq!(h.put("mia", &req(&b, &["crew"]), &mut &b[..]), Err(HostError::SenderQuota));
        // Another sender is not affected; the same jar again is not new bytes.
        h.put("noah", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        let again = vec![0u8; 1000];
        h.put("mia", &req(&again, &["crew", "other"]), &mut &again[..]).unwrap();
        assert_eq!(h.stored(), 3000);
    }

    #[test]
    fn the_same_jar_to_two_groups_is_one_copy() {
        let h = host();
        let b = vec![4u8; 400];
        h.put("mia", &req(&b, &["crew", "other"]), &mut &b[..]).unwrap();
        assert_eq!(h.stored(), 400);
        assert!(fetch(&h, "zed", "other", &b).is_ok());
        assert!(fetch(&h, "noah", "crew", &b).is_ok());
    }

    #[test]
    fn a_jar_lives_seven_days() {
        let h = host();
        h.set_now(1_000);
        let b = vec![6u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        h.advance(7 * 86400 - 1);
        assert!(fetch(&h, "noah", "crew", &b).is_ok());
        h.advance(1);
        assert_eq!(fetch(&h, "noah", "crew", &b), Err(HostError::NotFound));
        assert!(!h.holds(&sha(&b)));
    }

    #[test]
    fn it_goes_when_every_recipient_has_answered() {
        let h = host();
        let b = vec![8u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        h.done("noah", "crew", &sha(&b), Done::Got).unwrap();
        assert!(h.holds(&sha(&b)));
        h.done("kit", "crew", &sha(&b), Done::Declined).unwrap();
        assert!(!h.holds(&sha(&b)));
        assert_eq!(fetch(&h, "noah", "crew", &b), Err(HostError::NotFound));
    }

    #[test]
    fn the_sender_can_take_it_back_and_nobody_else_can() {
        let h = host();
        let b = vec![10u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        assert_eq!(h.withdraw("noah", &sha(&b)), Err(HostError::NotFound));
        assert!(h.holds(&sha(&b)));
        h.withdraw("mia", &sha(&b)).unwrap();
        assert!(!h.holds(&sha(&b)));
        assert_eq!(fetch(&h, "noah", "crew", &b), Err(HostError::NotFound));
    }

    #[test]
    fn a_sender_who_leaves_the_group_takes_the_jar_with_them() {
        let h = host();
        let b = vec![11u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        h.leave("crew", "mia");
        assert!(!h.holds(&sha(&b)));
    }

    #[test]
    fn the_takedown_list_removes_and_refuses() {
        let h = host();
        let b = vec![12u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        h.block(&sha(&b));
        assert!(!h.holds(&sha(&b)));
        assert_eq!(h.put("mia", &req(&b, &["crew"]), &mut &b[..]), Err(HostError::Blocked));
    }

    #[test]
    fn ten_uploads_an_hour_then_wait() {
        let h = MemoryHost::new(Caps { per_jar: 1000, per_sender: 1_000_000, hold_secs: 86400 });
        h.join("crew", "mia");
        h.join("crew", "noah");
        for i in 0..UPLOADS_PER_HOUR as u8 {
            let b = vec![i; 10];
            h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        }
        let b = vec![200u8; 10];
        assert_eq!(h.put("mia", &req(&b, &["crew"]), &mut &b[..]), Err(HostError::Rate));
        h.advance(3601);
        assert!(h.put("mia", &req(&b, &["crew"]), &mut &b[..]).is_ok());
    }

    #[test]
    fn the_whole_service_has_a_cap() {
        let h = host().with_service_cap(500);
        h.join("crew", "zed");
        let a = vec![1u8; 300];
        let b = vec![2u8; 300];
        h.put("mia", &req(&a, &["crew"]), &mut &a[..]).unwrap();
        assert_eq!(h.put("noah", &req(&b, &["crew"]), &mut &b[..]), Err(HostError::ServiceFull));
    }

    #[test]
    fn an_old_relay_says_so() {
        let h = host().old_relay();
        assert_eq!(h.supports_jars(), Ok(false));
        let b = vec![1u8; 10];
        assert_eq!(h.put("mia", &req(&b, &["crew"]), &mut &b[..]), Err(HostError::Unsupported));
    }

    fn state_of(h: &MemoryHost, me: &str, g: &str, b: &[u8]) -> Result<Vec<(String, Answer)>, HostError> {
        h.status(me, g, &sha(b)).map(|v| v.into_iter().map(|m| (m.id, m.state)).collect())
    }

    #[test]
    fn the_sender_reads_who_answered_how() {
        let h = host();
        h.name("noah", "Noah");
        let b = vec![20u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        // Nobody has said anything yet; names come from the service.
        let first = h.status("mia", "crew", &sha(&b)).unwrap();
        assert_eq!(first.iter().map(|m| (m.id.as_str(), m.state)).collect::<Vec<_>>(), [("kit", Answer::Pending), ("noah", Answer::Pending)]);
        assert_eq!(first[1].name, "Noah");
        h.done("noah", "crew", &sha(&b), Done::Got).unwrap();
        assert_eq!(state_of(&h, "mia", "crew", &b).unwrap(), [("kit".into(), Answer::Pending), ("noah".into(), Answer::Got)]);
        h.done("kit", "crew", &sha(&b), Done::Declined).unwrap();
        // The jar is gone from the service; the answers are not.
        assert!(!h.holds(&sha(&b)));
        assert_eq!(state_of(&h, "mia", "crew", &b).unwrap(), [("kit".into(), Answer::Declined), ("noah".into(), Answer::Got)]);
    }

    #[test]
    fn only_the_sender_can_read_the_answers() {
        let h = host();
        let b = vec![21u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        // A recipient, a stranger, a member of another group asking under it
        // or under the right one, the wrong group, the wrong hash: all the
        // answer a jar that isn't there gives.
        assert_eq!(state_of(&h, "noah", "crew", &b), Err(HostError::NotFound));
        assert_eq!(state_of(&h, "zed", "crew", &b), Err(HostError::NotFound));
        assert_eq!(state_of(&h, "zed", "other", &b), Err(HostError::NotFound));
        assert_eq!(state_of(&h, "mia", "other", &b), Err(HostError::NotFound));
        assert_eq!(state_of(&h, "mia", "nope", &b), Err(HostError::NotFound));
        assert_eq!(h.status("mia", "crew", &sha(b"another jar")), Err(HostError::NotFound));
        assert!(state_of(&h, "mia", "crew", &b).is_ok());
        // Another sender reads only their own jar's note.
        let c = vec![25u8; 100];
        h.put("noah", &req(&c, &["crew"]), &mut &c[..]).unwrap();
        assert_eq!(h.status("noah", "crew", &sha(&c)).unwrap().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["kit", "mia"]);
        assert_eq!(state_of(&h, "kit", "crew", &b), Err(HostError::NotFound));
    }

    #[test]
    fn answers_go_with_a_withdrawn_jar_and_a_day_after_a_finished_one() {
        let h = host();
        h.set_now(10_000);
        let b = vec![22u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        h.withdraw("mia", &sha(&b)).unwrap();
        assert_eq!(state_of(&h, "mia", "crew", &b), Err(HostError::NotFound));
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        h.done("noah", "crew", &sha(&b), Done::Got).unwrap();
        h.done("kit", "crew", &sha(&b), Done::Got).unwrap();
        h.advance(86400 - 1);
        assert!(state_of(&h, "mia", "crew", &b).is_ok());
        h.advance(1);
        assert_eq!(state_of(&h, "mia", "crew", &b), Err(HostError::NotFound));
    }

    #[test]
    fn a_leaver_is_not_listed_and_a_new_send_asks_everyone_again() {
        let h = host();
        let b = vec![23u8; 100];
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        h.done("noah", "crew", &sha(&b), Done::Got).unwrap();
        h.leave("crew", "kit");
        assert_eq!(state_of(&h, "mia", "crew", &b).unwrap(), [("noah".into(), Answer::Got)]);
        // Sending again starts over.
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        assert_eq!(state_of(&h, "mia", "crew", &b).unwrap(), [("noah".into(), Answer::Pending)]);
        // The sender leaving takes the note too.
        h.leave("crew", "mia");
        assert_eq!(state_of(&h, "mia", "crew", &b), Err(HostError::NotFound));
    }

    #[test]
    fn a_relay_without_the_route_says_so() {
        let b = vec![24u8; 10];
        let h = host().without_status();
        assert_eq!(h.supports_status(), Ok(false));
        h.put("mia", &req(&b, &["crew"]), &mut &b[..]).unwrap();
        assert_eq!(h.status("mia", "crew", &sha(&b)), Err(HostError::Unsupported));
        assert_eq!(host().old_relay().supports_status(), Ok(false));
        assert_eq!(host().supports_status(), Ok(true));
    }
}
