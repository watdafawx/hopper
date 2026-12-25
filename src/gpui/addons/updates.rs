//! Running updates: the pill, the ticker while they run, and versions.

use super::{AddonsView, Show};
use crate::store::Store;
use crate::widgets;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, WindowExt as _,
    v_flex,
};
use gpui_kit::*;
use hopper::cf;
use hopper::install::Update;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use super::update_toast::UpdateWatch;

/// The Update pill's words: how its update goes (`updating`: downloading,
/// or waiting its turn), or the download window's step for a file only
/// CurseForge's website gives out.
pub(super) fn pill_words(updating: Option<bool>, progress: Option<f32>, fetch: Option<&crate::fetch_progress::FetchView>, from_web: bool) -> String {
    match (updating, progress) {
        _ if fetch.is_some() => fetch.map(|v| v.pill_label()).unwrap_or_default(),
        // Downloaded, waiting for the rest of its batch to be put in place.
        (Some(true), Some(p)) if p >= 1.0 => "Installing".to_string(),
        (Some(true), Some(p)) => format!("Updating {}%", (p * 100.0).floor() as u32),
        (Some(true), None) => "Updating".to_string(),
        (Some(false), _) => "Queued".to_string(),
        (None, _) if from_web => "Download".to_string(),
        (None, _) => "Update".to_string(),
    }
}

/// The Update pill's fill and words for project `pid` as the store has
/// them now (the row reads the same when it's drawn).
pub(super) fn pill_now(store: &Store, root: &Path, pid: u64, from_web: bool) -> (Option<f32>, String) {
    let updating = store.update_state(root, pid);
    let fetch = store.fetch_view(Some(root), pid).filter(|_| from_web);
    let progress = updating
        .filter(|u| *u)
        .and_then(|_| store.update_progress(root, pid))
        .or_else(|| fetch.as_ref().filter(|v| v.running()).and_then(|v| v.progress));
    (progress, pill_words(updating, progress, fetch.as_ref(), from_web))
}

/// The pack-mod update confirm's body: what changes, and the tick box that
/// lets its button go.
struct PackUpdateAsk {
    note: String,
    ticked: bool,
}

impl Render for PackUpdateAsk {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_3()
            .child(div().text_sm().child(self.note.clone()))
            .child(div().text_xs().text_color(muted).child("It's recorded in the server's History, where you can undo it."))
            .child(
                gpui_kit::component::checkbox::Checkbox::new("pack-up-tick")
                    .label("Let the server differ from the pack")
                    .checked(self.ticked)
                    .on_change(cx.listener(|this, v: &bool, _, cx| {
                        this.ticked = *v;
                        cx.notify();
                    })),
            )
    }
}

/// Said in place of "Up to date" on a Hopper Server when only mods the pack
/// ships have newer files; names the pack's newer version only when the
/// pack really has one.
pub(super) fn pack_mods_label(n: usize, pack_newer: Option<&str>) -> String {
    match pack_newer.filter(|v| !v.is_empty()) {
        Some(v) => {
            let v = if v.starts_with(|c: char| c.is_ascii_digit()) { format!("v{v}") } else { v.to_string() };
            format!("Pack mods can update separately ({n}) · pack {v} is out")
        }
        None => format!("Pack mods can update separately ({n})"),
    }
}

/// The confirm's sentence before one of the pack's own mods updates alone.
fn pack_update_note(ships: &str) -> String {
    format!("The pack ships {ships}. Players on the pack keep {ships}; the server will differ until the pack updates.")
}

/// The same confirm for a pack mod moved to an older version: what the pack
/// ships isn't known then (it may be the version picked).
fn pack_rollback_note() -> &'static str {
    "This mod comes with the pack. The server will differ from players' copies unless this is the version the pack ships."
}

/// Asked before one of the pack's own mods changes version on the server
/// alone: says so, and the button only goes once that's ticked (no typing).
/// `from` and `to` are version labels; `older` is a roll back.
pub(crate) fn ask_pack_change(
    name: String,
    from: String,
    to: String,
    older: bool,
    window: &mut Window,
    cx: &mut App,
    on_ok: impl Fn(&mut Window, &mut App) + Clone + 'static,
) {
    let note = if older { pack_rollback_note().to_string() } else { pack_update_note(&from) };
    let verb = if older { "Roll back" } else { "Update" };
    let form = cx.new(|_| PackUpdateAsk { note, ticked: false });
    window.open_dialog(cx, move |dialog, window, cx| {
        let ticked = form.read(cx).ticked;
        let (f, on_ok) = (form.clone(), on_ok.clone());
        dialog
            .title(format!("{verb} {name} on the server only?"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(form.clone())
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("pack-up-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(
                        Button::new("pack-up-ok")
                            .primary()
                            .disabled(!ticked)
                            .label(if ticked { format!("{verb} {name} to {to}") } else { format!("Tick the box to {}", verb.to_lowercase()) }),
                    )),
            )
            .on_ok(move |_, window, cx| {
                if !f.read(cx).ticked {
                    return false;
                }
                on_ok(window, cx);
                true
            })
    });
}

/// Updated rows fade out over this long, then the rows below slide up.
const LEAVE: std::time::Duration = widgets::FADE;
pub(super) const SLIDE: std::time::Duration = std::time::Duration::from_millis(220);

impl AddonsView {
    // ---- updated rows ------------------------------------------------------

    /// Takes in updates a job just finished, to show them as Updated.
    pub(super) fn pull_recent(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let store = self.store.read(cx);
        let mut added = false;
        for u in store.recent_updates(&root) {
            if !self.recent.contains_key(&u.project_id) {
                self.recent.insert(u.project_id, u);
                added = true;
            }
        }
        let running = store.queues_updates(&root);
        if added {
            self.sync(true, cx);
        }
        if running || !self.recent.is_empty() {
            self.start_ticker(cx);
        }
    }

    /// Ticks while updates run or Updated rows wait: repaints the buttons'
    /// progress and lets rows go once the user is done clicking.
    pub(crate) fn start_ticker(&mut self, cx: &mut Context<Self>) {
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let go_on = this.update(cx, |this, cx| this.tick(cx)).unwrap_or(false);
                if !go_on {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(root) = self.root.clone() else {
            self._ticker = None;
            return false;
        };
        let now = std::time::Instant::now();
        // Faded out: drop them, and slide the rows below up.
        if let Some((since, ids)) = self.leaving.clone()
            && now.duration_since(since) >= LEAVE
        {
            let order: Vec<u64> = self.row_projects();
            let mut gone = 0;
            let mut room = HashMap::new();
            for pid in order {
                if ids.contains(&pid) {
                    gone += 1;
                } else if gone > 0 {
                    room.insert(pid, gone);
                }
            }
            self.leaving = None;
            self.drop_recent(&root, &ids, cx);
            self.slide_gen += 1;
            self.slide = (!room.is_empty()).then(|| (self.slide_gen, now, room));
        }
        if self.slide.as_ref().is_some_and(|(_, t, _)| now.duration_since(*t) >= SLIDE) {
            self.slide = None;
        }
        // Done clicking: the pointer left the rows, or rested long enough.
        if self.leaving.is_none() && !self.recent.is_empty() && self.settle.settled() {
            let ids: HashSet<u64> = self.recent.keys().copied().collect();
            if self.show == Show::Updates {
                self.leaving = Some((now, ids));
            } else {
                // Elsewhere the row stays; only its Updated mark goes.
                self.drop_recent(&root, &ids, cx);
            }
        }
        let store = self.store.read(cx);
        let ended: Vec<(String, bool)> = self
            .dep_jobs
            .iter()
            .filter_map(|(id, job)| match store.job_state(*job) {
                Some(j) if !j.done => None,
                Some(j) => Some((id.clone(), j.error.is_none())),
                None => Some((id.clone(), false)),
            })
            .collect();
        for (id, ok) in ended {
            self.dep_jobs.remove(&id);
            if ok {
                self.dep_done.insert(id);
            }
        }
        self.tick_deps(now);
        // Drawn again only when a row's step changed: how far each download
        // got is painted by the layer over the page (`pill_now`).
        let shape = (self.store.read(cx).update_shape(&root), self.tick_stamp());
        if self.tick_shape != Some(shape) {
            self.tick_shape = Some(shape);
            cx.notify();
        }
        let running = self.store.read(cx).queues_updates(&root);
        let more = running
            || !self.recent.is_empty()
            || self.leaving.is_some()
            || self.slide.is_some()
            || self.deps_holding()
            || self.missing_next.is_some();
        if !more {
            self._ticker = None;
        }
        more
    }

    /// Banner chips: installs that ended become Installed (or go back to
    /// Install when they failed); Installed chips fade once the user is
    /// done clicking; then the missing list read meanwhile shows.
    fn tick_deps(&mut self, now: std::time::Instant) {
        if let Some((since, ids)) = self.dep_leaving.clone()
            && now.duration_since(since) >= widgets::FADE
        {
            self.dep_leaving = None;
            self.dep_done.clear();
            match self.missing_next.take() {
                Some(next) => self.missing.list = next,
                None => self.missing.list.retain(|m| !ids.contains(&m.needs)),
            }
        }
        if self.dep_leaving.is_none() && !self.dep_done.is_empty() && self.dep_jobs.is_empty() && self.settle.settled() {
            self.dep_leaving = Some((now, self.dep_done.clone()));
        }
        if !self.deps_holding()
            && let Some(next) = self.missing_next.take()
        {
            self.missing.list = next;
        }
    }

    /// What the ticker changes on the page itself: rows leaving or
    /// sliding up, Updated marks, the missing-mods banner's chips.
    fn tick_stamp(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut recent: Vec<&u64> = self.recent.keys().collect();
        recent.sort();
        recent.hash(&mut h);
        let mut done: Vec<&String> = self.dep_done.iter().collect();
        done.sort();
        done.hash(&mut h);
        (self.leaving.is_some(), self.slide.as_ref().map(|s| s.0), self.dep_jobs.len(), self.dep_leaving.is_some()).hash(&mut h);
        (self.missing_next.is_some(), self.missing.list.len()).hash(&mut h);
        h.finish()
    }

    pub(crate) fn deps_holding(&self) -> bool {
        !self.dep_jobs.is_empty() || !self.dep_done.is_empty() || self.dep_leaving.is_some()
    }

    fn drop_recent(&mut self, root: &Path, ids: &HashSet<u64>, cx: &mut Context<Self>) {
        self.recent.retain(|k, _| !ids.contains(k));
        self.store.read(cx).forget_updates(root, ids);
        self.sync(true, cx);
    }

    /// `only_here`: "Update for me only" (see [`Store::run_updates_with`]).
    fn run_updates(&mut self, updates: Vec<Update>, only_here: bool, cx: &mut Context<Self>) {
        if let Some(dir) = self.global_dir() {
            return self.update_global(dir, updates, cx);
        }
        // Packs whose file is in Paxi or a world update there.
        let updates = if self.where_mode() { self.where_updates(updates, cx) } else { updates };
        if updates.is_empty() {
            return;
        }
        // Untracked packs update in place, like a global folder's: by the
        // file the update replaces, so a tracked file of the same project
        // still goes through the update job.
        let (loose, updates): (Vec<Update>, Vec<Update>) =
            updates.into_iter().partition(|u| self.is_loose(&u.from));
        if let (false, Some(dir)) = (loose.is_empty(), self.own_dir()) {
            self.update_global(dir, loose, cx);
        }
        if updates.is_empty() {
            return;
        }
        let Some(root) = &self.root else { return };
        let store = self.store.read(cx);
        // A running update job takes these into its batch; behind any other
        // job they wait their turn.
        store.run_updates_with(root, updates, only_here);
        cx.notify();
    }

    /// One mod the server's pack ships, updated alone (its row's Update),
    /// once the owner agreed the server will differ from players' copies. The
    /// panel records it in History, so it can be undone.
    pub(crate) fn confirm_pack_update(&mut self, u: Update, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let name = self
            .table
            .inst
            .as_ref()
            .and_then(|i| i.addons.iter().find(|a| a.project_id == u.project_id))
            .map_or(u.name.clone(), |a| a.name.clone());
        let (ships, to) = u.versions();
        let store = self.store.clone();
        ask_pack_change(name, ships, to, false, window, cx, move |_, cx| {
            store.read(cx).run_remote_pack_update(&root, u.clone());
        });
    }

    /// Every update button goes through here, so each says how it went
    /// ("Updated Sodium 0.5.1 to 0.5.2.") and offers Undo, whichever button
    /// was pressed.
    pub(super) fn run_updates_toasted(&mut self, updates: Vec<Update>, window: &mut Window, cx: &mut Context<Self>) {
        self.run_updates_as(updates, false, window, cx);
    }

    /// [`Self::run_updates_toasted`]; `only_here` is "Update for me only".
    pub(crate) fn run_updates_as(&mut self, updates: Vec<Update>, only_here: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let watch = UpdateWatch::capture(self.store.read(cx), &root, &updates, self.global_dir().is_some());
        self.run_updates(updates, only_here, cx);
        self.pull_recent(cx);
        watch.start(&self.store, window, cx);
    }

    pub(super) fn versions(&mut self, pid: u64, update: Option<cf::File>, window: &mut Window, cx: &mut Context<Self>) {
        self.versions_at(pid, update, None, window, cx)
    }

    /// Versions and changelogs, scrolled to `focus` when given.
    pub(super) fn versions_at(
        &mut self,
        pid: u64,
        update: Option<cf::File>,
        focus: Option<cf::File>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Loose / Paxi / global packs aren't tracked in minecraftinstance.json,
        // so open the full "Versions and changelogs" dialog via open_browse
        // (registering any cached Modrinth string IDs first so real_id works).
        if self.global_dir().is_some() || self.loose_pid(pid) || self.rep_pid(pid) {
            let root = self.root.clone();
            let addon = self
                .table
                .inst
                .as_ref()
                .and_then(|i| i.addons.iter().find(|a| a.project_id == pid))
                .cloned();
            let Some(a) = addon else {
                self.open_peek(pid, cx);
                return;
            };
            let real_pid = if !a.mr_project.is_empty() {
                hopper::modrinth::num_id(&a.mr_project)
            } else {
                pid
            };
            let real_fid = if !a.mr_version.is_empty() {
                hopper::modrinth::num_id(&a.mr_version)
            } else {
                a.file_id
            };
            let m = cf::Mod {
                id: real_pid,
                name: a.name.clone(),
                class_id: Some(self.class),
                logo: (!a.icon.is_empty()).then(|| cf::Logo { url: a.icon.clone(), thumbnail_url: a.icon.clone() }),
                ..Default::default()
            };
            let file = focus.or(update).unwrap_or_else(|| cf::File {
                id: real_fid,
                mod_id: real_pid,
                file_name: a.file_name.clone(),
                display_name: a.name.clone(),
                ..Default::default()
            });
            crate::versions::open_browse(
                self.store.clone(),
                root,
                &m,
                file,
                None,
                Vec::new(),
                self.class,
                false,
                None,
                window,
                cx,
            );
            return;
        }
        if let Some(root) = self.root.clone() {
            match focus {
                Some(f) => crate::versions::open_for_file(self.store.clone(), root, pid, false, update, f, window, cx),
                None => crate::versions::open(self.store.clone(), root, pid, false, update, window, cx),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pack_mods_label_names_a_newer_pack_only_when_there_is_one() {
        assert_eq!(super::pack_mods_label(3, Some("8.6")), "Pack mods can update separately (3) · pack v8.6 is out");
        assert_eq!(super::pack_mods_label(1, Some("v2.9.3")), "Pack mods can update separately (1) · pack v2.9.3 is out");
        assert_eq!(super::pack_mods_label(2, None), "Pack mods can update separately (2)");
        assert_eq!(super::pack_mods_label(2, Some("")), "Pack mods can update separately (2)");
        assert_eq!(
            super::pack_update_note("1.2"),
            "The pack ships 1.2. Players on the pack keep 1.2; the server will differ until the pack updates."
        );
    }
}
