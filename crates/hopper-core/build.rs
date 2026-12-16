//! Build-time values for hopper-core: the CurseForge key, the Microsoft
//! client id and the release notes. `.env` and `.git` are at the workspace
//! root, two folders up.

const ROOT: &str = "../..";

fn root(p: &str) -> String {
    format!("{ROOT}/{p}")
}

/// Asks Cargo to rerun this script when `path` changes, but only if it
/// exists: Cargo treats a missing watched file as changed on every build,
/// which rebuilt hopper-core and the app each time in checkouts without
/// `.env` (git worktrees). A `.env` added later is still picked up on the
/// next commit or checkout, which reruns the script through the git files.
fn watch(path: &str) {
    if std::path::Path::new(path).exists() {
        println!("cargo:rerun-if-changed={path}");
    }
}

/// The folder git keeps HEAD in. In a git worktree `.git` is a file
/// (`gitdir: <path>`) pointing at it, not the folder itself.
fn git_dir() -> String {
    let dot_git = root(".git");
    match std::fs::read_to_string(&dot_git) {
        Ok(s) => s.trim().strip_prefix("gitdir:").map(|d| d.trim().to_string()).unwrap_or(dot_git),
        Err(_) => dot_git,
    }
}

fn main() {
    embed_cf_key();
    embed_ms_client_id();
    embed_changelog();
}

/// Builds the Azure app id for Microsoft sign-in (MS_CLIENT_ID, from the
/// environment, e.g. a CI secret, or .env) into the exe, so released copies
/// can sign in and launch. A client id isn't a secret: every launcher ships
/// its own.
fn embed_ms_client_id() {
    println!("cargo:rerun-if-env-changed=MS_CLIENT_ID");
    watch(&root(".env"));
    let from_file = || {
        std::fs::read_to_string(root(".env")).ok()?.lines().find_map(|l| {
            let v = l.trim().strip_prefix("MS_CLIENT_ID=")?;
            Some(v.trim().trim_matches('"').to_string())
        })
    };
    if let Some(id) = std::env::var("MS_CLIENT_ID").ok().filter(|s| !s.trim().is_empty()).or_else(from_file)
        && !id.trim().is_empty()
    {
        println!("cargo:rustc-env=HOPPER_MS_CLIENT_ID={}", id.trim());
    }
}

/// With HOPPER_EMBED_CF_KEY=1, builds the CurseForge key (CF_API_KEY, from
/// the environment or .env) into the exe, so a copy works without setup.
/// Off by default: anyone with the exe can read a built-in key.
fn embed_cf_key() {
    println!("cargo:rerun-if-env-changed=HOPPER_EMBED_CF_KEY");
    println!("cargo:rerun-if-env-changed=CF_API_KEY");
    // Always write the file (empty key by default) so cf.rs can include it.
    write_cf_key(b"");
    if std::env::var("HOPPER_EMBED_CF_KEY").as_deref() != Ok("1") {
        return;
    }
    watch(&root(".env"));
    let from_file = || {
        std::fs::read_to_string(root(".env")).ok()?.lines().find_map(|l| {
            let v = l.trim().strip_prefix("CF_API_KEY=")?;
            Some(v.trim().trim_matches('"').to_string())
        })
    };
    match std::env::var("CF_API_KEY").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).or_else(from_file) {
        Some(k) if !k.is_empty() => write_cf_key(k.as_bytes()),
        _ => println!("cargo:warning=HOPPER_EMBED_CF_KEY is set but no CF_API_KEY was found"),
    }
}

/// Writes the key to OUT_DIR/cf_key.rs XORed with a pad made fresh for
/// each build, so the key isn't sitting in the exe as plain text. This only
/// stops a casual search of the file; anyone determined can still get it.
fn write_cf_key(key: &[u8]) {
    use std::hash::{BuildHasher, Hasher};
    let mut pad = Vec::with_capacity(key.len());
    while pad.len() < key.len() {
        // RandomState is seeded randomly per process.
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_usize(pad.len());
        pad.extend_from_slice(&h.finish().to_le_bytes());
    }
    pad.truncate(key.len());
    let enc: Vec<u8> = key.iter().zip(&pad).map(|(k, p)| k ^ p).collect();
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("cf_key.rs");
    std::fs::write(out, format!("const CF_KEY_ENC: &[u8] = &{enc:?};\nconst CF_KEY_PAD: &[u8] = &{pad:?};\n")).unwrap();
}

/// Builds the notes of the last releases into the exe for What's new,
/// newest first, as `version \x1f notes` records split by `\x1e`. A
/// release's notes are its "Hopper x.y.z" commit's body, then the subjects
/// of the commits it shipped (those since the release before). Without git
/// (or history) the list is empty.
fn embed_changelog() {
    let git = git_dir();
    watch(&format!("{git}/HEAD"));
    // Commits before the next "Hopper x.y.z" release don't appear in
    // changelog.txt (and a release always bumps Cargo.toml, rerunning this
    // script). Watching logs/HEAD in unoptimized dev/fast builds rebuilt
    // hopper-core and the app on every git commit; keep it for optimized
    // release/local builds in case a release commit's notes are amended.
    if std::env::var("OPT_LEVEL").as_deref() != Ok("0") {
        watch(&format!("{git}/logs/HEAD"));
    }
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("changelog.txt");
    let log = std::process::Command::new("git")
        .args(["log", "-n", "600", "--format=%s%x1f%b%x1e"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    // (version, paragraphs), newest first; commits before the newest
    // release aren't out yet.
    let mut releases: Vec<(String, String, Vec<String>)> = Vec::new();
    for rec in log.split('\x1e') {
        let Some((subject, body)) = rec.trim_start().split_once('\x1f') else { continue };
        let subject = subject.trim();
        let version = subject
            .strip_prefix("Hopper ")
            .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.'));
        if let Some(version) = version {
            if releases.len() == 60 {
                break;
            }
            let body: Vec<&str> = body
                .lines()
                .filter(|l| !l.trim_start().to_lowercase().starts_with("co-authored-by:"))
                .collect();
            let body = body.join("\n").trim().to_string();
            releases.push((version.to_string(), body, Vec::new()));
        } else if let Some((_, _, notes)) = releases.last_mut()
            && !subject.is_empty()
            && !subject.starts_with("Cargo.lock")
            && !subject.starts_with("Merge ")
        {
            notes.push(subject.to_string());
        }
    }
    // The body, then \x1d and the shipped commits' subjects.
    let records: Vec<String> =
        releases.into_iter().map(|(v, body, n)| format!("{v}\x1f{body}\x1d{}", n.join("\n\n"))).collect();
    std::fs::write(out, records.join("\x1e")).unwrap();
}
