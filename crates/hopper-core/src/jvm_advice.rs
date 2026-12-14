//! Java arguments worth changing: ones that can slow the game, and ones Java
//! already does by itself. Hopper desktop and Hopper Server list these under
//! the arguments box, and both change the text the same way.

use crate::java::{PRESETS, Side};
use crate::jvm_args::{self, Target};
use crate::jvm_editor::tokens;
use serde::Serialize;
use std::ops::Range;

/// One row of the list: flags that share a reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Advice {
    /// Names the reason; what [`fix`] takes.
    pub id: &'static str,
    /// Listed under "Can slow the game", else under "Does nothing".
    pub slows: bool,
    pub why: &'static str,
    /// The flags as written.
    pub flags: Vec<String>,
    /// "Remove", or "Use 50".
    pub button: String,
}

/// One flag a rule caught.
struct Hit {
    id: &'static str,
    slows: bool,
    why: &'static str,
    /// The argument as written.
    flag: String,
    /// The value to write instead; None removes the flag.
    value: Option<u32>,
}

/// What a flag sets, so `-XX:+X`, `-XX:-X` and `-XX:X=1` count as one.
fn name(t: &str) -> &str {
    if t.starts_with("-Xmn") { "Xmn" } else { jvm_args::key(t) }
}

fn value(t: &str) -> Option<u32> {
    t.split_once('=')?.1.parse().ok()
}

fn hits(text: &str, target: Target, side: Side) -> Vec<Hit> {
    let toks: Vec<&str> = tokens(text).into_iter().map(|(_, t)| t).collect();
    // A new server gets Aikar's set from Hopper: unchanged, it's left alone.
    if side == Side::Server && PRESETS[0].1.split(' ').all(|f| toks.contains(&f)) {
        return Vec::new();
    }
    // Java uses the last of a flag set twice.
    let last = |n: &str| toks.iter().rev().copied().find(|t| name(t) == n);
    let gcs: Vec<&str> = toks
        .iter()
        .copied()
        .filter(|t| t.starts_with("-XX:+Use") && t.ends_with("GC"))
        .collect();
    // None picked is G1 from Java 9 on (Java 8 picks the Parallel collector).
    let modern = target.major.is_none_or(|m| m >= 9);
    let g1 = if gcs.is_empty() { modern } else { gcs.iter().all(|g| *g == "-XX:+UseG1GC") };
    let client = side == Side::Client;
    let mut out = Vec::new();
    let mut hit = |id, slows, why, flag: &str, value| {
        out.push(Hit { id, slows, why, flag: flag.to_string(), value })
    };

    // Servers keep these on purpose.
    if client && modern {
        for n in ["UseSerialGC", "UseParallelGC"] {
            if let Some(t) = last(n).filter(|t| t.starts_with("-XX:+")) {
                hit("collector", true, "Stops the whole game for every memory cleanup. Without it, Java picks G1.", t, None);
            }
        }
    }
    if client && g1 {
        let why = "Moves short-lived objects into long-term memory too soon.";
        if let Some(t) = last("SurvivorRatio").filter(|t| value(t).is_some_and(|v| v >= 32)) {
            hit("promotion", true, why, t, None);
        }
        if let Some(t) = last("MaxTenuringThreshold").filter(|t| value(t).is_some_and(|v| v <= 1)) {
            hit("promotion", true, why, t, None);
        }
        if let Some(t) = last("G1NewSizePercent").filter(|t| value(t).is_some_and(|v| v >= 30)) {
            hit("new-share", true, "Holds memory back from the mods' long-lived data. Mojang's launcher uses 20.", t, Some(20));
        }
        if let Some(t) = last("MaxGCPauseMillis")
            && let Some(v) = value(t).filter(|v| *v >= 100)
        {
            let why = if v == 200 {
                "Java's own value, but it allows pauses you can see. Mojang's launcher uses 50."
            } else {
                "Allows pauses you can see. Mojang's launcher uses 50."
            };
            hit("pause", true, why, t, Some(50));
        }
        for t in [last("Xmn"), last("NewSize").filter(|t| has_value(t))].into_iter().flatten() {
            hit("new-size", true, "Stops Java from sizing short-lived memory to keep pauses short.", t, None);
        }
    }

    if g1 && target.major.is_some_and(|m| m >= 17) {
        if let Some(t) = last("ParallelRefProcEnabled").filter(|t| t.starts_with("-XX:+")) {
            hit("already-on", false, "Java already has it on.", t, None);
        }
        let why = "Already Java's value.";
        if let Some(t) = last("G1HeapWastePercent").filter(|t| value(t) == Some(5)) {
            hit("java-value", false, why, t, None);
        }
        // On a client the pause rule above covers it.
        if !client && let Some(t) = last("MaxGCPauseMillis").filter(|t| value(t) == Some(200)) {
            hit("java-value", false, why, t, None);
        }
        if let Some(t) = last("InitiatingHeapOccupancyPercent").filter(|t| has_value(t))
            && last("G1UseAdaptiveIHOP") != Some("-XX:-G1UseAdaptiveIHOP")
        {
            hit("adapts", false, "Java adjusts this itself while running.", t, None);
        }
    }
    out
}

/// Whether it's written with a value (`=…`).
fn has_value(t: &str) -> bool {
    t.split_once('=').is_some_and(|(_, v)| !v.is_empty())
}

/// What to say about the arguments in `text`: what can slow the game first,
/// then what does nothing. Instances are `Client`, servers `Server`.
pub fn advice(text: &str, target: Target, side: Side) -> Vec<Advice> {
    let mut out: Vec<Advice> = Vec::new();
    for h in hits(text, target, side) {
        match out.iter_mut().find(|a| a.id == h.id) {
            Some(a) => a.flags.push(h.flag),
            None => out.push(Advice {
                id: h.id,
                slows: h.slows,
                why: h.why,
                flags: vec![h.flag],
                button: h.value.map_or_else(|| "Remove".into(), |v| format!("Use {v}")),
            }),
        }
    }
    out
}

/// `text` with the row `id` fixed, or every row when None. Only the flags at
/// fault change: lines, comments and memory stay as they were.
pub fn fix(text: &str, target: Target, side: Side, id: Option<&str>) -> String {
    let mut out = text.to_string();
    loop {
        let found: Vec<Hit> = hits(&out, target, side)
            .into_iter()
            .filter(|h| id.is_none_or(|id| h.id == id))
            .collect();
        if found.is_empty() {
            return out;
        }
        let edits: Vec<(Range<usize>, Option<String>)> = tokens(&out)
            .into_iter()
            .filter_map(|(r, t)| {
                let h = found.iter().find(|h| name(&h.flag) == name(t))?;
                Some((r, h.value.map(|v| format!("-XX:{}={v}", name(t)))))
            })
            .collect();
        // Back to front, so the earlier ranges still point at their flags.
        for (r, new) in edits.into_iter().rev() {
            match new {
                Some(new) => out.replace_range(r, &new),
                None => remove(&mut out, r),
            }
        }
        // One row asked for: done. All of them: removing a collector can
        // bring up the G1 rules, so look again.
        if id.is_some() {
            return out;
        }
    }
}

/// Takes the argument at `r` out, with its space, or its line when it had one
/// to itself.
fn remove(text: &mut String, r: Range<usize>) {
    let line = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
    let end = text.len() - text[r.end..].trim_start_matches([' ', '\t', '\r']).len();
    let last = end == text.len() || text[end..].starts_with('\n');
    let range = match (text[line..r.start].trim().is_empty(), last) {
        (true, true) if end < text.len() => line..end + 1,
        (true, true) => text[..line].trim_end().len()..end,
        (false, true) => text[..r.start].trim_end().len()..end,
        _ => r.start..end,
    };
    text.replace_range(range, "");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::java::MOJANG_G1;

    fn java(major: u32) -> Target {
        Target { major: Some(major), ..Target::default() }
    }

    fn rows(text: &str, target: Target, side: Side) -> Vec<(&'static str, String, String)> {
        advice(text, target, side).into_iter().map(|a| (a.id, a.flags.join(" "), a.button)).collect()
    }

    fn row(id: &'static str, flags: &str, button: &str) -> (&'static str, String, String) {
        (id, flags.into(), button.into())
    }

    #[test]
    fn aikar_on_a_client() {
        let aikar = PRESETS[0].1;
        assert_eq!(
            rows(aikar, java(21), Side::Client),
            [
                row("promotion", "-XX:SurvivorRatio=32 -XX:MaxTenuringThreshold=1", "Remove"),
                row("new-share", "-XX:G1NewSizePercent=30", "Use 20"),
                row("pause", "-XX:MaxGCPauseMillis=200", "Use 50"),
                row("already-on", "-XX:+ParallelRefProcEnabled", "Remove"),
                row("java-value", "-XX:G1HeapWastePercent=5", "Remove"),
                row("adapts", "-XX:InitiatingHeapOccupancyPercent=15", "Remove"),
            ]
        );
        assert!(advice(aikar, java(21), Side::Client)[2].why.starts_with("Java's own value"));

        let fixed = fix(aikar, java(21), Side::Client, None);
        assert!(advice(&fixed, java(21), Side::Client).is_empty(), "{fixed}");
        assert!(jvm_args::conflicts(&fixed, java(21)).is_empty(), "{fixed}");
        assert_eq!(
            fixed,
            "-XX:+UseG1GC -XX:MaxGCPauseMillis=50 -XX:+UnlockExperimentalVMOptions -XX:+DisableExplicitGC -XX:+AlwaysPreTouch -XX:G1NewSizePercent=20 -XX:G1MaxNewSizePercent=40 -XX:G1HeapRegionSize=8M -XX:G1ReservePercent=20 -XX:G1MixedGCCountTarget=4 -XX:G1MixedGCLiveThresholdPercent=90 -XX:G1RSetUpdatingPauseTimePercent=5 -XX:+PerfDisableSharedMem"
        );
    }

    #[test]
    fn a_server_keeps_aikar_quiet_until_changed() {
        assert!(advice(PRESETS[0].1, java(21), Side::Server).is_empty());
        let changed = PRESETS[0].1.replace("-XX:SurvivorRatio=32", "");
        assert_eq!(
            rows(&changed, java(21), Side::Server),
            [
                row("already-on", "-XX:+ParallelRefProcEnabled", "Remove"),
                row("java-value", "-XX:G1HeapWastePercent=5 -XX:MaxGCPauseMillis=200", "Remove"),
                row("adapts", "-XX:InitiatingHeapOccupancyPercent=15", "Remove"),
            ]
        );
        assert!(advice("-XX:MaxGCPauseMillis=130 -XX:+UseParallelGC -Xmn2G", java(21), Side::Server).is_empty());
    }

    #[test]
    fn hoppers_own_client_presets_are_quiet() {
        for m in [8, 17, 21, 25] {
            for (name, args) in [MOJANG_G1, PRESETS[1]] {
                assert_eq!(rows(args, java(m), Side::Client), [], "{name} on {m}");
            }
            assert!(jvm_args::conflicts(MOJANG_G1.1, java(m)).is_empty());
        }
    }

    #[test]
    fn does_nothing_needs_java_17() {
        for t in [Target::default(), java(16)] {
            assert!(advice(PRESETS[0].1, t, Side::Server).is_empty());
            assert!(advice(PRESETS[0].1, t, Side::Client).iter().all(|a| a.slows));
        }
    }

    #[test]
    fn g1_rules_need_g1() {
        let tuning = "-XX:MaxGCPauseMillis=200 -XX:SurvivorRatio=32 -Xmn1G -XX:+ParallelRefProcEnabled";
        for other in ["-XX:+UseZGC", "-XX:+UseShenandoahGC", "-XX:+UseG1GC -XX:+UseZGC"] {
            assert!(advice(&format!("{other} {tuning}"), java(21), Side::Client).is_empty(), "{other}");
        }
        // Java 8 picks the Parallel collector itself.
        assert!(advice(tuning, java(8), Side::Client).is_empty());
        assert!(advice("-XX:+UseParallelGC", java(8), Side::Client).is_empty());
        assert!(!advice(tuning, Target::default(), Side::Client).is_empty());
    }

    #[test]
    fn slow_collectors_and_what_they_hid() {
        let args = "-XX:+UseParallelGC -XX:MaxGCPauseMillis=200";
        assert_eq!(rows(args, java(21), Side::Client), [row("collector", "-XX:+UseParallelGC", "Remove")]);
        assert_eq!(fix(args, java(21), Side::Client, None), "-XX:MaxGCPauseMillis=50");
        assert_eq!(fix(args, java(21), Side::Client, Some("collector")), "-XX:MaxGCPauseMillis=200");
        assert_eq!(fix("-XX:+UseSerialGC", java(17), Side::Client, None), "");
    }

    #[test]
    fn young_size_and_pause_values() {
        assert_eq!(
            rows("-Xmn2G -XX:NewSize=1G -XX:MaxNewSize=2G", java(21), Side::Client),
            [row("new-size", "-Xmn2G -XX:NewSize=1G", "Remove")]
        );
        assert!(advice("-XX:MaxGCPauseMillis=99 -XX:G1NewSizePercent=29 -XX:SurvivorRatio=8", java(21), Side::Client).is_empty());
        let a = advice("-XX:MaxGCPauseMillis=100", java(21), Side::Client);
        assert_eq!(a[0].why, "Allows pauses you can see. Mojang's launcher uses 50.");
    }

    #[test]
    fn adaptive_ihop_off_keeps_the_start_value() {
        let args = "-XX:-G1UseAdaptiveIHOP -XX:InitiatingHeapOccupancyPercent=15";
        assert!(advice(args, java(21), Side::Server).is_empty());
    }

    #[test]
    fn the_last_of_a_flag_counts() {
        assert!(advice("-XX:MaxGCPauseMillis=200 -XX:MaxGCPauseMillis=50", java(21), Side::Client).is_empty());
        assert!(advice("-XX:+ParallelRefProcEnabled -XX:-ParallelRefProcEnabled", java(21), Side::Server).is_empty());
        // Fixing takes the overridden one with it.
        assert_eq!(
            fix("-XX:SurvivorRatio=8 -Dx=1 -XX:SurvivorRatio=32", java(21), Side::Client, None),
            "-Dx=1"
        );
    }

    #[test]
    fn fixing_keeps_lines_comments_and_memory() {
        let text = "-Xmx8G\n# tuning\n-XX:MaxGCPauseMillis=200\n-XX:SurvivorRatio=32\n-Dname=\"a b\"\n-XX:MaxTenuringThreshold=1";
        assert_eq!(
            fix(text, java(21), Side::Client, Some("promotion")),
            "-Xmx8G\n# tuning\n-XX:MaxGCPauseMillis=200\n-Dname=\"a b\""
        );
        assert_eq!(
            fix(text, java(21), Side::Client, None),
            "-Xmx8G\n# tuning\n-XX:MaxGCPauseMillis=50\n-Dname=\"a b\""
        );
        // A flag only in a comment isn't an argument.
        assert!(advice("# -XX:SurvivorRatio=32", java(21), Side::Client).is_empty());
        // The unlock stays for the flags that need it.
        assert_eq!(
            fix("-XX:+UnlockExperimentalVMOptions -XX:+ParallelRefProcEnabled -XX:G1NewSizePercent=40", java(21), Side::Client, None),
            "-XX:+UnlockExperimentalVMOptions -XX:G1NewSizePercent=20"
        );
    }
}
