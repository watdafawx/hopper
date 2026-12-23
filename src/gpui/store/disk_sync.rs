//! The store's side of [`hopper::disk_watch`]: instances added, removed or
//! changed outside Hopper show up without a manual refresh.

use super::{Msg, MsgTx, Store, StoreEvent};
use gpui_kit::*;
use hopper::disk_watch::{Area, Change, DiskWatch};
use hopper::instances;
use std::path::{Path, PathBuf};

/// The instance folder a change is in.
fn changed_root(c: &Change) -> &Path {
    match c {
        Change::Instance(r) | Change::Gone(r) | Change::Content(r, _) => r,
    }
}

/// Held-back changes, split into those that can be looked at now and those
/// whose folder is still being written.
fn split_held(changes: Vec<Change>, writing: impl Fn(&Path) -> bool) -> (Vec<Change>, Vec<Change>) {
    changes.into_iter().partition(|c| !writing(changed_root(c)))
}

/// An instance folder let go of for a job ([`Store::unwatch`]).
pub struct Unwatched(DiskWatch, PathBuf);

impl Drop for Unwatched {
    fn drop(&mut self) {
        self.0.reclaim(&self.1);
    }
}

/// Starts the watcher; its changes come back as [`Msg::Disk`].
pub(super) fn start(tx: MsgTx) -> DiskWatch {
    DiskWatch::start(move |changes| {
        let _ = tx.send(Msg::Disk(changes));
    })
}

impl Store {
    /// The instance open in the Library: its mods, packs, worlds and
    /// screenshots folders are watched.
    pub fn watch_open(&self, root: Option<PathBuf>) {
        self.disk.set_open(root);
    }

    /// Lets go of `root`'s folders before it's moved or deleted (see
    /// [`hopper::disk_watch::DiskWatch::release`]). Selecting it again
    /// watches it again; so does dropping what this returns, when the folder
    /// is still there (the job's move failed, or it was cancelled).
    pub fn unwatch(&self, root: &Path) -> Unwatched {
        self.disk.release(root);
        Unwatched(self.disk.clone(), root.to_path_buf())
    }

    /// Looks for changes made outside Hopper now (the window is back in
    /// focus), in case file events were missed.
    pub fn disk_check(&self) {
        self.disk.check();
    }

    /// Whether Hopper itself may be writing this folder: a job changing the
    /// instance or a launch. A folder no instance owns yet may be a pack
    /// Hopper is installing, so any running job counts for it.
    fn writing(&self, root: &Path) -> bool {
        if self.is_busy(root) || self.is_launching(root) {
            return true;
        }
        self.instance(root).is_none() && self.jobs.snapshot().iter().any(|j| !j.done && !j.quiet)
    }

    pub(super) fn disk_changed(&mut self, changes: Vec<Change>, cx: &mut Context<Self>) {
        for c in changes {
            let root = changed_root(&c).to_path_buf();
            // Mods or packs changed under a running game: say so in its tabs.
            if let Change::Content(_, Area::Mods | Area::ResourcePacks | Area::ShaderPacks) = &c {
                self.note_content(&root, false, cx);
            }
            // Loose or external edits in `mods/` don't change `inst.addons`,
            // so bump the pack/server file rev to refresh paired comparisons.
            if let Change::Content(_, Area::Mods) = &c {
                if self.is_server_list(&root) {
                    self.server_files_changed(&root);
                } else {
                    self.pack_files_changed(&root);
                }
            }
            // Hopper's own job reads the instance again when it ends; what
            // happened meanwhile is looked at then.
            if self.writing(&root) {
                if !self.disk_later.contains(&c) {
                    self.disk_later.push(c);
                }
                continue;
            }
            match c {
                Change::Gone(root) => self.disk_gone(&root),
                Change::Instance(root) => self.disk_reload(root, None),
                Change::Content(root, area) => match area {
                    // These tabs list what the instance file records, plus
                    // loose files: read it again first.
                    Area::Mods | Area::ResourcePacks | Area::ShaderPacks => self.disk_reload(root, Some(area)),
                    Area::Worlds | Area::Screenshots => {
                        if self.instance(&root).is_some() {
                            cx.emit(StoreEvent::DiskContent(root, area));
                        }
                    }
                },
            }
        }
    }

    /// Tries changes held back by a job again, once nothing writes there.
    /// Ones still held are left alone: this runs after every batch of
    /// messages, and seeing them as new each time compared the paired server
    /// again and again until it refused ("Too many requests").
    pub(super) fn retry_disk(&mut self, cx: &mut Context<Self>) {
        if self.disk_later.is_empty() {
            return;
        }
        let later = std::mem::take(&mut self.disk_later);
        let (ready, held) = split_held(later, |root| self.writing(root));
        self.disk_later = held;
        self.disk_changed(ready, cx);
    }

    /// Reads instances again whose file another program held open when they
    /// were read. Nothing else says when it's free again, and until then the
    /// pack shows no mods and friends following it get no changes.
    pub(super) fn retry_unreadable(&self) {
        let roots: Vec<PathBuf> = self
            .instances
            .iter()
            .filter(|i| instances::may_read_later(i) && !self.writing(&i.root))
            .map(|i| i.root.clone())
            .collect();
        for root in roots {
            self.disk_reload(root, Some(Area::Mods));
        }
    }

    /// Reads an instance again off the UI thread (a big pack's file runs to
    /// megabytes).
    fn disk_reload(&self, root: PathBuf, area: Option<Area>) {
        // Only instances folders and the open instance are watched; an
        // instance from another launcher reloads only if Hopper lists it.
        let known = self.instance(&root).is_some();
        let main = root.parent() == Some(Path::new(&self.settings.instances_root));
        if !known && !main {
            return;
        }
        self.spawn(move || {
            // Listed or in the instances folder: one of Hopper's own.
            let inst = if root.is_dir() { instances::load_managed(&root) } else { None };
            Msg::DiskLoaded(root, inst.map(Box::new), area)
        });
    }

    pub(super) fn disk_loaded(
        &mut self,
        root: PathBuf,
        inst: Option<Box<instances::Instance>>,
        area: Option<Area>,
        cx: &mut Context<Self>,
    ) {
        let Some(inst) = inst else { return };
        // A job started while it was being read: its own reload wins.
        if self.is_busy(&root) {
            return;
        }
        let new = self.instance(&root).is_none();
        if new {
            log::info!("{}: found a new instance", root.display());
        }
        self.put_instance(*inst);
        // Its entries name what changed under a running game.
        self.note_content(&root, true, cx);
        if new {
            self.instances.sort_by_key(|i| i.name.to_lowercase());
            self.check_updates(&root, false);
        }
        if let Some(area) = area {
            cx.emit(StoreEvent::DiskContent(root, area));
        }
    }

    /// An instance folder was deleted or renamed outside Hopper: it leaves
    /// the list. Its groups and pairings stay in settings, so a folder
    /// renamed back (or a drive that comes back) finds them again.
    fn disk_gone(&mut self, root: &Path) {
        if root.exists() || self.instance(root).is_none() {
            return;
        }
        log::info!("{}: instance folder is gone", root.display());
        self.instances.retain(|i| i.root != root);
        self.inst_rev += 1;
        self.updates.remove(root);
        self.pending.remove(root);
        self.sync_watched();
    }
}

#[cfg(test)]
mod tests {
    // By name: `super::*` would bring in the UI kit's own `test`.
    use super::split_held;
    use hopper::disk_watch::{Area, Change};
    use std::path::{Path, PathBuf};

    #[test]
    fn a_change_stays_held_while_its_folder_is_written() {
        let busy = Change::Content(PathBuf::from("busy"), Area::Mods);
        let free = Change::Content(PathBuf::from("free"), Area::Mods);
        let (ready, held) = split_held(vec![busy.clone(), free.clone()], |r| r == Path::new("busy"));
        assert!(ready == [free] && held == [busy]);
    }
}
