//! The receiver's side: what is offered to this PC and what the player said.
//!
//! One row per jar per group. The rules the design asks for:
//!
//! - a jar is **always asked about**: there is no "always accept". A row
//!   starts as [`Consent::Asking`] and the only way to a download is the
//!   player's own "Get it" ([`Inbox::begin_get`]);
//! - "Not now" is remembered for that jar: the same offer again, or the same
//!   jar from another friend, makes no new card ([`Received::Quiet`]);
//! - an offer seen before (a replay of the same event) makes no new card;
//! - a withdrawn or expired offer can't be taken.
//!
//! Plain data; the caller saves it with [`Inbox::save`].

use super::offer::Offer;
use super::{is_sha256, Caps};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// What the player (or time) did with an offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Consent {
    /// A card waits for the player.
    Asking,
    /// "Not now". Remembered; can be undone from the card's history line.
    Declined { at: u64 },
    /// "Get it" was pressed; the download and checks are running.
    Getting { at: u64 },
    /// The jar is in the mods folder under this file name.
    Got { at: u64, file: String },
    /// It didn't land (in words for the player). Nothing was placed.
    Failed { at: u64, why: String },
    /// A mod site has this jar, so it comes from there, not from the sender.
    OnSite { at: u64, site: String },
    /// The sender took it back.
    Withdrawn,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub offer: Offer,
    pub state: Consent,
}

/// Why an offer was thrown away on arrival.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BadOffer {
    NotAHash,
    Empty,
    TooBig,
    /// A name with no usable file name.
    BadFile,
    /// The license isn't an open one and the sender didn't say they may share it.
    Unacknowledged,
    /// Held for longer than any host holds a jar.
    TooLong,
    Expired,
    NoSender,
}

impl std::fmt::Display for BadOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            BadOffer::NotAHash | BadOffer::Empty | BadOffer::BadFile | BadOffer::NoSender | BadOffer::TooLong => "The offer wasn't one Hopper understands.",
            BadOffer::TooBig => "The file is bigger than Hopper takes.",
            BadOffer::Unacknowledged => "The sender didn't say they may share this file.",
            BadOffer::Expired => "The offer ran out.",
        };
        write!(f, "{s}")
    }
}

/// What an arriving offer did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    /// Show a card for this key.
    Card(String),
    /// The same offer again (or the jar already has a card): nothing new.
    Replay,
    /// Said "Not now" (or already got it, or it failed): stays quiet.
    Quiet,
    /// The file is in the mods folder already: nothing to ask or download.
    AlreadyHere,
    /// This PC's own offer coming back.
    Own,
    Rejected(BadOffer),
}

/// How many offer ids are remembered to tell a replay.
const SEEN_MAX: usize = 500;
/// How long a finished row is kept after its offer ran out.
const KEEP_AFTER_SECS: u64 = 30 * 24 * 3600;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inbox {
    pub rows: BTreeMap<String, Row>,
    /// Offer ids taken in, oldest first.
    pub seen: Vec<String>,
    /// The offers each sender's newest list still carries: row key -> the
    /// sender. A jar that is here already has no card, so this is how a
    /// deleted one tells "the sender still offers it" from "they took it
    /// back" ([`Inbox::reoffer`]).
    #[serde(default)]
    pub live: BTreeMap<String, String>,
}

/// Checks an offer the way the receiver must: it came over the wire.
pub fn validate(o: &Offer, now: u64, caps: &Caps) -> Result<(), BadOffer> {
    if o.from.trim().is_empty() || o.group.trim().is_empty() {
        return Err(BadOffer::NoSender);
    }
    if !is_sha256(&o.sha256) {
        return Err(BadOffer::NotAHash);
    }
    if o.size == 0 {
        return Err(BadOffer::Empty);
    }
    if o.size > caps.per_jar && !super::weakened("cap") {
        return Err(BadOffer::TooBig);
    }
    if o.file.is_empty() || o.file.contains(['/', '\\']) || !o.file.ends_with(".jar") || o.file.starts_with('.') {
        return Err(BadOffer::BadFile);
    }
    if o.license_kind.needs_ack() && !o.ack && !super::weakened("ack") {
        return Err(BadOffer::Unacknowledged);
    }
    if o.expires_at.saturating_sub(o.offered_at) > caps.hold_secs {
        return Err(BadOffer::TooLong);
    }
    if o.expires_at <= now {
        return Err(BadOffer::Expired);
    }
    Ok(())
}

impl Inbox {
    pub fn load(path: &Path) -> Inbox {
        let mut me: Inbox = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        me.recover();
        me
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, path)
    }

    /// A "Get it" that was cut short (the app closed) asks again.
    pub fn recover(&mut self) {
        for r in self.rows.values_mut() {
            if matches!(r.state, Consent::Getting { .. }) {
                r.state = Consent::Asking;
            }
        }
    }

    /// An offer arrived. `me` is this member; `have_it` says the jar (by
    /// sha256) is in the mods folder already.
    pub fn receive(&mut self, o: Offer, me: &str, now: u64, have_it: bool, caps: &Caps) -> Received {
        if o.from == me {
            return Received::Own;
        }
        if let Err(bad) = validate(&o, now, caps) {
            return Received::Rejected(bad);
        }
        if self.seen.contains(&o.id) && !super::weakened("replay") {
            return Received::Replay;
        }
        self.remember(&o.id);
        let key = o.key();
        if have_it {
            let state = Consent::Got { at: now, file: o.file.clone() };
            self.rows.insert(key, Row { offer: o, state });
            return Received::AlreadyHere;
        }
        match self.rows.get(&key).map(|r| &r.state) {
            Some(Consent::Asking | Consent::Getting { .. }) => Received::Replay,
            Some(Consent::Declined { .. } | Consent::Got { .. } | Consent::Failed { .. } | Consent::OnSite { .. })
                if !(super::weakened("declined") && matches!(self.rows.get(&key).map(|r| &r.state), Some(Consent::Declined { .. }))) =>
            {
                Received::Quiet
            }
            Some(_) | None => {
                self.rows.insert(key.clone(), Row { offer: o, state: Consent::Asking });
                Received::Card(key)
            }
        }
    }

    fn remember(&mut self, id: &str) {
        self.seen.push(id.to_string());
        if self.seen.len() > SEEN_MAX {
            let extra = self.seen.len() - SEEN_MAX;
            self.seen.drain(..extra);
        }
    }

    /// The offers that wait for the player, oldest offer first.
    pub fn cards(&self, now: u64) -> Vec<&Row> {
        let mut v: Vec<&Row> = self
            .rows
            .values()
            .filter(|r| r.offer.expires_at > now && matches!(r.state, Consent::Asking | Consent::Getting { .. } | Consent::Failed { .. }))
            .collect();
        v.sort_by_key(|r| (r.offer.offered_at, r.offer.id.clone()));
        v
    }

    pub fn row(&self, key: &str) -> Option<&Row> {
        self.rows.get(key)
    }

    /// "Not now". Returns the offer so the host can be told.
    pub fn decline(&mut self, key: &str, now: u64) -> Option<Offer> {
        let r = self.rows.get_mut(key)?;
        if !matches!(r.state, Consent::Asking | Consent::Failed { .. }) {
            return None;
        }
        r.state = Consent::Declined { at: now };
        Some(r.offer.clone())
    }

    /// Takes "Not now" back: the card returns while the offer lives.
    pub fn undo_decline(&mut self, key: &str, now: u64) -> bool {
        let Some(r) = self.rows.get_mut(key) else { return false };
        if !matches!(r.state, Consent::Declined { .. }) {
            return false;
        }
        r.state = if r.offer.expires_at > now { Consent::Asking } else { Consent::Expired };
        r.state == Consent::Asking
    }

    /// The sender took the jar back (or left the group). Only the sender's
    /// own word counts. A jar already here stays here. A "Not now" the
    /// sender's withdrawal outlives has nothing left to undo, so it goes too.
    pub fn withdrawn(&mut self, group: &str, from: &str, sha256: &str) -> bool {
        let Some(r) = self.rows.get_mut(&format!("{group}/{sha256}")) else { return false };
        if r.offer.from != from || !matches!(r.state, Consent::Asking | Consent::Declined { .. } | Consent::Getting { .. } | Consent::Failed { .. }) {
            return false;
        }
        r.state = Consent::Withdrawn;
        true
    }

    /// `from`'s newest list for `group` arrived: these are the jars it still
    /// offers (an older list's jars that aren't in it are no longer).
    pub fn note_list<'a>(&mut self, group: &str, from: &str, shas: impl IntoIterator<Item = &'a str>) {
        let prefix = format!("{group}/");
        self.live.retain(|k, f| !(k.starts_with(&prefix) && f == from));
        for sha in shas {
            self.live.insert(format!("{group}/{sha}"), from.to_string());
        }
    }

    /// `from` took one jar back.
    pub fn note_gone(&mut self, group: &str, from: &str, sha256: &str) {
        let key = format!("{group}/{sha256}");
        if self.live.get(&key).is_some_and(|f| f == from) {
            self.live.remove(&key);
        }
    }

    /// The jars got from a sender who still offers them, and whose offer
    /// hasn't run out: `(key, file placed, group)`. The caller says which of
    /// them the player has since taken out of the mods folder.
    pub fn got_and_offered(&self, now: u64) -> Vec<(String, String, String)> {
        self.rows
            .iter()
            .filter(|(k, r)| r.offer.expires_at > now && (self.live.get(*k).is_some_and(|f| *f == r.offer.from) || super::weakened("reoffer_live")))
            .filter_map(|(k, r)| match &r.state {
                Consent::Got { file, .. } => Some((k.clone(), file.clone(), r.offer.group.clone())),
                _ => None,
            })
            .collect()
    }

    /// The player took a jar they got out of the mods folder, and the sender
    /// still offers it: the card comes back, like any offer, and the
    /// player's own "Get it" is still the only way to a download. False when
    /// the row isn't a got one or its offer ran out.
    pub fn reoffer(&mut self, key: &str, now: u64) -> bool {
        let Some(r) = self.rows.get_mut(key) else { return false };
        if !matches!(r.state, Consent::Got { .. }) || r.offer.expires_at <= now {
            return false;
        }
        r.state = Consent::Asking;
        true
    }

    /// Marks what ran out as expired and drops old finished rows.
    pub fn tidy(&mut self, now: u64) {
        for r in self.rows.values_mut() {
            if r.offer.expires_at <= now && matches!(r.state, Consent::Asking | Consent::Failed { .. }) {
                r.state = Consent::Expired;
            }
        }
        self.rows.retain(|_, r| !(r.offer.expires_at + KEEP_AFTER_SECS < now && !matches!(r.state, Consent::Getting { .. })));
        let rows = &self.rows;
        self.live.retain(|k, _| rows.contains_key(k));
    }

    /// "Get it": the only way into a download. Allowed for an asking card or
    /// a failed one (try again) while the offer lives.
    pub fn begin_get(&mut self, key: &str, now: u64) -> Result<Offer, Blocked> {
        let r = self.rows.get_mut(key).ok_or(Blocked::NoSuchOffer)?;
        match &r.state {
            Consent::Asking | Consent::Failed { .. } => {}
            Consent::Getting { .. } => return Err(Blocked::Busy),
            Consent::Declined { .. } if !super::weakened("declined") => return Err(Blocked::Declined),
            Consent::Declined { .. } => {}
            Consent::Got { .. } => return Err(Blocked::AlreadyGot),
            Consent::OnSite { .. } => return Err(Blocked::OnSite),
            Consent::Withdrawn => return Err(Blocked::Withdrawn),
            Consent::Expired => return Err(Blocked::Expired),
        }
        if r.offer.expires_at <= now {
            r.state = Consent::Expired;
            return Err(Blocked::Expired);
        }
        r.state = Consent::Getting { at: now };
        Ok(r.offer.clone())
    }

    pub fn finish_got(&mut self, key: &str, file: &str, now: u64) {
        if let Some(r) = self.rows.get_mut(key) {
            r.state = Consent::Got { at: now, file: file.to_string() };
        }
    }

    /// The jar turned out to be on a mod site: nothing was placed, the app
    /// takes it from the site.
    pub fn finish_on_site(&mut self, key: &str, site: &str, now: u64) {
        if let Some(r) = self.rows.get_mut(key) {
            r.state = Consent::OnSite { at: now, site: site.to_string() };
        }
    }

    pub fn finish_failed(&mut self, key: &str, why: &str, now: u64) {
        if let Some(r) = self.rows.get_mut(key) {
            r.state = Consent::Failed { at: now, why: why.to_string() };
        }
    }

    /// Rows that name a mod the player is missing, by the mod's name or its
    /// file's (as `leftout` matches a jar a sharer added by hand).
    pub fn named(&self, name: &str) -> Vec<&Row> {
        let n = name.trim();
        self.rows
            .values()
            .filter(|r| {
                r.offer.mod_name.eq_ignore_ascii_case(n)
                    || r.offer.file.trim_end_matches(".jar").eq_ignore_ascii_case(n.trim_end_matches(".jar"))
                    || r.offer.file.eq_ignore_ascii_case(n)
            })
            .collect()
    }
}

/// Why "Get it" did nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    NoSuchOffer,
    Busy,
    Declined,
    AlreadyGot,
    OnSite,
    Withdrawn,
    Expired,
}

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Blocked::NoSuchOffer => "That file isn't offered to you any more.",
            Blocked::Busy => "Hopper is already getting this file.",
            Blocked::Declined => "You said not now to this file. Undo that first to get it.",
            Blocked::AlreadyGot => "You already have this file.",
            Blocked::OnSite => "This mod is on a mod site, so Hopper gets it from there.",
            Blocked::Withdrawn => "The sender took this file back.",
            Blocked::Expired => "This file isn't kept any more.",
        };
        write!(f, "{s}")
    }
}

impl std::error::Error for Blocked {}

#[cfg(test)]
pub(crate) fn test_offer(from: &str, group: &str, sha: &str, n: u64) -> Offer {
    use super::shape::LicenseKind;
    Offer {
        id: format!("{from}:{n}"),
        from: from.into(),
        from_name: from.to_uppercase(),
        group: group.into(),
        file: "ancient-rings.jar".into(),
        mod_name: "Ancient Rings".into(),
        version: "1.2".into(),
        sha256: sha.into(),
        size: 1200,
        license: "MIT".into(),
        license_kind: LicenseKind::Open,
        ack: false,
        offered_at: 100,
        expires_at: 100 + 7 * 86400,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::shape::LicenseKind;

    fn caps() -> Caps {
        Caps::default()
    }

    fn sha(n: u8) -> String {
        crate::javadl::sha256_hex(&[n])
    }

    fn inbox_with(o: Offer) -> (Inbox, String) {
        let mut i = Inbox::default();
        let r = i.receive(o, "noah", 200, false, &caps());
        let Received::Card(k) = r else { panic!("{r:?}") };
        (i, k)
    }

    #[test]
    fn an_offer_makes_a_card_and_nothing_downloads_without_get_it() {
        let (i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        assert_eq!(i.cards(200).len(), 1);
        assert_eq!(i.row(&k).unwrap().state, Consent::Asking);
    }

    #[test]
    fn an_offer_seen_before_is_a_replay_whatever_became_of_it() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        let again = test_offer("mia", "crew", &sha(1), 1);
        assert_eq!(i.receive(again.clone(), "noah", 201, false, &caps()), Received::Replay);
        // Even after "Not now" and after the card was cleared away.
        i.decline(&k, 202);
        assert_eq!(i.receive(again.clone(), "noah", 203, false, &caps()), Received::Replay);
        i.rows.clear();
        assert_eq!(i.receive(again, "noah", 204, false, &caps()), Received::Replay, "a replay never makes a card");
        assert!(i.cards(204).is_empty());
    }

    #[test]
    fn not_now_is_remembered_for_the_jar_not_only_the_offer() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        let o = i.decline(&k, 210).unwrap();
        assert_eq!(o.from, "mia");
        assert!(i.cards(211).is_empty());
        // Mia sends it again as a new offer; Kit sends the same jar too.
        assert_eq!(i.receive(test_offer("mia", "crew", &sha(1), 2), "noah", 212, false, &caps()), Received::Quiet);
        assert_eq!(i.receive(test_offer("kit", "crew", &sha(1), 1), "noah", 212, false, &caps()), Received::Quiet);
        assert!(i.cards(213).is_empty());
        // Another group is another card.
        assert!(matches!(i.receive(test_offer("mia", "pals", &sha(1), 3), "noah", 214, false, &caps()), Received::Card(_)));
    }

    #[test]
    fn not_now_can_be_undone_while_the_offer_lives() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        i.decline(&k, 210);
        assert!(i.undo_decline(&k, 211));
        assert_eq!(i.cards(212).len(), 1);
        i.decline(&k, 213);
        // After it ran out there is nothing to bring back.
        assert!(!i.undo_decline(&k, 100 + 7 * 86400 + 1));
        assert_eq!(i.row(&k).unwrap().state, Consent::Expired);
    }

    #[test]
    fn get_it_is_the_only_way_to_a_download_and_only_once() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        assert_eq!(i.begin_get("crew/none", 220).unwrap_err(), Blocked::NoSuchOffer);
        let o = i.begin_get(&k, 220).unwrap();
        assert_eq!(o.from, "mia");
        assert_eq!(i.begin_get(&k, 221).unwrap_err(), Blocked::Busy);
        i.finish_got(&k, "ancient-rings.jar", 222);
        assert_eq!(i.begin_get(&k, 223).unwrap_err(), Blocked::AlreadyGot);
        assert!(i.cards(224).is_empty());
    }

    #[test]
    fn a_declined_jar_cannot_be_taken_until_undone() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        i.decline(&k, 210);
        assert_eq!(i.begin_get(&k, 211).unwrap_err(), Blocked::Declined);
    }

    #[test]
    fn a_failed_get_can_be_tried_again() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        i.begin_get(&k, 220).unwrap();
        i.finish_failed(&k, "The file didn't match what Mia sent, so Hopper threw it away.", 221);
        assert_eq!(i.cards(222).len(), 1, "a failed card stays so the player reads why");
        assert!(i.begin_get(&k, 223).is_ok());
    }

    #[test]
    fn an_interrupted_get_asks_again_after_a_restart() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        i.begin_get(&k, 220).unwrap();
        let dir = std::env::temp_dir().join(format!("hopper-inbox-{}", std::process::id()));
        let p = dir.join("jar-offers.json");
        i.save(&p).unwrap();
        let back = Inbox::load(&p);
        assert_eq!(back.row(&k).unwrap().state, Consent::Asking);
        assert_eq!(back.seen, i.seen);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_jar_already_here_makes_no_card() {
        let mut i = Inbox::default();
        let r = i.receive(test_offer("mia", "crew", &sha(2), 1), "noah", 200, true, &caps());
        assert_eq!(r, Received::AlreadyHere);
        assert!(i.cards(200).is_empty());
        // Remembered as got, so a left-out row for it reads as here.
        assert!(matches!(&i.row(&format!("crew/{}", sha(2))).unwrap().state, Consent::Got { .. }));
    }

    #[test]
    fn a_withdrawn_offer_cannot_be_taken_and_only_the_sender_can_withdraw() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        assert!(!i.withdrawn("crew", "kit", &sha(1)), "not the sender's word");
        assert!(i.withdrawn("crew", "mia", &sha(1)));
        assert_eq!(i.begin_get(&k, 230).unwrap_err(), Blocked::Withdrawn);
        assert!(i.cards(230).is_empty());
        // A fresh offer of it later asks again.
        assert!(matches!(i.receive(test_offer("mia", "crew", &sha(1), 5), "noah", 231, false, &caps()), Received::Card(_)));
    }

    /// Live test 2026-12-04: Noah said "Not now", Mia stopped sharing, and
    /// Noah still had "You said not now ... Undo" for a file that was gone.
    #[test]
    fn a_not_now_goes_when_the_sender_withdraws() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        assert!(i.decline(&k, 210).is_some());
        assert!(matches!(i.row(&k).unwrap().state, Consent::Declined { .. }));
        assert!(!i.withdrawn("crew", "kit", &sha(1)), "only the sender's word counts");
        assert!(matches!(i.row(&k).unwrap().state, Consent::Declined { .. }));
        assert!(i.withdrawn("crew", "mia", &sha(1)));
        assert_eq!(i.row(&k).unwrap().state, Consent::Withdrawn);
        assert!(!i.undo_decline(&k, 230), "nothing to undo");
        assert!(i.cards(230).is_empty());
        // A fresh offer of the jar later asks again.
        assert!(matches!(i.receive(test_offer("mia", "crew", &sha(1), 5), "noah", 231, false, &caps()), Received::Card(_)));
    }

    #[test]
    fn a_got_jar_stays_got_when_the_sender_withdraws() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        i.begin_get(&k, 220).unwrap();
        i.finish_got(&k, "ancient-rings.jar", 221);
        assert!(!i.withdrawn("crew", "mia", &sha(1)));
        assert!(matches!(i.row(&k).unwrap().state, Consent::Got { .. }));
    }

    #[test]
    fn an_expired_offer_cannot_be_taken_and_old_rows_are_dropped() {
        let (mut i, k) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        let late = 100 + 7 * 86400 + 1;
        assert_eq!(i.begin_get(&k, late).unwrap_err(), Blocked::Expired);
        assert!(i.cards(late).is_empty());
        i.tidy(late);
        assert_eq!(i.row(&k).unwrap().state, Consent::Expired);
        i.tidy(late + 31 * 86400);
        assert!(i.row(&k).is_none());
    }

    #[test]
    fn an_offer_from_this_pc_is_not_a_card() {
        let mut i = Inbox::default();
        assert_eq!(i.receive(test_offer("noah", "crew", &sha(1), 1), "noah", 200, false, &caps()), Received::Own);
    }

    #[test]
    fn bad_offers_are_thrown_away_on_arrival() {
        let c = caps();
        let ok = test_offer("mia", "crew", &sha(1), 1);
        let bad = |f: &dyn Fn(&mut Offer)| {
            let mut o = ok.clone();
            f(&mut o);
            validate(&o, 200, &c)
        };
        assert_eq!(validate(&ok, 200, &c), Ok(()));
        assert_eq!(bad(&|o| o.sha256 = "abc".into()), Err(BadOffer::NotAHash));
        assert_eq!(bad(&|o| o.sha256 = "G".repeat(64)), Err(BadOffer::NotAHash));
        assert_eq!(bad(&|o| o.size = 0), Err(BadOffer::Empty));
        assert_eq!(bad(&|o| o.size = c.per_jar + 1), Err(BadOffer::TooBig));
        assert_eq!(bad(&|o| o.file = "../x.jar".into()), Err(BadOffer::BadFile));
        assert_eq!(bad(&|o| o.file = "x.exe".into()), Err(BadOffer::BadFile));
        assert_eq!(bad(&|o| o.file = ".jar".into()), Err(BadOffer::BadFile));
        assert_eq!(bad(&|o| o.from = " ".into()), Err(BadOffer::NoSender));
        assert_eq!(bad(&|o| o.expires_at = o.offered_at + c.hold_secs + 1), Err(BadOffer::TooLong));
        assert_eq!(bad(&|o| o.expires_at = 200), Err(BadOffer::Expired));
        // A jar whose license needs the sender's word, offered without it.
        assert_eq!(bad(&|o| o.license_kind = LicenseKind::Reserved), Err(BadOffer::Unacknowledged));
        assert_eq!(bad(&|o| {
            o.license_kind = LicenseKind::Reserved;
            o.ack = true;
        }), Ok(()));
        let mut i = Inbox::default();
        let mut o = ok;
        o.sha256 = "nope".into();
        assert_eq!(i.receive(o, "noah", 200, false, &c), Received::Rejected(BadOffer::NotAHash));
        assert!(i.rows.is_empty() && i.seen.is_empty());
    }

    #[test]
    fn rows_are_found_by_the_name_a_left_out_row_has() {
        let (i, _) = inbox_with(test_offer("mia", "crew", &sha(1), 1));
        assert_eq!(i.named("Ancient Rings").len(), 1);
        assert_eq!(i.named("ancient rings").len(), 1);
        assert_eq!(i.named("ancient-rings.jar").len(), 1);
        assert_eq!(i.named("ancient-rings").len(), 1);
        assert!(i.named("Other Mod").is_empty());
    }

    #[test]
    fn the_replay_list_stays_bounded() {
        let mut i = Inbox::default();
        for n in 0..(SEEN_MAX as u64 + 50) {
            i.remember(&format!("mia:{n}"));
        }
        assert_eq!(i.seen.len(), SEEN_MAX);
        assert_eq!(i.seen[0], "mia:50");
    }
}
