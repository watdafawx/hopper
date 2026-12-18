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
