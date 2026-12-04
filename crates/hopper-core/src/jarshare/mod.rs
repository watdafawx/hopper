//! Sharing a jar that is on no mod site (design/local-jar-sharing.md,
//! phase 1: the core, no UI and no real relay).
//!
//! A friend's jar is code that runs with the player's rights, so every rule
//! here leans toward "no":
//!
//! - the **sender** picks each jar and each group ([`offer::make_offer`]);
//!   a jar a mod site knows is never uploaded, only referenced
//!   ([`offer::check_on_site`]); a jar whose license is not an open one needs
//!   the sender's own "I'm allowed to share this" tick;
//! - the **host** only ever holds the bytes for [`HOLD_SECS`], for the group
//!   the offer names ([`host::BlobHost`], with a fake for tests);
//! - the **receiver** always gets a card ([`inbox::Inbox`]) and nothing is
//!   downloaded or placed until the player says yes; the file is checked
//!   (size, sha256, jar shape) before anything lands, and lands through the
//!   normal apply path ([`install::get_it`]) with a History row and Undo.
//!
//! Nothing in here runs a jar. Only [`http_host::HttpHost`] talks to the
//! sync service (phase 2); everything else works against the trait.

pub mod announce;
pub mod host;
pub mod http_host;
pub mod inbox;
pub mod install;
pub mod offer;
pub mod shape;
pub mod status;

/// The biggest jar that is shared (under Cloudflare's request limit).
pub const MAX_JAR_BYTES: u64 = 25 * 1024 * 1024;
/// What one sender may have on the host at once.
pub const MAX_SENDER_BYTES: u64 = 100 * 1024 * 1024;
/// How long the host keeps a jar: seven days.
pub const HOLD_SECS: u64 = 7 * 24 * 3600;
/// Uploads one account may make per hour.
pub const UPLOADS_PER_HOUR: usize = 10;

/// The limits, as a value so a test can use small ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub per_jar: u64,
    pub per_sender: u64,
    pub hold_secs: u64,
}

impl Default for Caps {
    fn default() -> Caps {
        Caps { per_jar: MAX_JAR_BYTES, per_sender: MAX_SENDER_BYTES, hold_secs: HOLD_SECS }
    }
}

/// Tests only: `JARSHARE_OFF=hash,size,...` switches named checks off, to
/// show the tests fail without them (see the change card). In a real build
/// this is `false` and the compiler drops every branch it guards.
#[cfg(test)]
pub(crate) fn weakened(check: &str) -> bool {
    std::env::var("JARSHARE_OFF").is_ok_and(|v| v.split(',').any(|c| c.trim() == check))
}

#[cfg(not(test))]
#[inline(always)]
pub(crate) fn weakened(_check: &str) -> bool {
    false
}

/// Lower-case hex of 64 characters.
pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The file names of the jars that are this group's through jar sharing on
/// this PC: the ones it got from the group and the ones it shares with it.
/// A group copy takes them as applied (`Engine::adopt_jars`), so they are
/// never read as "added outside Hopper".
pub fn group_files(inbox: &inbox::Inbox, outbox: &offer::Outbox, group: &str) -> Vec<String> {
    let got = inbox.rows.values().filter(|r| r.offer.group == group).filter_map(|r| match &r.state {
        inbox::Consent::Got { file, .. } => Some(file.clone()),
        _ => None,
    });
    let shared = outbox.live.iter().filter(|o| o.group == group).map(|o| o.file.clone());
    let mut out: Vec<String> = got.chain(shared).collect();
    out.sort();
    out.dedup();
    out
}
