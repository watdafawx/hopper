//! What a followed pack says is missing here, and why.
//!
//! Two things end up in that list and they need different words. A jar the
//! sharer added by hand is on no mod site: only the sharer can send it, and
//! their code names it ([`FollowedRecipe::left_out`]). A file that failed to
//! download is on a mod site and Hopper fetches it again by itself
//! ([`FollowedRecipe::failed`]). Told as one ("isn't on any mod site, ask
//! them to send it"), the player asks a friend for a file Hopper is about to
//! get.
//!
//! The list is also kept true: the sharer's next code replaces only what the
//! sharer said, a failed file stays listed until it is here or the pack no
//! longer has it, and one mod is one row.

use std::collections::HashMap;

use crate::instances::Instance;
use crate::settings::FollowedRecipe;
use crate::sharecode::{self, Entry};

/// A file of a followed pack that failed to come in.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Failed {
    /// The file, as the code lists it.
    pub entry: Entry,
    /// The mod's name once it is known ([`lookup`]); empty until then, and
    /// the row is worded by what it is ([`sharecode::entry_says`]).
    #[serde(default)]
    pub name: String,
}

impl Failed {
    /// The row for people: the mod's name, else what the file is. Never
    /// empty for a file.
    pub fn says(&self) -> String {
        if self.name.trim().is_empty() { sharecode::entry_says(&self.entry) } else { self.name.trim().to_string() }
    }
}

/// What tells two rows apart: the file on its site, or the link a mod comes
/// from (so a newer release of the same mod takes the older one's row).
/// None for an entry that has no file.
pub fn key(e: &Entry) -> Option<String> {
    match e {
        Entry::CurseFile { file, .. } => Some(format!("cf:{file}")),
        Entry::ModrinthFile { version, .. } => Some(format!("mr:{version}")),
        Entry::Source { pin, .. } => Some(format!("s:{}#{}", pin.source.url, pin.source.pattern)),
        Entry::Remove(_) | Entry::Off(_) | Entry::Lock { .. } => None,
    }
}

/// The file a row from before [`FollowedRecipe::failed`] names. Hopper
/// 0.89.1 put failed downloads into `left_out` as [`sharecode::entry_says`]
/// text; read back, they get the right words and can be looked up.
fn legacy(row: &str) -> Option<Entry> {
    let inner = |start: &str| row.strip_prefix(start)?.strip_suffix(')').map(str::trim).filter(|s| !s.is_empty());
    if let Some(file) = inner("a CurseForge mod (file ").and_then(|n| n.parse().ok()) {
        return Some(Entry::CurseFile { file, enabled: true });
    }
    inner("a Modrinth mod (version ").map(|v| Entry::ModrinthFile { version: v.to_string(), enabled: true })
}

/// Puts `e` in the failed rows: one row per file, the newest entry, and a
/// name already known is kept.
fn put(failed: &mut Vec<Failed>, e: &Entry) {
    let Some(k) = key(e) else { return };
    let name = match e {
        Entry::Source { pin, .. } => crate::sources::carry::display_name(pin),
        _ => String::new(),
    };
    match failed.iter_mut().find(|r| key(&r.entry).as_deref() == Some(k.as_str())) {
        Some(r) => {
            r.entry = e.clone();
            if !name.is_empty() {
                r.name = name;
            }
        }
        None => failed.push(Failed { entry: e.clone(), name }),
    }
}

/// Moves failed downloads an older Hopper kept in `left_out` to `failed`,
/// and takes out names said twice.
fn tidy(f: &mut FollowedRecipe) {
    let mut names: Vec<String> = Vec::new();
    for row in std::mem::take(&mut f.left_out) {
        match legacy(&row) {
            Some(e) => put(&mut f.failed, &e),
            None if row.trim().is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case(&row)) => {}
            None => names.push(row),
        }
    }
    f.left_out = names;
}

/// Whether `code` still lists the file `e`. True when the code can't be
/// read: a row is never dropped on a guess.
fn listed(code: &str, e: &Entry) -> bool {
    let Ok(share) = sharecode::decode(code) else { return true };
    let k = key(e);
    share.entries.iter().any(|x| key(x) == k)
}

/// `code` was applied here and `missing` of it didn't come in (from
/// [`sharecode::landed`]): those are listed as failed downloads, and a file
/// of the code listed before that did come in this time is taken off.
pub fn applied(f: &mut FollowedRecipe, code: &str, missing: &[Entry]) {
    tidy(f);
    // Only a code that reads can say a file of it came in.
    if let Ok(share) = sharecode::decode(code) {
        let among = |list: &[Entry], e: &Entry| list.iter().any(|x| key(x) == key(e));
        f.failed.retain(|r| !among(&share.entries, &r.entry) || among(missing, &r.entry));
    }
    for e in missing {
        put(&mut f.failed, e);
    }
}

/// The sharer's newer `code` arrived, naming the jars they added by hand
/// (`hand_added`). Their word replaces only what they said before. A failed
/// download stays listed while the pack still has that file: the code knows
/// nothing about what came in here, and wiping the row took the reason off
/// the screen before the player read it.
pub fn sharer_said(f: &mut FollowedRecipe, code: &str, hand_added: &[String]) {
    tidy(f);
    f.left_out = hand_added.to_vec();
    tidy(f);
    f.failed.retain(|r| listed(code, &r.entry));
}

/// Whether the jar the sharer named is in `inst`: by the mod's name or its
/// file's, as the sharer's code names it (`sharecode::make`).
fn has_jar(inst: &Instance, name: &str) -> bool {
    inst.addons.iter().any(|a| a.name.eq_ignore_ascii_case(name) || a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(name))
}

/// Takes off every row whose file is in `inst` now (fetched by a later
/// read, or put in by hand). True when a row went.
pub fn drop_here(f: &mut FollowedRecipe, inst: &Instance) -> bool {
    let before = (f.left_out.clone(), f.failed.clone());
    tidy(f);
    f.failed.retain(|r| !sharecode::on_disk(inst, &r.entry));
    f.left_out.retain(|n| !has_jar(inst, n));
    before != (f.left_out.clone(), f.failed.clone())
}

/// The jars the sharer added by hand, as their code named them: what a
/// member's copy passes on to the others. Never a failed download of this
/// PC, which is nobody else's news.
pub fn hand_added(f: &FollowedRecipe) -> Vec<String> {
    let mut f = f.clone();
    tidy(&mut f);
    f.left_out
}

/// The failed rows that have no name yet, to look up.
pub fn unnamed(f: &FollowedRecipe) -> Vec<Entry> {
    let mut f = f.clone();
    tidy(&mut f);
    f.failed.into_iter().filter(|r| r.name.trim().is_empty()).map(|r| r.entry).collect()
}

/// Writes looked-up names (by [`key`]) into the failed rows. A file the
/// lookup didn't name keeps its plain wording. True when a row changed.
pub fn set_names(f: &mut FollowedRecipe, names: &HashMap<String, String>) -> bool {
    tidy(f);
    let mut changed = false;
    for r in &mut f.failed {
        let Some(n) = key(&r.entry).and_then(|k| names.get(&k)).map(|n| n.trim()).filter(|n| !n.is_empty()) else { continue };
        if r.name != n {
            r.name = n.to_string();
            changed = true;
        }
    }
    changed
}

/// "A", "A and B", "A, B, C and 2 more".
fn listing(names: &[String]) -> String {
    const SHOWN: usize = 3;
    let mut list: Vec<String> = names.iter().take(SHOWN).cloned().collect();
    if names.len() > SHOWN {
        list.push(format!("{} more", names.len() - SHOWN));
    }
    match list.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The line for jars a friend added by hand (on no mod site), by name, and
/// who to ask for them. Long lists name the first few.
pub fn no_source_line(names: &[String], who: &str) -> String {
    let listed = listing(names);
    if names.len() == 1 {
        format!("{listed} isn't on any mod site, so Hopper can't download it. Ask {who} to send it.")
    } else {
        format!("{listed} aren't on any mod site, so Hopper can't download them. Ask {who} to send them.")
    }
}

/// The line for files that failed to download: nothing for the player to
/// do, Hopper fetches them the next time it reads the pack's changes.
pub fn failed_line(names: &[String]) -> String {
    format!("Hopper couldn't download {} just now. It tries again by itself.", listing(names))
}

/// What the follow's panel says is missing: a line for the downloads that
/// failed, a line for the jars only `who` can send. Empty when nothing is.
pub fn lines(f: &FollowedRecipe, who: &str) -> Vec<String> {
    let mut f = f.clone();
    tidy(&mut f);
    let failed: Vec<String> = f.failed.iter().map(Failed::says).filter(|n| !n.is_empty()).collect();
    let mut out = Vec::new();
    if !failed.is_empty() {
        out.push(failed_line(&failed));
    }
    if !f.left_out.is_empty() {
        out.push(no_source_line(&f.left_out, who));
    }
    out
}

/// [`lines`] for the follow as `inst` is now: a file that is here is not
/// said to be missing, whatever the saved list still holds.
pub fn lines_for(f: &FollowedRecipe, inst: Option<&Instance>, who: &str) -> Vec<String> {
    let mut f = f.clone();
    if let Some(inst) = inst {
        drop_here(&mut f, inst);
    }
    lines(&f, who)
}

/// The names of the mods `entries` are files of, by [`key`]: one question
/// to CurseForge and one to Modrinth for all of them. A site that doesn't
/// answer leaves its files out (they keep their plain wording, and are
/// asked about again another time).
pub fn lookup(entries: &[Entry]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let cf: Vec<u64> = entries.iter().filter_map(|e| if let Entry::CurseFile { file, .. } = e { Some(*file) } else { None }).collect();
    if !cf.is_empty() {
        let named = crate::cf::get_files(&cf).and_then(|files| {
            let mut ids: Vec<u64> = files.iter().map(|f| f.mod_id).collect();
            ids.sort_unstable();
            ids.dedup();
            Ok((files, crate::cf::get_mods(&ids)?))
        });
        match named {
            Ok((files, mods)) => {
                for f in &files {
                    if let Some(m) = mods.iter().find(|m| m.id == f.mod_id) {
                        out.insert(format!("cf:{}", f.id), m.name.clone());
                    }
                }
            }
            Err(e) => log::warn!("followed pack: naming {} CurseForge file(s) that didn't come in: {e:#}", cf.len()),
        }
    }
    let mr: Vec<String> = entries.iter().filter_map(|e| if let Entry::ModrinthFile { version, .. } = e { Some(version.clone()) } else { None }).collect();
    if !mr.is_empty() {
        let named = crate::modrinth::versions_by_id(&mr).and_then(|versions| {
            let mut ids: Vec<String> = versions.iter().map(|v| v.project_id.clone()).collect();
            ids.sort();
            ids.dedup();
            Ok((versions, crate::modrinth::projects(&ids)?))
        });
        match named {
            Ok((versions, projects)) => {
                for v in &versions {
                    if let Some(p) = projects.iter().find(|p| p.id == v.project_id) {
                        out.insert(format!("mr:{}", v.id), p.title.clone());
                    }
                }
            }
            Err(e) => log::warn!("followed pack: naming {} Modrinth file(s) that didn't come in: {e:#}", mr.len()),
        }
    }
    out
}

/// How one jar the sharer added by hand stands now that it can be sent
/// (design/local-jar-sharing.md, "Left-out row, today and after").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JarState {
    /// The sharer offered it and the card waits: [Get it].
    CanGet { key: String, size: u64 },
    /// A "Get it" is running.
    Getting { key: String },
    /// "Get it" didn't land; the words for the player. [Get it] again.
    Failed { key: String, why: String },
    /// The player said "Not now": [Undo].
    Declined { key: String },
    /// The sharer hasn't offered it: [Ask Mia].
    NotShared,
    /// Sending files isn't available (an old sync service, or no group):
    /// the old "Ask Mia to send it" wording.
    NoService,
    /// The sharer offered it, but this PC has no copy of the group to put it
    /// in yet. No button: the pack comes first, then the card shows.
    NeedsCopy,
}

/// The rows of a page that has no copy of the group: whatever the sharer
/// offered (or this PC answered) waits for the copy, so nothing there has a
/// button that would do nothing.
pub fn without_copy(rows: Vec<JarRow>) -> Vec<JarRow> {
    rows.into_iter()
        .map(|mut r| {
            if matches!(r.state, JarState::CanGet { .. } | JarState::Getting { .. } | JarState::Failed { .. } | JarState::Declined { .. }) {
                r.state = JarState::NeedsCopy;
            }
            r
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarRow {
    pub name: String,
    pub state: JarState,
}

/// The state of each jar `f` says is on no mod site, as the inbox knows it.
/// Only offers from the sharer of this follow count (a jar offered by
/// another friend isn't "Mia's"). A jar that is here has no row
/// ([`drop_here`]); `sharing` is false when the sync service can't send
/// files.
pub fn jar_rows(f: &FollowedRecipe, inbox: &crate::jarshare::inbox::Inbox, now: u64, sharing: bool) -> Vec<JarRow> {
    use crate::jarshare::inbox::Consent;
    let mut f = f.clone();
    tidy(&mut f);
    f.left_out
        .iter()
        .map(|name| {
            let offer = inbox
                .named(name)
                .into_iter()
                .filter(|r| r.offer.from == f.peer_id && (f.group.is_empty() || r.offer.group == f.group) && r.offer.expires_at > now)
                .find(|r| !matches!(r.state, Consent::Withdrawn | Consent::Expired | Consent::Got { .. } | Consent::OnSite { .. }));
            let state = match offer {
                Some(r) => {
                    let key = r.offer.key();
                    match &r.state {
                        Consent::Asking => JarState::CanGet { key, size: r.offer.size },
                        Consent::Getting { .. } => JarState::Getting { key },
                        Consent::Failed { why, .. } => JarState::Failed { key, why: why.clone() },
                        Consent::Declined { .. } => JarState::Declined { key },
                        // Filtered out above.
                        _ => JarState::NotShared,
                    }
                }
                None if sharing => JarState::NotShared,
                None => JarState::NoService,
            };
            JarRow { name: name.clone(), state }
        })
        .collect()
}

/// The words for one jar row; `who` is the sharer's name. The button the
/// state asks for is the caller's ([`JarState`]).
pub fn jar_line(row: &JarRow, who: &str) -> String {
    let name = &row.name;
    match &row.state {
        JarState::CanGet { size, .. } => format!("{who} can send you {name} ({}).", size_text(*size)),
        JarState::Getting { .. } => format!("Getting {name} from {who}..."),
        JarState::Failed { why, .. } => why.clone(),
        JarState::Declined { .. } => format!("You said not now to {name} from {who}."),
        JarState::NotShared => format!("{name} isn't on any mod site. {who} hasn't shared it yet."),
        JarState::NoService => no_source_line(std::slice::from_ref(name), who),
        JarState::NeedsCopy => format!("{who} shared {name}. Get the group's pack first, then it appears here."),
    }
}

/// "1.2 MB", "340 KB".
fn size_text(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

/// Whether the file jar sharing put in `inst` is still there: the name it
/// was placed under (or switched off) at the size the sender offered. The
/// player may have taken it out since, and then it isn't "here".
fn received_here(inst: &Instance, file: &str, size: u64) -> bool {
    let dir = inst.mods_dir();
    [file.to_string(), format!("{file}.disabled")].iter().any(|n| std::fs::metadata(dir.join(n)).is_ok_and(|m| m.len() == size))
}

/// Puts the card back for every jar this PC got from `group` that the player
/// has since taken out of `mods_dir` (the copy's mods folder), while the sender still offers
/// it (their newest list has it and it hasn't run out). Without this the
/// group row said "hasn't shared it yet" about a jar the sender still offers.
/// A file that is there under any size (the player updated it) or switched
/// off is not "taken out". Returns the keys of the cards that came back.
pub fn reoffer_taken_out(inbox: &mut crate::jarshare::inbox::Inbox, mods_dir: &std::path::Path, group: &str, now: u64) -> Vec<String> {
    let dir = mods_dir;
    let gone: Vec<String> = inbox
        .got_and_offered(now)
        .into_iter()
        .filter(|(key, file, g)| g == group && !key.is_empty() && [file.clone(), format!("{file}.disabled")].iter().all(|n| !dir.join(n).exists()))
        .map(|(key, _, _)| key)
        .collect();
    gone.into_iter().filter(|k| inbox.reoffer(k, now)).collect()
}

/// Takes off every jar the followed sharer sent through jar sharing and that
/// is in `inst` now. [`drop_here`] only knows what the folder scan found by
/// name; right after "Get it" the scan may not have caught up, and a jar
/// that landed under another name (a clash) never matches by name. The
/// inbox knows which file it placed. True when a row went.
pub fn drop_received(f: &mut FollowedRecipe, inbox: &crate::jarshare::inbox::Inbox, inst: &Instance) -> bool {
    use crate::jarshare::inbox::Consent;
    tidy(f);
    let (peer, group) = (f.peer_id.clone(), f.group.clone());
    let before = f.left_out.len();
    f.left_out.retain(|name| {
        !inbox.named(name).into_iter().any(|r| {
            r.offer.from == peer && (group.is_empty() || r.offer.group == group) && matches!(&r.state, Consent::Got { file, .. } if received_here(inst, file, r.offer.size))
        })
    });
    before != f.left_out.len()
}

/// What a page says about the hand-added jars of a followed pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeftOut {
    /// Files can be sent: one row per jar that still needs something. Empty
    /// when every jar is here, and then the page says nothing about jars.
    Rows(Vec<JarRow>),
    /// Files can't be sent (an old sync service, or no group): the old
    /// "isn't on any mod site, ask them" line for these names, which never
    /// holds a jar that is here.
    Old(Vec<String>),
}

/// The jars of `f` that still need something, for a page. `inst` is the
/// copy of the pack on this PC (`None` when it isn't looked up);
/// `has_copy` is false when there is no copy at all, and then an offer
/// waits for one ([`without_copy`]).
pub fn left_out_view(f: &FollowedRecipe, inst: Option<&Instance>, has_copy: bool, inbox: &crate::jarshare::inbox::Inbox, now: u64, sharing: bool) -> LeftOut {
    let mut f = f.clone();
    if let Some(inst) = inst {
        drop_here(&mut f, inst);
        drop_received(&mut f, inbox, inst);
    }
    if !sharing {
        tidy(&mut f);
        return LeftOut::Old(f.left_out);
    }
    let rows = jar_rows(&f, inbox, now, sharing);
    LeftOut::Rows(if has_copy { rows } else { without_copy(rows) })
}

/// [`lines`] for a follow whose hand-added jars can be sent: the failed
/// downloads' line as before, then one line per jar ([`jar_line`]). A jar
/// that is here isn't listed.
pub fn lines_with_jars(f: &FollowedRecipe, inst: Option<&Instance>, inbox: &crate::jarshare::inbox::Inbox, now: u64, sharing: bool, who: &str) -> Vec<String> {
    let mut f = f.clone();
    if let Some(inst) = inst {
        drop_here(&mut f, inst);
        drop_received(&mut f, inbox, inst);
    }
    let failed: Vec<String> = {
        let mut g = f.clone();
        tidy(&mut g);
        g.failed.iter().map(Failed::says).filter(|n| !n.is_empty()).collect()
    };
    let mut out = Vec::new();
    if !failed.is_empty() {
        out.push(failed_line(&failed));
    }
    out.extend(jar_rows(&f, inbox, now, sharing).iter().map(|r| jar_line(r, who)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Addon;
    use crate::sharecode::{Base, Share};

    fn cf(file: u64) -> Entry {
        Entry::CurseFile { file, enabled: true }
    }

    fn mr(v: &str) -> Entry {
        Entry::ModrinthFile { version: v.into(), enabled: true }
    }

    fn code(entries: Vec<Entry>) -> String {
        sharecode::encode(&Share { base: Base::Plain { game_version: "1.21.1".into(), loader: "neoforge".into() }, name: None, loader: None, entries })
    }

    fn addon(project: u64, file: u64, name: &str) -> Addon {
        Addon { project_id: project, file_id: file, name: name.into(), file_name: format!("{name}.jar"), enabled: true, ..Default::default() }
    }

    fn named(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn a_failed_download_and_a_jar_on_no_site_get_their_own_words() {
        let mut f = FollowedRecipe { left_out: vec!["my-own-mod.jar".into()], ..Default::default() };
        applied(&mut f, &code(vec![cf(51)]), &[cf(51)]);
        set_names(&mut f, &named(&[("cf:51", "Sodium")]));
        assert_eq!(
            lines(&f, "Mia"),
            [
                "Hopper couldn't download Sodium just now. It tries again by itself.",
                "my-own-mod.jar isn't on any mod site, so Hopper can't download it. Ask Mia to send it.",
            ]
        );
        // The failed download is never said to be on no site, nor asked for.
        let failed = &lines(&f, "Mia")[0];
        assert!(!failed.contains("mod site") && !failed.contains("Ask"), "{failed}");
    }

    // ---- jars the sharer can send (jarshare) ----

    fn sha(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    fn jar_follow() -> FollowedRecipe {
        FollowedRecipe { peer_id: "mia".into(), peer_name: "Mia".into(), group: "crew".into(), left_out: vec!["Ancient Rings".into()], ..Default::default() }
    }

    fn inbox_with(offer: crate::jarshare::offer::Offer) -> crate::jarshare::inbox::Inbox {
        let mut i = crate::jarshare::inbox::Inbox::default();
        i.receive(offer, "noah", 100, false, &crate::jarshare::Caps::default());
        i
    }

    #[test]
    fn a_jar_the_sharer_offered_is_one_get_it_away() {
        let i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        let rows = jar_rows(&jar_follow(), &i, 101, true);
        assert_eq!(rows, vec![JarRow { name: "Ancient Rings".into(), state: JarState::CanGet { key: format!("crew/{}", sha(1)), size: 1200 } }]);
        assert_eq!(jar_line(&rows[0], "Mia"), "Mia can send you Ancient Rings (2 KB).");
    }

    /// Live test 2026-12-04: a member with no copy of the group saw
    /// "hasn't shared it yet" (or nothing) for a jar the sharer had offered.
    #[test]
    fn an_offer_waits_for_a_copy_and_says_so() {
        let i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        let rows = without_copy(jar_rows(&jar_follow(), &i, 101, true));
        assert_eq!(rows[0].state, JarState::NeedsCopy);
        assert_eq!(jar_line(&rows[0], "Mia"), "Mia shared Ancient Rings. Get the group's pack first, then it appears here.");
        // A jar nobody offered keeps its own line.
        let none = without_copy(jar_rows(&jar_follow(), &crate::jarshare::inbox::Inbox::default(), 101, true));
        assert_eq!(none[0].state, JarState::NotShared);
    }

    #[test]
    fn a_jar_nobody_offered_says_the_sharer_hasnt_shared_it() {
        let i = crate::jarshare::inbox::Inbox::default();
        let rows = jar_rows(&jar_follow(), &i, 101, true);
        assert_eq!(rows[0].state, JarState::NotShared);
        assert_eq!(jar_line(&rows[0], "Mia"), "Ancient Rings isn't on any mod site. Mia hasn't shared it yet.");
        // No sharing at all (old service): the old wording.
        let rows = jar_rows(&jar_follow(), &i, 101, false);
        assert_eq!(rows[0].state, JarState::NoService);
        assert_eq!(jar_line(&rows[0], "Mia"), no_source_line(&["Ancient Rings".to_string()], "Mia"));
    }

    #[test]
    fn only_the_followed_sharers_offer_counts() {
        // Kit offered a jar of the same name: it isn't Mia's.
        let i = inbox_with(crate::jarshare::inbox::test_offer("kit", "crew", &sha(1), 1));
        assert_eq!(jar_rows(&jar_follow(), &i, 101, true)[0].state, JarState::NotShared);
        // Mia offered it into another group: not this follow's group.
        let i = inbox_with(crate::jarshare::inbox::test_offer("mia", "pals", &sha(1), 1));
        assert_eq!(jar_rows(&jar_follow(), &i, 101, true)[0].state, JarState::NotShared);
    }

    #[test]
    fn not_now_failed_and_withdrawn_jars_read_right() {
        let key = format!("crew/{}", sha(1));
        let mut i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        i.decline(&key, 102);
        assert_eq!(jar_rows(&jar_follow(), &i, 103, true)[0].state, JarState::Declined { key: key.clone() });
        assert_eq!(jar_line(&jar_rows(&jar_follow(), &i, 103, true)[0], "Mia"), "You said not now to Ancient Rings from Mia.");
        // A withdrawn offer is as good as never made.
        let mut i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        assert!(i.withdrawn("crew", "mia", &sha(1)));
        assert_eq!(jar_rows(&jar_follow(), &i, 103, true)[0].state, JarState::NotShared);
        // A failed get shows the words and a way to try again.
        let mut i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        i.begin_get(&key, 102).unwrap();
        assert_eq!(jar_rows(&jar_follow(), &i, 103, true)[0].state, JarState::Getting { key: key.clone() });
        i.finish_failed(&key, "Couldn't reach the service.", 104);
        let r = &jar_rows(&jar_follow(), &i, 105, true)[0];
        assert_eq!(r.state, JarState::Failed { key, why: "Couldn't reach the service.".into() });
        assert_eq!(jar_line(r, "Mia"), "Couldn't reach the service.");
    }

    #[test]
    fn an_expired_offer_is_not_offered() {
        let i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        let late = i.row(&format!("crew/{}", sha(1))).unwrap().offer.expires_at + 1;
        assert_eq!(jar_rows(&jar_follow(), &i, late, true)[0].state, JarState::NotShared);
    }

    #[test]
    fn a_jar_that_is_here_has_no_line() {
        let mut inst = Instance::default();
        inst.addons.push(addon(0, 0, "Ancient Rings"));
        let i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        let lines = lines_with_jars(&jar_follow(), Some(&inst), &i, 101, true, "Mia");
        assert!(lines.is_empty(), "{lines:?}");
        // Not here: the line stays.
        let lines = lines_with_jars(&jar_follow(), None, &i, 101, true, "Mia");
        assert_eq!(lines, vec!["Mia can send you Ancient Rings (2 KB).".to_string()]);
    }

    // ---- after the jar came in (live test 2026-12-04: the pack row kept
    // saying "isn't on any mod site ... Ask RIG to send it" for a jar that
    // was in the mods folder) ----

    /// A copy of the pack on disk: `mods/` holds `files` (name, size). Its
    /// addon list stays empty, as right after "Get it" before the folder is
    /// read again.
    fn copy_with(tag: &str, files: &[(&str, usize)]) -> Instance {
        let root = std::env::temp_dir().join(format!("hopper-leftout-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        for (n, size) in files {
            std::fs::write(root.join("mods").join(n), vec![7u8; *size]).unwrap();
        }
        Instance { root, ..Default::default() }
    }

    fn got_inbox() -> (crate::jarshare::inbox::Inbox, String) {
        let key = format!("crew/{}", sha(1));
        let mut i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        i.begin_get(&key, 102).unwrap();
        i.finish_got(&key, "ancient-rings.jar", 103);
        (i, key)
    }

    #[test]
    fn a_jar_that_came_in_has_no_not_on_any_site_line() {
        let inst = copy_with("got", &[("ancient-rings.jar", 1200)]);
        let (i, _) = got_inbox();
        // The folder scan hasn't caught up: no addon is listed, only the inbox knows.
        assert!(inst.addons.is_empty());
        assert_eq!(lines_with_jars(&jar_follow(), Some(&inst), &i, 105, true, "Mia"), Vec::<String>::new());
        assert_eq!(left_out_view(&jar_follow(), Some(&inst), true, &i, 105, true), LeftOut::Rows(vec![]));
        // Never the old line, with or without the sync service.
        assert_eq!(left_out_view(&jar_follow(), Some(&inst), true, &i, 105, false), LeftOut::Old(vec![]));
        // The jar landed under another name (a clash): found by what the inbox placed.
        let renamed = copy_with("got-renamed", &[("ancient-rings-1.jar", 1200)]);
        let key = format!("crew/{}", sha(1));
        let mut j = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        j.begin_get(&key, 102).unwrap();
        j.finish_got(&key, "ancient-rings-1.jar", 103);
        assert!(lines_with_jars(&jar_follow(), Some(&renamed), &j, 105, true, "Mia").is_empty());
        // Switched off in the folder: still in the player's mods.
        let off = copy_with("got-off", &[("ancient-rings.jar.disabled", 1200)]);
        assert!(lines_with_jars(&jar_follow(), Some(&off), &i, 105, true, "Mia").is_empty());
    }

    #[test]
    fn a_jar_taken_out_again_is_not_said_to_be_here() {
        let (i, _) = got_inbox();
        // The file is gone (or is some other file of the same name).
        let gone = copy_with("gone", &[]);
        assert_eq!(lines_with_jars(&jar_follow(), Some(&gone), &i, 105, true, "Mia").len(), 1);
        let other = copy_with("other", &[("ancient-rings.jar", 5)]);
        assert_eq!(lines_with_jars(&jar_follow(), Some(&other), &i, 105, true, "Mia").len(), 1);
    }

    /// A player who deleted a jar they got saw "Mia hasn't shared it yet",
    /// though Mia still offers it: the card comes back instead.
    #[test]
    fn a_jar_taken_out_while_the_sender_still_offers_it_gets_its_card_back() {
        let (mut i, key) = got_inbox();
        let gone = copy_with("reoffer-gone", &[]);
        // Before this PC has read the sender's list nothing is known to be
        // offered, so nothing comes back.
        assert!(reoffer_taken_out(&mut i, &gone.mods_dir(), "crew", 105).is_empty());
        i.note_list("crew", "mia", [sha(1).as_str()]);
        // Still in the folder, switched off, or updated to another size: not taken out.
        for (tag, files) in [("here", vec![("ancient-rings.jar", 1200)]), ("off", vec![("ancient-rings.jar.disabled", 1200)]), ("updated", vec![("ancient-rings.jar", 5)])] {
            let inst = copy_with(&format!("reoffer-{tag}"), &files);
            assert!(reoffer_taken_out(&mut i, &inst.mods_dir(), "crew", 105).is_empty(), "{tag}");
        }
        // Another group's copy isn't this one's.
        assert!(reoffer_taken_out(&mut i, &gone.mods_dir(), "pals", 105).is_empty());
        assert_eq!(i.cards(106).len(), 0);
        // Taken out: the consent card is back, and the row says Get it, not "hasn't shared it yet".
        assert_eq!(reoffer_taken_out(&mut i, &gone.mods_dir(), "crew", 105), vec![key.clone()]);
        assert_eq!(jar_rows(&jar_follow(), &i, 106, true)[0].state, JarState::CanGet { key: key.clone(), size: 1200 });
        assert_eq!(i.cards(106).len(), 1);
        // The player still has to say yes: it is an ordinary asking card.
        assert!(i.begin_get(&key, 107).is_ok());
        // Done once: a second pass finds nothing more to do.
        assert!(reoffer_taken_out(&mut i, &gone.mods_dir(), "crew", 108).is_empty());
    }

    #[test]
    fn a_jar_the_sender_took_back_or_that_ran_out_is_not_offered_again() {
        let gone = copy_with("reoffer-back", &[]);
        // The sender's newest list no longer carries it.
        let (mut i, _) = got_inbox();
        i.note_list("crew", "mia", [sha(1).as_str()]);
        i.note_list("crew", "mia", std::iter::empty());
        assert!(reoffer_taken_out(&mut i, &gone.mods_dir(), "crew", 105).is_empty());
        // One jar taken back by name.
        let (mut i, _) = got_inbox();
        i.note_list("crew", "mia", [sha(1).as_str()]);
        i.note_gone("crew", "kit", &sha(1));
        assert_eq!(reoffer_taken_out(&mut i.clone(), &gone.mods_dir(), "crew", 105).len(), 1, "someone else's word doesn't count");
        i.note_gone("crew", "mia", &sha(1));
        assert!(reoffer_taken_out(&mut i, &gone.mods_dir(), "crew", 105).is_empty());
        // The offer ran out.
        let (mut i, key) = got_inbox();
        i.note_list("crew", "mia", [sha(1).as_str()]);
        let late = i.row(&key).unwrap().offer.expires_at + 1;
        assert!(reoffer_taken_out(&mut i, &gone.mods_dir(), "crew", late).is_empty());
        // A list from someone else about the same jar doesn't keep Mia's offer alive.
        let (mut i, _) = got_inbox();
        i.note_list("crew", "kit", [sha(1).as_str()]);
        assert!(reoffer_taken_out(&mut i, &gone.mods_dir(), "crew", 105).is_empty());
    }

    #[test]
    fn only_the_followed_sharers_jar_counts_as_here() {
        let inst = copy_with("sharer", &[("ancient-rings.jar", 1200)]);
        // Kit's copy of a jar by that name came in, not Mia's.
        let key = format!("crew/{}", sha(1));
        let mut i = inbox_with(crate::jarshare::inbox::test_offer("kit", "crew", &sha(1), 1));
        i.begin_get(&key, 102).unwrap();
        i.finish_got(&key, "ancient-rings.jar", 103);
        assert_eq!(lines_with_jars(&jar_follow(), Some(&inst), &i, 105, true, "Mia").len(), 1);
    }

    #[test]
    fn a_pending_declined_or_withdrawn_jar_still_reads_right_on_a_copy_that_lacks_it() {
        let inst = copy_with("pending", &[]);
        let key = format!("crew/{}", sha(1));
        let say = |i: &crate::jarshare::inbox::Inbox| lines_with_jars(&jar_follow(), Some(&inst), i, 105, true, "Mia");
        // Pending: the sharer offers it, the player gets it with one click.
        let mut i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        assert_eq!(say(&i), ["Mia can send you Ancient Rings (2 KB)."]);
        // Not now.
        i.decline(&key, 106);
        assert_eq!(say(&i), ["You said not now to Ancient Rings from Mia."]);
        // The sender takes it back: nothing to get or undo, so it reads as not shared.
        assert!(i.withdrawn("crew", "mia", &sha(1)));
        assert_eq!(say(&i), ["Ancient Rings isn't on any mod site. Mia hasn't shared it yet."]);
    }

    #[test]
    fn a_withdrawn_offer_does_not_take_back_a_jar_that_is_here() {
        let inst = copy_with("withdrawn", &[("ancient-rings.jar", 1200)]);
        let (mut i, _) = got_inbox();
        assert!(!i.withdrawn("crew", "mia", &sha(1)), "a jar already here stays here");
        assert!(lines_with_jars(&jar_follow(), Some(&inst), &i, 105, true, "Mia").is_empty());
    }

    #[test]
    fn the_old_line_never_names_a_jar_that_is_here() {
        // No sync service for files: one old line, but only for what is missing.
        let f = FollowedRecipe { left_out: vec!["mine.jar".into(), "other.jar".into()], ..jar_follow() };
        let none = crate::jarshare::inbox::Inbox::default();
        let scanned = Instance { addons: vec![addon(0, 0, "mine")], ..copy_with("old", &[]) };
        assert_eq!(left_out_view(&f, Some(&scanned), true, &none, 105, false), LeftOut::Old(vec!["other.jar".into()]));
        assert_eq!(left_out_view(&f, None, false, &none, 105, false), LeftOut::Old(vec!["mine.jar".into(), "other.jar".into()]));
    }

    #[test]
    fn with_no_copy_an_offer_waits_and_nothing_is_here() {
        let i = inbox_with(crate::jarshare::inbox::test_offer("mia", "crew", &sha(1), 1));
        let LeftOut::Rows(rows) = left_out_view(&jar_follow(), None, false, &i, 105, true) else { panic!("rows") };
        assert_eq!(rows[0].state, JarState::NeedsCopy);
    }

    #[test]
    fn several_of_each_are_listed_and_long_lists_are_cut() {
        let mut f = FollowedRecipe { left_out: vec!["a.jar".into(), "b.jar".into()], ..Default::default() };
        let missing = [cf(1), cf(2), cf(3), cf(4), cf(5)];
        applied(&mut f, &code(missing.to_vec()), &missing);
        set_names(&mut f, &named(&[("cf:1", "A"), ("cf:2", "B"), ("cf:3", "C")]));
        assert_eq!(
            lines(&f, "Mia"),
            [
                "Hopper couldn't download A, B, C and 2 more just now. It tries again by itself.",
                "a.jar and b.jar aren't on any mod site, so Hopper can't download them. Ask Mia to send them.",
            ]
        );
    }

    #[test]
    fn a_lookup_that_fails_leaves_the_plain_wording_not_empty_text() {
        let mut f = FollowedRecipe::default();
        applied(&mut f, &code(vec![cf(51), mr("AbCd1234")]), &[cf(51), mr("AbCd1234")]);
        assert_eq!(unnamed(&f), [cf(51), mr("AbCd1234")]);
        // The sites didn't answer, or answered with a blank name.
        assert!(!set_names(&mut f, &HashMap::new()));
        assert!(!set_names(&mut f, &named(&[("cf:51", "  ")])));
        assert_eq!(
            lines(&f, "Mia"),
            ["Hopper couldn't download a CurseForge mod (file 51) and a Modrinth mod (version AbCd1234) just now. It tries again by itself."]
        );
        // One site answered: that row is named, the other keeps its wording.
        assert!(set_names(&mut f, &named(&[("mr:AbCd1234", "Lithium")])));
        assert_eq!(lines(&f, "Mia"), ["Hopper couldn't download a CurseForge mod (file 51) and Lithium just now. It tries again by itself."]);
        assert_eq!(unnamed(&f), [cf(51)], "only the unnamed row is asked about again");
    }

    #[test]
    fn the_sharers_next_code_keeps_a_failed_row_and_its_name() {
        let mut f = FollowedRecipe { left_out: vec!["old-hand.jar".into()], ..Default::default() };
        applied(&mut f, &code(vec![cf(11), cf(51)]), &[cf(51)]);
        set_names(&mut f, &named(&[("cf:51", "Sodium")]));
        // A newer code that still has file 51, and names another hand-added jar.
        sharer_said(&mut f, &code(vec![cf(11), cf(51), cf(61)]), &["new-hand.jar".into()]);
        assert_eq!(f.failed, [Failed { entry: cf(51), name: "Sodium".into() }], "the reason is still there");
        assert_eq!(f.left_out, ["new-hand.jar"], "what the sharer said is theirs to replace");
        // The pack dropped that file (a newer one of the mod, or the mod went).
        sharer_said(&mut f, &code(vec![cf(11), cf(52)]), &[]);
        assert!(f.failed.is_empty() && f.left_out.is_empty(), "{f:?}");
    }

    #[test]
    fn a_code_that_does_not_read_drops_nothing() {
        let mut f = FollowedRecipe::default();
        applied(&mut f, &code(vec![cf(51)]), &[cf(51)]);
        sharer_said(&mut f, "not a code", &[]);
        assert_eq!(f.failed.len(), 1);
    }

    #[test]
    fn a_row_goes_once_its_file_is_here_and_a_missing_one_stays() {
        let mut f = FollowedRecipe { left_out: vec!["Hand Mod".into(), "other.jar".into()], ..Default::default() };
        applied(&mut f, &code(vec![cf(51), cf(61)]), &[cf(51), cf(61)]);
        // A later read fetched file 51, and the player put "Hand Mod" in.
        let inst = Instance { addons: vec![addon(5, 51, "Sodium"), addon(0, 0, "hand mod")], ..Default::default() };
        assert_eq!(lines_for(&f, Some(&inst), "Mia").len(), 2);
        assert!(lines_for(&f, Some(&inst), "Mia")[0].contains("file 61") && !lines_for(&f, Some(&inst), "Mia")[0].contains("file 51"));
        assert!(drop_here(&mut f, &inst));
        assert_eq!(f.failed, [Failed { entry: cf(61), name: String::new() }]);
        assert_eq!(f.left_out, ["other.jar"]);
        assert!(!drop_here(&mut f, &inst), "nothing more to take off");
        // The same arrives through the sharer's next code plus the folder.
        sharer_said(&mut f, &code(vec![cf(51), cf(61)]), &["other.jar".into()]);
        drop_here(&mut f, &Instance { addons: vec![addon(6, 61, "Lithium"), addon(0, 0, "other")], ..Default::default() });
        assert!(lines(&f, "Mia").is_empty(), "{f:?}");
    }

    #[test]
    fn the_same_reason_again_makes_no_second_row() {
        let mut f = FollowedRecipe::default();
        let c = code(vec![cf(51), mr("v1")]);
        applied(&mut f, &c, &[cf(51), mr("v1")]);
        set_names(&mut f, &named(&[("cf:51", "Sodium")]));
        // It failed again, switched off this time: one row, the name kept.
        applied(&mut f, &c, &[Entry::CurseFile { file: 51, enabled: false }, mr("v1")]);
        sharer_said(&mut f, &c, &["a.jar".into(), "A.JAR".into(), "a.jar".into()]);
        sharer_said(&mut f, &c, &["a.jar".into()]);
        assert_eq!(f.failed.len(), 2);
        assert_eq!(f.failed[0], Failed { entry: Entry::CurseFile { file: 51, enabled: false }, name: "Sodium".into() });
        assert_eq!(f.left_out, ["a.jar"]);
    }

    #[test]
    fn an_apply_where_the_file_came_in_takes_its_row_off() {
        let mut f = FollowedRecipe::default();
        let c = code(vec![cf(51), cf(61)]);
        applied(&mut f, &c, &[cf(51), cf(61)]);
        applied(&mut f, &c, &[cf(61)]);
        assert_eq!(f.failed, [Failed { entry: cf(61), name: String::new() }]);
    }

    #[test]
    fn rows_from_before_are_read_as_failed_downloads() {
        // 0.89.1 kept a failed download in `left_out`, in these words.
        let mut f = FollowedRecipe {
            left_out: vec!["a CurseForge mod (file 51)".into(), "a Modrinth mod (version AbCd1234)".into(), "my-own-mod.jar".into()],
            ..Default::default()
        };
        assert_eq!(hand_added(&f), ["my-own-mod.jar"], "a failed download here isn't passed on as a hand-added jar");
        assert_eq!(unnamed(&f), [cf(51), mr("AbCd1234")]);
        assert_eq!(lines(&f, "Mia").len(), 2);
        assert!(lines(&f, "Mia")[0].starts_with("Hopper couldn't download a CurseForge mod (file 51) and a Modrinth mod"));
        assert!(set_names(&mut f, &named(&[("cf:51", "Sodium")])));
        assert_eq!(f.left_out, ["my-own-mod.jar"]);
        assert_eq!(f.failed[0].says(), "Sodium");
    }

    #[test]
    fn a_mod_from_a_link_is_named_without_a_lookup() {
        let pin = crate::sources::carry::Pin {
            source: crate::sources::ModSource { kind: crate::sources::Kind::GitHub, publisher: "owner/EZActions".into(), url: "https://github.com/owner/EZActions".into(), ..Default::default() },
            file: "ezactions-1.2.jar".into(),
        };
        let e = Entry::Source { pin, enabled: true };
        let mut f = FollowedRecipe::default();
        applied(&mut f, &code(vec![e.clone()]), &[e]);
        assert!(unnamed(&f).is_empty());
        assert_eq!(lines(&f, "Mia"), ["Hopper couldn't download EZActions just now. It tries again by itself."]);
    }

    #[test]
    fn the_follow_record_reads_without_the_new_list_and_writes_it_back() {
        let old: FollowedRecipe = serde_json::from_str(r#"{"peer_id":"aa","left_out":["x.jar"]}"#).unwrap();
        assert!(old.failed.is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("failed"), "nothing new in a file that has none");
        let mut f = old;
        applied(&mut f, &code(vec![cf(51)]), &[cf(51)]);
        let back: FollowedRecipe = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(back, f);
    }
}
