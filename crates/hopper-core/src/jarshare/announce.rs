//! How a jar offer reaches the group: the message the sender publishes and
//! the receiver reads (design/local-jar-sharing.md, phase 4).
//!
//! The sync service has no route that carries an offer, and the service is
//! not touched for this. The offer rides the channel group members already
//! read: a group "pack" event, one per sender and group, that holds the
//! sender's **whole list** of live offers for that group. A newer list
//! replaces the older one, so a jar that is no longer in the list is taken
//! back, and nothing is lost when the service keeps only the newest event.
//!
//! Old Hopper builds must not show or do anything with it:
//!
//! - The pack's instance id starts `~sync:` like the group sync packets, so
//!   a Hopper that has the sync core hands it to the sync reader, which looks
//!   for a copy called `~jar@<group>` (none has that name), keeps it as an
//!   early packet at most, and forgets it. A Hopper from before the sync core
//!   treats every `~sync:` packet as a stranger's pack the same way; this adds
//!   nothing worse.
//! - The code starts `HOP-jar1.`. The sync reader's part header is
//!   `<version>.<set>.<i>.<n>.`, whose first field is a number, so this one
//!   is "damaged" there and dropped with a log line, never "out of date"
//!   (that would mark the friend as having an old Hopper).
//! - Nothing in it is a share code a pack follower would apply.
//!
//! The receiver never takes the list's word for who sent it or for which
//! group: both come from the service's event, and an offer whose id is not
//! the sender's own is dropped (a member could otherwise use another's id to
//! make that member's real offer look like a replay).

use super::offer::Offer;
use base64::Engine as _;
use std::io::{Read, Write};

/// The start of the instance id of an offer list (`~sync:` first, so a build
/// that doesn't know jars reads it as a sync packet it has no copy for).
pub const INST_PREFIX: &str = "~sync:~jar@";
/// What follows `HOP-` in the code. Never a number, so the sync reader's
/// part header parse fails (see the module note).
pub const CODE_TAG: &str = "jar1.";
/// The relay keeps an event's code in a field of 20 000 bytes.
pub const MAX_CODE: usize = 19_000;
/// More than this in one list is damage (a sender holds 30 jars at most).
pub const MAX_OFFERS: usize = 60;
/// A list that inflates past this is damage, not a list.
const MAX_INFLATED: u64 = 256 * 1024;

/// The instance id the list for `group` is published under.
pub fn inst_for(group: &str) -> String {
    format!("{INST_PREFIX}{group}")
}

/// The group an offer list's instance id names.
pub fn group_of(inst: &str) -> Option<&str> {
    inst.strip_prefix(INST_PREFIX).filter(|g| !g.is_empty() && !g.contains(['/', '#']))
}

/// Whether an event's instance id is an offer list.
pub fn is_list(inst: &str) -> bool {
    inst.starts_with(INST_PREFIX)
}

/// The code of a list: `HOP-jar1.` and the offers, packed. An error when
/// the list doesn't fit what the service keeps in one event.
pub fn encode(offers: &[Offer]) -> Result<String, String> {
    if offers.len() > MAX_OFFERS {
        return Err("You're sharing too many files at once. Stop sharing one first.".into());
    }
    let json = serde_json::to_vec(&serde_json::json!({ "v": 1, "offers": offers })).map_err(|e| e.to_string())?;
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    z.write_all(&json).map_err(|e| e.to_string())?;
    let packed = z.finish().map_err(|e| e.to_string())?;
    let code = format!("HOP-{CODE_TAG}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(packed));
    if code.len() > MAX_CODE {
        return Err("You're sharing too many files at once. Stop sharing one first.".into());
    }
    Ok(code)
}

/// What a list holds, as this receiver may trust it: `from` and `from_name`
/// are the service's, `group` is the one the event named. Offers that don't
/// carry the sender's own id are dropped.
pub fn decode(code: &str, from: &str, from_name: &str, group: &str) -> Result<Vec<Offer>, String> {
    let body = code.strip_prefix("HOP-").unwrap_or(code);
    let packed = body.strip_prefix(CODE_TAG).ok_or("not an offer list")?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(packed).map_err(|_| "base64")?;
    let mut json = Vec::new();
    flate2::read::DeflateDecoder::new(&bytes[..]).take(MAX_INFLATED).read_to_end(&mut json).map_err(|_| "deflate")?;
    let v: serde_json::Value = serde_json::from_slice(&json).map_err(|_| "json")?;
    if v["v"].as_u64() != Some(1) {
        return Err("another version of the list".into());
    }
    let list = v["offers"].as_array().ok_or("no offers")?;
    let mut out = Vec::new();
    for item in list.iter().take(MAX_OFFERS) {
        // One offer that doesn't read doesn't take the others with it.
        let Ok(mut o) = serde_json::from_value::<Offer>(item.clone()) else { continue };
        if !o.id.starts_with(&format!("{from}:")) {
            continue;
        }
        o.from = from.to_string();
        if !from_name.trim().is_empty() {
            o.from_name = from_name.trim().to_string();
        }
        o.group = group.to_string();
        out.push(o);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jarshare::shape::LicenseKind;

    fn offer(id: &str, sha: &str) -> Offer {
        Offer {
            id: id.into(),
            from: "mia".into(),
            from_name: "Mia".into(),
            group: "crew".into(),
            file: "ancient_rings-1.2.jar".into(),
            mod_name: "Ancient Rings".into(),
            version: "1.2".into(),
            sha256: sha.repeat(64 / sha.len()),
            size: 1234,
            license: "MIT".into(),
            license_kind: LicenseKind::Open,
            ack: false,
            offered_at: 1000,
            expires_at: 2000,
        }
    }

    #[test]
    fn a_list_comes_back_as_sent_with_the_services_word_for_who_and_where() {
        let mine = vec![offer("mia:1", "ab"), offer("mia:2", "cd")];
        let code = encode(&mine).unwrap();
        assert!(code.starts_with("HOP-jar1."));
        // The receiver's view: name and group from the event, not the list.
        let got = decode(&code, "mia", "Mia (service)", "crew2").unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].from.as_str(), got[0].from_name.as_str(), got[0].group.as_str()), ("mia", "Mia (service)", "crew2"));
        assert_eq!(got[1].sha256, mine[1].sha256);
        // An empty list is a list: it takes everything back.
        assert!(decode(&encode(&[]).unwrap(), "mia", "Mia", "crew").unwrap().is_empty());
    }

    #[test]
    fn an_offer_with_somebody_elses_id_is_dropped() {
        // Eve tries to burn Mia's next offer id.
        let code = encode(&[offer("mia:7", "ab"), offer("eve:1", "cd")]).unwrap();
        let got = decode(&code, "eve", "Eve", "crew").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "eve:1");
    }

    #[test]
    fn what_isnt_a_list_is_refused_and_never_panics() {
        for bad in ["", "HOP-", "HOP-jar1.", "HOP-jar1.!!!", "HOP-jar2.AAAA", "HOP-1.0123456789abcdef.0.1.AAAA", "jar1.AAAA"] {
            assert!(decode(bad, "mia", "Mia", "crew").is_err(), "{bad}");
        }
        // Inflates past the cap: damage, not a list.
        let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&vec![b' '; 600 * 1024]).unwrap();
        let big = format!("HOP-jar1.{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(z.finish().unwrap()));
        assert!(decode(&big, "mia", "Mia", "crew").is_err());
    }

    #[test]
    fn too_many_offers_does_not_fit_one_event() {
        let many: Vec<Offer> = (0..MAX_OFFERS + 1).map(|i| offer(&format!("mia:{i}"), "ab")).collect();
        assert!(encode(&many).is_err());
    }

    #[test]
    fn the_instance_id_names_the_group_and_nothing_else() {
        assert_eq!(group_of(&inst_for("0123abcd")), Some("0123abcd"));
        assert_eq!(group_of("~sync:pack@group"), None);
        assert_eq!(group_of("~sync:~jar@"), None);
        assert_eq!(group_of("~sync:~jar@a/b"), None);
        assert!(is_list(&inst_for("g")) && !is_list("abc"));
        // No slash: the service refuses an instance id with one.
        assert!(!inst_for("0123abcd").contains('/'));
    }

    /// An old Hopper that has the sync core reads every `~sync:` event with
    /// `synccore::wire::Reassembly`. The list's code must be damage to it, not
    /// "out of date" (which would mark Mia's Hopper as old) and not a packet.
    #[test]
    fn the_sync_reader_of_an_older_build_drops_it_as_damage() {
        let code = encode(&[offer("mia:1", "ab")]).unwrap();
        let part = code.strip_prefix("HOP-").unwrap();
        let mut r = crate::synccore::wire::Reassembly::default();
        match r.push(part) {
            Err(crate::synccore::wire::WireError::Corrupt(_)) => {}
            other => panic!("expected the part header to read as damage, got {other:?}"),
        }
        // And nothing it holds leaks into the next, real part.
        assert_eq!(r.progress(), (0, 0));
    }
}
