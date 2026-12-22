//! Packs in loose folders (Paxi's resource packs, shaders, data packs)
//! looked up on CurseForge and Modrinth (see `hopper::pack_ident`, which
//! remembers the answers on disk), with the version each is and a newer one
//! for the instance. The Resource packs, Shaders and Data packs tabs share
//! it; rows fill in batch by batch.

use crate::addons::AddonsView;
use crate::store::{Msg, Store};
use gpui_kit::*;
use hopper::cf;
use hopper::instance_ops::{self, PackFile, PackMatch, PackVersion};
use hopper::instances::Instance;
use hopper::pack_ident;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// What a pack file was found to be.
#[derive(Clone)]
pub struct Found {
    pub project: cf::Mod,
    pub version: PackVersion,
}


type Key = (PathBuf, u64, i64);

/// By (path as switched on, size, modified): `None` when neither site has
/// it. Turning a pack off renames it (size and date stay), so it keeps
/// what it was found to be.
static FOUND: Mutex<Option<HashMap<Key, Option<Found>>>> = Mutex::new(None);

fn key(p: &PackFile) -> Key {
    (instance_ops::enabled_path(&p.path), p.size, p.modified)
}

/// What `p` was found to be: `None` before it's looked up, `Some(None)`
/// when neither site has it.
pub fn found(p: &PackFile) -> Option<Option<Found>> {
    FOUND.lock().ok()?.as_ref()?.get(&key(p)).cloned()
}

/// The project the pack file at `path` (switched on or off) was found to
/// be, when it's project `id`.
pub fn found_project(path: &std::path::Path, id: u64) -> Option<cf::Mod> {
    let want = instance_ops::enabled_path(path);
    let g = FOUND.lock().ok()?;
    g.as_ref()?
        .iter()
        .find_map(|((p, _, _), f)| f.as_ref().filter(|f| *p == want && f.project.id == id).map(|f| f.project.clone()))
}

/// The pack file at `path`, read from disk without its description or icon:
/// what the lookup and its update need.
pub fn file_at(path: &std::path::Path) -> PackFile {
    let md = std::fs::metadata(path).ok();
    let modified = md
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    PackFile { path: path.to_path_buf(), size: md.as_ref().map_or(0, |m| m.len()), modified, ..Default::default() }
}

/// The file among `files` that the project `is_it` has a newer version for, with
/// what the lookup found: what the peek's Update replaces, the same job as
/// the Packs tab's row. `None` before the lookup and the version check have
/// run for it (see [`look_up`], [`check_versions`]).
pub fn update_among(files: &[PathBuf], is_it: impl Fn(&cf::Mod) -> bool) -> Option<(PackFile, Found)> {
    files.iter().find_map(|path| {
        let p = file_at(path);
        let f = found(&p).flatten().filter(|f| is_it(&f.project) && f.version.update.is_some())?;
        Some((p, f))
    })
}

/// Packs looked up whose versions aren't checked yet, by key.
static UNCHECKED: Mutex<Option<HashMap<Key, PackMatch>>> = Mutex::new(None);

/// Packs being looked up right now (by any table), with a signal for when
/// any of them is answered or let go.
static CHECKING: Mutex<Option<HashSet<Key>>> = Mutex::new(None);
static CHANGED: Condvar = Condvar::new();

/// Whether `p` is being looked up now: its row says so rather than
/// showing the bare file as if nobody knew it.
pub fn checking(p: &PackFile) -> bool {
    CHECKING.lock().ok().and_then(|g| g.as_ref().map(|s| s.contains(&key(p)))).unwrap_or(false)
}

/// The longest a table waits on packs another table is looking up.
const WAIT_OTHERS: Duration = Duration::from_secs(120);

/// Looks up the packs not looked up yet. Blocking: run it in the
/// background. `on_batch` runs as each batch of answers lands (cached ones
/// first), with the found projects' icons to fetch. Packs another table is
/// looking up already aren't asked twice: this waits for their answers.
pub fn look_up(packs: &[PackFile], class: u32, on_batch: &(dyn Fn(Vec<String>) + Sync)) {
    let (mine, others): (Vec<&PackFile>, Vec<&PackFile>) = {
        let Ok(mut c) = CHECKING.lock() else { return };
        let c = c.get_or_insert_with(HashSet::new);
        // Folder packs can't be hashed on CurseForge/Modrinth; mark them
        // answered immediately so they never stick on "Checking source...".
        if let Ok(mut g) = FOUND.lock() {
            let map = g.get_or_insert_with(HashMap::new);
            for p in packs.iter().filter(|p| p.path.is_dir()) {
                map.entry(key(p)).or_insert(None);
            }
        }
        let want: Vec<&PackFile> = packs.iter().filter(|p| !p.path.is_dir() && found(p).is_none()).collect();
        let (others, mine): (Vec<&PackFile>, Vec<&PackFile>) = want.into_iter().partition(|p| c.contains(&key(p)));
        c.extend(mine.iter().map(|p| key(p)));
        (mine, others)
    };
    if !mine.is_empty() {
        // Drawn once now, so the rows say they're being checked.
        on_batch(Vec::new());
        let by_path: HashMap<PathBuf, Key> = mine.iter().map(|p| (p.path.clone(), key(p))).collect();
        let paths: Vec<PathBuf> = mine.iter().map(|p| p.path.clone()).collect();
        let emit = |batch: pack_ident::Batch| {
            let mut icons = Vec::new();
            if let (Ok(mut g), Ok(mut u), Ok(mut c)) = (FOUND.lock(), UNCHECKED.lock(), CHECKING.lock()) {
                let (map, unchecked) = (g.get_or_insert_with(HashMap::new), u.get_or_insert_with(HashMap::new));
                for (path, hit) in batch {
                    let Some(k) = by_path.get(&path) else { continue };
                    if let Some(m) = &hit {
                        icons.extend(m.project.icon().map(str::to_string));
                        unchecked.insert(k.clone(), m.clone());
                    }
                    map.insert(k.clone(), hit.map(|m| Found { project: m.project, version: PackVersion::default() }));
                    if let Some(c) = c.as_mut() {
                        c.remove(k);
                    }
                }
            }
            CHANGED.notify_all();
            on_batch(icons);
        };
        let (answered, st) = pack_ident::identify(&paths, class, &pack_ident::Online, pack_ident::cache(), &emit);
        log::info!(
            "pack lookup: {} files ({} known, {} hashed in {} ms, {} hash requests, {} by name), first answers {:?} ms, all {} ms{}",
            paths.len(),
            st.from_cache,
            st.hashed,
            st.hash_ms,
            st.requests,
            st.by_name,
            st.first_ms,
            st.total_ms,
            if answered { "" } else { "; a site didn't answer" }
        );
        // Those a site didn't answer for stop "checking"; they're looked up
        // again next time they're shown.
        if let Ok(mut c) = CHECKING.lock()
            && let Some(c) = c.as_mut()
        {
            for k in by_path.values() {
                c.remove(k);
            }
        }
        CHANGED.notify_all();
        on_batch(Vec::new());
    }
    if others.is_empty() {
        return;
    }
    let keys: Vec<Key> = others.iter().map(|p| key(p)).collect();
    let deadline = Instant::now() + WAIT_OTHERS;
    let Ok(mut c) = CHECKING.lock() else { return };
    loop {
        let left = c.as_ref().map_or(0, |s| keys.iter().filter(|k| s.contains(*k)).count());
        if left == 0 || Instant::now() >= deadline {
            break;
        }
        let before = left;
        let (g, _) = match CHANGED.wait_timeout(c, deadline.saturating_duration_since(Instant::now())) {
            Ok(r) => r,
            Err(_) => return,
        };
        c = g;
        let now_left = c.as_ref().map_or(0, |s| keys.iter().filter(|k| s.contains(*k)).count());
        if now_left < before {
            // Redraw outside the lock: the table reads it.
            drop(c);
            on_batch(Vec::new());
            c = match CHECKING.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
        }
    }
    drop(c);
    on_batch(Vec::new());
}

/// [`look_up`] for a table, off the UI thread: `redraw` runs on the view as
/// each batch of answers lands (their icons fetched), and each batch's
/// versions and updates are checked as soon as it lands, redrawing again.
pub async fn look_up_live(
    this: &WeakEntity<AddonsView>,
    cx: &mut AsyncApp,
    packs: Vec<PackFile>,
    class: u32,
    inst: Instance,
    redraw: fn(&mut AddonsView, &mut Context<AddonsView>),
) {
    let (tx, rx) = async_channel::unbounded::<Vec<String>>();
    let p2 = packs.clone();
    let work = cx.background_spawn(async move {
        look_up(&p2, class, &|icons| {
            let _ = tx.send_blocking(icons);
        });
    });
    while let Ok(mut icons) = rx.recv().await {
        // Answers that landed meanwhile are drawn together.
        while let Ok(more) = rx.try_recv() {
            icons.extend(more);
        }
        this.update(cx, |this, cx| {
            this.store.update(cx, |s, _| icons.iter().for_each(|u| s.want_image(u)));
            redraw(this, cx);
        })
        .ok();
        let (p3, i3, w) = (packs.clone(), inst.clone(), this.clone());
        cx.spawn(async move |cx| {
            if cx.background_spawn(async move { check_versions(&p3, &i3) }).await {
                w.update(cx, |this, cx| redraw(this, cx)).ok();
            }
        })
        .detach();
    }
    work.await;
}

/// Checks the found packs among `packs` for their version and a newer
/// file. Blocking. Returns whether any was checked (to redraw).
pub fn check_versions(packs: &[PackFile], inst: &Instance) -> bool {
    let list: Vec<(PathBuf, PackMatch)> = {
        let Ok(mut u) = UNCHECKED.lock() else { return false };
        let Some(u) = u.as_mut() else { return false };
        packs.iter().filter_map(|p| u.remove(&key(p)).map(|m| (p.path.clone(), m))).collect()
    };
    if list.is_empty() {
        return false;
    }
    let versions = instance_ops::loose_pack_versions(inst, &list);
    if let Ok(mut g) = FOUND.lock()
        && let Some(map) = g.as_mut()
    {
        for p in packs {
            if let (Some(Some(f)), Some(v)) = (map.get_mut(&key(p)), versions.get(&p.path)) {
                f.version = v.clone();
            }
        }
    }
    true
}

/// Replaces `p` with its newer file in the same folder, as a job on the
/// instance (the old file goes to backups). A website-only file comes
/// through the download window and lands in that same folder. `place`
/// names the folder (Paxi, a world) when the project has a copy in more
/// than one, so the job says which file it changes.
pub fn update(store: &Entity<Store>, root: PathBuf, p: &PackFile, f: &Found, place: Option<&str>, cx: &mut App) {
    let Some(file) = f.version.update.clone() else { return };
    let (old, project) = (p.path.clone(), f.project.clone());
    let title = match place {
        Some(place) => format!(
            "Updating {} in {place} ({})",
            project.name,
            old.file_name().unwrap_or_default().to_string_lossy()
        ),
        None => format!("Updating {}", project.name),
    };
    let guard = store.read(cx).track_pack_update(root.clone(), project.id);
    store.read(cx).spawn_instance_job(&root.clone(), title, move |job| {
        let _guard = guard;
        match instance_ops::update_pack(&root, &old, &project, &file, job)? {
            instance_ops::Placed::File(new) => {
                job.detail(format!("Now {}", new.file_name().unwrap_or_default().to_string_lossy()));
                Ok(Msg::InstanceChanged(root))
            }
            instance_ops::Placed::Pending(url) => {
                job.detail(format!("{}: getting it from the CurseForge website", project.name));
                Ok(Msg::Updated(root, Vec::new(), vec![url], None))
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{FOUND, Found, cf, file_at, key, update_among};
    use hopper::instance_ops::PackVersion;
    use std::collections::HashMap;

    /// A file the lookup found with a newer version is offered by project;
    /// another project's, or one with no newer file, isn't.
    #[test]
    fn update_among_finds_the_files_newer_version() {
        let dir = std::env::temp_dir().join(format!("hopper-upd-among-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("A.zip.disabled"), dir.join("B.zip"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let newer = cf::File { id: 5, file_name: "A2.zip".into(), ..Default::default() };
        let mk = |id: u64, update: Option<cf::File>| Found {
            project: cf::Mod { id, ..Default::default() },
            version: PackVersion { installed: None, update },
        };
        {
            let mut g = FOUND.lock().unwrap();
            let map = g.get_or_insert_with(HashMap::new);
            map.insert(key(&file_at(&a)), Some(mk(7, Some(newer))));
            map.insert(key(&file_at(&b)), Some(mk(8, None)));
        }
        let files = [a.clone(), b.clone()];
        let (p, f) = update_among(&files, |m| m.id == 7).expect("offer");
        assert_eq!(p.path, a);
        assert_eq!(f.version.update.map(|u| u.id), Some(5));
        assert!(update_among(&files, |m| m.id == 8).is_none(), "no newer file");
        assert!(update_among(&files, |m| m.id == 9).is_none(), "other project");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
