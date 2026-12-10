//! The last crash of a server folder: Hopper Server answers for the
//! folders it manages; others are read here with the crash rules. The
//! signatures themselves live in hopper-crash's `crashscan`.

pub use hopper_crash::crashscan::*;

use std::path::Path;
use std::sync::LazyLock;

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
    #[ignore = "reads the real servers"]
    fn real_servers() {
        for e in std::fs::read_dir(r"Q:\Minecraft\packs").unwrap().flatten() {
            let c = last_crash(&e.path());
            println!("{}: {:?}", e.file_name().to_string_lossy(), c.map(|c| (c.headline, c.suspects)));
        }
    }
}
