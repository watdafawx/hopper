//! Hopper updating itself from a GitHub repository's releases: the latest
//! release whose tag is newer than this build, with a Windows exe (or a zip
//! holding one) attached, or any earlier release to go back to.
//!
//! For Hopper's own repository the update check asks a mirror first
//! ([`MIRROR`], static files on Cloudflare): GitHub is slow for some
//! players. The mirror's `latest.json` is a manifest signed with
//! [`MIRROR_KEY`]; anything that doesn't verify, or no answer within a few
//! seconds, falls back to GitHub. The manifest names the release zip and
//! its sha256, which the download must match from the mirror and from
//! GitHub alike.

use anyhow::{Context as _, bail};
use base64::Engine as _;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Where the update mirror serves `latest.json` and the release zips.
pub const MIRROR: &str = "https://updates.kyuubi.dev/hopper";

/// The ed25519 public key (raw 32 bytes, base64) the mirror's manifest is
/// signed with. `scripts/publish-mirror.ps1` reads it from here too.
pub const MIRROR_KEY: &str = "+dGGJ5MIVd2eEQWoV5lI1Ts3i6U0KJxU+fd9+D5kfDg=";

/// A Hopper release, ready to download.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub name: String,
    pub notes: String,
    /// When it was published, as GitHub gives it (2026-10-18T09:08:51Z).
    pub published: String,
    pub url: String,
    pub size: u64,
    /// The download is a zip with hopper.exe inside.
    pub zipped: bool,
    /// Lower-case hex the download must match; empty: not checked.
    pub sha256: String,
    /// The same file on GitHub, tried when `url` (the mirror) fails.
    pub fallback: String,
}

/// The mirror's `latest.json`: the manifest's exact bytes and their
/// signature, both base64. One file, so a half-done upload can't pair a
/// new manifest with an old signature.
#[derive(Deserialize)]
struct Signed {
    manifest: String,
    signature: String,
}

/// What the mirror says the newest Hopper is.
#[derive(Deserialize)]
struct Manifest {
    version: String,
    published: String,
    notes: String,
    file: String,
    size: u64,
    sha256: String,
}

/// The manifest in `body` if its signature verifies with `key` and it is
/// well formed.
fn verify_manifest(body: &[u8], key: &[u8; 32]) -> anyhow::Result<Manifest> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let b64 = base64::engine::general_purpose::STANDARD;
    let signed: Signed = serde_json::from_slice(body).context("reading latest.json")?;
    let manifest = b64.decode(signed.manifest.trim()).context("decoding the manifest")?;
    let sig = b64.decode(signed.signature.trim()).context("decoding the signature")?;
    let sig = Signature::from_slice(&sig).map_err(|_| anyhow::anyhow!("the signature isn't 64 bytes"))?;
    VerifyingKey::from_bytes(key)
        .and_then(|k| k.verify_strict(&manifest, &sig))
        .map_err(|_| anyhow::anyhow!("the signature doesn't match"))?;
    let m: Manifest = serde_json::from_slice(&manifest).context("reading the manifest")?;
    // `file` becomes part of two URLs: a plain zip name only.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    if !m.file.ends_with(".zip") || !m.file.chars().all(plain) || m.file.starts_with('.') {
        bail!("the manifest names an odd file: {}", m.file);
    }
    if m.sha256.len() != 64 || !m.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("the manifest's sha256 isn't 64 hex digits");
    }
    if m.size == 0 || !is_hopper_tag(&m.version) {
        bail!("the manifest has no size or version");
    }
    Ok(m)
}

/// The mirror's newest release (any version; the caller compares).
fn from_mirror(base: &str, key: &[u8; 32]) -> anyhow::Result<Release> {
    use std::sync::OnceLock;
    use std::time::Duration;
    // A few seconds in all, no retry: GitHub is the fallback.
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        crate::net::agent(
            ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(5)))
                .user_agent(concat!("Hopper/", env!("CARGO_PKG_VERSION")))
                .build(),
        )
    });
    let body = agent
        .get(format!("{base}/latest.json"))
        .call()?
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_vec()?;
    let m = verify_manifest(&body, key)?;
    let v = m.version.trim_start_matches(['v', 'V']).to_string();
    Ok(Release {
        name: format!("Hopper {v}"),
        notes: m.notes,
        published: m.published,
        url: format!("{base}/{}", m.file),
        size: m.size,
        zipped: true,
        sha256: m.sha256.to_ascii_lowercase(),
        fallback: format!(
            "https://github.com/{}/releases/download/v{v}/{}",
            crate::settings::DEFAULT_UPDATE_REPO,
            m.file
        ),
        version: v,
    })
}

/// Whether `repo` is Hopper's own (a fork set in Settings skips the mirror).
fn is_own_repo(repo: &str) -> bool {
    repo.trim().trim_matches('/').eq_ignore_ascii_case(crate::settings::DEFAULT_UPDATE_REPO)
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// "1.2.10" as numbers; a leading "v" and any "-beta" tail are ignored.
fn parts(v: &str) -> Vec<u64> {
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

/// Total order on release versions ("1.0" equals "1.0.0"). Sorting needs a
/// real order: a comparator that says "greater" both ways makes `sort_by`
/// panic.
pub fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (parts(a), parts(b));
    let n = a.len().max(b.len());
    let get = |v: &Vec<u64>, i| v.get(i).copied().unwrap_or(0);
    (0..n)
        .map(|i| get(&a, i).cmp(&get(&b, i)))
        .find(|o| o.is_ne())
        .unwrap_or(std::cmp::Ordering::Equal)
}

/// Whether `candidate` is a later version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    compare(candidate, current).is_gt()
}

/// The release's Windows download: an .exe named like Hopper, else a zip.
fn pick(assets: &[GhAsset]) -> Option<(&GhAsset, bool)> {
    // Releases carry only Windows builds so far; one installed over a Linux
    // or macOS Hopper would leave it unable to start.
    if !cfg!(windows) {
        return None;
    }
    let named = |a: &&GhAsset| a.name.to_lowercase().contains("hopper");
    let ext = |a: &GhAsset, e: &str| a.name.to_lowercase().ends_with(e);
    assets
        .iter()
        .filter(named)
        .find(|a| ext(a, ".exe") && !a.name.to_lowercase().contains("setup"))
        .map(|a| (a, false))
        .or_else(|| assets.iter().filter(named).find(|a| ext(a, ".zip")).map(|a| (a, true)))
}

/// Hopper's own release tags are "v0.12.0"; the same repository also has
/// Hopper Server's ("hopperd-v0.7.0"), which aren't Hopper versions.
fn is_hopper_tag(tag: &str) -> bool {
    tag.strip_prefix(['v', 'V']).unwrap_or(tag).starts_with(|c: char| c.is_ascii_digit())
}

/// A published release with something to install.
fn installable(r: GhRelease) -> Option<Release> {
    if r.draft || r.prerelease || !is_hopper_tag(&r.tag_name) {
        return None;
    }
    let (asset, zipped) = pick(&r.assets)?;
    Some(Release {
        version: r.tag_name.trim_start_matches(['v', 'V']).to_string(),
        name: r.name.unwrap_or_else(|| r.tag_name.clone()),
        notes: r.body.unwrap_or_default(),
        published: r.published_at.unwrap_or_default(),
        url: asset.browser_download_url.clone(),
        size: asset.size,
        zipped,
        sha256: String::new(),
        fallback: String::new(),
    })
}

fn parse_release(r: GhRelease) -> Option<Release> {
    installable(r).filter(|r| is_newer(&r.version, CURRENT))
}

const GITHUB_API: &str = "https://api.github.com";

fn api(base: &str, repo: &str, path: &str) -> anyhow::Result<ureq::http::Response<ureq::Body>> {
    let repo = repo.trim().trim_matches('/');
    if repo.split('/').filter(|p| !p.is_empty()).count() != 2 {
        bail!("Set the repository as owner/name.");
    }
    let url = format!("{base}/repos/{repo}/{path}");
    crate::cf::agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .with_context(|| format!("reading Hopper's releases from {repo}"))
}

/// The newest release of `repo` ("owner/name") if it is newer than this
/// build and has something to install.
pub fn check(repo: &str) -> anyhow::Result<Option<Release>> {
    let key = base64::engine::general_purpose::STANDARD.decode(MIRROR_KEY).ok().and_then(|k| k.try_into().ok());
    check_from(repo, MIRROR, &key.expect("MIRROR_KEY is 32 bytes"), GITHUB_API)
}

fn check_from(repo: &str, mirror: &str, key: &[u8; 32], github: &str) -> anyhow::Result<Option<Release>> {
    // Only Windows builds are released (see `pick`).
    if cfg!(windows) && is_own_repo(repo) {
        match from_mirror(mirror, key) {
            // An older signed manifest (replayed, or a stale mirror) is
            // never offered.
            Ok(r) => return Ok(Some(r).filter(|r| is_newer(&r.version, CURRENT))),
            Err(e) => log::info!("update mirror: {e:#}; asking GitHub"),
        }
    }
    // Not "releases/latest": that is the newest release of any kind, which
    // can be a Hopper Server one and would hide a newer Hopper.
    let all: Vec<GhRelease> = api(github, repo, "releases?per_page=30")?
        .body_mut()
        .read_json()
        .context("reading the releases")?;
    Ok(sorted(all.into_iter().filter_map(parse_release).collect()).into_iter().next())
}

/// Every release of `repo` that can be installed, newest first.
pub fn list(repo: &str) -> anyhow::Result<Vec<Release>> {
    let all: Vec<GhRelease> = api(GITHUB_API, repo, "releases?per_page=100")?
        .body_mut()
        .read_json()
        .context("reading the releases")?;
    Ok(sorted(all.into_iter().filter_map(installable).collect()))
}

fn sorted(mut v: Vec<Release>) -> Vec<Release> {
    v.sort_by(|a, b| {
        if is_newer(&a.version, &b.version) {
            std::cmp::Ordering::Less
        } else if is_newer(&b.version, &a.version) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    v
}

/// The releases a move to `target` leaves out of `releases` (newest
/// first): the ones after it, up to the newest.
pub fn after<'a>(releases: &'a [Release], target: &str) -> Vec<&'a Release> {
    releases.iter().filter(|r| is_newer(&r.version, target)).collect()
}

/// A release's notes as shown in Hopper: GitHub's "Full Changelog" link
/// line dropped, the rest kept as Markdown.
pub fn clean_notes(body: &str) -> String {
    let md = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("**Full Changelog**"))
        .collect::<Vec<_>>()
        .join("\n");
    // `:sparkles:` and friends as emoji, as GitHub shows them.
    crate::emoji::shortcodes_markdown(md.trim()).into_owned()
}

/// The running exe and where the old one waits to be removed.
fn paths() -> anyhow::Result<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().context("finding Hopper's exe")?;
    let old = exe.with_extension("old.exe");
    Ok((exe, old))
}

/// Downloads `r` and puts it in place of the running exe, which moves aside
/// (Windows lets a running exe be renamed, not replaced). The new Hopper
/// runs from the next start; returns its path.
pub fn install(r: &Release, job: &crate::jobs::Job) -> anyhow::Result<PathBuf> {
    let (exe, old) = paths()?;
    install_to(r, job, &exe, &old)?;
    Ok(exe)
}

fn install_to(r: &Release, job: &crate::jobs::Job, exe: &Path, old: &Path) -> anyhow::Result<()> {
    job.detail(format!("Downloading Hopper {}", r.version));
    let bytes = match fetch(r, &r.url, job) {
        // The mirror failed: the same file from GitHub.
        Err(e) if !r.fallback.is_empty() && !job.is_cancelled() => {
            log::warn!("Hopper {} from {}: {e:#}; trying GitHub", r.version, r.url);
            fetch(r, &r.fallback, job)?
        }
        b => b?,
    };
    if r.zipped {
        job.detail(format!("Unpacking Hopper {}", r.version));
    }
    let new_exe = if r.zipped { exe_from_zip(&bytes)? } else { bytes };
    if new_exe.get(..2) != Some(b"MZ") {
        bail!("The download isn't a Windows program.");
    }
    job.detail(format!("Installing Hopper {}", r.version));
    swap(exe, old, &new_exe)?;
    job.detail(format!("Hopper {} is ready: restart to use it", r.version));
    Ok(())
}

/// `r`'s file from `url`, checked against its size and sha256.
fn fetch(r: &Release, url: &str, job: &crate::jobs::Job) -> anyhow::Result<Vec<u8>> {
    use sha2::Digest as _;
    // To a file first, so the task shows how far along it is (and can be
    // cancelled); a cut connection is retried once.
    let tmp = crate::paths::temp_dir().join(format!("hopper-{}.download", r.version));
    let started = std::time::Instant::now();
    let mut shown = started;
    let mb = |b: u64| b as f64 / 1_048_576.0;
    let expect = crate::cf::Expect { len: r.size, ..Default::default() };
    let got = crate::cf::download_checked(url, &tmp, &expect, Some(job), |n| {
        if r.size > 0 {
            job.progress(n as usize, r.size as usize);
        }
        // A few times a second is plenty for the words.
        if shown.elapsed().as_millis() >= 250 {
            shown = std::time::Instant::now();
            let speed = mb(n) / started.elapsed().as_secs_f64().max(0.1);
            job.detail(if r.size > 0 {
                format!("Downloading Hopper {} · {:.1} of {:.1} MB · {speed:.1} MB/s", r.version, mb(n), mb(r.size))
            } else {
                format!("Downloading Hopper {} · {:.1} MB · {speed:.1} MB/s", r.version, mb(n))
            });
        }
    });
    let bytes = got.and_then(|_| std::fs::read(&tmp).context("reading the download"));
    let _ = std::fs::remove_file(&tmp);
    let bytes = bytes.context("downloading the update")?;
    job.progress(0, 0);
    if r.size != 0 && bytes.len() as u64 != r.size {
        bail!("The download was cut short ({} of {} bytes).", bytes.len(), r.size);
    }
    if !r.sha256.is_empty() && !format!("{:x}", sha2::Sha256::digest(&bytes)).eq_ignore_ascii_case(&r.sha256) {
        bail!("The download doesn't match the release (sha256).");
    }
    Ok(bytes)
}

fn exe_from_zip(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("opening the zip")?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let name = f.name().to_lowercase();
        if name.rsplit('/').next() == Some("hopper.exe") {
            let mut out = Vec::new();
            std::io::copy(&mut f, &mut out)?;
            return Ok(out);
        }
    }
    bail!("The zip has no hopper.exe.")
}

/// Writes `bytes` as `exe`, moving the current one to `old` first and back
/// if anything fails.
fn swap(exe: &Path, old: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let staged = exe.with_extension("new.exe");
    std::fs::write(&staged, bytes).context("saving the update")?;
    let _ = std::fs::remove_file(old);
    rename_retrying(exe, old).context("moving the running Hopper aside")?;
    if let Err(e) = rename_retrying(&staged, exe) {
        let _ = rename_retrying(old, exe);
        return Err(e).context("putting the update in place");
    }
    Ok(())
}

/// Renames, retrying for a while: antivirus (Windows Defender) scans a
/// freshly written exe and holds it open, which makes a rename fail with
/// "being used by another process" for a few seconds.
fn rename_retrying(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = None;
    for i in 0..40 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            // 32 sharing violation, 5 access denied: both pass.
            Err(e) if matches!(e.raw_os_error(), Some(32) | Some(5)) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(100 + 25 * i));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("rename kept failing")))
}

/// Removes what an earlier update left behind; call at start.
pub fn clean_up() {
    if let Ok((exe, old)) = paths() {
        let _ = std::fs::remove_file(old);
        let _ = std::fs::remove_file(exe.with_extension("new.exe"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "1.0" and "1.0.0" are neither newer than the other; the old release
    /// sort answered "greater" both ways, which makes `sort_by` panic.
    #[test]
    fn release_versions_have_a_total_order() {
        use std::cmp::Ordering;
        assert_eq!(compare("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare("0.10.0", "0.9.9"), Ordering::Greater);
        assert!(is_newer("v1.2.1", "1.2"));
        assert!(!is_newer("1.2", "1.2.0"));
        let mut v = vec!["1.0.0", "1.0", "0.9", "1.0.1", "1.0", "v1.0.0"];
        v.sort_by(|a, b| compare(b, a));
        assert_eq!(v[0], "1.0.1");
        assert_eq!(v[5], "0.9");
        crate::scan::check_total_order(compare);
    }

    #[test]
    #[cfg(windows)]
    fn swap_waits_for_a_held_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = std::env::temp_dir().join(format!("hopper-swap-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (exe, old) = (d.join("hopper.exe"), d.join("hopper.old.exe"));
        std::fs::write(&exe, b"MZ old").unwrap();
        let staged = exe.with_extension("new.exe");
        std::fs::write(&staged, b"MZ new").unwrap();
        // Hold the staged file like a scanner does (no delete sharing) for a second.
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&staged).unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            drop(held);
        });
        rename_retrying(&exe, &old).unwrap();
        rename_retrying(&staged, &exe).unwrap();
        t.join().unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ new");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn versions_compare() {
        assert!(is_newer("v0.2.0", "0.1.9"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("v0.1.0-beta", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
    }

    fn asset(name: &str) -> GhAsset {
        GhAsset {
            name: name.into(),
            browser_download_url: format!("https://x/{name}"),
            size: 1,
        }
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "releases only offer Windows builds")]
    fn picks_the_exe_then_a_zip() {
        let a = [asset("hopper-setup.exe"), asset("hopper.zip"), asset("Hopper.exe")];
        assert_eq!(pick(&a).map(|(a, z)| (a.name.as_str(), z)), Some(("Hopper.exe", false)));
        let b = [asset("notes.txt"), asset("hopper-win64.zip")];
        assert_eq!(pick(&b).map(|(a, z)| (a.name.as_str(), z)), Some(("hopper-win64.zip", true)));
        assert!(pick(&[asset("other.exe")]).is_none());
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "releases only offer Windows builds")]
    fn skips_drafts_and_old_releases() {
        let r = |tag: &str, draft| GhRelease {
            tag_name: tag.into(),
            name: None,
            body: None,
            draft,
            prerelease: false,
            published_at: None,
            assets: vec![asset("hopper.exe")],
        };
        assert!(parse_release(r("v99.0.0", false)).is_some());
        assert!(parse_release(r("v99.0.0", true)).is_none());
        assert!(parse_release(r("v0.0.1", false)).is_none());
        // Hopper Server's releases share the repository, not Hopper's versions.
        let mut server = r("hopperd-v99.0.0", false);
        server.assets = vec![asset("hopperd-99.0.0-windows-x64.zip")];
        assert!(parse_release(server).is_none());
        assert!(super::is_hopper_tag("v0.12.0") && super::is_hopper_tag("0.12.0") && !super::is_hopper_tag("hopperd-v0.7.0"));
    }

    fn rel(v: &str) -> Release {
        Release {
            version: v.into(),
            name: v.into(),
            notes: String::new(),
            published: String::new(),
            url: String::new(),
            size: 0,
            zipped: false,
            sha256: String::new(),
            fallback: String::new(),
        }
    }

    // ---- The update mirror ----

    use base64::engine::general_purpose::STANDARD as B64;
    use ed25519_dalek::{Signer as _, SigningKey};
    use std::sync::{Arc, Mutex};

    /// A throwaway key for the tests (never the real one).
    fn test_key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn manifest(version: &str, zip: &[u8]) -> Vec<u8> {
        use sha2::Digest as _;
        serde_json::to_vec(&serde_json::json!({
            "version": version,
            "published": "2026-12-11T10:00:00Z",
            "notes": "Fixed a thing.",
            "file": format!("hopper-{version}-win64.zip"),
            "size": zip.len(),
            "sha256": format!("{:x}", sha2::Sha256::digest(zip)),
        }))
        .unwrap()
    }

    fn envelope(manifest: &[u8], sig: &[u8]) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"manifest": B64.encode(manifest), "signature": B64.encode(sig)})).unwrap()
    }

    fn signed(manifest: &[u8]) -> Vec<u8> {
        envelope(manifest, &test_key().sign(manifest).to_bytes())
    }

    fn zip_with_exe(exe: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        z.start_file("hopper.exe", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        z.write_all(exe).unwrap();
        z.finish().unwrap().into_inner()
    }

    /// What the test server answers for a path: a status and body, or a
    /// body cut off before its stated length.
    #[derive(Clone)]
    enum Reply {
        Ok(Vec<u8>),
        Status(u16),
        Cut(Vec<u8>),
        Hang,
    }

    /// A tiny HTTP server on a free loopback port; records each path asked.
    struct Server {
        base: String,
        hits: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        fn hit(&self, path: &str) -> bool {
            self.hits.lock().unwrap().iter().any(|h| h.starts_with(path))
        }
    }

    fn serve(routes: Vec<(&'static str, Reply)>) -> Server {
        use std::io::{BufRead as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(Mutex::new(Vec::new()));
        let seen = hits.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let (routes, seen) = (routes.clone(), seen.clone());
                std::thread::spawn(move || {
                    let mut r = std::io::BufReader::new(conn.try_clone().unwrap());
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                    }
                    seen.lock().unwrap().push(path.clone());
                    let reply = routes.iter().find(|(p, _)| path.split('?').next() == Some(*p)).map(|(_, r)| r.clone());
                    let mut c = conn;
                    let head = |status: u16, len: usize| {
                        format!("HTTP/1.1 {status} X\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n")
                    };
                    let _ = match reply.unwrap_or(Reply::Status(404)) {
                        Reply::Ok(b) => c.write_all(head(200, b.len()).as_bytes()).and_then(|_| c.write_all(&b)),
                        Reply::Status(s) => c.write_all(head(s, 0).as_bytes()),
                        Reply::Cut(b) => c.write_all(head(200, b.len() + 1000).as_bytes()).and_then(|_| c.write_all(&b)),
                        Reply::Hang => {
                            std::thread::sleep(std::time::Duration::from_secs(30));
                            Ok(())
                        }
                    };
                });
            }
        });
        Server { base, hits }
    }

    fn key_bytes() -> [u8; 32] {
        test_key().verifying_key().to_bytes()
    }

    #[test]
    fn mirror_manifest_must_verify() {
        let m = manifest("1.2.3", b"zip");
        let key = key_bytes();
        let ok = verify_manifest(&signed(&m), &key).unwrap();
        assert_eq!((ok.version.as_str(), ok.size, ok.file.as_str()), ("1.2.3", 3, "hopper-1.2.3-win64.zip"));
        // One byte changed after signing.
        let sig = test_key().sign(&m).to_bytes();
        let mut tampered = m.clone();
        tampered[5] ^= 1;
        assert!(verify_manifest(&envelope(&tampered, &sig), &key).is_err());
        // Signed with another key.
        let other = SigningKey::from_bytes(&[9u8; 32]);
        assert!(verify_manifest(&envelope(&m, &other.sign(&m).to_bytes()), &key).is_err());
        // Signature cut short, or missing.
        assert!(verify_manifest(&envelope(&m, &sig[..63]), &key).is_err());
        assert!(verify_manifest(&envelope(&m, b""), &key).is_err());
        // Signed, but not a manifest.
        assert!(verify_manifest(&signed(b"{\"version\":"), &key).is_err());
        assert!(verify_manifest(&signed(b"{\"version\":\"1.2.3\"}"), &key).is_err());
        // Not an envelope at all.
        assert!(verify_manifest(b"<html>", &key).is_err());
        assert!(verify_manifest(&m, &key).is_err());
        // A file name that would leave the folder.
        let odd = String::from_utf8(m.clone()).unwrap().replace("hopper-1.2.3-win64.zip", "../x.zip");
        assert!(verify_manifest(&signed(odd.as_bytes()), &key).is_err());
    }

    /// A manifest signed by `scripts/publish-mirror.ps1` (`openssl pkeyutl
    /// -sign -rawin`) with a throwaway key verifies.
    #[test]
    fn openssl_signature_verifies() {
        // `publish-mirror.ps1 -Tag v0.105.3 -DryRun` output (Git for Windows'
        // OpenSSL 3.5) for a fake zip, and that throwaway key's public half.
        let key: [u8; 32] = B64.decode("mxbqh/UMlpIQG6gd6Hwmk2eq1/0YVOTsjEPtKnCwvlU=").unwrap().try_into().unwrap();
        let body = br#"{"manifest":"eyJ2ZXJzaW9uIjoiMC4xMDUuMyIsInB1Ymxpc2hlZCI6IjIwMjYtMTItMTFUMTg6Mzg6MzhaIiwibm90ZXMiOiJNaXJyb3IgdGVzdCBub3RlcyDinKggw6lcblxuLSBPbmVcbi0gVHdvIiwiZmlsZSI6ImhvcHBlci0wLjEwNS4zLXdpbjY0LnppcCIsInNpemUiOjEzMSwic2hhMjU2IjoiMzY1NmZkMjE1ZjBiOGI1MmEwM2VkMzAxODU5YzRlNTEwYTc2M2YxYWNjZDNkYTZkMWZjZDQyMGY0Mjk2YjAzMCJ9","signature":"dHUYtLrUInv51UwPQLt84/8/KPNNLgEt8PadAIHsAQk7aLNnZwp7Bix1oErOo3E3v9/gSk0W4js+qqNRJkshDQ=="}"#;
        let m = verify_manifest(body, &key).unwrap();
        assert_eq!((m.version.as_str(), m.size), ("0.105.3", 131));
        assert_eq!(m.notes, "Mirror test notes ✨ é\n\n- One\n- Two");
        assert!(verify_manifest(body, &key_bytes()).is_err());
        // The built-in key decodes.
        assert_eq!(B64.decode(MIRROR_KEY).unwrap().len(), 32);
    }

    fn github_release(base: &str, version: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!([{
            "tag_name": format!("v{version}"),
            "assets": [{"name": "hopper.exe", "browser_download_url": format!("{base}/gh/hopper.exe"), "size": 3}],
        }]))
        .unwrap()
    }

    const OWN: &str = crate::settings::DEFAULT_UPDATE_REPO;
    const RELEASES: &str = "/repos/watdafawx/hopper/releases";

    #[test]
    #[cfg_attr(not(windows), ignore = "releases only offer Windows builds")]
    fn mirror_offers_only_a_newer_release() {
        let zip = b"zip".to_vec();
        let s = serve(vec![
            ("/new/latest.json", Reply::Ok(signed(&manifest("99.0.0", &zip)))),
            ("/old/latest.json", Reply::Ok(signed(&manifest("0.0.1", &zip)))),
            ("/same/latest.json", Reply::Ok(signed(&manifest(CURRENT, &zip)))),
        ]);
        let key = key_bytes();
        let r = check_from(OWN, &format!("{}/new", s.base), &key, &s.base).unwrap().unwrap();
        assert_eq!(r.version, "99.0.0");
        assert_eq!(r.url, format!("{}/new/hopper-99.0.0-win64.zip", s.base));
        assert_eq!(r.fallback, "https://github.com/watdafawx/hopper/releases/download/v99.0.0/hopper-99.0.0-win64.zip");
        assert!(r.zipped && r.size == 3 && r.sha256.len() == 64);
        // Older (a replayed manifest) or the same: nothing, and GitHub isn't asked.
        assert_eq!(check_from(OWN, &format!("{}/old", s.base), &key, &s.base).unwrap(), None);
        assert_eq!(check_from(OWN, &format!("{}/same", s.base), &key, &s.base).unwrap(), None);
        assert!(!s.hit("/repos/"));
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "releases only offer Windows builds")]
    fn a_bad_or_missing_mirror_falls_back_to_github() {
        let m = manifest("99.0.0", b"zip");
        let other = SigningKey::from_bytes(&[9u8; 32]);
        let s = serve(vec![
            (RELEASES, Reply::Ok(github_release("http://x", "98.0.0"))),
            ("/forged/latest.json", Reply::Ok(envelope(&m, &other.sign(&m).to_bytes()))),
            ("/broken/latest.json", Reply::Ok(b"{\"manifest\":".to_vec())),
            ("/down/latest.json", Reply::Status(503)),
            ("/slow/latest.json", Reply::Hang),
        ]);
        let key = key_bytes();
        for mirror in ["/forged", "/broken", "/down", "/missing", "/slow"] {
            let r = check_from(OWN, &format!("{}{mirror}", s.base), &key, &s.base).unwrap().unwrap();
            assert_eq!(r.version, "98.0.0", "{mirror}");
            assert!(r.sha256.is_empty() && r.fallback.is_empty(), "{mirror}");
            assert!(s.hit(&format!("{mirror}/latest.json")), "{mirror}");
        }
        // Nothing listening at all.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        assert_eq!(check_from(OWN, &dead, &key, &s.base).unwrap().unwrap().version, "98.0.0");
        // A fork in Settings never asks the mirror.
        let fork = serve(vec![
            ("/repos/someone/fork/releases", Reply::Ok(github_release(&s.base, "97.0.0"))),
            ("/m/latest.json", Reply::Ok(signed(&m))),
        ]);
        let r = check_from("someone/fork", &format!("{}/m", fork.base), &key, &fork.base).unwrap().unwrap();
        assert_eq!(r.version, "97.0.0");
        assert!(!fork.hit("/m/"));
    }

    /// The whole install on a temp exe: download, sha256, unzip, swap.
    fn install_temp(r: &Release) -> (anyhow::Result<()>, Vec<u8>) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("hopper-mirror-install-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (exe, old) = (d.join("hopper.exe"), d.join("hopper.old.exe"));
        std::fs::write(&exe, b"MZ old").unwrap();
        let job = crate::jobs::Jobs::default().start("t");
        let res = install_to(r, &job, &exe, &old);
        let now = std::fs::read(&exe).unwrap();
        std::fs::remove_dir_all(&d).ok();
        (res, now)
    }

    #[test]
    fn install_checks_sha256_and_retries_from_github() {
        use sha2::Digest as _;
        let zip = zip_with_exe(b"MZ new");
        let s = serve(vec![
            ("/mirror/good.zip", Reply::Ok(zip.clone())),
            ("/mirror/cut.zip", Reply::Cut(zip[..10].to_vec())),
            ("/mirror/wrong.zip", Reply::Ok(zip_with_exe(b"MZ bad"))),
            ("/gh/good.zip", Reply::Ok(zip.clone())),
            ("/gh/wrong.zip", Reply::Ok(zip_with_exe(b"MZ bad"))),
        ]);
        let r = |url: &str, fallback: &str| Release {
            url: format!("{}{url}", s.base),
            fallback: if fallback.is_empty() { String::new() } else { format!("{}{fallback}", s.base) },
            size: zip.len() as u64,
            zipped: true,
            sha256: format!("{:x}", sha2::Sha256::digest(&zip)),
            ..rel("99.0.0")
        };
        // Straight from the mirror.
        let (res, exe) = install_temp(&r("/mirror/good.zip", "/gh/good.zip"));
        res.unwrap();
        assert_eq!(exe, b"MZ new");
        assert!(!s.hit("/gh/"));
        // Missing, cut short or wrong on the mirror: once more from GitHub.
        for bad in ["/mirror/missing.zip", "/mirror/cut.zip", "/mirror/wrong.zip"] {
            let (res, exe) = install_temp(&r(bad, "/gh/good.zip"));
            res.unwrap_or_else(|e| panic!("{bad}: {e:#}"));
            assert_eq!(exe, b"MZ new", "{bad}");
            assert!(s.hit(bad), "{bad}");
        }
        // Wrong in both places: refused, the old exe stays.
        let (res, exe) = install_temp(&r("/mirror/wrong.zip", "/gh/wrong.zip"));
        assert!(format!("{:#}", res.unwrap_err()).contains("sha256"));
        assert_eq!(exe, b"MZ old");
        // No sha256 (a release from the list): as before, no check.
        let (res, exe) = install_temp(&Release { sha256: String::new(), ..r("/gh/wrong.zip", "") });
        res.unwrap();
        assert_eq!(exe, b"MZ bad");
    }

    #[test]
    fn lists_newest_first_and_what_a_rollback_drops() {
        let v = sorted(vec![rel("0.8.9"), rel("0.8.20"), rel("0.8.10")]);
        let names: Vec<_> = v.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(names, ["0.8.20", "0.8.10", "0.8.9"]);
        let lost: Vec<_> = after(&v, "0.8.9").iter().map(|r| r.version.as_str()).collect();
        assert_eq!(lost, ["0.8.20", "0.8.10"]);
        assert!(after(&v, "0.8.20").is_empty());
    }

    #[test]
    fn notes_drop_the_compare_link() {
        let body = "Fixed a thing.\n\n- Commit\n\n**Full Changelog**: https://x/compare/a...b\n";
        assert_eq!(clean_notes(body), "Fixed a thing.\n\n- Commit");
    }

    #[test]
    fn swap_moves_the_old_exe_aside() {
        let dir = std::env::temp_dir().join(format!("hopper-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("hopper.exe");
        let old = dir.join("hopper.old.exe");
        std::fs::write(&exe, b"MZold").unwrap();
        swap(&exe, &old, b"MZnew").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZnew");
        assert_eq!(std::fs::read(&old).unwrap(), b"MZold");
        std::fs::remove_dir_all(dir).ok();
    }
}
