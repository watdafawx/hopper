//! Signatures a client-only mod on a server leaves ("Attempted to load
//! class … for invalid dist DEDICATED_SERVER", a client mixin, a client
//! class not found), plus the loader's failed-mod lists. Ported from
//! mod-sync's `crashscan.go`. The server crash card itself comes from
//! `crashdetect`, which uses these as one of its signals.

use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Hit {
    pub mod_id: String,
    pub file_name: String,
    pub reason: String,
    pub class: String,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("static regex")
}

static INVALID_DIST: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)attempted to load class\s+([\w./$]+)\s+for invalid dist DEDICATED_SERVER")
});
static MOD_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*-- MOD ([\w-]+) --"));
static MOD_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)Mod File:\s*.*?([^\\/\s]+\.jar)"));
static NEO_LOAD_ERR: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^\s*[-*]\s*(?:Mod\s+)?.+?\(([\w-]+)\)"));
static MIXIN_JSON: LazyLock<Regex> = LazyLock::new(|| re(r"([\w-]+)\.mixins\.json"));
static NO_CLASS: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:NoClassDefFoundError|ClassNotFoundException):\s*([\w./$]+)"));
static JAR: LazyLock<Regex> = LazyLock::new(|| re(r"([A-Za-z0-9_.+\-]+\.jar)"));
static CLIENT_CLASS: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:net[./]minecraft[./]client|com[./]mojang[./]blaze3d|/client/)"));

fn near_jar(lines: &[&str], i: usize) -> String {
    for d in 0..=6usize {
        for j in [i.checked_sub(d), Some(i + d)].into_iter().flatten() {
            if let Some(m) = lines.get(j).and_then(|l| JAR.captures(l)) {
                return m[1].to_string();
            }
        }
    }
    String::new()
}

fn near_mod_id(lines: &[&str], i: usize) -> String {
    (0..=10usize)
        .filter_map(|d| i.checked_sub(d))
        .find_map(|j| MOD_BLOCK.captures(lines[j]).map(|m| m[1].to_string()))
        .unwrap_or_default()
}

/// Mods a crash report or log implicates, merged by mod id or jar.
pub fn hits(text: &str) -> (Vec<Hit>, bool) {
    let mut out: Vec<Hit> = Vec::new();
    let mut client_only = false;
    let mut add = |h: Hit| {
        if h.mod_id.is_empty() && h.file_name.is_empty() {
            return;
        }
        let same = out.iter_mut().find(|e| {
            (!h.mod_id.is_empty() && e.mod_id.eq_ignore_ascii_case(&h.mod_id))
                || (!h.file_name.is_empty() && e.file_name.eq_ignore_ascii_case(&h.file_name))
        });
        match same {
            Some(e) => {
                if h.reason.len() > e.reason.len() {
                    e.reason = h.reason;
                }
                for (a, b) in [
                    (&mut e.class, h.class),
                    (&mut e.file_name, h.file_name),
                    (&mut e.mod_id, h.mod_id),
                ] {
                    if a.is_empty() {
                        *a = b;
                    }
                }
            }
            None => out.push(h),
        }
    };
    let lines: Vec<&str> = text.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        if let Some(m) = INVALID_DIST.captures(l) {
            client_only = true;
            add(Hit {
                mod_id: near_mod_id(&lines, i),
                file_name: near_jar(&lines, i),
                class: m[1].to_string(),
                reason: "loads a client-only class on the dedicated server".into(),
            });
        }
        if let Some(m) = MIXIN_JSON.captures(l)
            && l.to_lowercase().contains("mixin")
            && (l.contains("ERROR") || l.contains("Mixin apply") || l.contains("failed"))
        {
            let client = CLIENT_CLASS.is_match(l);
            client_only |= client;
            add(Hit {
                mod_id: m[1].to_string(),
                file_name: near_jar(&lines, i),
                class: String::new(),
                reason: if client {
                    "client-side mixin failed to apply on the server".into()
                } else {
                    "mixin failed to apply".into()
                },
            });
        }
        if let Some(m) = NO_CLASS.captures(l)
            && CLIENT_CLASS.is_match(&m[1])
        {
            client_only = true;
            add(Hit {
                mod_id: near_mod_id(&lines, i),
                file_name: near_jar(&lines, i),
                class: m[1].to_string(),
                reason: "references a client-only class".into(),
            });
        }
    }
    for m in MOD_BLOCK.captures_iter(text) {
        let whole = m.get(0).unwrap();
        let rest = &text[whole.end()..];
        let block = &rest[..rest.find("\n\n").unwrap_or(rest.len())];
        add(Hit {
            mod_id: m[1].to_string(),
            file_name: MOD_FILE
                .captures(block)
                .map(|f| f[1].to_string())
                .unwrap_or_default(),
            class: String::new(),
            reason: "named in the crash report's failed-mod list".into(),
        });
    }
    if let Some(i) = text.find("Loading errors encountered") {
        for l in text[i..].lines().skip(1).take(20) {
            if l.trim().is_empty() {
                break;
            }
            if let Some(m) = NEO_LOAD_ERR.captures(l) {
                add(Hit {
                    mod_id: m[1].to_string(),
                    file_name: String::new(),
                    class: String::new(),
                    reason: "in NeoForge's loading-errors list".into(),
                });
            }
        }
    }
    out.sort_by(|a, b| (&a.mod_id, &a.file_name).cmp(&(&b.mod_id, &b.file_name)));
    (out, client_only)
}

/// The last start's crash of the server in `root`, with the same analysis
/// game crashes get ([`crate::crashdetect::server`]); these signatures are
/// one of its signals. Hopper Server answers for the folders it manages.
pub fn last_crash(root: &Path) -> Option<crate::crashdetect::Crash> {
    last_crash_in(root, true)
}

/// [`last_crash`] asking a Hopper Server again even when it was asked a
/// moment ago: for "the crash may have changed" moments (a report deleted,
/// a fix applied, a new comparison).
pub fn last_crash_fresh(root: &Path) -> Option<crate::crashdetect::Crash> {
    last_crash_in(root, false)
}

/// A Hopper Server's answer is kept this long: for a server it manages,
/// every read is a request, and several pages read it as they draw.
const REMOTE_KEEP: std::time::Duration = std::time::Duration::from_secs(3);

type Kept = std::collections::HashMap<std::path::PathBuf, (std::time::Instant, Option<crate::crashdetect::Crash>)>;
static KEPT: LazyLock<std::sync::Mutex<Kept>> = LazyLock::new(Default::default);

fn last_crash_in(root: &Path, may_reuse: bool) -> Option<crate::crashdetect::Crash> {
    if let Some(r) = crate::hopperd::locate(root) {
        if may_reuse
            && let Some((at, c)) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).get(root)
            && at.elapsed() < REMOTE_KEEP
        {
            return c.clone();
        }
        let c = r
            .and_then(|(c, id, _)| c.crash(&id))
            .inspect_err(|e| log::warn!("crash scan: {e:#}"))
            .ok()
            .flatten();
        KEPT.lock().unwrap_or_else(|e| e.into_inner()).insert(root.to_path_buf(), (std::time::Instant::now(), c.clone()));
        return c;
    }
    if let Err(e) = crate::remotefs::refresh_path(root) {
        log::warn!("crash scan: {e:#}");
    }
    crate::crashdetect::server(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_client_only_mods_in_a_server_crash() {
        let report = "\
Description: Mod loading error has occurred

java.lang.RuntimeException: Attempted to load class net/minecraft/client/gui/screens/Screen for invalid dist DEDICATED_SERVER

-- MOD fancymenu --
Details:
\tMod File: /server/mods/fancymenu_neoforge_3.2.jar
\tFailure message: FancyMenu has failed to load correctly

-- MOD other --
Details:
\tMod File: /server/mods/other-1.0.jar
";
        let (h, client) = hits(report);
        assert!(client);
        let ids: Vec<(&str, &str)> = h
            .iter()
            .map(|h| (h.mod_id.as_str(), h.file_name.as_str()))
            .collect();
        assert_eq!(
            ids,
            [
                ("fancymenu", "fancymenu_neoforge_3.2.jar"),
                ("other", "other-1.0.jar")
            ]
        );
    }

    #[test]
    fn reads_neoforge_loading_errors() {
        let log = "Loading errors encountered:\n\t- Mod Cool Thing (coolthing) failed\n\n";
        let (h, client) = hits(log);
        assert!(!client);
        assert_eq!(h[0].mod_id, "coolthing");
    }

    #[test]
    #[ignore = "reads the real servers"]
    fn real_servers() {
        for e in std::fs::read_dir(r"Q:\Minecraft\packs").unwrap().flatten() {
            let c = last_crash(&e.path());
            println!("{}: {:?}", e.file_name().to_string_lossy(), c.map(|c| (c.headline, c.suspects)));
        }
    }
}
