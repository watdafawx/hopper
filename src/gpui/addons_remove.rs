//! Removing mods and packs: no question first. It acts at once, one undo
//! toast says so (a removal while it's open joins it, and Undo puts the whole
//! run back), and a banner says what it broke until that's fixed. Turning a
//! mod off gets the banner only: the switch is its undo.
//!
//! What a removal breaks is worked out by `hopper::removal` (shared with
//! Hopper Server's web UI): the graph is read in the background whenever the
//! mods folder changes (`want_missing`), so the answer is at hand when a mod
//! goes. Nothing leaves History: every file goes there as it is (a mod a site
//! knows is later swapped for a note and downloaded again by Undo, one it
//! doesn't know stays whole).

use crate::addons::{AddonsView, Removed, undo_remove};
use crate::notice_slot::{self, Notice, Tier};
use crate::widgets;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use hopper::instances::Instance;
use hopper::removal::{Change, Graph, Kind, Noun, Reach, Run};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

/// What puts one removed file back.
#[derive(Clone)]
pub(crate) enum Undo {
    /// It went to the instance's History: where it was and where it is.
    Local(Removed),
    /// It went to a Hopper Server's backups: the panel's token.
    Panel(String),
}

/// What one action took out, before the toast says so.
#[derive(Default)]
pub(crate) struct Taken {
    pub items: Vec<Undo>,
    /// One per file: its name and what it is.
    pub names: Vec<(String, Noun)>,
    /// The mods among them: file, name and how to put it back.
    pub mods: Vec<(String, String, Option<Undo>)>,
    /// What each of the mods needed and what needed it, as of before.
    pub graph: Option<Graph>,
    /// Who else gets the removal.
    pub reach: Option<Reach>,
    /// Locked mods friends had too (the toast's "Just for me").
    pub locked: Option<crate::store::LockedChange>,
}

impl Taken {
    pub(crate) fn append(&mut self, o: Taken) {
        self.items.extend(o.items);
        self.names.extend(o.names);
        self.mods.extend(o.mods);
        if self.graph.is_none() {
            self.graph = o.graph;
        }
        if o.reach.is_some() {
            self.reach = o.reach;
        }
        merge_locked(&mut self.locked, o.locked);
    }
}

/// The earlier freeze is how friends had those before either change.
fn merge_locked(into: &mut Option<crate::store::LockedChange>, next: Option<crate::store::LockedChange>) {
    match (into.as_mut(), next) {
        (Some(a), Some(b)) => {
            for (k, v) in b.kept {
                a.kept.entry(k).or_insert(v);
            }
            for n in b.names {
                if !a.names.contains(&n) {
                    a.names.push(n);
                }
            }
        }
        (None, b) => *into = b,
        _ => {}
    }
}

/// Everything removed while one toast has been open.
pub(crate) struct OpenRun {
    root: PathBuf,
    run: Run<Undo>,
    locked: Option<crate::store::LockedChange>,
    /// The mods this run took out, and the ones that needed them (the toast's
    /// count; the banner may also carry an earlier removal's).
    gone: Vec<String>,
    need: std::collections::BTreeSet<String>,
}

/// Names the "Removed …" toast, one per instance.
struct RemovedToast;

/// The banner's state: what went, what it needed, and how to put it back.
pub(crate) struct Pending {
    pub root: PathBuf,
    pub change: Change,
    /// Each removed file's name, as the row had it.
    names: HashMap<String, String>,
    /// How to put each removed file back.
    undo: Vec<(String, Undo)>,
}

/// Whether `f` is installed and turned on now.
fn file_on(inst: &Instance, remote: bool, f: &str) -> bool {
    match inst.addon_by_file(f) {
        Some(a) => a.enabled,
        // A jar Hopper doesn't track: it's there or it isn't.
        None => !remote && inst.mods_dir().join(f).is_file(),
    }
}

impl AddonsView {
    /// The graph to judge a removal or switch-off by, as of before it: what
    /// the jars said when the mods folder last changed, else the project info.
    pub(crate) fn graph_before(&self, inst: &Instance) -> Graph {
        match (&self.missing.graph, self.missing.root.as_ref() == Some(&inst.root)) {
            (Some(g), true) => g.clone(),
            _ => Graph::of_projects(inst),
        }
    }

    /// Removes the files, whatever they are (mods and packs: tracked, untracked,
    /// in Paxi, in a world, on a server). No question: one toast says so.
    pub(crate) fn remove_picked(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let mut taken = Taken::default();
        // Packs: the copies in Paxi, worlds... go to backups here; the
        // instance's own copy goes the usual way.
        let files = if self.where_mode() {
            let (rest, t) = self.where_remove(files, window, cx);
            taken.append(t);
            rest
        } else {
            files
        };
        if let Some(dir) = self.global_dir() {
            if !files.is_empty() {
                taken.append(self.remove_global(dir, files, window, cx));
            }
            return self.finish_removal(taken, window, cx);
        }
        // Packs the instance doesn't track go to backups as they are.
        let (loose, files): (Vec<String>, Vec<String>) = files.into_iter().partition(|f| self.is_loose(f));
        if !loose.is_empty() {
            taken.append(self.remove_loose(loose, window, cx));
        }
        if !files.is_empty() {
            taken.append(self.remove(files, window, cx));
        }
        self.finish_removal(taken, window, cx);
    }

    /// After a removal: the banner for what it broke, and the toast.
    pub(crate) fn finish_removal(&mut self, taken: Taken, window: &mut Window, cx: &mut Context<Self>) {
        if taken.items.is_empty() {
            return;
        }
        self.selected.clear();
        self.note_removed(&taken, cx);
        self.removal_toast(taken, window, cx);
        cx.notify();
    }

    /// The mods that went: one banner, joined with an earlier removal's while
    /// that one still has something to say.
    fn note_removed(&mut self, taken: &Taken, cx: &mut Context<Self>) {
        let (Some(root), Some(graph)) = (self.root.clone(), taken.graph.clone()) else { return };
        if taken.mods.is_empty() {
            return;
        }
        let files: Vec<String> = taken.mods.iter().map(|(f, ..)| f.clone()).collect();
        let names = taken.mods.iter().map(|(f, n, _)| (f.clone(), n.clone()));
        let undo = taken.mods.iter().filter_map(|(f, _, u)| Some((f.clone(), u.clone()?)));
        self.join_change(root, Kind::Removed, files, graph, names, undo, cx);
    }

    /// Turning mods on or off from the row's switch: the mods that need them
    /// get the banner (no question first). Turning on says nothing here: what
    /// a mod needs that is off is the "required mods are missing" notice's job.
    pub(crate) fn note_switched_off(&mut self, files: &[String], graph: Graph, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let Some(inst) = self.store.read(cx).instance(&root) else { return };
        let mods: Vec<(String, String)> = files
            .iter()
            .filter_map(|f| inst.addon_by_file(f))
            .filter(|a| a.folder() == "mods")
            .map(|a| (a.file_name.clone(), if a.name.is_empty() { a.file_name.clone() } else { a.name.clone() }))
            .collect();
        if mods.is_empty() {
            return;
        }
        let gone = mods.iter().map(|(f, _)| f.clone()).collect();
        self.join_change(root, Kind::Off, gone, graph, mods.into_iter(), std::iter::empty(), cx);
    }

    /// The graph a switch-off should be judged by (as of before it).
    pub(crate) fn graph_now(&self, cx: &App) -> Option<Graph> {
        let inst = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r))?;
        Some(self.graph_before(inst))
    }

    #[allow(clippy::too_many_arguments)]
    fn join_change(
        &mut self,
        root: PathBuf,
        kind: Kind,
        files: Vec<String>,
        graph: Graph,
        names: impl Iterator<Item = (String, String)>,
        undo: impl Iterator<Item = (String, Undo)>,
        cx: &mut Context<Self>,
    ) {
        let still_says_something = self.change.as_ref().is_some_and(|p| p.root == root && p.change.kind == kind && self.pending_banner(p, cx).is_some_and(|b| !b.is_empty()));
        match self.change.as_mut() {
            Some(p) if still_says_something => {
                p.change.join(files, graph);
                p.names.extend(names);
                p.undo.extend(undo);
            }
            _ => self.change = Some(Pending { root, change: Change::new(kind, files, graph), names: names.collect(), undo: undo.collect() }),
        }
    }

    /// What `p` says now, from the instance as it is.
    fn pending_banner(&self, p: &Pending, cx: &App) -> Option<hopper::removal::Banner> {
        let inst = self.store.read(cx).instance(&p.root)?;
        let remote = self.remote;
        Some(p.change.banner(|f| file_on(inst, remote, f)))
    }

    /// The files the banner already covers: the "required mods are missing"
    /// notice leaves them out so one problem isn't said twice.
    pub(crate) fn covered_by_banner(&self, root: &std::path::Path, cx: &App) -> Vec<String> {
        match self.change.as_ref().filter(|p| p.root == root) {
            Some(p) => self.pending_banner(p, cx).map(|b| b.need).unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// What the banner depends on, for the page to redraw when it changes.
    pub(crate) fn change_sig(&self, cx: &App) -> (usize, usize, bool) {
        match self.change.as_ref() {
            Some(p) => {
                let b = self.pending_banner(p, cx).unwrap_or_default();
                (b.need.len(), b.spare.len(), p.change.dismissed)
            }
            None => (0, 0, false),
        }
    }

    /// Hides the banner until the next change.
    fn dismiss_change(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.change.as_mut() {
            p.change.dismissed = true;
        }
        cx.notify();
    }

    // ---- the toast -----------------------------------------------------

    /// One toast per action. A removal while it's open joins it: the toast
    /// counts up, its timer starts over, and Undo puts the whole run back.
    fn removal_toast(&mut self, taken: Taken, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let prev = self.removed_open.take().and_then(|open| open.borrow_mut().take()).filter(|o| o.root == root);
        let mut open =
            prev.unwrap_or_else(|| OpenRun { root: root.clone(), run: Run::default(), locked: None, gone: Vec::new(), need: Default::default() });
        // The banner already says who can't load; the toast says how many this run broke.
        let files: Vec<String> = taken.mods.iter().map(|(f, ..)| f.clone()).collect();
        if let Some(g) = &taken.graph {
            open.need.extend(g.plan(&files).need);
        }
        open.gone.extend(files);
        let gone = open.gone.clone();
        open.need.retain(|f| !gone.contains(f));
        open.run.join(taken.items, taken.names, taken.reach);
        merge_locked(&mut open.locked, taken.locked);
        let need = open.need.len();
        let mut lines: Vec<String> = Vec::new();
        if need > 0 {
            lines.push(hopper::removal::need_line(need, open.run.count()));
        }
        if let Some(r) = &open.run.reach {
            lines.push(r.line());
        }
        let text = open.run.text();
        let just_me = open.locked.is_some();
        let (store, view) = (self.store.clone(), cx.entity().downgrade());
        let kept = Rc::new(RefCell::new(Some(open)));
        self.removed_open = Some(kept.clone());
        let closed = kept.clone();
        let id = root.to_string_lossy().to_string();
        let note = Notification::success(text)
            .id1::<RemovedToast>(SharedString::from(id))
            // Closed without it: the next removal gets a toast of its own.
            .on_close(move |_, _| {
                closed.borrow_mut().take();
            })
            .content(move |_, _, cx| {
                let muted = cx.theme().muted_foreground;
                let done = kept.borrow().is_none();
                let (store2, store, view, k1, k2) = (store.clone(), store.clone(), view.clone(), kept.clone(), kept.clone());
                let undo = Button::new("undo-remove").label("Undo").small().disabled(done).on_click(cx.listener(move |note, _, window, cx| {
                    if let Some(o) = k1.borrow_mut().take() {
                        undo_items(&store, Some(&view), o.root, o.run.items, window, cx);
                    }
                    note.dismiss(window, cx);
                }));
                // Locked mods friends had: back for them, removed only here.
                let me = just_me.then(|| {
                    let store = store2.clone();
                    Button::new("removed-just-me")
                        .label("Just for me")
                        .small()
                        .outline()
                        .disabled(done)
                        .tooltip("Back for everyone else, removed only on this PC")
                        .on_click(cx.listener(move |note, _, window, cx| {
                            let taken = k2.borrow_mut().as_mut().and_then(|o| o.locked.take().map(|l| (o.root.clone(), l)));
                            if let Some((root, c)) = taken {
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
                });
                v_flex()
                    .w_full()
                    .gap_0p5()
                    .children(lines.iter().map(|l| div().text_xs().text_color(muted).child(l.clone())))
                    .child(h_flex().w_full().justify_end().gap_2().pt_2().children(me).child(undo))
                    .into_any_element()
            })
            // A toast with a button never goes by itself unless this says so.
            .autohide(true);
        window.push_notification(note, cx);
    }

    // ---- the banner ----------------------------------------------------

    /// "3 mods can't load without Curios API", with Put it back and Remove
    /// those too; or, after a removal, the libraries nothing else needs.
    /// Clears itself once it's fixed; ✕ hides it until the next change.
    pub(crate) fn change_banner(&self, inst: &Instance, cx: &mut Context<Self>) -> Option<Notice> {
        let p = self.change.as_ref().filter(|p| p.root == inst.root && !p.change.dismissed)?;
        let b = self.pending_banner(p, cx)?;
        if b.is_empty() {
            return None;
        }
        let remote = self.remote;
        let kind = p.change.kind;
        let graph = &p.change.graph;
        let name_of = |f: &str| -> String {
            inst.addon_by_file(f)
                .map(|a| a.name.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| p.names.get(f).cloned())
                .or_else(|| graph.loose.get(f).cloned())
                .unwrap_or_else(|| f.to_string())
        };
        let server = self.server || remote;
        let view = cx.entity();
        let dismiss = {
            let view = view.clone();
            move |window: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| this.dismiss_change(cx));
                window.refresh();
            }
        };
        // Libraries nothing else needs, with a Remove each (never ticked: removing them is the player's call).
        let spare_rows: Vec<AnyElement> = b
            .spare
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let file = f.clone();
                let key = format!("spare:{i}");
                let link = crate::logs::mod_ref(&self.store, &inst.root, f, &key, cx);
                let rm = Button::new(SharedString::from(format!("remove-spare:{i}")))
                    .xsmall()
                    .outline()
                    .label("Remove")
                    .tooltip("Nothing else needs it (undo from History)")
                    .on_click(cx.listener(move |this, _, window, cx| this.remove_picked(vec![file.clone()], window, cx)))
                    .into_any_element();
                widgets::detail_row(h_flex().gap_2().child(link).child(widgets::caption("Nothing else needs it", cx)), vec![rm]).into_any_element()
            })
            .collect();
        if b.need.is_empty() {
            // Only libraries to offer.
            let libs: Vec<String> = b.spare.iter().map(|f| name_of(f)).collect();
            let all = b.spare.clone();
            let it = if all.len() == 1 { "it" } else { "them" };
            return Some(
                Notice::new("change", Tier::Choice, hopper::removal::spare_line(&libs))
                    .icon(gpui_kit::assets::IconName::Layers)
                    .details(v_flex().gap_2().children(spare_rows))
                    .primary(move |fit| {
                        notice_slot::main_button(Button::new("remove-spare-all").small(), fit)
                            .label(format!("Remove {it}"))
                            .tooltip("Undo from History")
                            .on_click(cx_listener_free(view, move |this, window, cx| this.remove_picked(all.clone(), window, cx)))
                    })
                    .dismiss(dismiss),
            );
        }
        let gone_names: Vec<String> = b.gone.iter().map(|f| name_of(f)).collect();
        let need_names: Vec<String> = b.need.iter().map(|f| name_of(f)).collect();
        let (fix1, fix2) = hopper::removal::fix_labels(kind, b.gone.len(), b.need.len());
        let plain = hopper::removal::wont_start(&need_names, server);
        // Each mod that can't load: its icon and name, opening its page beside the list.
        let mut line = h_flex().min_w_0().items_center();
        let shown: Vec<&String> = b.need.iter().take(2).collect();
        let more = b.need.len().saturating_sub(shown.len());
        for (i, f) in shown.iter().enumerate() {
            line = line.child(crate::logs::mod_ref(&self.store, &inst.root, f, &format!("need:{i}"), cx));
            let sep = if i + 1 < shown.len() { if more > 0 { ", " } else { " and " } } else { "" };
            if !sep.is_empty() {
                line = line.child(div().flex_none().whitespace_nowrap().child(sep));
            }
        }
        if more > 0 {
            line = line.child(div().flex_none().whitespace_nowrap().child(format!(" and {more} more")));
        }
        let tail = hopper::removal::start_tail(b.need.len(), server);
        // One flat row (a nested row squeezed the names to nothing, so the tail drew over them).
        let rich = line.child(div().flex_none().whitespace_nowrap().child(format!(". {tail}")));
        // The files each fix acts on.
        let (gone, need) = (b.gone.clone(), b.need.clone());
        let view2 = view.clone();
        let pb = move |this: &mut AddonsView, window: &mut Window, cx: &mut Context<AddonsView>| match kind {
            Kind::Removed => this.put_back(&gone, window, cx),
            Kind::Off => this.toggle(gone.clone(), true, window, cx),
        };
        let tt = move |this: &mut AddonsView, window: &mut Window, cx: &mut Context<AddonsView>| match kind {
            Kind::Removed => this.remove_picked(need.clone(), window, cx),
            Kind::Off => this.toggle(need.clone(), false, window, cx),
        };
        let need_rows = b.need.iter().enumerate().map(|(i, f)| {
            let link = crate::logs::mod_ref(&self.store, &inst.root, f, &format!("need-row:{i}"), cx);
            widgets::detail_row(h_flex().gap_2().flex_wrap().child(link).child(widgets::caption(format!("needs {}", hopper::removal::name_list(&gone_names)), cx)), Vec::new()).into_any_element()
        });
        let details = v_flex().gap_2().children(need_rows).children(spare_rows);
        Some(
            Notice::new("change", Tier::Choice, hopper::removal::cant_load(b.need.len(), &gone_names))
                .icon(gpui_kit::assets::IconName::TriangleAlert)
                .subject_rich(plain, rich)
                .details(details)
                .primary(move |fit| {
                    notice_slot::main_button(Button::new("change-put-back").small(), fit)
                        .label(fix1)
                        .on_click(cx_listener_free(view2, move |this, window, cx| pb(this, window, cx)))
                })
                .action_fit(move |_| {
                    Button::new("change-take-too")
                        .small()
                        .outline()
                        .label(fix2)
                        .on_click(cx_listener_free(view, move |this, window, cx| tt(this, window, cx)))
                })
                .dismiss(dismiss),
        )
    }

    /// "Put it back" on the banner: the removals it names come back from History.
    fn put_back(&mut self, files: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let Some(p) = self.change.as_mut().filter(|p| p.root == root) else { return };
        let (back, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut p.undo).into_iter().partition(|(f, _)| files.contains(f));
        p.undo = keep;
        let items: Vec<Undo> = back.into_iter().map(|(_, u)| u).collect();
        let store = self.store.clone();
        undo_items(&store, None, root, items, window, cx);
        self.resync(cx);
    }
}

/// A click handler that runs `f` on the page, from a notice's button.
fn cx_listener_free(
    view: Entity<AddonsView>,
    f: impl Fn(&mut AddonsView, &mut Window, &mut Context<AddonsView>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| {
        view.update(cx, |this, cx| f(this, window, cx));
    }
}

/// Puts removed files back: from History here, or from a Hopper Server's
/// backups by the panel's token. All in one go.
pub(crate) fn undo_items(
    store: &Entity<crate::store::Store>,
    view: Option<&WeakEntity<AddonsView>>,
    root: PathBuf,
    items: Vec<Undo>,
    window: &mut Window,
    cx: &mut App,
) {
    let (local, panel): (Vec<Removed>, Vec<String>) = items.into_iter().fold((Vec::new(), Vec::new()), |(mut l, mut p), u| {
        match u {
            Undo::Local(r) => l.push(r),
            Undo::Panel(t) => p.push(t),
        }
        (l, p)
    });
    if !local.is_empty() {
        undo_remove(store, root.clone(), local, window, cx);
    }
    // One token covers a whole bulk removal: the same one per file.
    let mut panel = panel;
    let mut seen = std::collections::HashSet::new();
    panel.retain(|t| seen.insert(t.clone()));
    if !panel.is_empty() {
        let (store, root2) = (store.clone(), root.clone());
        window
            .spawn(cx, async move |cx| {
                let r2 = root2.clone();
                let r = cx
                    .background_spawn(async move {
                        for t in &panel {
                            crate::store::remote_undo_remove(&r2, t)?;
                        }
                        anyhow::Ok(())
                    })
                    .await;
                cx.update(|window, cx| {
                    store.update(cx, |s, cx| {
                        s.reload_server_mods(&root2);
                        if r.is_ok() {
                            s.server_files_changed(&root2);
                        }
                        cx.notify();
                    });
                    if let Err(e) = r {
                        window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
                    }
                })
                .ok();
            })
            .detach();
    }
    // Packs the instance doesn't track aren't in its list: read the folders again.
    if let Some(view) = view {
        view.update(cx, |this, cx| this.resync(cx)).ok();
    }
}
