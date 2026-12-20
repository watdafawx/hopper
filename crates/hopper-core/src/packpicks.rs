//! A group pack update's per-file picks, as they travel with its record
//! (`design/sync-rewrite.md` §6), so every member ends with the same files.
//!
//! The updater's picks are carried as results, not as choices: a friend's
//! files may differ from the updater's before the update, so "Mine" means
//! nothing on their PC. For a file the update decided (both changed it, or
//! the pack's change was merged in) the record carries:
//!
//! - nothing, when the updater ended with the pack's copy: every friend takes
//!   the pack's copy too;
//! - what differs from the pack's copy otherwise (Mine, Both, a merge): a
//!   line [`Patch`] on the pack's new copy, which every PC has in the same
//!   zip, so an edit in a big file costs a few lines;
//! - only a short hash of the result when the patch doesn't fit (too big, not
//!   text, over the total): a friend whose file already reads the same keeps
//!   it, which is the usual case, as group members start from the same files.
//!
//! The player's own preference files (keybinds, video, minimap, JEI layout:
//! [`player_own`]) never travel: each PC keeps its own defaults for them.
//! Older Hoppers ignore the picks (unknown field) and keep their defaults.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The most one file's patch may be to travel. Settings files and scripts
/// are far smaller; a bigger one travels as a hash.
pub const MAX_FILE: usize = 48 * 1024;

/// The most all of an update's patches may be together. A packet is deflated
/// and split into parts under the relay's cap (`synccore::wire`), and the
/// record is sent again in checkpoints, so this stays a small share of a
/// sender's room at the relay.
pub const MAX_TOTAL: usize = 192 * 1024;

/// A file bigger than this isn't compared line by line.
const MAX_COMPARED: usize = 2 * 1024 * 1024;

/// Top folders a picked file may be written to on a friend's PC.
const FOLDERS: [&str; 6] = ["config/", "defaultconfigs/", "kubejs/", "scripts/", "global_packs/", "datapacks/"];

/// The updater's results for the files a pack update decided.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackPicks {
    /// Set by a Hopper that sends picks: every decided file not listed in
    /// `files` or `left` ends as the pack's copy on every PC.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sent: bool,
    /// The updater's update left files the pack dropped in place (a quick
    /// update doesn't know them), so friends leave theirs too.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dropped_stay: bool,
    /// Path -> the updater's result as a patch on the pack's new copy, where
    /// it isn't that copy.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, Patch>,
    /// Decided files whose patch didn't travel (too big, not text, over the
    /// total) -> a hash of the updater's result ([`hash`]; empty when it
    /// couldn't be read). A PC whose file has that hash keeps it; any other
    /// keeps its own default.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub left: BTreeMap<String, String>,
}

/// The short hash a file's result travels as when its text doesn't.
pub fn hash(bytes: &[u8]) -> String {
    let mut h = sha1_smol::Sha1::from(bytes).hexdigest();
    h.truncate(16);
    h
}

impl PackPicks {
    pub fn is_empty(&self) -> bool {
        !self.sent && self.files.is_empty() && self.left.is_empty()
    }

    /// Adds the updater's results. The player's real changes go first, then
    /// files that only a mod wrote out again (spacing, comments), the
    /// smallest patch first. One that isn't text, is too big, or would go
    /// over [`MAX_TOTAL`] travels as its hash only.
    pub fn add_all(&mut self, results: Vec<Picked>) {
        let mut room = MAX_TOTAL.saturating_sub(self.files.values().map(Patch::size).sum());
        let mut fits = Vec::new();
        for r in results.into_iter().filter(|r| !player_own(&r.rel)) {
            let Some(bytes) = r.bytes else {
                self.left.insert(r.rel, String::new());
                continue;
            };
            if bytes == r.pack {
                continue;
            }
            let patch = travels(&r.rel).then(|| Patch::of(&r.pack, &bytes)).flatten().filter(|p| p.size() <= MAX_FILE);
            match patch {
                Some(p) => {
                    let only_form = crate::packdiff::edited(&r.rel, None, &bytes, &r.pack) == crate::packdiff::Edited::NoDiff;
                    fits.push((only_form, p.size(), r.rel, p));
                }
                None => {
                    self.left.insert(r.rel, hash(&bytes));
                }
            }
        }
        fits.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
        for (_, size, rel, p) in fits {
            if size <= room {
                room -= size;
                self.files.insert(rel, p);
            } else {
                self.left.insert(rel, p.hash);
            }
        }
    }

    /// What a friend's PC does with `rel`, a file this update changes there
    /// in a way their own defaults would decide (both changed it, or a
    /// merge). `mine`: this PC's file as it is now.
    pub fn follow(&self, rel: &str, mine: Option<&[u8]>) -> Follow {
        if player_own(rel) || !self.sent {
            return Follow::Own;
        }
        if let Some(h) = self.left.get(rel) {
            return if !h.is_empty() && mine.is_some_and(|b| hash(b) == *h) { Follow::Keep } else { Follow::Own };
        }
        match self.files.get(rel) {
            Some(_) if travels(rel) => Follow::Write,
            Some(_) => Follow::Own,
            None => Follow::Pack,
        }
    }
}

/// One file the update decided, for [`PackPicks::add_all`].
pub struct Picked {
    pub rel: String,
    /// What the updater ended with. None: it couldn't be read.
    pub bytes: Option<Vec<u8>>,
    /// The pack's new copy (empty when the new version has none).
    pub pack: Vec<u8>,
}

/// A file's text as changes to the pack's copy of it, line by line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Patch {
    ops: Vec<Op>,
    /// [`hash`] of the result: a PC that gets anything else doesn't write it.
    hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum Op {
    /// Keep this many of the pack's lines, or leave out this many (negative).
    Lines(i64),
    /// Text that isn't in the pack's copy.
    Text(String),
}

/// The lines of the pack's copy, with their endings. Not text: none.
fn lines(pack: &[u8]) -> Vec<&str> {
    std::str::from_utf8(pack).unwrap_or_default().split_inclusive('\n').collect()
}

impl Patch {
    /// None when `result` isn't text or is too big to compare.
    pub fn of(pack: &[u8], result: &[u8]) -> Option<Patch> {
        if pack.len().max(result.len()) > MAX_COMPARED {
            return None;
        }
        let text = std::str::from_utf8(result).ok()?;
        let (old, new) = (lines(pack), text.split_inclusive('\n').collect::<Vec<_>>());
        // Two files with little in common: a rough answer is still right.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        let mut ops = Vec::new();
        for d in similar::capture_diff_slices_deadline(similar::Algorithm::Myers, &old, &new, Some(until)) {
            let (tag, o, n) = d.as_tag_tuple();
            if tag == similar::DiffTag::Equal {
                ops.push(Op::Lines(o.len() as i64));
                continue;
            }
            if !o.is_empty() {
                ops.push(Op::Lines(-(o.len() as i64)));
            }
            if !n.is_empty() {
                ops.push(Op::Text(new[n].concat()));
            }
        }
        Some(Patch { ops, hash: hash(result) })
    }

    /// The updater's result from this PC's `pack` copy. None when it doesn't
    /// come out as it was on the updater's PC.
    pub fn apply(&self, pack: &[u8]) -> Option<Vec<u8>> {
        let old = lines(pack);
        let (mut at, mut out) = (0usize, String::new());
        for op in &self.ops {
            match op {
                Op::Text(t) => out.push_str(t),
                Op::Lines(n) => {
                    let end = at.checked_add(usize::try_from(n.unsigned_abs()).ok()?)?;
                    let part = old.get(at..end)?;
                    if *n > 0 {
                        out.extend(part.iter().copied());
                    }
                    at = end;
                }
            }
        }
        (hash(out.as_bytes()) == self.hash).then(|| out.into_bytes())
    }

    /// About what it takes in a packet.
    fn size(&self) -> usize {
        self.ops.iter().map(|o| if let Op::Text(t) = o { t.len() + 3 } else { 6 }).sum::<usize>() + 32
    }
}

/// What a friend's PC does with one decided file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Follow {
    /// The pack's copy, like the updater.
    Pack,
    /// The updater's text ([`PackPicks::files`]).
    Write,
    /// This PC's file as it is: it already reads like the updater's.
    Keep,
    /// This PC's own default (its preference file, or nothing travelled).
    Own,
}

/// Settings files of client-only mods whose names don't say so: video
/// (Sodium and its forks, shader loaders), minimaps, JEI's layout.
const CLIENT_FILES: [&str; 11] = [
    "sodium-options",
    "sodium-extra-options",
    "embeddium-options",
    "rubidium-options",
    "iris.properties",
    "oculus.properties",
    "xaerominimap",
    "xaeroworldmap",
    "config/journeymap/",
    "config/jei/",
    // NeoForge's own: this PC's window size.
    "config/fml.toml",
];

/// A file that stays each player's own in a group pack update: Minecraft's
/// own options and server list, settings only the game on this PC reads
/// (`-client` files and client-only mods: video, HUD, JEI layout),
/// keybinds, minimaps and waypoints.
pub fn player_own(rel: &str) -> bool {
    let r = rel.replace('\\', "/");
    let name = r.rsplit('/').next().unwrap_or(&r);
    let low = r.to_ascii_lowercase();
    crate::packdiff::keep_local(&r)
        || crate::packdiff::keep_local(name)
        || crate::configindex::side_of(&r) == crate::configindex::Side::Client
        || crate::configsync::personal_file(&r)
        || CLIENT_FILES.iter().any(|c| low.contains(c))
}

/// What even "Wipe my changes" leaves: keybinds, video settings, the server
/// list, minimaps and waypoints. Narrower than [`player_own`]: a mod's
/// `-client` settings are settings, and a wipe is for those.
pub fn survives_wipe(rel: &str) -> bool {
    let r = rel.replace('\\', "/");
    let name = r.rsplit('/').next().unwrap_or(&r);
    let low = r.to_ascii_lowercase();
    crate::packdiff::keep_local(&r)
        || crate::packdiff::keep_local(name)
        || crate::configsync::personal_file(&r)
        || CLIENT_FILES.iter().any(|c| low.contains(c))
}

/// Whether a file may be carried and written on a friend's PC: a plain
/// relative path in a folder of settings or pack content, never mods or
/// anything else that runs, and not the player's own.
pub fn travels(rel: &str) -> bool {
    crate::configdiff::safe_rel(rel)
        && !rel.contains('\\')
        && FOLDERS.iter().any(|f| rel.starts_with(f))
        && !player_own(rel)
        && !rel.to_ascii_lowercase().ends_with(".jar")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preference_files_stay_each_players() {
        for rel in [
            "options.txt",
            "optionsof.txt",
            "servers.dat",
            "config/jei/jei-client.ini",
            "config/sodium-options.json",
            "config/xaero/minimap/settings.txt",
            "config/controlling.toml",
            "config/journeymap/data/x.json",
            "config/create-client.toml",
        ] {
            let own = player_own(rel) || !travels(rel);
            assert!(own, "{rel} must stay on each PC");
        }
        for rel in ["config/reliquary-common.toml", "kubejs/server_scripts/mods/Oritech/tags.js", "defaultconfigs/ftbchunks-world.snbt"] {
            assert!(travels(rel), "{rel} travels");
        }
    }

    #[test]
    fn unsafe_or_runnable_paths_never_travel() {
        for rel in ["../config/x.toml", "/etc/x", "C:/x.toml", "mods/x.jar", "config\\x.toml", "kubejs/x.jar", "config//x.toml", "saves/w/level.dat"] {
            assert!(!travels(rel), "{rel}");
        }
    }

    fn of(files: &[(&str, &[u8])]) -> PackPicks {
        let mut p = PackPicks { sent: true, ..Default::default() };
        p.add_all(files.iter().map(|(r, b)| Picked { rel: r.to_string(), bytes: Some(b.to_vec()), pack: Vec::new() }).collect());
        p
    }

    #[test]
    fn big_or_binary_files_travel_as_a_hash() {
        let big = vec![b'x'; MAX_FILE + 1];
        let bin: &[u8] = &[0xff, 0xfe, 0x00];
        let p = of(&[("config/a.toml", b"a = 1\n"), ("config/big.toml", &big), ("config/bin.dat", bin), ("options.txt", b"fov:90")]);
        assert_eq!(p.files.len(), 1);
        assert_eq!(p.left.keys().collect::<Vec<_>>(), ["config/big.toml", "config/bin.dat"]);
        assert_eq!(p.follow("config/a.toml", None), Follow::Write);
        assert_eq!(p.files["config/a.toml"].apply(b"").as_deref(), Some(&b"a = 1\n"[..]));
        // A friend whose big file already reads like the updater's keeps it;
        // one whose file differs keeps their own default.
        assert_eq!(p.follow("config/big.toml", Some(&big)), Follow::Keep);
        assert_eq!(p.follow("config/big.toml", Some(b"other")), Follow::Own);
        assert_eq!(p.follow("config/big.toml", None), Follow::Own);
        assert_eq!(p.follow("config/bin.dat", Some(bin)), Follow::Keep);
        assert_eq!(p.follow("config/other.toml", None), Follow::Pack);
        assert_eq!(p.follow("options.txt", Some(b"fov:90")), Follow::Own);
    }

    fn picked(rel: &str, text: &str, pack: &str) -> Picked {
        Picked { rel: rel.into(), bytes: Some(text.as_bytes().to_vec()), pack: pack.as_bytes().to_vec() }
    }

    #[test]
    fn real_changes_go_first_and_the_total_is_capped() {
        // Files a mod only wrote out again, with other comments.
        let mut files: Vec<Picked> = (0..(MAX_TOTAL / (MAX_FILE / 2) + 2))
            .map(|i| picked(&format!("config/a{i}.toml"), &format!("# {}\nx = 1\n", "c".repeat(MAX_FILE / 2)), "x = 1\n"))
            .collect();
        // A bigger one the player really changed, named last.
        let edit = format!("x = \"{}\"\n", "y".repeat(MAX_FILE - 100));
        files.push(picked("config/z.toml", &edit, "x = 1\n"));
        let mut p = PackPicks { sent: true, ..Default::default() };
        p.add_all(files);
        assert!(p.files.values().map(Patch::size).sum::<usize>() <= MAX_TOTAL);
        assert!(p.files.contains_key("config/z.toml"));
        assert!(!p.left.is_empty());
        assert!(p.left.values().all(|h| h.len() == 16));
    }

    /// One changed line in a file far over the room travels as that line.
    #[test]
    fn an_edit_in_a_big_file_travels_as_a_few_lines() {
        let pack: String = (0..20_000).map(|i| format!("key{i} = {i}\r\n")).collect();
        let mine = pack.replace("key500 = 500\r\n", "key500 = 7\r\n") + "last = 1";
        assert!(mine.len() > MAX_TOTAL);
        let mut p = PackPicks { sent: true, ..Default::default() };
        p.add_all(vec![picked("config/big.toml", &mine, &pack), picked("config/same.toml", &pack, &pack)]);
        assert!(p.left.is_empty());
        assert_eq!(p.files.keys().collect::<Vec<_>>(), ["config/big.toml"], "a file that is the pack's isn't sent");
        let patch = &p.files["config/big.toml"];
        assert!(patch.size() < 200);
        assert_eq!(patch.apply(pack.as_bytes()).as_deref(), Some(mine.as_bytes()));
        // Another copy of the pack's file, or a made-up patch: nothing is written.
        assert_eq!(patch.apply(b"other\n"), None);
        assert_eq!(patch.apply(pack.replace("key3 =", "key3  =").as_bytes()), None);
        let bad: Patch = serde_json::from_str(r#"{"ops":[-9223372036854775808,5],"hash":""}"#).unwrap();
        assert_eq!(bad.apply(b"a\n"), None);
    }

    #[test]
    fn an_unreadable_result_keeps_each_pcs_default() {
        let mut p = PackPicks { sent: true, ..Default::default() };
        p.add_all(vec![Picked { rel: "config/gone.toml".into(), bytes: None, pack: Vec::new() }]);
        assert_eq!(p.follow("config/gone.toml", Some(b"")), Follow::Own);
    }

    #[test]
    fn a_record_from_an_older_hopper_keeps_each_pcs_defaults() {
        let p = PackPicks::default();
        assert!(p.is_empty());
        assert_eq!(p.follow("config/reliquary-common.toml", None), Follow::Own);
    }

    #[test]
    fn picks_read_back_and_unknown_fields_are_ignored() {
        let p = of(&[("config/a.toml", b"a = 1\n")]);
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<PackPicks>(&json).unwrap(), p);
        let newer = json.replacen('{', r#"{"later":[1,2],"#, 1);
        assert_eq!(serde_json::from_str::<PackPicks>(&newer).unwrap(), p);
        assert_eq!(serde_json::to_string(&PackPicks::default()).unwrap(), "{}");
    }
}
