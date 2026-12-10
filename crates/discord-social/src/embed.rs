//! Finding the SDK DLL: unpacked from the copy built into release exes, or
//! (dev builds) the path in `HOPPER_DISCORD_SDK_DLL`.

use std::io;
use std::path::{Path, PathBuf};

const DLL_NAME: &str = "discord_partner_sdk.dll";

#[cfg(discord_sdk_embed)]
static PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/discord_partner_sdk.dll.deflate"));

/// Where the DLL for this build is, unpacking the embedded copy on first use.
pub fn ensure_dll(data_dir: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    #[cfg(discord_sdk_embed)]
    {
        let size: u64 = env!("DISCORD_SDK_EMBED_SIZE").parse().ok()?;
        return ensure_in(data_dir, env!("DISCORD_SDK_EMBED_KEY"), size, || {
            use std::io::Read;
            let mut out = Vec::with_capacity(size as usize);
            flate2::read::DeflateDecoder::new(PACKED).read_to_end(&mut out)?;
            Ok(out)
        })
        .ok();
    }
    #[cfg(not(discord_sdk_embed))]
    {
        let _ = data_dir;
        std::env::var_os("HOPPER_DISCORD_SDK_DLL").map(PathBuf::from).filter(|p| p.is_file())
    }
}

/// `<data_dir>/discord/<key>/discord_partner_sdk.dll`, written from `unpack`
/// unless a file of `size` bytes is already there. Folders of other keys (old
/// SDK versions) are removed. Writes to a temp file and renames, so a crash
/// never leaves a half-written DLL under the final name.
pub(crate) fn ensure_in(
    data_dir: &Path,
    key: &str,
    size: u64,
    unpack: impl FnOnce() -> io::Result<Vec<u8>>,
) -> io::Result<PathBuf> {
    let root = data_dir.join("discord");
    let dir = root.join(key);
    let dll = dir.join(DLL_NAME);
    if std::fs::metadata(&dll).is_ok_and(|m| m.len() == size) {
        remove_other_versions(&root, key);
        return Ok(dll);
    }
    std::fs::create_dir_all(&dir)?;
    let bytes = unpack()?;
    if bytes.len() as u64 != size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unpacked SDK has the wrong size"));
    }
    let tmp = dir.join(format!("{DLL_NAME}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, &bytes)?;
    if let Err(e) = std::fs::rename(&tmp, &dll) {
        let _ = std::fs::remove_file(&tmp);
        // Another Hopper may have won the race (the DLL is loaded and locked).
        if !std::fs::metadata(&dll).is_ok_and(|m| m.len() == size) {
            return Err(e);
        }
    }
    remove_other_versions(&root, key);
    Ok(dll)
}

fn remove_other_versions(root: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for e in entries.flatten() {
        if e.file_name() != keep && e.path().is_dir() {
            // A running Hopper may still have an old DLL loaded; ignore failures.
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-ds-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn unpacks_once_then_reuses() {
        let d = temp("once");
        let p = ensure_in(&d, "aa", 3, || Ok(vec![1, 2, 3])).unwrap();
        assert_eq!(p, d.join("discord").join("aa").join(DLL_NAME));
        assert_eq!(std::fs::read(&p).unwrap(), [1, 2, 3]);
        // Second call must not unpack again.
        let p2 = ensure_in(&d, "aa", 3, || panic!("unpacked twice")).unwrap();
        assert_eq!(p, p2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn wrong_size_file_is_replaced_and_old_versions_removed() {
        let d = temp("old");
        ensure_in(&d, "old", 1, || Ok(vec![9])).unwrap();
        let bad = d.join("discord").join("new");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join(DLL_NAME), [0u8]).unwrap();
        let p = ensure_in(&d, "new", 2, || Ok(vec![4, 5])).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), [4, 5]);
        assert!(!d.join("discord").join("old").exists());
        assert!(std::fs::read_dir(bad).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn size_mismatch_from_unpack_is_an_error() {
        let d = temp("bad");
        assert!(ensure_in(&d, "k", 5, || Ok(vec![1])).is_err());
        assert!(!d.join("discord").join("k").join(DLL_NAME).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(all(windows, discord_sdk_embed))]
    #[test]
    fn embedded_dll_unpacks_and_loads() {
        let d = temp("real");
        let p = ensure_dll(&d).expect("embedded DLL unpacks");
        let want: u64 = env!("DISCORD_SDK_EMBED_SIZE").parse().unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), want);
        // Loads the library only; no login.
        assert!(crate::Discord::load(&p, 1580151496673202208).is_ok());
        // The DLL stays loaded by this process, so don't try to delete it.
    }
}
