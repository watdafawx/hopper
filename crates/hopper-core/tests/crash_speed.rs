//! Timing of reading each crash report of a big instance, the two ways the
//! app does it: `game_report` (the crash list and opening a report) and
//! `from_report` with the caller's jar-id closure (after a game ends). Each
//! line also prints a hash of the whole card, so a speed-up can be checked
//! to change nothing. Ignored by default: point it at a throwaway COPY of an
//! instance (crash-reports, logs, mods, hopper.json, .hopper-backups) and a
//! scratch data folder (`<scratch>\data\settings.json` must exist):
//! `CRASH_SPEED_DIR=<copy> HOPPER_DATA_DIR=<scratch> cargo test -p hopper-core --test crash_speed --profile local -- --ignored --nocapture`
//! The first report of a run reads every jar once (Hopper keeps them in
//! memory after that); the later rounds are the warm cost.
//!
//! `first_reading` times that first reading in a fresh process, by what ran
//! before it (`CRASH_SPEED_MODE`): `prime` (own ids to disk, and a saved
//! crash; run once first), `cold` (nothing), `scan` (the missing-mods check
//! the app makes whenever an instance is shown: it leaves every jar in
//! memory, so the first reading after it is as fast as a later one),
//! `reread` (a saved crash read again, as the app does when its
//! instance is shown), `detect` (a crash found as the game ends). Each prints
//! its time and the process's memory.

use hopper_core::{crashdetect, logs};
use std::path::PathBuf;
use std::time::Instant;

fn hash_of(c: &Option<crashdetect::Crash>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{c:?}").hash(&mut h);
    h.finish()
}

#[test]
#[ignore]
fn reports_by_game_report_and_from_report() {
    let Some(root) = std::env::var_os("CRASH_SPEED_DIR").map(PathBuf::from) else { return };
    let dir = root.join("mods");
    let mods: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
        .collect();
    let rounds: usize = std::env::var("CRASH_SPEED_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    for round in 0..rounds {
        let (mut list, mut from) = (0.0, 0.0);
        for p in logs::crash_reports(&root) {
            let at = Instant::now();
            let c = crashdetect::game_report(&root, &p);
            let a = at.elapsed().as_secs_f64() * 1000.0;
            let (n, h) = (c.as_ref().map_or(0, |c| c.suspects.len()), hash_of(&c));
            let at = Instant::now();
            let d = crashdetect::from_report(&root, &p, &mods, |f| hopper_core::deps::own_ids(&dir.join(f)).0);
            let b = at.elapsed().as_secs_f64() * 1000.0;
            eprintln!("round {round} {:<40} game_report {a:>8.1} ms  from_report {b:>8.1} ms  {n:>2} suspects  hash {h:016x} {}", p.file_name().unwrap().to_string_lossy(), if hash_of(&d) == h { "same" } else { "DIFFERENT" });
            (list, from) = (list + a, from + b);
        }
        eprintln!("round {round} total game_report {list:.1} ms, from_report {from:.1} ms");
    }
}

/// (private bytes, peak working set) of this process, in MB.
fn memory() -> (f64, f64) {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_non_paged: usize,
        quota_non_paged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(p: *mut core::ffi::c_void, c: *mut Counters, cb: u32) -> i32;
    }
    let mut c = Counters { cb: std::mem::size_of::<Counters>() as u32, page_faults: 0, peak_working_set: 0, working_set: 0, quota_peak_paged: 0, quota_paged: 0, quota_peak_non_paged: 0, quota_non_paged: 0, pagefile: 0, peak_pagefile: 0, private: 0 };
    // SAFETY: fills a struct of the size it is told.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (c.private as f64 / 1048576.0, c.peak_working_set as f64 / 1048576.0)
}

#[test]
#[ignore]
fn first_reading() {
    let Some(root) = std::env::var_os("CRASH_SPEED_DIR").map(PathBuf::from) else { return };
    let mode = std::env::var("CRASH_SPEED_MODE").unwrap_or_else(|_| "cold".into());
    let dir = root.join("mods");
    let mods: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
        .collect();
    let newest = logs::crash_reports(&root).into_iter().next().expect("a crash report");
    let started = std::fs::metadata(&newest).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 - 60;
    let ids = |f: &str| hopper_core::deps::own_ids(&dir.join(f)).0;
    let say = |what: &str, ms: f64| {
        let (private, peak) = memory();
        eprintln!("{mode:>7} {what:<34} {ms:>9.1} ms   private {private:>7.1} MB  peak working set {peak:>7.1} MB");
    };
    let timed = |f: &mut dyn FnMut()| {
        let at = Instant::now();
        f();
        at.elapsed().as_secs_f64() * 1000.0
    };
    say("start", 0.0);
    match mode.as_str() {
        "prime" => {
            for m in &mods {
                ids(m);
            }
            hopper_core::deps::save_own_ids();
            let c = crashdetect::game_report(&root, &newest).expect("a crash");
            crashdetect::save(&root, &c);
            say("primed", 0.0);
            return;
        }
        "scan" => {
            // What the app does whenever an instance is shown (its missing-mods check).
            let ms = timed(&mut || {
                hopper_core::deps::missing(&dir);
            });
            say("missing-mods check (instance shown)", ms);
        }
        "reread" => {
            let saved = crashdetect::load(&root).expect("a saved crash (run prime first)");
            let ms = timed(&mut || {
                crashdetect::reread(&root, &saved, &mods, ids);
            });
            say("reread of the saved crash", ms);
        }
        "detect" => {
            let ms = timed(&mut || {
                crashdetect::detect(&root, started, &mods, ids);
            });
            say("detect (game ended)", ms);
        }
        _ => {}
    }
    for n in 1..=2 {
        let ms = timed(&mut || {
            crashdetect::game_report(&root, &newest);
        });
        say(&format!("game_report of the newest, #{n}"), ms);
    }
}
