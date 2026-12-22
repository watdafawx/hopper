//! Unified per-instance pack catalog owned by [`Store`]: resource packs,
//! shaders, and data packs across the instance folder, Paxi, Global Packs,
//! OpenLoader, and worlds. Keeps `Instance.addons` untouched so Mods, Friend
//! Sync, and Server Sync remain completely isolated.

use crate::addons_extra::pack_files;
use crate::store::Store;
use gpui_kit::*;
use hopper::cf;
use hopper::instance_ops::PackFile;
use hopper::pack_where as pw;
use hopper::packs::Location;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Canonical lower-case file key (without `.disabled`).
pub(crate) fn pack_key(file: &str) -> String {
    file.trim_end_matches(".disabled").to_lowercase()
}

pub(crate) fn pack_file_key(p: &PackFile) -> String {
    pack_key(&p.path.file_name().unwrap_or_default().to_string_lossy())
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// One instance + pack class (`CLASS_RESOURCE_PACKS`, `CLASS_SHADERS`,
/// `CLASS_DATAPACKS`) as a single unified catalog.
#[derive(Default, Clone)]
pub struct PackCatalog {
    pub locs: Vec<Location>,
    pub entries: Vec<pw::Entry>,
    pub files: HashMap<PathBuf, PackFile>,
    pub updates: HashMap<String, cf::File>,
    /// Canonical lower-case file names currently being removed on a background
    /// thread: filtered out of any overlapping folder scan so deleted packs
    /// never flicker back into the list.
    pub pending_removed: HashSet<String>,
    pub stamp: Vec<Option<SystemTime>>,
    pub scanning: bool,
}

impl PackCatalog {
    /// Applies a fresh scan result, dropping any packs still in
    /// `pending_removed` so an in-flight delete can never be resurrected.
    pub fn apply_scan(
        &mut self,
        locs: Vec<Location>,
        entries: Vec<pw::Entry>,
        files: HashMap<PathBuf, PackFile>,
        stamp: Vec<Option<SystemTime>>,
    ) {
        self.locs = locs;
        self.entries = entries
            .into_iter()
            .filter(|e| !self.pending_removed.contains(&pack_key(&e.file)))
            .collect();
        self.files = files
            .into_iter()
            .filter(|(p, _)| {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                !self.pending_removed.contains(&pack_key(&name))
            })
            .collect();
        self.stamp = stamp;
        self.scanning = false;
    }

    /// Optimistically hides `files` while disk removal runs in the background.
    pub fn mark_removing(&mut self, files: &[String]) {
        for f in files {
            self.pending_removed.insert(pack_key(f));
        }
        self.entries.retain(|e| !self.pending_removed.contains(&pack_key(&e.file)));
        self.files.retain(|p, _| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            !self.pending_removed.contains(&pack_key(&name))
        });
        self.updates.retain(|k, _| !self.pending_removed.contains(k));
    }

    /// Clears `pending_removed` for `files` once disk removal has finished.
    pub fn finish_removing(&mut self, files: &[String]) {
        for f in files {
            self.pending_removed.remove(&pack_key(f));
        }
    }

    /// Recomputes `updates` from `pack_lookup::found` for all known files.
    pub fn refresh_updates(&mut self) {
        let mut ups = HashMap::new();
        for p in self.files.values() {
            if let Some(Some(f)) = crate::pack_lookup::found(p)
                && let Some(u) = f.version.update
            {
                let key = pack_file_key(p);
                if !self.pending_removed.contains(&key) {
                    ups.insert(key, u);
                }
            }
        }
        self.updates = ups;
    }
}

impl Store {
    pub fn pack_catalog(&self, root: &Path, class: u32) -> Option<&PackCatalog> {
        self.packs.get(&(root.to_path_buf(), class))
    }

    /// Prefetches resource packs, shaders, and data packs for `root` in the
    /// background so counts and updates are ready before the Packs tab opens.
    pub fn prefetch_packs(&mut self, root: &Path, cx: &mut Context<Self>) {
        for class in [cf::CLASS_RESOURCE_PACKS, cf::CLASS_SHADERS, cf::CLASS_DATAPACKS] {
            self.ensure_packs(root, class, false, cx);
        }
    }

    /// Scans all locations for `(root, class)` if missing or if any folder
    /// mtime changed, then runs `pack_lookup` + version checks in the
    /// background.
    pub fn ensure_packs(&mut self, root: &Path, class: u32, force: bool, cx: &mut Context<Self>) {
        let Some(inst) = self.instance(root).cloned() else { return };
        let locs = hopper::packs::locations(&inst, class);
        let stamp: Vec<Option<SystemTime>> = locs.iter().map(|l| mtime(&l.dir)).collect();
        let key = (root.to_path_buf(), class);
        if let Some(cat) = self.packs.get(&key) {
            if cat.scanning {
                return;
            }
            if !force && cat.stamp == stamp && !cat.locs.is_empty() {
                return;
            }
        }
        let cat = self.packs.entry(key.clone()).or_default();
        cat.scanning = true;
        let root_buf = root.to_path_buf();
        let header = inst.clone_header();
        cx.spawn(async move |this, cx| {
            let (locs_bg, entries, files, all_packs) = cx
                .background_spawn(async move {
                    let entries = if matches!(class, cf::CLASS_RESOURCE_PACKS | cf::CLASS_DATAPACKS) {
                        pw::list(&inst, class, &locs)
                    } else {
                        Vec::new()
                    };
                    let mut files = HashMap::new();
                    let mut all_packs = Vec::new();
                    for l in &locs {
                        for p in pack_files(&l.dir) {
                            all_packs.push(p.clone());
                            files.insert(p.path.clone(), p);
                        }
                    }
                    (locs, entries, files, all_packs)
                })
                .await;
            let ok = this
                .update(cx, |this, cx| {
                    let cat = this.packs.entry((root_buf.clone(), class)).or_default();
                    cat.apply_scan(locs_bg, entries, files, stamp);
                    cat.refresh_updates();
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !ok || all_packs.is_empty() {
                return;
            }
            // Background lookup + version check (uses pack_ident disk cache).
            cx.background_spawn(async move {
                crate::pack_lookup::look_up(&all_packs, class, &|_| {});
                crate::pack_lookup::check_versions(&all_packs, &header);
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(cat) = this.packs.get_mut(&(root_buf, class)) {
                    cat.refresh_updates();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Optimistically hides `files` from `PackCatalog` while disk removal runs.
    pub fn mark_packs_removing(&mut self, root: &Path, class: u32, files: &[String], cx: &mut Context<Self>) {
        if let Some(cat) = self.packs.get_mut(&(root.to_path_buf(), class)) {
            cat.mark_removing(files);
            cx.notify();
        }
    }

    /// Clears `pending_removed` after disk removal completes and reconciles.
    pub fn finish_packs_removing(&mut self, root: &Path, class: u32, files: &[String], cx: &mut Context<Self>) {
        if let Some(cat) = self.packs.get_mut(&(root.to_path_buf(), class)) {
            cat.finish_removing(files);
        }
        self.ensure_packs(root, class, true, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn pending_removed_blocks_stale_scan_from_resurrecting_pack() {
        let mut cat = PackCatalog::default();
        let p = PathBuf::from("resourcepacks/Brazilian.zip");
        let entry = pw::Entry {
            file: "Brazilian.zip".into(),
            copies: vec![pw::Copy { key: "instance".into(), label: "This instance".into(), path: p.clone(), on: true }],
            group: pw::Group::Off,
            using: None,
            from_pack: false,
            rank: None,
            worlds: Vec::new(),
        };
        let mut files = HashMap::new();
        files.insert(p.clone(), PackFile { path: p.clone(), name: "Brazilian".into(), ..Default::default() });
        cat.apply_scan(Vec::new(), vec![entry.clone()], files.clone(), Vec::new());
        assert_eq!(cat.entries.len(), 1);

        // User clicks delete: optimistically hidden.
        cat.mark_removing(&["Brazilian.zip".into()]);
        assert!(cat.entries.is_empty());
        assert!(cat.files.is_empty());

        // Overlapping stale scan finishes before disk move completes: must NOT reappear.
        cat.apply_scan(Vec::new(), vec![entry], files, Vec::new());
        assert!(cat.entries.is_empty());
        assert!(cat.files.is_empty());

        // Disk move completes: finish_removing clears guard.
        cat.finish_removing(&["Brazilian.zip".into()]);
        assert!(cat.pending_removed.is_empty());
    }
}
