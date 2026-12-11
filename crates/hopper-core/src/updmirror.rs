//! The update mirror both apps ask before GitHub (static files on
//! Cloudflare; GitHub is slow for some players). Hopper desktop's files are
//! under `hopper/`, Hopper Server's under `hopperd/`. Each folder's
//! `latest.json` is a manifest signed with [`KEY`]; what a manifest holds is
//! up to each app (`selfupdate`, hopperd's `autoupdate`). Anything that
//! doesn't verify, or no answer within a few seconds, means: ask GitHub.

use anyhow::Context as _;
use base64::Engine as _;
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// The mirror's address; each app's files sit in a folder under it.
pub const HOST: &str = "https://updates.kyuubi.dev";

/// The ed25519 public key (raw 32 bytes, base64) every manifest on the
/// mirror is signed with. `scripts/publish-mirror.ps1` reads it from here.
pub const KEY: &str = "+dGGJ5MIVd2eEQWoV5lI1Ts3i6U0KJxU+fd9+D5kfDg=";

/// [`KEY`] as bytes.
pub fn key() -> [u8; 32] {
    let k = base64::engine::general_purpose::STANDARD.decode(KEY).ok().and_then(|k| k.try_into().ok());
    k.expect("the mirror KEY is 32 bytes")
}

/// `latest.json`: the manifest's exact bytes and their signature, both
/// base64. One file, so a half-done upload can't pair a new manifest with an
/// old signature.
#[derive(Deserialize)]
struct Signed {
    manifest: String,
    signature: String,
}

/// The manifest in `body` (a `latest.json`) if its signature verifies with
/// `key` and it reads as a `T`. The caller checks the fields.
pub fn open<T: DeserializeOwned>(body: &[u8], key: &[u8; 32]) -> anyhow::Result<T> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let b64 = base64::engine::general_purpose::STANDARD;
    let signed: Signed = serde_json::from_slice(body).context("reading latest.json")?;
    let manifest = b64.decode(signed.manifest.trim()).context("decoding the manifest")?;
    let sig = b64.decode(signed.signature.trim()).context("decoding the signature")?;
    let sig = Signature::from_slice(&sig).map_err(|_| anyhow::anyhow!("the signature isn't 64 bytes"))?;
    VerifyingKey::from_bytes(key)
        .and_then(|k| k.verify_strict(&manifest, &sig))
        .map_err(|_| anyhow::anyhow!("the signature doesn't match"))?;
    serde_json::from_slice(&manifest).context("reading the manifest")
}

/// `<base>/latest.json`, verified: a few seconds in all, no retry, at most
/// 1 MiB (GitHub is the fallback).
pub fn fetch<T: DeserializeOwned>(base: &str, key: &[u8; 32]) -> anyhow::Result<T> {
    use std::sync::OnceLock;
    use std::time::Duration;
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
    open(&body, key)
}

/// A file name that is safe inside two URLs (the mirror's and GitHub's):
/// letters, digits, `.`, `-`, `_`, not starting with a dot.
pub fn plain_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    !name.is_empty() && !name.starts_with('.') && name.chars().all(plain)
}

/// 64 hex digits.
pub fn is_sha256(hex: &str) -> bool {
    hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_decodes() {
        assert_eq!(key().len(), 32);
    }

    #[test]
    fn names_and_hashes() {
        assert!(plain_name("hopperd-0.86.2-windows-x64.zip") && plain_name("hopper-1.0.0-win64.zip"));
        for odd in ["", ".zip", "../x.zip", "a/b.zip", "a b.zip", "a?x.zip", "a%2f.zip"] {
            assert!(!plain_name(odd), "{odd}");
        }
        assert!(is_sha256(&"aB".repeat(32)));
        assert!(!is_sha256(&"a".repeat(63)) && !is_sha256(&"g".repeat(64)));
    }
}
