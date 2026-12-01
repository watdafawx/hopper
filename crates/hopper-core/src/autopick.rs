//! The Minecraft version and mod system a NEW game or server starts with.
//!
//! The newest Minecraft is rarely the one with the mods: when a release is
//! out, most mods need weeks to follow. So the pick is the newest release
//! that has at least half as many Modrinth mods as the best one, with
//! NeoForge as the mod system (then Fabric, Forge, Quilt when NeoForge has
//! nothing). Both apps read the same pick, so a new game and a new server
//! start from the same place.
//!
//! The counts come from Modrinth's search (`limit=0`: only the total comes
//! back), cached for a week. Offline or on any failure the pick is the
//! usual one (1.21.1 with NeoForge) and nobody sees an error.

use crate::cf::{self, Loader};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Used when nothing could be checked.
pub const FALLBACK_MC: &str = "1.21.1";
pub const FALLBACK_LOADER: &str = "neoforge";

/// The newest releases looked at, plus the anchors below.
const NEWEST: usize = 8;
/// Versions most packs are made for: always looked at, however old.
const ANCHORS: [&str; 2] = ["1.21.1", "1.20.1"];
/// Mod systems in the order they are tried.
const CHAIN: [Loader; 4] = [Loader::NeoForge, Loader::Fabric, Loader::Forge, Loader::Quilt];
/// Mod counts move slowly.
const TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// A slow Modrinth never holds a dialog: past this the usual pick is used.
const FETCH_LIMIT: Duration = Duration::from_secs(12);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoPick {
    /// Minecraft version, like "1.21.1".
    pub mc: String,
    /// Mod system id: "neoforge", "fabric", "forge" or "quilt".
    pub loader: String,
    /// The newest Minecraft release (what Hopper used to pick).
    pub newest: String,
    /// False when nothing could be checked and this is the usual pick.
    pub checked: bool,
    /// Releases that were looked at and have far fewer mods than the pick.
    pub few: Vec<String>,
}

impl AutoPick {
    fn usual(newest: &str) -> Self {
        Self {
            mc: FALLBACK_MC.to_string(),
            loader: FALLBACK_LOADER.to_string(),
            newest: newest.to_string(),
            checked: false,
            few: Vec::new(),
        }
    }

    /// "Minecraft 1.21.1 with NeoForge".
    pub fn line(&self) -> String {
        format!("Minecraft {} with {}", self.mc, loader_label(&self.loader))
    }

    /// One short sentence on why, in plain words.
    pub fn why(&self) -> String {
        if !self.checked {
            return "Could not check which mods work, so this is the usual pick.".to_string();
        }
        if self.loader != FALLBACK_LOADER {
            return format!("NeoForge could not be used here, so Hopper picked {}.", loader_label(&self.loader));
        }
        if !self.newest.is_empty() && self.newest != self.mc {
            return format!(
                "The newest Minecraft that most mods work with. The very newest ({}) has fewer mods so far.",
                self.newest
            );
        }
        "The newest Minecraft, and most mods work with it.".to_string()
    }
}

/// The mod system's id as the loader lists and Modrinth write it.
fn loader_id(l: Loader) -> &'static str {
    match l {
        Loader::NeoForge => "neoforge",
        Loader::Fabric => "fabric",
        Loader::Forge => "forge",
        Loader::Quilt => "quilt",
        Loader::Any => "",
    }
}

pub fn loader_label(id: &str) -> &'static str {
    match id {
        "neoforge" => "NeoForge",
        "fabric" => "Fabric",
        "forge" => "Forge",
        "quilt" => "Quilt",
        _ => "no mods",
    }
}

/// A release id: digits and dots. Snapshots ("24w14a"), pre-releases and
/// release candidates ("1.21-pre1", "1.21-rc1") are never picked.
fn is_release(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// The versions worth counting: the newest few releases and the anchors,
/// newest first. `releases` is newest first.
pub fn candidates(releases: &[String]) -> Vec<String> {
    let rel: Vec<&String> = releases.iter().filter(|r| is_release(r)).collect();
    rel.iter()
        .enumerate()
        .filter(|(i, r)| *i < NEWEST || ANCHORS.contains(&r.as_str()))
        .map(|(_, r)| (*r).clone())
        .collect()
}

/// The pick from the counts, or None when no mod system has a single
/// counted release with a build. `counts` is the number of mods for a mod
/// system and Minecraft version (None: unknown); `has_build` says whether
/// that mod system has a build for that version. `releases` is newest first.
pub fn try_pick(
    releases: &[String],
    counts: &dyn Fn(Loader, &str) -> Option<u64>,
    has_build: &dyn Fn(Loader, &str) -> bool,
) -> Option<AutoPick> {
    let newest = releases.iter().find(|r| is_release(r)).cloned().unwrap_or_default();
    let cands = candidates(releases);
    for loader in CHAIN {
        // Newest first, with a count.
        let scored: Vec<(&String, u64)> = cands
            .iter()
            .filter_map(|mc| counts(loader, mc).filter(|c| *c > 0).map(|c| (mc, c)))
            .collect();
        // The best count among versions the mod system has a build for.
        let mut by_count: Vec<&(&String, u64)> = scored.iter().collect();
        by_count.sort_by(|a, b| b.1.cmp(&a.1));
        let Some(best) = by_count.into_iter().find(|(mc, _)| has_build(loader, mc)).map(|(_, c)| *c) else {
            continue;
        };
        // The newest with at least half of it. `best` itself passes.
        let Some((mc, _)) = scored.iter().find(|(mc, c)| c * 2 >= best && has_build(loader, mc)) else {
            continue;
        };
        let few = scored.iter().filter(|(_, c)| c * 2 < best).map(|(m, _)| (*m).clone()).collect();
        return Some(AutoPick {
            mc: (*mc).clone(),
            loader: loader_id(loader).to_string(),
            newest,
            checked: true,
            few,
        });
    }
    None
}

/// `try_pick`, or the usual pick when nothing could be checked.
pub fn pick(
    releases: &[String],
    counts: &dyn Fn(Loader, &str) -> Option<u64>,
    has_build: &dyn Fn(Loader, &str) -> bool,
) -> AutoPick {
    try_pick(releases, counts, has_build).unwrap_or_else(|| {
        AutoPick::usual(releases.iter().find(|r| is_release(r)).map_or("", String::as_str))
    })
}

// ---- cache ------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Cached {
    fetched_at: u64,
    pick: AutoPick,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn cache_path() -> Option<PathBuf> {
    crate::paths::dirs().map(|d| d.cache_dir().join("autopick.json"))
}

fn read_cache(path: &Path) -> Option<Cached> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_cache(path: &Path, pick: &AutoPick, now: u64) {
    let c = Cached { fetched_at: now, pick: pick.clone() };
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(b) = serde_json::to_vec(&c) {
        let _ = std::fs::write(path, b);
    }
}

fn is_fresh(fetched_at: u64, now: u64) -> bool {
    now.saturating_sub(fetched_at) < TTL.as_secs()
}

/// What `auto_pick` would answer without the network: a cached pick of
/// any age, if there is one.
pub fn cached() -> Option<AutoPick> {
    read_cache(&cache_path()?).map(|c| c.pick).filter(|p| p.checked)
}

/// The pick for a new game or server. Blocks while it fetches (a dozen
/// small requests at most, capped), so call it off the UI thread. A fresh
/// cache answers at once; a failed fetch falls back to the stale cache,
/// then to the usual pick.
pub fn auto_pick() -> AutoPick {
    let path = cache_path();
    let now = now_secs();
    let old = path.as_deref().and_then(read_cache).filter(|c| c.pick.checked);
    if let Some(c) = &old
        && is_fresh(c.fetched_at, now)
    {
        return c.pick.clone();
    }
    match fetch_capped(path, now) {
        Some(p) => p,
        None => old.map(|c| c.pick).unwrap_or_else(|| AutoPick::usual("")),
    }
}

/// `fetch` on its own thread, given up on after `FETCH_LIMIT`. A slow
/// answer still lands in the cache (the thread writes it), so the next
/// dialog starts from it.
fn fetch_capped(path: Option<PathBuf>, now: u64) -> Option<AutoPick> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let p = fetch();
        if let (Some(p), Some(path)) = (&p, &path) {
            write_cache(path, p, now);
        }
        let _ = tx.send(p);
    });
    rx.recv_timeout(FETCH_LIMIT).ok().flatten()
}

fn fetch() -> Option<AutoPick> {
    let releases = crate::hosting::create::release_versions().ok()?;
    let cands = candidates(&releases);
    // NeoForge's counts at once; other mod systems only if they are needed.
    let memo: Mutex<std::collections::HashMap<(&'static str, String), Option<u64>>> = Mutex::default();
    let count = |l: Loader, mc: &str| -> Option<u64> {
        let key = (loader_id(l), mc.to_string());
        if let Some(v) = memo.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return *v;
        }
        let v = crate::modrinth::mod_count(l, mc).ok();
        memo.lock().unwrap_or_else(|e| e.into_inner()).insert(key, v);
        v
    };
    std::thread::scope(|s| {
        for mc in &cands {
            s.spawn(|| count(Loader::NeoForge, mc));
        }
    });
    let has_build = |l: Loader, mc: &str| {
        let id = loader_id(l);
        cf::loader_versions(mc).is_ok_and(|v| v.iter().any(|x| x.name.strip_prefix(id).is_some_and(|r| r.starts_with('-'))))
    };
    try_pick(&releases, &count, &has_build)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    /// Modrinth's NeoForge counts on 2026-12-01 (the research table).
    fn table(mc: &str) -> Option<u64> {
        Some(match mc {
            "26.3" => 6364,
            "26.2" => 7684,
            "26.1.2" => 9171,
            "26.1" => 6769,
            "1.21.11" => 8775,
            "1.21.10" => 7696,
            "1.21.8" => 9572,
            "1.21.5" => 8028,
            "1.21.4" => 9805,
            "1.21.1" => 23067,
            "1.21" => 7622,
            "1.20.1" => 5305,
            _ => return None,
        })
    }

    const RELEASES: [&str; 13] = [
        "26.3", "26.2", "26.1.2", "26.1", "1.21.11", "1.21.10", "1.21.8", "1.21.5", "1.21.4", "1.21.1", "1.21", "1.20.1",
        "1.19.4",
    ];

    #[test]
    fn real_table_picks_1_21_1_with_neoforge() {
        let p = pick(&rel(&RELEASES), &|_, mc| table(mc), &|_, _| true);
        assert_eq!((p.mc.as_str(), p.loader.as_str()), ("1.21.1", "neoforge"));
        assert!(p.checked);
        assert_eq!(p.newest, "26.3");
        // Everything else has far fewer mods.
        assert!(p.few.contains(&"26.3".to_string()));
        assert!(!p.few.contains(&"1.21.1".to_string()));
    }

    #[test]
    fn anchor_is_counted_even_when_old() {
        // 1.21.1 is the 10th release: past the newest eight, still looked at.
        assert!(candidates(&rel(&RELEASES)).contains(&"1.21.1".to_string()));
        assert!(!candidates(&rel(&RELEASES)).contains(&"1.19.4".to_string()));
    }

    #[test]
    fn missing_build_drops_the_candidate() {
        // NeoForge has no build for 1.21.1: the best that has one is 1.21.4
        // (9805), and the newest with half of that is 26.3 (6364).
        let p = pick(&rel(&RELEASES), &|_, mc| table(mc), &|_, mc| mc != "1.21.1");
        assert_eq!((p.mc.as_str(), p.loader.as_str()), ("26.3", "neoforge"));
    }

    #[test]
    fn falls_back_to_the_next_mod_system() {
        // Nothing for NeoForge; Fabric has builds and counts.
        let counts = |l: Loader, mc: &str| if l == Loader::Fabric { table(mc) } else { None };
        let p = pick(&rel(&RELEASES), &counts, &|l, _| l == Loader::Fabric);
        assert_eq!(p.loader, "fabric");
        assert_eq!(p.mc, "1.21.1");
        assert!(p.why().contains("Fabric"));
    }

    #[test]
    fn no_data_is_the_usual_pick() {
        let p = pick(&rel(&RELEASES), &|_, _| None, &|_, _| true);
        assert_eq!((p.mc.as_str(), p.loader.as_str(), p.checked), ("1.21.1", "neoforge", false));
        assert_eq!(p.newest, "26.3");
        assert!(try_pick(&rel(&RELEASES), &|_, _| None, &|_, _| true).is_none());
        // Counts of zero are no data either.
        assert!(try_pick(&rel(&RELEASES), &|_, _| Some(0), &|_, _| true).is_none());
        // No builds anywhere.
        assert!(try_pick(&rel(&RELEASES), &|_, mc| table(mc), &|_, _| false).is_none());
    }

    #[test]
    fn snapshots_are_ignored() {
        let r = rel(&["26.4-snapshot-1", "24w14a", "1.21-pre1", "1.21-rc1", "26.3", "1.21.1"]);
        assert_eq!(candidates(&r), rel(&["26.3", "1.21.1"]));
        // Even with a huge count the snapshot is never the pick.
        let counts = |_: Loader, mc: &str| Some(if mc == "24w14a" { 100_000 } else { 10 });
        let p = pick(&r, &counts, &|_, _| true);
        assert_eq!(p.mc, "26.3");
        assert_eq!(p.newest, "26.3");
    }

    #[test]
    fn exactly_half_passes() {
        let r = rel(&["1.22", "1.21.1"]);
        let at = |newer: u64| move |_: Loader, mc: &str| Some(if mc == "1.21.1" { 1000 } else { newer });
        assert_eq!(pick(&r, &at(500), &|_, _| true).mc, "1.22");
        assert_eq!(pick(&r, &at(499), &|_, _| true).mc, "1.21.1");
    }

    #[test]
    fn sentence_reads_plainly() {
        let p = pick(&rel(&RELEASES), &|_, mc| table(mc), &|_, _| true);
        assert_eq!(p.line(), "Minecraft 1.21.1 with NeoForge");
        assert!(p.why().contains("26.3"));
        let newest = AutoPick { newest: "1.21.1".into(), ..p.clone() };
        assert!(!newest.why().contains("fewer"));
        assert!(AutoPick::usual("26.3").why().starts_with("Could not check"));
    }

    #[test]
    fn cache_round_trips_and_expires() {
        let dir = std::env::temp_dir().join(format!("hopper-autopick-test-{}", std::process::id()));
        let path = dir.join("autopick.json");
        let p = pick(&rel(&RELEASES), &|_, mc| table(mc), &|_, _| true);
        write_cache(&path, &p, 1000);
        let c = read_cache(&path).expect("cache reads back");
        assert_eq!(c.pick, p);
        assert_eq!(c.fetched_at, 1000);
        assert!(is_fresh(1000, 1000 + TTL.as_secs() - 1));
        assert!(!is_fresh(1000, 1000 + TTL.as_secs()));
        // A broken file is no cache.
        std::fs::write(&path, b"{nope").unwrap();
        assert!(read_cache(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
