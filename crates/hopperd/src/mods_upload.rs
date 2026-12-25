//! Dropping a jar onto a server's Mods tab: `POST /api/v1/servers/{id}/mods/upload?name=x.jar`.
//! The body is the file itself (one request per file, so the browser can show
//! progress). It is written into the server's `mods/` folder, as desktop does
//! for a jar dropped on an instance; the name is cleaned first so nothing can
//! land outside that folder.
//!
//! With `staged=1` the body is empty: the jar was already sent in resumable
//! chunks (the file routes' uploads) to `mods/.{name}.upload`, the place this
//! route writes it anyway, and only the rest happens here. Desktop sends big
//! jars that way so a dropped connection costs one chunk, not the whole jar.

use crate::api::{ApiResult, bad};
use crate::App;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::post;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use hopper_core::actor::Who;
use hopper_core::backups::Saved;
use hopper_core::install;
use hopper_core::instances::Instance;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path as FsPath;
use std::sync::Arc;
use tokio::io::AsyncWriteExt as _;
use tokio_stream::StreamExt as _;

/// Largest jar accepted. Big mods are well under this.
pub const MAX_JAR: usize = 512 * 1024 * 1024;

pub fn routes() -> Router<Arc<App>> {
    Router::new().route("/api/v1/servers/{id}/mods/upload", post(upload).layer(DefaultBodyLimit::max(MAX_JAR)))
}

/// A file name that is safe to create in `mods/`: just a name (any folder
/// part the browser sent is dropped), ending in ".jar", with nothing
/// Windows refuses.
pub fn clean_name(raw: &str) -> Result<String, String> {
    let name = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err("The file has no name.".into());
    }
    if name.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c)) {
        return Err(format!("{name}: the name has characters a file can't have."));
    }
    if name.ends_with('.') || name.len() > 200 {
        return Err(format!("{name}: the name is not usable."));
    }
    if !name.to_ascii_lowercase().ends_with(".jar") {
        return Err(format!("{name}: only .jar files go into mods."));
    }
    // Names Windows keeps for devices ("con.jar" opens the console).
    let stem = name.split('.').next().unwrap_or("").to_ascii_lowercase();
    let reserved = ["con", "prn", "aux", "nul"].contains(&stem.as_str())
        || ["com", "lpt"].iter().any(|p| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n != "0" && n.chars().all(|c| c.is_ascii_digit())));
    if reserved {
        return Err(format!("{name}: Windows keeps that name."));
    }
    Ok(name.to_string())
}

/// Where `name` goes inside `mods_dir`, checked to stay in it.
pub fn dest_in(mods_dir: &FsPath, name: &str) -> Result<std::path::PathBuf, String> {
    let name = clean_name(name)?;
    let dest = mods_dir.join(&name);
    if dest.parent() != Some(mods_dir) {
        return Err("That name points outside the mods folder.".into());
    }
    Ok(dest)
}

async fn upload(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: Body,
) -> ApiResult<Response> {
    let e = crate::mods_api::entry(&app, &headers, &method, &id)?;
    let name = clean_name(q.get("name").map_or("", |s| s.as_str())).map_err(bad)?;
    // What to do when the jar is a mod the server has already: "ask" (the
    // default) answers 409 with what's there, "replace" or "both" go on.
    let on_conflict = q.get("conflict").map_or("ask", |s| s.as_str()).to_string();
    let mods = e.root.join("mods");
    let dest = dest_in(&mods, &name).map_err(bad)?;
    tokio::fs::create_dir_all(&mods).await.map_err(bad)?;
    // Written beside the target and moved in when whole, so a dropped
    // connection never leaves half a jar the server would try to load.
    let part = mods.join(format!(".{name}.upload"));
    let mut size = 0u64;
    let mut head: Vec<u8> = Vec::with_capacity(4);
    let staged = q.get("staged").is_some_and(|v| v == "1");
    let written: Result<(), String> = if staged {
        // Sent before in chunks: read what arrived instead of the body.
        async {
            use tokio::io::AsyncReadExt as _;
            let mut f = tokio::fs::File::open(&part).await.map_err(|_| "the jar hadn't arrived; send it again".to_string())?;
            size = f.metadata().await.map_err(|x| x.to_string())?.len();
            let mut b = [0u8; 4];
            let n = f.read(&mut b).await.map_err(|x| x.to_string())?;
            head.extend_from_slice(&b[..n]);
            Ok(())
        }
        .await
    } else {
        async {
            let mut f = tokio::fs::File::create(&part).await.map_err(|x| x.to_string())?;
            let mut s = body.into_data_stream();
            while let Some(chunk) = s.next().await {
                let chunk = chunk.map_err(|x| x.to_string())?;
                if head.len() < 4 {
                    head.extend(chunk.iter().take(4 - head.len()));
                }
                size += chunk.len() as u64;
                f.write_all(&chunk).await.map_err(|x| x.to_string())?;
            }
            f.flush().await.map_err(|x| x.to_string())?;
            Ok(())
        }
        .await
    };
    if let Err(m) = written {
        let _ = tokio::fs::remove_file(&part).await;
        log::warn!("mod upload {name} to server {id}: {m}");
        return Err(bad(format!("{name}: the upload broke off ({m}).")));
    }
    // A jar is a zip file.
    if size == 0 || head != b"PK\x03\x04" {
        let _ = tokio::fs::remove_file(&part).await;
        log::warn!("mod upload {name} to server {id}: not a jar ({size} bytes{})", if staged { ", sent in chunks" } else { "" });
        return Err(bad(format!("{name} isn't a jar file.")));
    }
    let by = crate::mods_api::changer(&app, &headers, &method);
    let (e2, dest2, part2, name2) = (e.clone(), dest.clone(), part.clone(), name.clone());
    let done = tokio::task::spawn_blocking(move || -> anyhow::Result<Result<bool, Value>> {
        // A server whose mod list can't be read still takes the jar; History
        // just can't note it.
        let inst = crate::mods_api::instance_of(&e2).map_err(|x| log::warn!("mod upload {name2}: the mod list can't be read: {x:#}")).ok();
        place(inst, &part2, &dest2, &name2, &on_conflict, by, |from, to| std::fs::rename(from, to))
    })
    .await
    .map_err(bad)?;
    let replaced = match done {
        Err(x) => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(bad(format!("{x:#}")));
        }
        Ok(Err(conflict)) => return Ok((StatusCode::CONFLICT, Json(conflict)).into_response()),
        Ok(Ok(r)) => r,
    };
    // The jar is new: the last update check doesn't know it.
    crate::mods_api::forget_updates(&e.id);
    // TODO(server-live-sync): broadcast the mod-changed event here once
    // claude/distracted-banach-512d85 is on main.
    Ok(Json(json!({ "name": name, "size": size, "replaced": replaced, "running": e.server.state().is_alive() })).into_response())
}

/// Moves the whole jar `part` (in `mods/`) to `dest` for the upload `name`,
/// as its `on_conflict` says, and notes it in History.
///
/// History's rows, so the Mods tab's History matches what happened:
/// - a new jar is one "Added" row ([`Did::Added`]);
/// - a replacement is one row: the old jar set aside, and the new one added
///   (another file name) or swapped in ("Replaced", the same file name).
///   Undo of the row takes the new jar out and puts the old one back.
///
/// When the jar can't be moved in after the old ones were set aside, the old
/// ones are put back, as if nothing happened. `rename` moves the file (the
/// tests make it fail). `inst` is None when the mod list can't be read: the
/// jar still goes in, unnoted.
///
/// Returns `Ok(Err(conflict))` when the server has the mod and `on_conflict`
/// is "ask": nothing is changed and the upload's part is removed.
fn place(
    inst: Option<Instance>,
    part: &FsPath,
    dest: &FsPath,
    name: &str,
    on_conflict: &str,
    by: Who,
    rename: impl FnOnce(&FsPath, &FsPath) -> std::io::Result<()>,
) -> anyhow::Result<Result<bool, Value>> {
    let mods = dest.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let new = hopper_core::scan::scan_file(part);
    let new_version = if new.version.is_empty() { hopper_core::scan::version_from_file_name(name) } else { new.version.clone() };
    // The same mod already on the server: by its id from the jar, not
    // by file name (a new version usually has another name); the same
    // file name is the same mod whatever the jar says.
    let found: Vec<_> = hopper_core::rigsync::mods_with_off(&mods)?
        .into_iter()
        .filter(|m| m.file_name.eq_ignore_ascii_case(name) || (!new.mod_id.is_empty() && m.mod_id == new.mod_id))
        .collect();
    let same_name = found.iter().any(|m| m.file_name.eq_ignore_ascii_case(name));
    if !found.is_empty() {
        if on_conflict == "ask" {
            let old = &found[0];
            let old_version = if old.version.is_empty() { hopper_core::scan::version_from_file_name(&old.file_name) } else { old.version.clone() };
            let _ = std::fs::remove_file(part);
            return Ok(Err(json!({
                "error": format!("{} is already on the server.", new.mod_name),
                "conflict": { "mod": new.mod_name, "old_file": old.file_name, "old_version": old_version, "new_version": new_version, "same_name": same_name },
            })));
        }
        if on_conflict == "both" && same_name {
            let _ = std::fs::remove_file(part);
            anyhow::bail!("{name} is already there under that name; both can't stay.");
        }
    }
    let replacing = on_conflict == "replace" && !found.is_empty();
    if replacing && inst.is_none() {
        let _ = std::fs::remove_file(part);
        anyhow::bail!("The server's mod list can't be read, so {name} can't replace what is there.");
    }
    let Some(mut inst) = inst else {
        rename(part, dest)?;
        return Ok(Ok(false));
    };
    // One row in History for all of it, in the name of whoever dropped it.
    let _row = hopper_core::actor::batch(&inst.root, by);
    // What the replaced mod keeps (read before its entry goes): the entry of
    // the same file name, else of another copy. Off stays off.
    let old = replacing
        .then(|| {
            let by_name = |f: &str| inst.addons.iter().find(|a| a.folder() == "mods" && a.file_name.eq_ignore_ascii_case(f));
            by_name(name).or_else(|| found.iter().find_map(|m| by_name(&m.file_name))).cloned()
        })
        .flatten();
    let off = replacing && found.iter().all(|m| m.off);
    let to = if off { hopper_core::sync::disabled_path(dest) } else { dest.to_path_buf() };
    // The jars set aside, as History holds them.
    let mut set_aside: Vec<Saved> = Vec::new();
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    if replacing {
        // The old jars go where a removal puts them (the Mods tab's History),
        // so they can come back.
        for m in &found {
            let gone = crate::mods_api::index_of(&mut inst, &m.file_name).and_then(|i| install::remove(&mut inst, i).map_err(install::explain_locked));
            let kept = hopper_core::backups::newest_aside(&inst.root, &format!("mods/{}", m.file_name), since);
            match gone {
                // A jar the game holds is only queued for removal (nothing
                // set aside yet): it goes once the game lets go.
                Ok(()) => set_aside.extend(kept),
                Err(x) => {
                    put_back(&mut inst, &set_aside);
                    let _ = std::fs::remove_file(part);
                    return Err(x);
                }
            }
        }
    }
    if let Err(x) = rename(part, &to) {
        put_back(&mut inst, &set_aside);
        let _ = std::fs::remove_file(part);
        return Err(anyhow::Error::from(x).context(format!("moving {name} into mods")));
    }
    // The same file name swapped in is the old file's replacement: one
    // "Replaced" row and no second "Added" one for the same file.
    let same = set_aside.iter().find(|f| f.restore_to.trim_end_matches(".disabled").eq_ignore_ascii_case(&format!("mods/{name}")));
    let swapped = same.is_some();
    if let Some(old) = same {
        hopper_core::backups::note_replaced(old, name);
    }
    inst.addons.retain(|a| !(a.folder() == "mods" && a.file_name.eq_ignore_ascii_case(name)));
    let mod_name = if new.mod_name.is_empty() { name } else { &new.mod_name };
    let mut entry = install::dropped_entry(name, mod_name, old.as_ref(), off);
    // Only a named jar that is there: nothing to add to History a second time.
    entry.found = swapped;
    inst.addons.push(entry);
    if let Err(x) = inst.save() {
        // The jar is in; only the note is missing.
        log::warn!("mod upload {name}: History couldn't note it: {x:#}");
    }
    Ok(Ok(!set_aside.is_empty()))
}

/// Puts jars an upload set aside back where they were (the upload didn't
/// happen): History's own Undo, which also drops their entries from it.
fn put_back(inst: &mut Instance, set_aside: &[Saved]) {
    for f in set_aside.iter().rev() {
        if let Err(x) = hopper_core::undo::undo(inst, f) {
            log::warn!("mod upload: putting {} back: {x:#}", f.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_jar_names_pass() {
        assert_eq!(clean_name("jei-1.21.1-19.jar").unwrap(), "jei-1.21.1-19.jar");
        assert_eq!(clean_name("Some Mod [fabric].JAR").unwrap(), "Some Mod [fabric].JAR");
    }

    #[test]
    fn folders_are_dropped_from_names() {
        assert_eq!(clean_name("../../evil.jar").unwrap(), "evil.jar");
        assert_eq!(clean_name("..\\..\\evil.jar").unwrap(), "evil.jar");
        assert_eq!(clean_name("C:\\Users\\me\\a.jar").unwrap(), "a.jar");
        assert_eq!(clean_name("/etc/a.jar").unwrap(), "a.jar");
    }

    #[test]
    fn bad_names_are_refused() {
        for n in ["", ".", "..", "a/..", "x.zip", "x.jar.exe", "a:b.jar", "a\0.jar", "con.jar", "NUL.jar", "com1.jar", "lpt9.x.jar", "x.jar."] {
            assert!(clean_name(n).is_err(), "{n:?} should be refused");
        }
        assert!(clean_name(&format!("{}.jar", "a".repeat(250))).is_err());
        // Not reserved: a name that only starts like one.
        assert!(clean_name("console.jar").is_ok());
        assert!(clean_name("com0.jar").is_ok());
    }

    #[test]
    fn destination_stays_in_mods() {
        let mods = std::path::Path::new("srv/mods");
        for n in ["a.jar", "../a.jar", "..\\..\\a.jar", "sub/a.jar"] {
            let d = dest_in(mods, n).unwrap();
            assert_eq!(d.parent(), Some(mods));
        }
        assert!(dest_in(mods, "../../x.txt").is_err());
    }

    // ---- History for uploads ----

    use hopper_core::backups::{self, Change};

    /// A throwaway server folder with a `mods/` folder.
    fn server(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("hopperd-upload-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("server.properties"), "motd=test\n").unwrap();
        root
    }

    /// A jar of the Fabric mod `id`; `salt` makes the bytes differ.
    fn jar(id: &str, salt: &str) -> Vec<u8> {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        z.start_file::<_, ()>("fabric.mod.json", Default::default()).unwrap();
        z.write_all(format!("{{\"id\":\"{id}\",\"name\":\"{id}\",\"version\":\"1.0\"}}").as_bytes()).unwrap();
        z.start_file::<_, ()>("salt.txt", Default::default()).unwrap();
        z.write_all(salt.as_bytes()).unwrap();
        z.finish().unwrap().into_inner()
    }

    fn inst(root: &FsPath) -> Instance {
        hopper_core::server_mods::load(root, "Test", "1.21.1").unwrap().0
    }

    /// One upload as the route does it, the jar already written beside its
    /// target (ordinary and chunked uploads both arrive like this).
    fn upload_with(
        root: &FsPath,
        name: &str,
        bytes: &[u8],
        conflict: &str,
        who: Who,
        rename: impl FnOnce(&FsPath, &FsPath) -> std::io::Result<()>,
    ) -> anyhow::Result<Result<bool, Value>> {
        let part = root.join("mods").join(format!(".{name}.upload"));
        std::fs::write(&part, bytes).unwrap();
        place(Some(inst(root)), &part, &root.join("mods").join(name), name, conflict, who, rename)
    }

    fn upload(root: &FsPath, name: &str, bytes: &[u8], conflict: &str) -> anyhow::Result<Result<bool, Value>> {
        upload_with(root, name, bytes, conflict, Who::you(), |a, b| std::fs::rename(a, b))
    }

    /// What History lists for the server, newest first.
    fn rows(root: &FsPath) -> Vec<Saved> {
        backups::history(root).into_iter().flat_map(|s| s.files).collect()
    }

    fn remove_as_the_route_does(root: &FsPath, file: &str) {
        let _by = hopper_core::actor::batch(root, Who::you());
        let mut i = inst(root);
        let at = crate::mods_api::index_of(&mut i, file).unwrap();
        install::remove(&mut i, at).unwrap();
    }

    fn mod_bytes(root: &FsPath, file: &str) -> Option<Vec<u8>> {
        std::fs::read(root.join("mods").join(file)).ok()
    }

    #[test]
    fn a_new_jar_is_noted_once_as_added_by_who_dropped_it() {
        let root = server("add");
        let a = jar("ferritecore", "a");
        assert_eq!(upload_with(&root, "ferritecore-1.jar", &a, "ask", Who::panel("Mia"), |x, y| std::fs::rename(x, y)).unwrap().unwrap(), false);
        assert_eq!(mod_bytes(&root, "ferritecore-1.jar"), Some(a.clone()));
        let got = rows(&root);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!((got[0].change, got[0].name.as_str(), got[0].who.as_ref().map(Who::label)), (Change::Added, "ferritecore-1.jar", Some("Mia".into())));
        // The same jar dropped again: asked, then cancelled. Nothing changes.
        let conflict = upload(&root, "ferritecore-1.jar", &a, "ask").unwrap().unwrap_err();
        assert_eq!(conflict["conflict"]["same_name"], true);
        assert_eq!(rows(&root).len(), 1);
        assert_eq!(mod_bytes(&root, "ferritecore-1.jar"), Some(a));
        assert!(!root.join("mods/.ferritecore-1.jar.upload").exists(), "the cancelled copy is gone");
        // A reload (or the other session) reads the same note from disk.
        assert_eq!(inst(&root).addons.len(), 1);
        assert_eq!(rows(&root).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn undo_of_an_upload_takes_it_out_and_it_can_come_back() {
        let root = server("undo-add");
        let a = jar("ferritecore", "a");
        upload(&root, "ferritecore-1.jar", &a, "ask").unwrap().unwrap();
        let added = rows(&root).remove(0);
        hopper_core::undo::undo(&mut inst(&root), &added).unwrap();
        assert!(mod_bytes(&root, "ferritecore-1.jar").is_none());
        let after = rows(&root);
        assert_eq!(after.len(), 1, "the add is gone, the jar is kept as a removal: {after:?}");
        assert_eq!(after[0].change, Change::Removed);
        hopper_core::undo::undo(&mut inst(&root), &after[0]).unwrap();
        assert_eq!(mod_bytes(&root, "ferritecore-1.jar"), Some(a));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_old_removal_does_not_overwrite_or_repeat_a_newer_upload() {
        let root = server("stale");
        let a = jar("ferritecore", "a");
        upload(&root, "ferritecore.jar", &a, "ask").unwrap().unwrap();
        remove_as_the_route_does(&root, "ferritecore.jar");
        // Uploaded again, byte for byte: the old removal has nothing to do.
        upload(&root, "ferritecore.jar", &a, "ask").unwrap().unwrap();
        let old = rows(&root).into_iter().find(|f| f.record.is_none()).expect("the removal");
        let e = hopper_core::undo::undo(&mut inst(&root), &old).unwrap_err();
        assert!(e.is::<hopper_core::undo::AlreadyThere>(), "{e:#}");
        assert_eq!(mod_bytes(&root, "ferritecore.jar"), Some(a));
        assert!(rows(&root).iter().all(|f| f.record.is_some()), "the stale removal is dropped");
        // Removed once more, then a different jar under that name: the second
        // removal's Undo must not put its bytes over the newer jar.
        remove_as_the_route_does(&root, "ferritecore.jar");
        let b = jar("ferritecore", "b");
        upload(&root, "ferritecore.jar", &b, "ask").unwrap().unwrap();
        let old = rows(&root).into_iter().find(|f| f.record.is_none()).expect("the removal");
        let e = hopper_core::undo::undo(&mut inst(&root), &old).unwrap_err();
        assert!(e.to_string().contains("different ferritecore.jar"), "{e:#}");
        assert_eq!(mod_bytes(&root, "ferritecore.jar"), Some(b));
        assert!(rows(&root).iter().any(|f| f.record.is_none()), "the removal stays, to undo later");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn replacing_under_the_same_name_is_one_row_that_undo_swaps_back() {
        let root = server("same-name");
        let (a, b) = (jar("ferritecore", "a"), jar("ferritecore", "b"));
        upload(&root, "ferritecore.jar", &a, "ask").unwrap().unwrap();
        assert_eq!(upload(&root, "ferritecore.jar", &b, "replace").unwrap().unwrap(), true);
        assert_eq!(mod_bytes(&root, "ferritecore.jar"), Some(b.clone()));
        let got = rows(&root);
        let swaps: Vec<_> = got.iter().filter(|f| f.record.is_none()).collect();
        assert_eq!(swaps.len(), 1, "{got:?}");
        assert_eq!(swaps[0].change, Change::Replaced);
        // The replacement adds no row of its own. (The first upload's add may or
        // may not show: History folds it into the swap within the same second.)
        assert!(!got.iter().any(|f| f.change == Change::Added && f.batch == swaps[0].batch), "{got:?}");
        // Undo of the replacement: the old jar is back, the new one is History's.
        hopper_core::undo::undo(&mut inst(&root), swaps[0]).unwrap();
        assert_eq!(mod_bytes(&root, "ferritecore.jar"), Some(a));
        let kept: Vec<_> = rows(&root).into_iter().filter(|f| f.record.is_none()).map(|f| std::fs::read(f.path).unwrap()).collect();
        assert_eq!(kept, vec![b]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Replaced twice in one second (History numbers the copies "x.jar" and
    /// "2-x.jar"): each is marked as its own replacement, so Undo of the
    /// newest swaps back to the jar before it, not a refusal.
    #[test]
    fn two_replacements_in_one_second_each_undo() {
        let root = server("twice");
        let (a, b, c) = (jar("ferritecore", "a"), jar("ferritecore", "b"), jar("ferritecore", "c"));
        upload(&root, "ferritecore.jar", &a, "ask").unwrap().unwrap();
        upload(&root, "ferritecore.jar", &b, "replace").unwrap().unwrap();
        upload(&root, "ferritecore.jar", &c, "replace").unwrap().unwrap();
        let newest = backups::newest_aside(&root, "mods/ferritecore.jar", 0).unwrap();
        assert_eq!((newest.change, newest.now.as_deref()), (Change::Replaced, Some("ferritecore.jar")));
        hopper_core::undo::undo(&mut inst(&root), &newest).unwrap();
        assert_eq!(mod_bytes(&root, "ferritecore.jar"), Some(b));
        // The jar before them, set aside by the first replacement, is its own entry.
        let next = rows(&root).into_iter().find(|f| f.record.is_none() && std::fs::read(&f.path).ok().as_ref() == Some(&a)).expect("the first jar's entry");
        assert_eq!((next.change, next.now.as_deref()), (Change::Replaced, Some("ferritecore.jar")));
        hopper_core::undo::undo(&mut inst(&root), &next).unwrap();
        assert_eq!(mod_bytes(&root, "ferritecore.jar"), Some(a));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn replacing_with_a_new_version_groups_the_removal_and_the_add() {
        let root = server("new-name");
        let (a, b) = (jar("ferritecore", "a"), jar("ferritecore", "b"));
        upload(&root, "ferritecore-1.jar", &a, "ask").unwrap().unwrap();
        // The asked question names the old jar; the answer replaces it.
        let c = upload(&root, "ferritecore-2.jar", &b, "ask").unwrap().unwrap_err();
        assert_eq!(c["conflict"]["old_file"], "ferritecore-1.jar");
        upload_with(&root, "ferritecore-2.jar", &b, "replace", Who::panel("Mia"), |x, y| std::fs::rename(x, y)).unwrap().unwrap();
        assert!(mod_bytes(&root, "ferritecore-1.jar").is_none() && mod_bytes(&root, "ferritecore-2.jar") == Some(b.clone()));
        let row: Vec<_> = rows(&root).into_iter().filter(|f| f.who.as_ref().is_some_and(|w| w.name == "Mia")).collect();
        assert_eq!(row.len(), 2, "{row:?}");
        assert_eq!(row[0].batch, row[1].batch, "one row for the replacement");
        assert!(!row[0].batch.is_empty());
        let (added, removed) = (row.iter().find(|f| f.change == Change::Added).unwrap(), row.iter().find(|f| f.record.is_none()).unwrap());
        assert_eq!((added.name.as_str(), removed.name.as_str()), ("ferritecore-2.jar", "ferritecore-1.jar"));
        // Undo of both, either order: the old version is back and the new one out.
        hopper_core::undo::undo(&mut inst(&root), removed).unwrap();
        // By name: the first upload's own add shows again once its jar is back.
        let added = rows(&root).into_iter().find(|f| f.change == Change::Added && f.name == "ferritecore-2.jar").unwrap();
        hopper_core::undo::undo(&mut inst(&root), &added).unwrap();
        assert_eq!((mod_bytes(&root, "ferritecore-1.jar"), mod_bytes(&root, "ferritecore-2.jar")), (Some(a), None));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_version_over_a_locked_off_mod_stays_locked_and_off() {
        let root = server("keeps");
        upload(&root, "ferritecore-1.jar", &jar("ferritecore", "a"), "ask").unwrap().unwrap();
        let mut i = inst(&root);
        let at = crate::mods_api::index_of(&mut i, "ferritecore-1.jar").unwrap();
        i.addons[at].locked = true;
        i.addons[at].from_pack = true;
        i.addons[at].date_added = "2020-01-01T00:00:00Z".into();
        install::set_enabled(&mut i, at, false).unwrap();
        let b = jar("ferritecore", "b");
        // The turned-off copy is still the same mod: asked about.
        assert_eq!(upload(&root, "ferritecore-2.jar", &b, "ask").unwrap().unwrap_err()["conflict"]["old_file"], "ferritecore-1.jar");
        upload(&root, "ferritecore-2.jar", &b, "replace").unwrap().unwrap();
        assert_eq!(mod_bytes(&root, "ferritecore-2.jar.disabled"), Some(b));
        assert!(mod_bytes(&root, "ferritecore-2.jar").is_none() && mod_bytes(&root, "ferritecore-1.jar.disabled").is_none());
        let a = inst(&root).addons;
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!((a[0].file_name.as_str(), a[0].enabled, a[0].locked, a[0].from_pack), ("ferritecore-2.jar", false, true, true));
        assert_eq!(a[0].date_added, "2020-01-01T00:00:00Z");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_move_puts_the_replaced_jars_back_and_notes_nothing() {
        let root = server("fail");
        let (a, b) = (jar("ferritecore", "a"), jar("ferritecore", "b"));
        upload(&root, "ferritecore-1.jar", &a, "ask").unwrap().unwrap();
        let before = rows(&root).len();
        let e = upload_with(&root, "ferritecore-2.jar", &b, "replace", Who::you(), |_, _| Err(std::io::Error::other("disk full"))).unwrap_err();
        assert!(format!("{e:#}").contains("disk full"), "{e:#}");
        assert_eq!(mod_bytes(&root, "ferritecore-1.jar"), Some(a), "the old jar is back");
        assert!(mod_bytes(&root, "ferritecore-2.jar").is_none());
        assert!(!root.join("mods/.ferritecore-2.jar.upload").exists());
        let got = rows(&root);
        assert_eq!(got.len(), before, "History is as it was: {got:?}");
        assert!(got.iter().all(|f| f.record.is_some()));
        // A fresh upload that fails notes nothing either.
        let e = upload_with(&root, "other.jar", &jar("other", "x"), "ask", Who::you(), |_, _| Err(std::io::Error::other("nope"))).unwrap_err();
        assert!(format!("{e:#}").contains("nope"));
        assert_eq!(rows(&root).len(), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unreadable_mod_list_still_takes_the_jar() {
        let root = server("unreadable");
        let part = root.join("mods/.x.jar.upload");
        std::fs::write(&part, jar("x", "a")).unwrap();
        assert_eq!(place(None, &part, &root.join("mods/x.jar"), "x.jar", "ask", Who::you(), |a, b| std::fs::rename(a, b)).unwrap().unwrap(), false);
        assert!(root.join("mods/x.jar").is_file());
        // Replacing needs the list: it refuses, and the old jar stays.
        std::fs::write(&part, jar("x", "b")).unwrap();
        let e = place(None, &part, &root.join("mods/x.jar"), "x.jar", "replace", Who::you(), |a, b| std::fs::rename(a, b)).unwrap_err();
        assert!(e.to_string().contains("can't be read"), "{e:#}");
        assert_eq!(mod_bytes(&root, "x.jar"), Some(jar("x", "a")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
