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
//! - the updater's resulting text otherwise (Mine, Both, a merge), so every
//!   friend writes that same text.
//!
//! The player's own preference files (keybinds, video, minimap, JEI layout:
//! [`player_own`]) never travel: each PC keeps its own defaults for them.
//! Older Hoppers ignore the picks (unknown field) and keep their defaults.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The most one file's text may be to travel. Settings files and scripts are
/// far smaller; a bigger one keeps each PC's own default.
pub const MAX_FILE: usize = 48 * 1024;

/// The most all of an update's texts may be together. A packet is deflated
/// and split into parts under the relay's cap (`synccore::wire`), and the
/// record is sent again in checkpoints, so this stays a small share of a
/// sender's room at the relay.
pub const MAX_TOTAL: usize = 192 * 1024;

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
    /// Path -> the updater's resulting text, where that isn't the pack's copy.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    /// Decided files whose result couldn't travel (too big, not text): each
    /// PC keeps its own default for them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
}

impl PackPicks {
    pub fn is_empty(&self) -> bool {
        !self.sent && self.files.is_empty() && self.left.is_empty()
    }

    /// The bytes in all texts.
    fn total(&self) -> usize {
        self.files.values().map(String::len).sum()
    }

    /// Adds the updater's resulting `bytes` of `rel`. A file that isn't
    /// text, is too big, or would go over [`MAX_TOTAL`] is left to each PC.
    pub fn add(&mut self, rel: &str, bytes: &[u8]) {
        if !travels(rel) {
            return;
        }
        match std::str::from_utf8(bytes) {
            Ok(t) if t.len() <= MAX_FILE && self.total() + t.len() <= MAX_TOTAL => {
                self.files.insert(rel.to_string(), t.to_string());
            }
            _ => {
                if !self.left.iter().any(|l| l == rel) {
                    self.left.push(rel.to_string());
                }
            }
        }
    }

    /// What a friend's PC does with `rel`, a file this update changes there
    /// in a way their own defaults would decide (both changed it, or a
    /// merge).
    pub fn follow(&self, rel: &str) -> Follow {
        if player_own(rel) || !self.sent || self.left.iter().any(|l| l == rel) {
            return Follow::Own;
        }
        match self.files.get(rel) {
            Some(t) if travels(rel) => Follow::Write(t.clone()),
            Some(_) => Follow::Own,
            None => Follow::Pack,
        }
    }
}

/// What a friend's PC does with one decided file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Follow {
    /// The pack's copy, like the updater.
    Pack,
    /// The updater's text.
    Write(String),
    /// This PC's own default (its preference file, or nothing travelled).
    Own,
}

/// Settings files of client-only mods whose names don't say so: video
/// (Sodium and its forks, shader loaders), minimaps, JEI's layout.
const CLIENT_FILES: [&str; 10] = [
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

    #[test]
    fn big_or_binary_files_are_left_to_each_pc() {
        let mut p = PackPicks { sent: true, ..Default::default() };
        p.add("config/a.toml", b"a = 1\n");
        p.add("config/big.toml", &vec![b'x'; MAX_FILE + 1]);
        p.add("config/bin.dat", &[0xff, 0xfe, 0x00]);
        p.add("options.txt", b"fov:90");
        assert_eq!(p.files.len(), 1);
        assert_eq!(p.left, vec!["config/big.toml".to_string(), "config/bin.dat".to_string()]);
        assert_eq!(p.follow("config/a.toml"), Follow::Write("a = 1\n".into()));
        assert_eq!(p.follow("config/big.toml"), Follow::Own);
        assert_eq!(p.follow("config/other.toml"), Follow::Pack);
        assert_eq!(p.follow("options.txt"), Follow::Own);
    }

    #[test]
    fn the_total_is_capped() {
        let mut p = PackPicks { sent: true, ..Default::default() };
        let text = vec![b'x'; MAX_FILE];
        for i in 0..(MAX_TOTAL / MAX_FILE + 2) {
            p.add(&format!("config/f{i}.toml"), &text);
        }
        assert!(p.files.values().map(String::len).sum::<usize>() <= MAX_TOTAL);
        assert!(!p.left.is_empty());
    }

    #[test]
    fn a_record_from_an_older_hopper_keeps_each_pcs_defaults() {
        let p = PackPicks::default();
        assert!(p.is_empty());
        assert_eq!(p.follow("config/reliquary-common.toml"), Follow::Own);
    }

    #[test]
    fn picks_read_back_and_unknown_fields_are_ignored() {
        let mut p = PackPicks { sent: true, ..Default::default() };
        p.add("config/a.toml", b"a = 1\n");
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<PackPicks>(&json).unwrap(), p);
        let newer = r#"{"sent":true,"files":{"config/a.toml":"a = 1\n"},"later":[1,2]}"#;
        assert_eq!(serde_json::from_str::<PackPicks>(newer).unwrap(), p);
        assert_eq!(serde_json::to_string(&PackPicks::default()).unwrap(), "{}");
    }
}
