//! Picking rows: keys, clicks, drags and the selection bar.

use super::{AddonsView, Row};
use crate::drag_pick::{self, DragPick, PickState, Picks, Sweep};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::install::Update;
use hopper::instances::{Addon, Instance};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use super::model::Offers;

gpui_kit::actions!(
    addons,
    [
        RowUp, RowDown, RowFirst, RowLast, RowPageUp, RowPageDown, RowToggle, RowOpen, RowPickAll, RowPickNone,
        RowStretchUp, RowStretchDown, RowRemove
    ]
);

/// The table's keys, while it has focus.
pub fn bind_keys(cx: &mut App) {
    let ctx = Some("AddonsTable");
    cx.bind_keys([
        KeyBinding::new("up", RowUp, ctx),
        KeyBinding::new("down", RowDown, ctx),
        KeyBinding::new("home", RowFirst, ctx),
        KeyBinding::new("end", RowLast, ctx),
        KeyBinding::new("pageup", RowPageUp, ctx),
        KeyBinding::new("pagedown", RowPageDown, ctx),
        KeyBinding::new("space", RowToggle, ctx),
        KeyBinding::new("enter", RowOpen, ctx),
        // The file explorer's picking keys, as every list has them
        // (selection.rs).
        KeyBinding::new("ctrl-a", RowPickAll, ctx),
        KeyBinding::new("escape", RowPickNone, ctx),
        KeyBinding::new("shift-up", RowStretchUp, ctx),
        KeyBinding::new("shift-down", RowStretchDown, ctx),
        KeyBinding::new("delete", RowRemove, ctx),
    ]);
}

/// Gap between the selection bar's list button and the list above it: more than the
/// bar's own padding, so the list ends clear of the bar's top edge.
const BAR_MENU_GAP: f32 = 14.0;

/// What the selection bar says about the picked rows, kept until the list,
/// its updates or the picks change: with hundreds picked, working it out
/// again on every frame (a caret blink is one) took longer than the frame.
pub(super) struct BulkFacts {
    inst: Rc<Instance>,
    rows: Rc<Vec<Row>>,
    updates: Rc<Offers>,
    picked: HashSet<String>,
    files: Rc<Vec<String>>,
    ups: Rc<Vec<Update>>,
    all_locked: bool,
    all_kept: bool,
}

impl BulkFacts {
    fn read(inst: &Rc<Instance>, rows: &Rc<Vec<Row>>, updates: &Rc<Offers>, picked: &HashSet<String>, files: Vec<String>) -> Self {
        // Each picked file's entry, found as `Instance::addon_by_file` would
        // (the first entry by that name), with one pass over the entries.
        let mut by_file: HashMap<String, &Addon> = HashMap::with_capacity(inst.addons.len());
        for a in &inst.addons {
            by_file.entry(a.file_name.to_ascii_lowercase()).or_insert(a);
        }
        let picked_addons: Vec<&Addon> = files
            .iter()
            .filter_map(|f| by_file.get(&f.trim_end_matches(".disabled").to_ascii_lowercase()).copied())
            .collect();
        Self {
            inst: inst.clone(),
            rows: rows.clone(),
            updates: updates.clone(),
            picked: picked.clone(),
            ups: Rc::new(picked_addons.iter().filter_map(|a| updates.get(a).cloned()).collect()),
            all_locked: picked_addons.iter().all(|a| a.locked),
            all_kept: picked_addons.iter().all(|a| hopper::onlyhere::is_kept(inst, a)),
            files: Rc::new(files),
        }
    }

    fn is_for(&self, inst: &Rc<Instance>, rows: &Rc<Vec<Row>>, updates: &Rc<Offers>, picked: &HashSet<String>) -> bool {
        Rc::ptr_eq(&self.inst, inst) && Rc::ptr_eq(&self.rows, rows) && Rc::ptr_eq(&self.updates, updates) && &self.picked == picked
    }
}

impl AddonsView {
    pub(super) fn bulk_bar(
        &mut self,
        inst: &Rc<Instance>,
        updates: &Rc<Offers>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.selected.is_empty() {
            self.bulk_facts = None;
            return None;
        }
        let rows = self.table.rows.clone();
        if !self.bulk_facts.as_ref().is_some_and(|b| b.is_for(inst, &rows, updates, &self.selected)) {
            let files = self.picked_in_order();
            self.bulk_facts = Some(BulkFacts::read(inst, &rows, updates, &self.selected, files));
        }
        let facts = self.bulk_facts.as_ref()?;
        let (files, ups) = (facts.files.clone(), facts.ups.clone());
        // Lock unless every picked mod is locked already.
        let all_locked = facts.all_locked;
        let all_kept = facts.all_kept;
        // In a pack friends keep the same: keep the picked mods only on this
        // PC, or sync them again when every one is kept.
        let synced = self.store.read(cx).synced_with(&inst.root).is_some();
        // How far the bar has given way to a narrow list: icons only at 1,
        // the buttons folded into "More (N)" at 2 (`selection::bar_pinned`).
        let lv = crate::selection::level("bulk-bar");
        let keep_btn = (synced || all_kept).then(|| {
            let f = files.clone();
            widgets::fit_label(
                Button::new("bulk-only-here").small().ghost().icon(if all_kept { IconName::RefreshCw } else { IconName::Monitor }),
                if all_kept { "Sync again" } else { "Only on this PC" },
                lv == 1,
            )
            .when(lv != 1, |b| {
                b.tooltip(if all_kept {
                    "Put them back the way friends have them"
                } else {
                    "Friends' changes skip them here, and yours stay here"
                })
            })
                .on_click(cx.listener(move |this, _, w, cx| {
                    if all_kept {
                        this.ask_sync_again(f.to_vec(), w, cx)
                    } else {
                        this.keep_only_here(f.to_vec(), w, cx);
                    }
                }))
                .into_any_element()
        });
        let (f1, f2, f3, f4, f5) = (files.clone(), files.clone(), files.clone(), files.clone(), files);
        let mut extra = vec![
            widgets::fit_label(Button::new("bulk-enable").small().ghost().icon(IconName::CircleCheck), "Enable", lv == 1)
                .on_click(cx.listener(move |this, _, w, cx| this.toggle(f1.to_vec(), true, w, cx)))
                .into_any_element(),
            widgets::fit_label(Button::new("bulk-disable").small().ghost().icon(IconName::CircleOff), "Disable", lv == 1)
                .on_click(cx.listener(move |this, _, w, cx| this.toggle(f2.to_vec(), false, w, cx)))
                .into_any_element(),
            widgets::fit_label(
                Button::new("bulk-lock").small().ghost().icon(if all_locked { IconName::LockOpen } else { IconName::Lock }),
                if all_locked { "Unlock" } else { "Lock" },
                lv == 1,
            )
            .when(lv != 1, |b| b.tooltip(if all_locked { "Allow updates again" } else { "Keep this version: updates are ignored" }))
                .on_click(cx.listener(move |this, _, w, cx| this.set_locks(f4.to_vec(), !all_locked, w, cx)))
                .into_any_element(),
        ];
        extra.extend(keep_btn);
        // The picked mods into another instance, each as the file made for it.
        // (Read from `self`: this view is being drawn, so it can't be read as an entity.)
        let has_other = self.store.read(cx).instances().iter().any(|i| i.root != inst.root && i.unreadable.is_none());
        if !self.remote && self.class != cf::CLASS_DATAPACKS && has_other {
            let (view, files) = (cx.entity(), f5);
            // The bar floats at the bottom, so the list opens above the button.
            // A stock dropdown's gap is smaller than the bar's own padding, which
            // left the list sitting on the bar's edge: this one keeps clear of it.
            let mut pop = Popover::new("bulk-elsewhere-pop")
                .anchor(Anchor::BottomLeft)
                .offset(px(BAR_MENU_GAP))
                .appearance(false)
                .overlay_closable(false)
                .open(self.bar_menu.is_some())
                .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
                    if !*open {
                        this.bar_menu = None;
                        cx.notify();
                        return;
                    }
                    if this.bar_menu.is_some() {
                        return;
                    }
                    // Built after this update ends: the list reads this view.
                    let (v, f) = (view.clone(), files.clone());
                    window.defer(cx, move |window, cx| {
                        let (v2, f2) = (v.clone(), f.clone());
                        let menu = PopupMenu::build(window, cx, move |m, window, cx| Self::elsewhere_list(m, &v2, &f2, window, cx));
                        menu.focus_handle(cx).focus(window, cx);
                        v.update(cx, |this, cx| {
                            // Picking a row (or Esc, or a click elsewhere) closes it.
                            cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
                                this.bar_menu = None;
                                cx.notify();
                            })
                            .detach();
                            this.bar_menu = Some(menu);
                            cx.notify();
                        });
                    });
                }))
                .trigger(
                    widgets::fit_label(
                        // The kit's caret is cut off a button with no label.
                        Button::new("bulk-elsewhere").small().ghost().icon(IconName::Download).dropdown_caret(lv != 1),
                        "Install in another instance",
                        lv == 1,
                    )
                    .when(lv != 1, |b| b.tooltip("Put the picked mods in another instance")),
                );
            if let Some(menu) = self.bar_menu.clone() {
                pop = pop.child(menu);
            }
            extra.push(pop.into_any_element());
        }
        // The filled button stays in the bar when the others fold away.
        let mut pinned: Vec<AnyElement> = Vec::new();
        if !ups.is_empty() {
            let n = ups.len();
            pinned.push(
                widgets::fit_label(Button::new("bulk-update").small().primary().icon(IconName::Download), &format!("Update {n}"), lv >= 2)
                    .on_click(cx.listener(move |this, _, window, cx| this.review_updates(ups.to_vec(), window, cx)))
                    .into_any_element(),
            );
        }
        let view = cx.entity();
        let remove: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)> = {
            let view = view.clone();
            Box::new(move |_, w, cx| view.update(cx, |this, cx| this.remove_picked(f3.to_vec(), w, cx)))
        };
        // Floats over the table, bottom centre, so the list doesn't jump.
        let bar = crate::selection::bar_pinned(
            "bulk-bar",
            self.selected.len(),
            extra,
            pinned,
            Some(("Remove".into(), remove)),
            move |_, _, cx| {
                view.update(cx, |this, cx| {
                    this.selected.clear();
                    cx.notify();
                })
            },
            cx,
        );
        Some(crate::selection::floating("bulk-bar", bar))
    }

    /// The file of row `ix`, when it's an addon or loose jar.
    pub(super) fn row_file(&self, ix: usize) -> Option<String> {
        let inst = self.table.inst.as_ref()?;
        match self.table.rows.get(ix)? {
            Row::Addon(i) => Some(inst.addons.get(*i)?.file_name.clone()),
            Row::Loose(name) => Some(name.clone()),
            Row::LooseHeader(_) | Row::Section(..) | Row::ShaderOff | Row::Copies(..) | Row::Group(..) => None,
        }
    }

    /// The row showing `file`.
    pub(super) fn row_ix_of(&self, file: &str) -> Option<usize> {
        (0..self.table.rows.len()).find(|&ix| self.row_file(ix).as_deref() == Some(file))
    }

    /// A tick box pressed: Shift ticks the rows from the last pressed box,
    /// else a drag starts (ticking, or unticking from a ticked box).
    pub(super) fn pick_down(&mut self, file: &str, shift: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.row_ix_of(file) else { return };
        match self.pick_anchor.or(self.cursor).filter(|_| shift) {
            Some(a) => {
                self.select_range(a, ix, true);
                self.pick.drag = None;
            }
            None => {
                let p = DragPick::new(ix, !self.selected.contains(file), self.selected.clone());
                self.selected = p.apply(|i| self.row_file(i));
                drag_pick::start(self, p, cx);
            }
        }
        self.pick_anchor = Some(ix);
        cx.notify();
    }

    /// A switch or Update button pressed: a drag across rows may follow.
    /// `on` is what a switch drag sets.
    pub(super) fn sweep_down(&mut self, file: &str, kind: Sweep, on: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.row_ix_of(file) else { return };
        self.swept.clear();
        drag_pick::start(self, DragPick::sweep(ix, kind, on), cx);
    }

    /// Row `ix`'s file and whether it's on, when it has an on/off switch
    /// (shaders are a choice instead).
    fn row_switch(&self, ix: usize) -> Option<(String, bool)> {
        if self.class == cf::CLASS_SHADERS {
            return None;
        }
        let inst = self.table.inst.as_ref()?;
        let Row::Addon(i) = self.table.rows.get(ix)? else { return None };
        let a = inst.addons.get(*i)?;
        Some((a.file_name.clone(), self.row_on(a)))
    }

    /// A row whose file isn't the instance's tracked one: a global folder's
    /// pack, an untracked one, or one only Paxi or a world holds. Its update
    /// runs in place, apart from the instance's update job.
    pub(crate) fn copy_elsewhere(&self, a: &Addon) -> bool {
        self.global_dir().is_some() || self.is_loose(&a.file_name) || self.rep_dir(&a.file_name).is_some()
    }

    /// Row `ix`'s update, when its Update button would run now.
    fn row_update(&self, ix: usize, cx: &App) -> Option<(String, Update)> {
        let inst = self.table.inst.as_ref()?;
        let Row::Addon(i) = self.table.rows.get(ix)? else { return None };
        let a = inst.addons.get(*i)?;
        let u = self.table.updates.get(a)?;
        if self.just_updated(a, !self.copy_elsewhere(a)) {
            return None;
        }
        // Locked out, or it would stop another mod loading: only on purpose.
        if !a.locked_version.is_empty() && a.locked_version == u.file.file_name {
            return None;
        }
        let store = self.store.read(cx);
        if let Some(r) = &self.root {
            if !store.update_breaks(r, a.project_id).is_empty() || store.update_needs(r, a.project_id, &u.file.file_name).is_some() {
                return None;
            }
            let busy = store.update_state(r, a.project_id).is_some();
            let from_web = a.project_id != 0 && store.pending(r).iter().any(|p| p.project_id == a.project_id);
            if busy || from_web {
                return None;
            }
        }
        Some((a.file_name.clone(), u.clone()))
    }

    /// Picks row `ix`, or unpicks it if picked (Ctrl+click).
    pub(super) fn toggle_row(&mut self, ix: usize) {
        if let Some(f) = self.row_file(ix)
            && !self.selected.remove(&f)
        {
            self.selected.insert(f);
        }
    }

    /// Picks rows `a` to `b` (Shift+click); without `add` (Ctrl) the rows
    /// picked before are let go first.
    pub(super) fn select_range(&mut self, a: usize, b: usize, add: bool) {
        if !add {
            self.selected.clear();
        }
        for ix in a.min(b)..=a.max(b) {
            if let Some(f) = self.row_file(ix) {
                self.selected.insert(f);
            }
        }
    }

    /// Moves the key cursor to `ix` (clamped) and scrolls it into view.
    pub(super) fn move_cursor(&mut self, ix: isize, cx: &mut Context<Self>) {
        let n = self.row_count(cx);
        if n == 0 {
            return;
        }
        let ix = ix.clamp(0, n as isize - 1) as usize;
        self.cursor = Some(ix);
        // Shift+arrows stretch from where the keys are now, as in Explorer.
        self.anchor = Some(ix);
        self.keys = true;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Shift+Up / Down: the picks become the rows from the anchor to the
    /// row the cursor moves to (selection.rs's `step`).
    pub(super) fn stretch(&mut self, step: isize, cx: &mut Context<Self>) {
        let n = self.row_count(cx);
        if n == 0 {
            return;
        }
        let next = match self.cursor {
            Some(c) => (c as isize + step).clamp(0, n as isize - 1) as usize,
            None if step < 0 => n - 1,
            None => 0,
        };
        let from = self.anchor.or(self.cursor).unwrap_or(next);
        self.select_range(from, next, false);
        self.anchor = Some(from);
        self.cursor = Some(next);
        self.keys = true;
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Ctrl+A: every row the filter shows.
    pub(super) fn pick_all(&mut self, cx: &mut Context<Self>) {
        let n = self.row_count(cx);
        self.selected = (0..n).filter_map(|ix| self.row_file(ix)).collect();
        cx.notify();
    }

    /// The picked files in the order the table shows them (any the filter
    /// hides now at the end: they're still picked).
    pub(super) fn picked_in_order(&self) -> Vec<String> {
        let mut out: Vec<String> = (0..self.table.rows.len())
            .filter_map(|ix| self.row_file(ix))
            .filter(|f| self.selected.contains(f))
            .collect();
        let shown: HashSet<String> = out.iter().cloned().collect();
        let mut rest: Vec<String> = self.selected.iter().filter(|f| !shown.contains(*f)).cloned().collect();
        rest.sort();
        out.extend(rest);
        out
    }

    /// Delete: the picked rows, else the keys' row, go through the usual
    /// Remove question (backups with Undo, or Recently deleted).
    pub(super) fn on_remove_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_rows();
        let files = if self.selected.is_empty() {
            self.cursor.and_then(|ix| self.row_file(ix)).into_iter().collect()
        } else {
            self.picked_in_order()
        };
        if files.is_empty() {
            cx.propagate();
            return;
        }
        self.remove_picked(files, window, cx);
    }

    fn row_count(&mut self, _: &mut Context<Self>) -> usize {
        self.ensure_rows();
        self.table.rows.len()
    }

    fn cursor_row(&mut self, _: &mut Context<Self>) -> Option<(Rc<Instance>, Row)> {
        let ix = self.cursor?;
        self.ensure_rows();
        let inst = self.table.inst.clone()?;
        let row = self.table.rows.get(ix)?.clone();
        Some((inst, row))
    }

    pub(super) fn on_row_key(&mut self, step: isize, cx: &mut Context<Self>) {
        let at = self.cursor.map_or(-1, |c| c as isize);
        self.move_cursor(at + step, cx);
    }

    pub(super) fn on_toggle(&mut self, _: &RowToggle, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((inst, Row::Addon(i))) = self.cursor_row(cx) {
            let a = &inst.addons[i];
            self.toggle(vec![a.file_name.clone()], !self.row_on(a), window, cx);
        }
    }

    pub(super) fn on_open(&mut self, _: &RowOpen, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((inst, Row::Addon(i))) = self.cursor_row(cx) {
            let pid = inst.addons[i].project_id;
            if pid != 0 {
                let root = inst.root.clone();
                self.peek
                    .update(cx, |p, cx| p.peek_project(root, Some(pid), cx));
            }
        }
    }
}

impl Picks for AddonsView {
    fn picks(&mut self) -> &mut PickState {
        &mut self.pick
    }

    fn pick_list(&self) -> (UniformListScrollHandle, usize) {
        (self.scroll.clone(), self.table.rows.len())
    }

    fn pick_changed(&mut self, p: &DragPick, cx: &mut Context<Self>) -> SharedString {
        match p.kind {
            Sweep::Tick => {
                self.selected = p.apply(|i| self.row_file(i));
                p.tick_label()
            }
            // Only the switches that change.
            Sweep::Switch => {
                self.swept = p
                    .rows()
                    .filter_map(|i| self.row_switch(i))
                    .filter(|(_, on)| *on != p.on)
                    .map(|(f, _)| f)
                    .collect();
                let (verb, none) = match (self.order_mode(), p.on) {
                    (true, true) => ("Using", "All in use"),
                    (true, false) => ("Not using", "None in use"),
                    (false, true) => ("Turning on", "All on"),
                    (false, false) => ("Turning off", "All off"),
                };
                DragPick::count_label(verb, none, self.swept.len())
            }
            Sweep::Action => {
                self.swept = p.rows().filter_map(|i| self.row_update(i, cx)).map(|(f, _)| f).collect();
                DragPick::count_label("Updating", "No updates", self.swept.len())
            }
        }
    }

    fn pick_commit(&mut self, p: DragPick, window: &mut Window, cx: &mut Context<Self>) {
        self.swept.clear();
        match p.kind {
            Sweep::Tick => {}
            // All at once, so the mods they need (or that need them) are
            // checked once, for the lot.
            Sweep::Switch => {
                let files: Vec<String> = p
                    .rows()
                    .filter_map(|i| self.row_switch(i))
                    .filter(|(_, on)| *on != p.on)
                    .map(|(f, _)| f)
                    .collect();
                if !files.is_empty() {
                    self.toggle(files, p.on, window, cx);
                }
            }
            Sweep::Action => {
                let ups: Vec<Update> = p.rows().filter_map(|i| self.row_update(i, cx)).map(|(_, u)| u).collect();
                if !ups.is_empty() {
                    self.settle.clicked();
                    self.run_updates_toasted(ups, window, cx);
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    
    /// The bar's facts match a search per picked file, and are read again
    /// only when the picks (or the list) change.
    #[test]
    fn bulk_facts_follow_the_picks() {
        use super::{BulkFacts, Offers, Row};
        use hopper::install::Update;
        use hopper::instances::{Addon, Instance};
        use std::collections::{HashMap, HashSet};
        use std::rc::Rc;
        let addon = |pid: u64, file: &str, locked: bool| Addon { project_id: pid, file_name: file.into(), locked, ..Addon::default() };
        let inst = Rc::new(Instance {
            addons: vec![addon(1, "A.jar", true), addon(2, "b.jar", false), addon(3, "a.jar", false)],
            ..Instance::default()
        });
        let up = Update { project_id: 2, name: "B".into(), from: "b.jar".into(), file: Default::default() };
        let updates = Rc::new(Offers::by_project(HashMap::from([(2, up)])));
        let rows: Rc<Vec<Row>> = Rc::new(Vec::new());
        let picked: HashSet<String> = ["a.jar".to_string()].into();
        let f = BulkFacts::read(&inst, &rows, &updates, &picked, vec!["a.jar.disabled".into()]);
        // The first entry by that name, as `addon_by_file` finds it: locked.
        assert!(f.all_locked && f.ups.is_empty());
        assert!(f.is_for(&inst, &rows, &updates, &picked));
        let more: HashSet<String> = ["a.jar".to_string(), "b.jar".to_string()].into();
        assert!(!f.is_for(&inst, &rows, &updates, &more));
        assert!(!f.is_for(&inst, &Rc::new(Vec::new()), &updates, &picked));
        let f = BulkFacts::read(&inst, &rows, &updates, &more, vec!["a.jar".into(), "b.jar".into()]);
        assert!(!f.all_locked);
        assert_eq!(f.ups.iter().map(|u| u.project_id).collect::<Vec<_>>(), vec![2]);
        assert_eq!(*f.files, vec!["a.jar".to_string(), "b.jar".to_string()]);
    }
}
