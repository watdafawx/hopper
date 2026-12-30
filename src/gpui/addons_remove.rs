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
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use hopper::instances::Instance;
use hopper::removal::{Change, Graph, Has, Kind, Noun, Reach, Run};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

/// What puts one removed file back.
#[derive(Clone)]
pub(crate) enum Undo {
    /// It went to the instance's History: where it was and where it is.
    Local(Removed),
    /// It went to a Hopper Server's backups: the panel's token.
    Panel(String),
    /// It went to a Hopper Server's trash (a data pack): the id that puts it back.
    Trash(String),
}

impl Undo {
    /// Where the removed file is now, when it's a file here.
    fn backup(&self) -> Option<PathBuf> {
        match self {
            Undo::Local(r) => Some(r.backup.clone()),
            Undo::Panel(_) | Undo::Trash(_) => None,
        }
    }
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
    /// The graph is the project info's alone (the jars weren't read yet when
    /// the mods went): the jars are read as soon as they can be, and the
    /// banner and toast say more then.
    pub late: bool,
    /// Who else gets the removal.
    pub reach: Option<Reach>,
    /// Locked mods friends had too (the toast's "Just for me").
    pub locked: Option<crate::store::LockedChange>,
    /// Files still on their way to History (a task moves them), with the
    /// names the toast says until they're in: the toast reads "Removing…"
    /// till then, and their Undo joins it when they land.
    pub moving: Vec<(Rc<RefCell<Moving>>, Vec<(String, Noun)>)>,
}

/// A removal whose files a task is moving to History (`Store::queue_remove`).
pub(crate) struct Moving {
    pub root: PathBuf,
    /// Its files, as the rows name them.
    pub files: Vec<String>,
    /// Mods asked back before they landed (the toast's Undo, the banner's
    /// Put it back), by name without ".disabled": back as soon as they land.
    pub back: HashSet<String>,
    /// Removed before the jars were read: they're read once the files land.
    pub late: bool,
}

/// A file's name as the banner and graph know it (no ".disabled").
fn plain(f: &str) -> &str {
    f.trim_end_matches(".disabled")
}

impl Taken {
    pub(crate) fn append(&mut self, o: Taken) {
        self.items.extend(o.items);
        self.names.extend(o.names);
        self.mods.extend(o.mods);
        self.moving.extend(o.moving);
        if self.graph.is_none() {
            self.graph = o.graph;
            self.late = o.late;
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
    /// Removals whose files are still moving, with their names.
    moving: Vec<(Rc<RefCell<Moving>>, Vec<(String, Noun)>)>,
}

impl OpenRun {
    /// "Removed 3 mods", or "Removing 3 mods…" while some still move.
    fn text(&self) -> String {
        if self.moving.is_empty() {
            return self.run.text();
        }
        let more: Vec<(String, Noun)> = self.moving.iter().flat_map(|(_, n)| n.iter().cloned()).collect();
        self.run.text_removing(&more)
    }

    fn count(&self) -> usize {
        self.run.count() + self.moving.iter().map(|(_, n)| n.len()).sum::<usize>()
    }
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

/// Where `f` is now: installed and on, installed but turned off, or gone.
/// `here` is the mods folder's files, lower-case (see [`mods_here`]).
fn file_has(inst: &Instance, remote_loose: Option<&[crate::store::RemoteLoose]>, here: &HashSet<String>, f: &str) -> Has {
    match inst.addon_by_file(f) {
        Some(a) if a.enabled => Has::On,
        Some(_) => Has::Off,
        // A jar Hopper doesn't track: it's there (on or off) or it isn't. A
        // Hopper Server's list names them by their file on the server.
        None => {
            let off = format!("{f}.disabled");
            match remote_loose {
                Some(loose) => match loose.iter().find(|l| l.file.eq_ignore_ascii_case(f) || l.file.eq_ignore_ascii_case(&off)) {
                    Some(l) if l.file.eq_ignore_ascii_case(&off) => Has::Off,
                    Some(_) => Has::On,
                    None => Has::No,
                },
                None if here.contains(&f.to_lowercase()) => Has::On,
                None if here.contains(&off.to_lowercase()) => Has::Off,
                None => Has::No,
            }
        }
    }
}

/// The files in the instance's mods folder, lower-case (Windows names
/// match either way). Read once for the banner: a look at the disk per file
/// that went, twice, on every frame, took ~20 ms with hundreds removed.
fn mods_here(inst: &Instance) -> HashSet<String> {
    std::fs::read_dir(inst.mods_dir())
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .collect()
        })
        .unwrap_or_default()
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

    /// Whether what the jars say is read yet (a removal made before it has
    /// the project info's answer, and the jars' follow).
    pub(crate) fn graph_ready(&self, cx: &App) -> bool {
        let Some(root) = self.root.as_ref() else { return true };
        self.missing.graph.is_some() && self.missing.root.as_ref() == Some(root) && self.store.read(cx).instance(root).is_some()
    }

    /// A Hopper Server's mods switched off: its panel says what needed them
    /// first (it can't once they are off), then they go.
    pub(crate) fn switch_off_remote(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let fallback = self.graph_now(cx);
        cx.spawn_in(window, async move |this, cx| {
            let r = root.clone();
            let graph = cx.background_spawn(async move { crate::store::remote_removal(&r).ok() }).await.or(fallback);
            this.update_in(cx, |this, window, cx| {
                this.set_enabled(files.clone(), false, window, cx);
                if let Some(graph) = graph {
                    this.note_switched_off(&files, graph, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The jars are read now, with the files that went still counted, and what
    /// they say joins the banner (and the toast, while it's open). Only for a
    /// change made before the first read finished.
    pub(crate) fn read_late_graph(&mut self, kind: Kind, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(inst)) = (self.root.clone(), self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)).cloned()) else { return };
        // Where each file is now: in History, or beside the others, turned off.
        let extra: Vec<(PathBuf, String)> = match kind {
            Kind::Removed => self
                .change
                .as_ref()
                .filter(|p| p.root == root)
                .map(|p| p.undo.iter().filter(|(f, _)| files.contains(f)).filter_map(|(f, u)| Some((u.backup()?, f.clone()))).collect())
                .unwrap_or_default(),
            Kind::Off => files.iter().map(|f| (inst.mods_dir().join(format!("{f}.disabled")), f.clone())).collect(),
        };
        cx.spawn_in(window, async move |this, cx| {
            let g = cx.background_spawn(async move { Graph::read_with(&inst, &extra) }).await;
            this.update_in(cx, |this, window, cx| this.learn_graph(root, files, g, window, cx)).ok();
        })
        .detach();
    }

    /// A graph read after the change arrived: the banner may have something
    /// to say now, and so may the toast if it's still open.
    fn learn_graph(&mut self, root: PathBuf, files: Vec<String>, g: Graph, window: &mut Window, cx: &mut Context<Self>) {
        if self.root.as_ref() != Some(&root) {
            return;
        }
        if let Some(p) = self.change.as_mut().filter(|p| p.root == root) {
            p.change.learn(g.clone());
        }
        // The toast counts the mods that need what this run took out; undone
        // or closed, there's nothing to update.
        if let Some(kept) = self.removed_open.clone() {
            let more = {
                let mut o = kept.borrow_mut();
                match o.as_mut().filter(|o| o.root == root) {
                    Some(o) => {
                        let before = o.need.len();
                        o.need.extend(g.plan(&files).need);
                        let gone = o.gone.clone();
                        o.need.retain(|f| !gone.contains(f));
                        o.need.len() != before
                    }
                    None => false,
                }
            };
            if more {
                self.show_removal_toast(kept, window, cx);
            }
        }
        cx.notify();
    }

    /// Removes the files, whatever they are (mods and packs: tracked, untracked,
    /// in Paxi, in a world, on a server). No question: one toast says so.
    pub(crate) fn remove_picked(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let mut taken = Taken::default();
        let removed_files = files.clone();
        // Optimistically hide removed packs in Store::packs and local caches so
        // overlapping folder scans can never flicker a deleted pack back in.
        if self.where_mode() && let Some(root) = self.root.clone() {
            let class = self.class;
            self.store.update(cx, |s, cx| s.mark_packs_removing(&root, class, &removed_files, cx));
            let drop_keys: HashSet<String> = removed_files.iter().map(|f| crate::pack_store::pack_key(f)).collect();
            if let Some((_, _, ref mut loose)) = self.loose_packs {
                loose.retain(|p| !drop_keys.contains(&crate::pack_store::pack_file_key(p)));
            }
            for v in self.wh.packs.values_mut() {
                v.retain(|p| !drop_keys.contains(&crate::pack_store::pack_file_key(p)));
            }
        }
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
        // Removing an active resource pack also drops its stale entry from options.txt.
        if self.class == hopper::cf::CLASS_RESOURCE_PACKS && !self.where_running(cx) && !self.rp_order.is_empty() {
            let drop_set: HashSet<String> = removed_files
                .iter()
                .map(|f| f.trim_end_matches(".disabled").to_lowercase())
                .collect();
            let after: Vec<String> = self
                .rp_order
                .iter()
                .filter(|e| !drop_set.contains(&e.to_lowercase()))
                .cloned()
                .collect();
            if after.len() != self.rp_order.len() {
                self.write_order(after, None, window, cx);
            }
        }
        if self.where_mode() && let Some(root) = self.root.clone() {
            let class = self.class;
            self.store.update(cx, |s, cx| s.finish_packs_removing(&root, class, &removed_files, cx));
        }
        self.finish_removal(taken, window, cx);
    }

    /// After a removal: the banner for what it broke, and the toast.
    pub(crate) fn finish_removal(&mut self, taken: Taken, window: &mut Window, cx: &mut Context<Self>) {
        if taken.items.is_empty() && taken.moving.is_empty() {
            return;
        }
        self.selected.clear();
        self.note_removed(&taken, cx);
        // Removed before the jars were read: they're read now, files included
        // (ones still moving, once they land).
        for (m, _) in &taken.moving {
            m.borrow_mut().late = taken.late;
        }
        let late: Vec<String> = if taken.late { taken.mods.iter().filter(|(.., u)| u.is_some()).map(|(f, ..)| f.clone()).collect() } else { Vec::new() };
        self.removal_toast(taken, window, cx);
        if !late.is_empty() {
            self.read_late_graph(Kind::Removed, late, window, cx);
        }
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
        let loose = self.remote.then(|| self.store.read(cx).remote_loose(&p.root));
        let here = if loose.is_some() { HashSet::new() } else { mods_here(inst) };
        // Files on their way to History are gone already, as the rows say.
        let has = |f: &str| if self.removing.contains(plain(f)) { Has::No } else { file_has(inst, loose, &here, f) };
        Some(p.change.banner(has, |f| inst.addon_by_file(f).is_some_and(|a| a.from_pack)))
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
            prev.unwrap_or_else(|| OpenRun { root: root.clone(), run: Run::default(), locked: None, gone: Vec::new(), need: Default::default(), moving: Vec::new() });
        // The banner already says who can't load; the toast says how many this run broke.
        let files: Vec<String> = taken.mods.iter().map(|(f, ..)| f.clone()).collect();
        if let Some(g) = &taken.graph {
            open.need.extend(g.plan(&files).need);
        }
        open.gone.extend(files);
        let gone = open.gone.clone();
        open.need.retain(|f| !gone.contains(f));
        open.run.join(taken.items, taken.names, taken.reach);
        open.moving.extend(taken.moving);
        merge_locked(&mut open.locked, taken.locked);
        let kept = Rc::new(RefCell::new(Some(open)));
        self.removed_open = Some(kept.clone());
        self.show_removal_toast(kept, window, cx);
    }

    /// Puts up the toast for what `kept` holds (again, when more is known:
    /// it replaces the one showing). Nothing when it was undone or closed.
    fn show_removal_toast(&mut self, kept: Rc<RefCell<Option<OpenRun>>>, window: &mut Window, cx: &mut Context<Self>) {
        let (id, text, lines, just_me, moving) = {
            let b = kept.borrow();
            let Some(open) = b.as_ref() else { return };
            let mut lines: Vec<String> = Vec::new();
            if !open.need.is_empty() {
                lines.push(hopper::removal::need_line(open.need.len(), open.count()));
            }
            if let Some(r) = &open.run.reach {
                lines.push(r.line());
            }
            (open.root.to_string_lossy().to_string(), open.text(), lines, open.locked.is_some(), !open.moving.is_empty())
        };
        let (store, view) = (self.store.clone(), cx.entity().downgrade());
        let closed = kept.clone();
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
                        // Still moving: each comes back as soon as it lands.
                        for (m, _) in &o.moving {
                            let mut m = m.borrow_mut();
                            let all: Vec<String> = m.files.iter().map(|f| plain(f).to_string()).collect();
                            m.back.extend(all);
                        }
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
            // While files still move it stays, so Undo is there till they're
            // in; "Removed" then replaces it and goes after the usual while.
            .autohide(!moving);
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
        // Put back from History but still off: it's a switch-off from then on.
        let kind = b.kind;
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
        // Each mod that can't load: its icon and name, opening its page beside
        // the list. One piece per mod (its comma goes with it), so a narrow
        // strip cuts between mods and never through an icon.
        let words = |t: String| div().flex_none().whitespace_nowrap().child(t);
        let shown: Vec<&String> = b.need.iter().take(2).collect();
        let more = b.need.len().saturating_sub(shown.len());
        let mut pieces: Vec<Vec<AnyElement>> = Vec::new();
        for (i, f) in shown.iter().enumerate() {
            let chip = crate::logs::mod_ref(&self.store, &inst.root, f, &format!("need:{i}"), cx);
            pieces.push(if i == 0 { vec![chip] } else { vec![words(if more > 0 { ", " } else { " and " }.into()).into_any_element(), chip] });
        }
        if more > 0 {
            pieces.push(vec![words(format!(" and {more} more")).into_any_element()]);
        }
        let tail = hopper::removal::start_tail(b.need.len(), server);
        pieces.push(vec![words(format!(". {tail}")).into_any_element()]);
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
                .subject_pieces(plain, pieces)
                .details(details)
                .primary(move |fit| {
                    notice_slot::main_button(Button::new("change-put-back").small(), fit)
                        .label(fix1)
                        .on_click(cx_listener_free(view2, move |this, window, cx| pb(this, window, cx)))
                })
                // Beside the first button while there's room, then as its icon.
                .action_fit(move |fit| {
                    let b = Button::new("change-take-too").small().outline();
                    let b = if fit.icons { b.icon(if kind == Kind::Removed { IconName::Trash } else { IconName::PowerOff }).tooltip(fix2) } else { b.label(fix2) };
                    b.on_click(cx_listener_free(view, move |this, window, cx| tt(this, window, cx)))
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
        // Ones still moving come back as soon as they land.
        for m in &self.moving {
            let mut m = m.borrow_mut();
            let asked: Vec<String> = m.files.iter().map(|f| plain(f)).filter(|f| files.iter().any(|x| x == f)).map(str::to_string).collect();
            m.back.extend(asked);
        }
        // The toast's Undo has nothing left to put back once the whole run is back.
        if let Some(kept) = &self.removed_open {
            let mut open = kept.borrow_mut();
            if open.as_ref().is_some_and(|o| o.root == root && o.moving.is_empty() && items.len() >= o.run.items.len()) {
                *open = None;
            }
        }
        let store = self.store.clone();
        undo_items(&store, None, root, items, window, cx);
        self.resync(cx);
    }

    // ---- files moving to History ---------------------------------------

    /// A removal's files start moving: their rows go at once.
    pub(crate) fn start_moving(&mut self, m: Rc<RefCell<Moving>>) {
        self.moving.push(m);
        self.moving_changed();
    }

    /// The files of the removals still moving, which the rows leave out.
    fn moving_changed(&mut self) {
        self.removing = self.moving.iter().flat_map(|m| m.borrow().files.iter().map(|f| plain(f).to_string()).collect::<Vec<_>>()).collect();
        self.removing_rev += 1;
    }

    /// A removal's files are in History (or as many as went before an
    /// error): their Undo joins the toast and the banner, those asked back
    /// meanwhile come straight back, and the instance is read again.
    /// `moved`: each file that went, with its Undo, as the toast names it.
    pub(crate) fn landed(
        &mut self,
        m: Rc<RefCell<Moving>>,
        moved: Vec<(String, String, Noun, Undo)>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.moving.retain(|x| !Rc::ptr_eq(x, &m));
        self.moving_changed();
        if let Some(e) = error {
            window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx);
        }
        let (root, late) = (m.borrow().root.clone(), m.borrow().late);
        let (back, kept): (Vec<_>, Vec<_>) = moved.into_iter().partition(|(f, ..)| m.borrow().back.contains(plain(f)));
        // The banner can put these back now.
        if let Some(p) = self.change.as_mut().filter(|p| p.root == root) {
            p.undo.extend(kept.iter().filter(|(_, _, n, _)| *n == Noun::Mod).map(|(f, _, _, u)| (plain(f).to_string(), u.clone())));
        }
        // The toast says they're in (or, when none went, goes).
        if let Some(open) = self.removed_open.clone() {
            let shown = {
                let mut b = open.borrow_mut();
                match b.as_mut().filter(|o| o.moving.iter().any(|(x, _)| Rc::ptr_eq(x, &m))) {
                    Some(o) => {
                        o.moving.retain(|(x, _)| !Rc::ptr_eq(x, &m));
                        let items = kept.iter().map(|(.., u)| u.clone()).collect();
                        let names = kept.iter().map(|(_, n, k, _)| (n.clone(), *k)).collect();
                        o.run.join(items, names, None);
                        if o.count() == 0 {
                            *b = None;
                            Some(false)
                        } else {
                            Some(true)
                        }
                    }
                    None => None,
                }
            };
            match shown {
                Some(true) => self.show_removal_toast(open, window, cx),
                Some(false) => window.remove_notification1::<RemovedToast>(SharedString::from(root.to_string_lossy().to_string()), cx),
                None => {}
            }
        }
        // No view for it to read again: this is that view, mid-update, and
        // it reads the folder again below.
        if !back.is_empty() {
            undo_items(&self.store, None, root.clone(), back.into_iter().map(|(.., u)| u).collect(), window, cx);
        }
        if late {
            let mods: Vec<String> = kept.iter().filter(|(_, _, n, _)| *n == Noun::Mod).map(|(f, ..)| plain(f).to_string()).collect();
            if !mods.is_empty() {
                self.read_late_graph(Kind::Removed, mods, window, cx);
            }
        }
        // A loose jar leaves the instance as it was: read the folder again.
        self.sync(true, cx);
        cx.notify();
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
    let (mut local, mut panel, mut trash): (Vec<Removed>, Vec<String>, Vec<String>) = (Vec::new(), Vec::new(), Vec::new());
    for u in items {
        match u {
            Undo::Local(r) => local.push(r),
            Undo::Panel(t) => panel.push(t),
            Undo::Trash(t) => trash.push(t),
        }
    }
    if !local.is_empty() {
        undo_remove(store, root.clone(), local, window, cx);
    }
    // One token covers a whole bulk removal: the same one per file.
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
    // Data packs a Hopper Server's trash holds: out of it, then the list again.
    if !trash.is_empty() {
        let (root2, view) = (root.clone(), view.cloned());
        window
            .spawn(cx, async move |cx| {
                let r = cx.background_spawn(async move { crate::store::Store::remote_trash_restore(&root2, &trash) }).await;
                cx.update(|window, cx| {
                    if let Some(view) = view {
                        view.update(cx, |this, cx| this.resync(cx)).ok();
                    }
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

#[cfg(test)]
mod tests {
    use super::{file_has, mods_here};
    use hopper::instances::{Addon, Instance};
    use hopper::removal::Has;

    /// The folder read once says what a look at each file said: on, off
    /// (".disabled"), or gone, whatever the case of the name.
    #[test]
    fn the_mods_folder_read_once_says_where_files_are() {
        let root = std::env::temp_dir().join(format!("hopper-mods-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods").join("sub.jar")).unwrap();
        std::fs::write(root.join("mods").join("Loose.jar"), b"").unwrap();
        std::fs::write(root.join("mods").join("off.jar.disabled"), b"").unwrap();
        let inst = Instance {
            root: root.clone(),
            addons: vec![Addon { file_name: "tracked.jar".into(), enabled: false, ..Addon::default() }],
            ..Instance::default()
        };
        let here = mods_here(&inst);
        let has = |f: &str| file_has(&inst, None, &here, f);
        assert_eq!(has("loose.jar"), Has::On);
        assert_eq!(has("off.jar"), Has::Off);
        assert_eq!(has("gone.jar"), Has::No);
        // A folder isn't a file; a tracked entry answers for itself.
        assert_eq!(has("sub.jar"), Has::No);
        assert_eq!(has("tracked.jar"), Has::Off);
        let _ = std::fs::remove_dir_all(&root);
    }
}
