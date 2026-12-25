//! Acting on files: on and off, locks, removing and undo, keeping them on this PC.

use super::AddonsView;
use crate::store::Store;
use crate::widgets::ToastAction as _;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    Disableable as _, WindowExt as _,
    v_flex,
};
use gpui_kit::*;
use hopper::instances::Addon;
use crate::addons_remove::{Taken, Undo};
use hopper::removal::{Kind, Noun, Reach};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use super::model::hidden_copy;

/// Where `remove_files` put `original`: the newest `.hopper-backups/<time>/`
/// entry for its name (repeats are numbered `2-name`), from `since` on.
pub(crate) fn find_backup(root: &Path, original: &Path, since: u64) -> Option<PathBuf> {
    hopper::backups::find(root, original, since)
}

/// A removed file: where it was, where its backup is, and its entry.
#[derive(Clone)]
pub(crate) struct Removed {
    pub(crate) original: PathBuf,
    pub(crate) backup: PathBuf,
    pub(crate) addon: Option<Addon>,
}

/// "Sync with friends again" for kept mods (by key): puts each back the way
/// friends have it. Asks first when that changes something here, naming
/// what; otherwise just takes the marks off.
pub(crate) fn confirm_sync_again(store: Entity<Store>, root: PathBuf, keys: Vec<String>, window: &mut Window, cx: &mut App) {
    let (changes, what) = {
        let s = store.read(cx);
        let Some(inst) = s.instance(&root) else { return };
        let mut changes: Vec<String> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for k in &keys {
            let Some(kept) = inst.only_here.get(k) else { continue };
            let a = inst.addons.iter().find(|a| hopper::groupkey::addon_key(a) == *k);
            let name = a.map(|a| a.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| kept.name.clone());
            let name = if name.is_empty() { "A mod".to_string() } else { name };
            if let Some(does) = hopper::onlyhere::sync_again_does(a, kept.theirs.as_ref()) {
                changes.push(format!("{name} {does}"));
            }
            names.push(name);
        }
        let what = if names.len() == 1 { names[0].clone() } else { format!("{} mods", names.len()) };
        (changes, what)
    };
    if changes.is_empty() {
        store.read(cx).sync_again(&root, keys, &what);
        return;
    }
    window.open_dialog(cx, move |dialog, window, _| {
        let (store, root, keys, what) = (store.clone(), root.clone(), keys.clone(), what.clone());
        dialog
            .title(format!("Sync {what} with friends again?"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().child("It goes back the way friends have it, and their changes reach this PC again. Here:"))
                    .children(changes.iter().map(|c| div().text_sm().child(format!("• {c}")))),
            )
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("sync-again-cancel").ghost().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("sync-again-ok").primary().label("Sync again"))),
            )
            .on_ok(move |_, _, cx| {
                store.read(cx).sync_again(&root, keys.clone(), &what);
                true
            })
    });
}

/// Names the "Turned off … · Just for me" toast, one per instance.
struct LockedToast;

/// Undo of an install: takes out the files it brought in, all at once (one
/// change in History, which undoes them together).
pub(crate) fn take_out(store: &Entity<Store>, root: &Path, files: &[String], window: &mut Window, cx: &mut App) {
    // On the instance's lane, off the window's thread (a pack's worth of mods).
    let Some(slot) = store.read(cx).queue_remove(root, files.to_vec()) else {
        window.push_notification(Notification::error("That instance is gone."), cx);
        return;
    };
    let (store, root, n) = (store.clone(), root.to_path_buf(), files.len());
    window
        .spawn(cx, async move |cx| {
            let Some(done) = crate::store::work_done(cx.background_executor().clone(), slot).await else { return };
            cx.update(|window, cx| {
                store.update(cx, |s, cx| {
                    s.removed(&root, &done, cx);
                    cx.notify();
                });
                window.push_notification(
                    match done.error {
                        None => Notification::success(format!("Took out {}. Undo in History.", took_out_text(n))),
                        Some(e) => Notification::error(hopper::plain_error::plain(e)),
                    },
                    cx,
                );
            })
            .ok();
        })
        .detach();
}

/// "Sodium" is one mod, "4 mods" are several.
fn took_out_text(n: usize) -> String {
    if n == 1 { "the mod".to_string() } else { format!("{n} mods") }
}

/// Moves removed files back and puts their entries back in the instance.
pub(crate) fn undo_remove(store: &Entity<Store>, root: PathBuf, items: Vec<Removed>, window: &mut Window, cx: &mut App) {
    let s = store.read(cx);
    let Some(mut inst) = s.instance(&root).cloned() else {
        window.push_notification(Notification::error("That instance is gone."), cx);
        return;
    };
    s.spawn_instance_job(&root, "Undoing remove", move |job| {
        crate::store::fresh(&mut inst);
        let mut back = 0;
        for it in &items {
            if it.original.exists() {
                job.note(format!("{} is back already; left it alone", it.original.display()));
                continue;
            }
            if !hopper::backups::exists(&it.backup) {
                job.note(format!("{}: it isn't in History any more", it.original.display()));
                continue;
            }
            // Kept as a note of where to get it: download it again first.
            if let Err(e) = hopper::backups::materialize(&it.backup) {
                job.note(format!("{e:#}"));
                continue;
            }
            if std::fs::rename(&it.backup, &it.original).is_err() {
                std::fs::copy(&it.backup, &it.original)?;
                std::fs::remove_file(&it.backup)?;
            }
            back += 1;
            if let Some(a) = &it.addon
                && !inst.addons.iter().any(|x| x.file_name.eq_ignore_ascii_case(&a.file_name))
            {
                // Put back, not added.
                inst.addons.push(Addon { found: true, ..a.clone() });
            }
        }
        inst.save()?;
        job.detail(format!("Put back {back} files"));
        Ok(crate::store::Msg::InstanceChanged(inst.root.clone()))
    });
}

impl AddonsView {
    // ---- actions -------------------------------------------------------

    fn report(&self, r: Result<(), String>, window: &mut Window, cx: &mut App) {
        if let Err(e) = r {
            window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx);
        }
    }

    pub(super) fn set_locks(&mut self, files: Vec<String>, locked: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            set_locks(&self.store, root, files, locked, window, cx);
        }
    }

    /// The name of one file's mod, or "N files".
    fn describe(&self, files: &[String], cx: &App) -> String {
        match files {
            // An old copy behind another row's chip: say which.
            [one] if hidden_copy(&self.table.extra, one) => {
                let name = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)).and_then(|i| i.addon_by_file(one)).map_or(one.clone(), |a| a.name.clone());
                format!("the old copy of {name} ({})", hopper::scan::short_version(one))
            }
            [one] => self
                .root
                .as_ref()
                .and_then(|r| self.store.read(cx).instance(r))
                .and_then(|i| i.addon_by_file(one))
                .map_or(one.clone(), |a| a.name.clone()),
            many => format!("{} files", many.len()),
        }
    }

    /// Switches files on or off. Turning mods off asks nothing: the mods that
    /// need them get the banner above the list, whose button turns them back
    /// on.
    pub(crate) fn toggle(
        &mut self,
        files: Vec<String>,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Packs: off, or back to where they count.
        if self.where_mode() {
            return self.where_toggle(files, on, window, cx);
        }
        // Resource packs of the instance: on means used in game.
        if self.order_mode() {
            return self.set_in_use(files, on, window, cx);
        }
        if let Some(dir) = self.global_dir() {
            return self.toggle_global(dir, files, on, window, cx);
        }
        if on {
            return self.set_enabled(files, true, window, cx);
        }
        // What the others need of these, as of before they go. A Hopper
        // Server's jars are read by its panel: ask before they're switched.
        let ready = self.graph_ready(cx);
        if self.remote && !ready {
            self.switch_off_remote(files, window, cx);
            return;
        }
        let graph = self.graph_now(cx);
        self.set_enabled(files.clone(), false, window, cx);
        if let Some(graph) = graph {
            self.note_switched_off(&files, graph, cx);
            // The jars weren't read yet: the banner has the project info's
            // answer now and the jars' as soon as they're read.
            if !ready {
                self.read_late_graph(Kind::Off, files, window, cx);
            }
        }
    }

    /// Before turning off or removing files: the locked mods among them
    /// that the change reaches friends with. Packs' other places, global
    /// folders, servers and Hopper Server have no friends to reach.
    fn locked_change(&self, files: &[String], remove: bool, cx: &mut Context<Self>) -> Option<crate::store::LockedChange> {
        if self.server || self.remote || self.where_mode() || self.order_mode() || self.global_dir().is_some() {
            return None;
        }
        let root = self.root.as_ref()?;
        self.store.read(cx).locked_change(root, files, remove)
    }

    /// After turning off locked mods in a pack friends keep the
    /// same: one toast for the lot ("Turned off Sodium for Weekend crew"),
    /// whose "Just for me" puts them back for everyone and keeps the change
    /// only on this PC. No question first: most changes are meant for
    /// everyone, and a dialog every time would be noise. It goes after the
    /// usual few seconds (not while the pointer is on it), like the other
    /// toasts that say what happened and offer an undo; a toast with a button
    /// never goes by itself unless `autohide(true)` says so, which is why this
    /// one once sat on screen for minutes. A row's menu has "Only on this PC"
    /// for later. A second change while it's open joins it rather than
    /// stacking a second toast.
    fn locked_toast(&mut self, mut change: crate::store::LockedChange, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if let Some((r, open)) = self.locked_open.take()
            && r == root
            && let Some(prev) = open.borrow_mut().take()
        {
            // The earlier freeze is how friends had those before either change.
            for (k, v) in prev.kept {
                change.kept.insert(k, v);
            }
            let mut names = prev.names;
            names.extend(change.names.into_iter().filter(|n| !names.contains(n)).collect::<Vec<_>>());
            change.names = names;
        }
        let one = change.names.len() == 1;
        let what = if one { change.names[0].clone() } else { format!("{} locked mods", change.names.len()) };
        let text = format!("Turned off {what} for {}.", change.with.for_whom());
        let tip = "Back on for everyone else, off only on this PC";
        let store = self.store.clone();
        let kept = Rc::new(std::cell::RefCell::new(Some(change)));
        self.locked_open = Some((root.clone(), kept.clone()));
        let id = root.to_string_lossy().to_string();
        let closed = kept.clone();
        let note = Notification::success(text)
            .id1::<LockedToast>(SharedString::from(id))
            // Closed without it: the next change gets a toast of its own.
            .on_close(move |_, _| {
                closed.borrow_mut().take();
            })
            .action_below(move |_, _, cx| {
                let (store, root, kept) = (store.clone(), root.clone(), kept.clone());
                let done = kept.borrow().is_none();
                Button::new("locked-just-me")
                    .label("Just for me")
                    .tooltip(tip)
                    .disabled(done)
                    .on_click(cx.listener(move |note, _, window, cx| {
                        if let Some(c) = kept.borrow_mut().take() {
                            let r = store.update(cx, |s, cx| {
                                let r = s.keep_only_here_as(&root, c.kept);
                                cx.notify();
                                r
                            });
                            if let Err(e) = r {
                                window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx);
                            }
                        }
                        note.dismiss(window, cx);
                    }))
            })
            // Giving the toast a button turned autohide off; back on.
            .autohide(true);
        window.push_notification(note, cx);
    }

    /// Marks files' mods "Only on this PC". Returns whether it worked.
    pub(super) fn keep_only_here(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(root) = self.root.clone() else { return false };
        let r = self.store.update(cx, |s, cx| {
            let r = s.keep_only_here(&root, &files);
            cx.notify();
            r
        });
        let ok = r.is_ok();
        self.report(r, window, cx);
        ok
    }

    /// "Share with friends" for files' mods kept only on this PC: they stay
    /// as they are here and go to friends.
    pub(super) fn share_kept(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let r = self.store.update(cx, |s, cx| s.share_kept(&root, &files, cx));
        self.report(r, window, cx);
    }

    /// "Sync with friends again" for files' mods.
    pub(super) fn ask_sync_again(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let keys: Vec<String> = {
            let s = self.store.read(cx);
            let Some(inst) = s.instance(&root) else { return };
            files.iter().filter_map(|f| inst.addon_by_file(f)).map(hopper::groupkey::addon_key).collect()
        };
        confirm_sync_again(self.store.clone(), root, keys, window, cx);
    }

    pub(crate) fn set_enabled(
        &mut self,
        files: Vec<String>,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Packs the instance doesn't track are renamed where they are.
        let (loose, files): (Vec<String>, Vec<String>) = files.into_iter().partition(|f| self.is_loose(f));
        if !loose.is_empty() {
            self.set_loose_enabled(loose, on, window, cx);
        }
        if files.is_empty() {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let locked = if on { None } else { self.locked_change(&files, false, cx) };
        let r = self.store.update(cx, |s, cx| {
            let r = s.set_enabled(&root, &files, on);
            cx.notify();
            r
        });
        if let (Ok(()), Some(change)) = (&r, locked) {
            self.locked_toast(change, window, cx);
        }
        self.report(r, window, cx);
    }

    /// Removes files for good, no question (History keeps where to download
    /// each again, or a copy when there's nowhere). Returns what went, for the
    /// toast and the banner (`finish_removal`).
    pub(crate) fn remove(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Taken {
        let Some(root) = self.root.clone() else {
            return Taken::default();
        };
        if self.remote {
            self.remove_remote(root, files, window, cx);
            return Taken::default();
        }
        let store = self.store.clone();
        // Where each file is now and its entry, to find and restore it.
        let before: Vec<(PathBuf, Option<Addon>)> = store
            .read(cx)
            .instance(&root)
            .map(|inst| {
                files
                    .iter()
                    .map(|f| match inst.addons.iter().find(|a| &a.file_name == f) {
                        Some(a) => (inst.addon_path(a), Some(a.clone())),
                        None => (inst.mods_dir().join(f), None),
                    })
                    .collect()
            })
            .unwrap_or_default();
        // What the others need of these, as of before they go; one file by the
        // name its row shows (an old copy says so).
        let one = (files.len() == 1).then(|| self.describe(&files, cx));
        let graph = store.read(cx).instance(&root).map(|i| self.graph_before(i));
        let late = !self.graph_ready(cx);
        let reach = store.read(cx).removal_reach(&root, &files).map(|w| Reach { many: !w.groups.is_empty() || w.friends.len() > 1, who: w.for_whom() });
        let locked = self.locked_change(&files, true, cx);
        // The files move to History on a task's thread (hundreds take a
        // while); their rows go now, and the toast says "Removing…" till
        // they're in.
        let Some(slot) = store.read(cx).queue_remove(&root, files.clone()) else {
            window.push_notification(Notification::error("That instance is gone."), cx);
            return Taken::default();
        };
        let mods_dir = root.join("mods");
        // Each file: its name on disk, the name the toast gives it, and what it is.
        let said: Vec<(String, String, Noun)> = before
            .iter()
            .map(|(original, addon)| {
                let file = original.file_name().unwrap_or_default().to_string_lossy().to_string();
                let name = one
                    .clone()
                    .unwrap_or_else(|| addon.as_ref().map(|a| a.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| file.clone()));
                (file, name, if original.starts_with(&mods_dir) { Noun::Mod } else { Noun::Pack })
            })
            .collect();
        let m = Rc::new(std::cell::RefCell::new(crate::addons_remove::Moving { root: root.clone(), files: files.clone(), back: HashSet::new(), late: false }));
        self.start_moving(m.clone());
        let mut taken = Taken { graph, late, reach, locked, ..Default::default() };
        // A mod that was turned off is a file on disk with ".disabled" on it;
        // the graph and the banner know it by its name.
        taken.mods = said.iter().filter(|(.., k)| *k == Noun::Mod).map(|(f, n, _)| (f.trim_end_matches(".disabled").to_string(), n.clone(), None)).collect();
        taken.moving.push((m.clone(), said.iter().map(|(_, n, k)| (n.clone(), *k)).collect()));
        cx.spawn_in(window, async move |this, cx| {
            let done = crate::store::work_done(cx.background_executor().clone(), slot).await;
            this.update_in(cx, |this, window, cx| {
                let Some(done) = done else {
                    // Cancelled while it waited its turn: nothing went.
                    this.landed(m, Vec::new(), None, window, cx);
                    return;
                };
                store.update(cx, |s, cx| {
                    s.removed(&root, &done, cx);
                    cx.notify();
                });
                // Each file that went to History, by where it was (a file the
                // game holds is only queued to go, and has no copy there yet).
                let mut kept: HashMap<PathBuf, PathBuf> = done.kept.into_iter().collect();
                let moved = before
                    .into_iter()
                    .zip(said)
                    .filter_map(|((original, addon), (file, name, noun))| {
                        let backup = kept.remove(&original)?;
                        Some((file, name, noun, Undo::Local(Removed { original, backup, addon })))
                    })
                    .collect();
                this.landed(m, moved, done.error, window, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
        taken
    }

    /// [`Self::remove`] on a Hopper Server: the panel keeps the jars in its
    /// backups and gives a token for Undo.
    fn remove_remote(&mut self, root: PathBuf, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        // Gone from the table at once; the panel's answer fetches the list.
        let gone: HashSet<String> = files.iter().map(|f| f.trim_end_matches(".disabled").to_lowercase()).collect();
        let (graph, mods) = match self.store.read(cx).instance(&root) {
            Some(inst) => {
                let mods: Vec<(String, String)> = files
                    .iter()
                    .map(|f| match inst.addon_by_file(f) {
                        Some(a) => (a.file_name.clone(), if a.name.is_empty() { a.file_name.clone() } else { a.name.clone() }),
                        None => (f.clone(), f.clone()),
                    })
                    .collect();
                (Some(self.graph_before(inst)), mods)
            }
            None => (None, files.iter().map(|f| (f.clone(), f.clone())).collect()),
        };
        self.store.update(cx, |s, cx| {
            s.hide_server_mods(&root, &gone);
            cx.notify();
        });
        let store = self.store.clone();
        self.selected.clear();
        // The panel can't say what needed a mod once it's gone: when its answer
        // isn't here yet, ask before the remove goes.
        let ask = !self.graph_ready(cx);
        cx.spawn_in(window, async move |this, cx| {
            let graph = if ask {
                let r3 = root.clone();
                cx.background_spawn(async move { crate::store::remote_removal(&r3).ok() }).await.or(graph)
            } else {
                graph
            };
            let (r2, f2) = (root.clone(), files.clone());
            let r = cx.background_spawn(async move { crate::store::remote_remove(&r2, &f2) }).await;
            this.update_in(cx, |this, window, cx| {
                store.update(cx, |s, cx| {
                    s.reload_server_mods(&root);
                    if r.is_ok() {
                        s.server_files_changed(&root);
                    }
                    cx.notify();
                });
                let done = match r {
                    Ok(d) => d,
                    Err(e) => {
                        window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
                        return;
                    }
                };
                let mut mods = mods;
                if let Some((why, went)) = done.stopped {
                    window.push_notification(Notification::error(hopper::plain_error::plain(why)), cx);
                    mods.retain(|(f, _)| went.iter().any(|w| w.eq_ignore_ascii_case(f.trim_end_matches(".disabled"))));
                }
                // The panel may have kept no way back: then it says so and there is no Undo.
                let undo = done.undo.map(Undo::Panel);
                let mut taken = Taken { graph, ..Default::default() };
                taken.names = mods.iter().map(|(_, n)| (n.clone(), Noun::Mod)).collect();
                taken.mods = mods.into_iter().map(|(f, n)| (f, n, undo.clone())).collect();
                // One token for the lot: it goes in once.
                taken.items = undo.into_iter().collect();
                if taken.items.is_empty() {
                    window.push_notification(Notification::success(taken.names.first().map_or("Removed".to_string(), |(n, _)| format!("Removed {n}"))).autohide(true), cx);
                }
                this.finish_removal(taken, window, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Locks the offered file of `file`'s mod out (`Some(its file name)`),
    /// or lifts the lock (`None`).
    pub(crate) fn lock_version(&mut self, file: String, lock: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let r = self.store.update(cx, |s, cx| {
            let r = s.set_version_lock(&root, &file, lock);
            cx.notify();
            r
        });
        self.report(r, window, cx);
        cx.notify();
    }

    pub(super) fn show_in_folder(&self, file: &str, cx: &App) {
        // A Hopper Server's data pack: its folder in the panel's Files.
        if self.remote
            && let Some(dir) = self.rep_dir(file)
        {
            return crate::pack_where::open_pack_dir(&dir, cx);
        }
        if let Some(dir) = self
            .global_dir()
            .or_else(|| self.rep_dir(file))
            .or_else(|| self.own_dir().filter(|_| self.is_loose(file)))
        {
            let path = Self::global_path(&dir, file);
            crate::store::reveal_path(&path);
            return;
        }
        let Some(root) = &self.root else { return };
        // On a Hopper Server: its mods folder in the panel's Files.
        if self.remote {
            if let Some(url) = hopper::hopperd::web_url(&root.join("mods")) {
                cx.open_url(&url);
            }
            return;
        }
        if let Some(inst) = self.store.read(cx).instance(root)
            && let Some(a) = inst.addon_by_file(file)
        {
            crate::store::reveal_path(&inst.addon_path(a));
        }
    }
}

/// Keeps `files` out of (or back in) update offers and version changes,
/// and tells CurseForge's own file so the CurseForge app agrees.
pub fn set_locks(
    store: &Entity<Store>,
    root: PathBuf,
    files: Vec<String>,
    locked: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let res = store.update(cx, |s, cx| {
        let res = s.set_locked_many(&root, &files, locked);
        cx.notify();
        res
    });
    if let Err(e) = res {
        window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx);
        return;
    }
    // A server's folder has no CurseForge app list to tell.
    if store.read(cx).is_server_list(&root) {
        return;
    }
    let store = store.clone();
    window
        .spawn(cx, async move |cx| {
            let root2 = root.clone();
            let r = cx
                .background_spawn(async move {
                    let mut synced = hopper::cf_instance::Synced::Nothing;
                    hopper::instances::Instance::update_on_disk(&root, |i| {
                        synced = match hopper::cf_instance::write_locks(i) {
                            Ok(s) => s,
                            Err(e) => {
                                log::warn!("writing CurseForge locks for {}: {e:#}", i.name);
                                hopper::cf_instance::Synced::Nothing
                            }
                        };
                    })
                    .map(|_| synced)
                })
                .await;
            cx.update(|window, cx| match r {
                // Pick up the new file time and cf_locked flags.
                Ok(hopper::cf_instance::Synced::Written) => {
                    store.read(cx).spawn(move || crate::store::Msg::InstanceChanged(root2))
                }
                Ok(hopper::cf_instance::Synced::CurseForgeOpen) => window.push_notification(
                    Notification::warning(
                        "Saved in Hopper. CurseForge is open, so it can still update these mods. Close it, then use Update CurseForge in the instance's Settings.",
                    ),
                    cx,
                ),
                _ => {}
            })
            .ok();
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::find_backup;

    #[test]
    fn finds_the_newest_backup_of_a_removed_file() {
        let root = std::env::temp_dir().join(format!("hopper-undo-test-{}", std::process::id()));
        let b = root.join(hopper::sync::BACKUP_DIR);
        for (dir, name) in [("100", "a.jar"), ("200", "a.jar"), ("200", "2-a.jar"), ("200", "b.jar")] {
            std::fs::create_dir_all(b.join(dir)).unwrap();
            std::fs::write(b.join(dir).join(name), "x").unwrap();
        }
        let original = root.join("mods").join("a.jar");
        assert_eq!(find_backup(&root, &original, 150), Some(b.join("200").join("2-a.jar")));
        assert_eq!(find_backup(&root, &original, 300), None);
        assert_eq!(find_backup(&root, &root.join("mods").join("c.jar"), 0), None);
        // Real `sync::backup_into` lands where it looks.
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods").join("c.jar"), "y").unwrap();
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 1;
        let moved = hopper::sync::backup_into(&root, &root.join("mods").join("c.jar"))
            .unwrap()
            .unwrap();
        assert_eq!(find_backup(&root, &root.join("mods").join("c.jar"), since), Some(moved));
        let _ = std::fs::remove_dir_all(&root);
    }
}
