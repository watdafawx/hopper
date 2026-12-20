//! The pack update panel in the Library's right-hand dock: what stays yours
//! and what the pack changes, the update as it runs, and what it left yours.
//! Nothing is asked before an update; what there is to choose comes after it,
//! with the page usable all along.

use crate::lazy_rows;
use crate::store::{PackDone, PackGo, Store};
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::packdiff::{ModAction, ModChange, Stayed, UpdatePlan, Why};
use hopper::words::count;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Rows a list of files shows before "Show all".
const FEW: usize = 6;

pub enum PackPanelEvent {
    Close,
    Play,
    /// The update was undone: back on this version.
    Undone(String),
    /// A mod's page, in the dock over this panel.
    Project(u64),
}

impl EventEmitter<PackPanelEvent> for PackPanel {}

/// One version's changelog.
struct Entry {
    name: String,
    release: &'static str,
    date: String,
    md: SharedString,
}

pub struct PackPanel {
    store: Entity<Store>,
    panel: widgets::SidePanel,
    root: PathBuf,
    file: cf::File,
    /// The versions as shown: the one installed when it opened, and the one
    /// it goes to.
    from: String,
    to: String,
    /// To an older version, or the installed one again.
    back: bool,
    again: bool,
    /// (Minecraft now, Minecraft after) when that changes.
    mc: Option<(String, String)>,
    plan: Option<Result<Arc<UpdatePlan>, String>>,
    plan_job: Option<u64>,
    /// Update was clicked before the comparison was done: it starts as soon
    /// as it is.
    go: bool,
    /// Off every time the panel opens: never saved.
    wipe: bool,
    backup: bool,
    /// The update started here, and why it failed.
    job: Option<u64>,
    /// The last update started here: the panel says how it went, no toast.
    told: Option<u64>,
    failed: Option<String>,
    undoing: bool,
    /// An update already shown and left: asked for the same version again,
    /// the panel offers the reinstall, not how that one went.
    past: Option<u64>,
    /// The version an undo here just put back.
    back_on: Option<String>,
    /// Problems that will stop the game at loading, as the page's own notice
    /// counts them ([`Self::set_stops`]).
    stops: usize,
    /// Lists opened, by name.
    open: HashSet<&'static str>,
    /// Files that took the pack's copy after the update.
    taken: HashSet<String>,
    log: Option<Result<Vec<Entry>, String>>,
    log_open: HashSet<String>,
    _ticks: Subscription,
}

impl PackPanel {
    pub fn new(store: Entity<Store>, root: PathBuf, file: cf::File, back: bool, cx: &mut Context<Self>) -> Self {
        let ticks = store.read(cx).job_ticks().clone();
        let mut p = PackPanel {
            panel: widgets::SidePanel::new(widgets::DOCK),
            from: String::new(),
            to: crate::versions::version_label(&file),
            back,
            again: false,
            mc: None,
            plan: None,
            plan_job: None,
            go: false,
            wipe: false,
            backup: false,
            job: None,
            told: None,
            failed: None,
            undoing: false,
            back_on: None,
            past: None,
            stops: 0,
            open: HashSet::new(),
            taken: HashSet::new(),
            log: None,
            log_open: HashSet::new(),
            _ticks: cx.observe(&ticks, |this, _, cx| this.tick(cx)),
            store,
            root,
            file,
        };
        p.start(cx);
        p
    }

    /// The panel's width now, in rem.
    pub fn panel_width(&self, window: &Window, cx: &App) -> f32 {
        self.panel.layout(self.store.read(cx).settings(), window).width
    }

    /// The page checked the mods: how many problems stop the game.
    pub fn set_stops(&mut self, n: usize, cx: &mut Context<Self>) {
        if self.stops != n {
            self.stops = n;
            cx.notify();
        }
    }

    pub fn cap_to(&self, rem: Option<f32>) -> bool {
        self.panel.cap_to(rem)
    }

    /// Asked for again: the same update keeps what was worked out, unless
    /// the instance changed since.
    pub fn show(&mut self, file: cf::File, back: bool, cx: &mut Context<Self>) {
        if self.store.read(cx).pack_job(&self.root).is_some() {
            return;
        }
        (self.wipe, self.backup, self.failed, self.back_on) = (false, false, None, None);
        self.past = self.store.read(cx).pack_done(&self.root).map(|d| d.since);
        let fresh = match (&self.plan, self.store.read(cx).instance(&self.root)) {
            (Some(Ok(p)), Some(i)) => !p.stale(i),
            (None, _) => self.plan_job.is_some(),
            _ => false,
        };
        if file.id != self.file.id || !fresh {
            (self.file, self.back) = (file, back);
            self.start(cx);
        }
        cx.notify();
    }

    /// Works out what moving to `self.file` does, and loads its changelog.
    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(inst) = self.store.read(cx).instance(&self.root).cloned() else { return };
        let Some(pack) = inst.pack.clone() else { return };
        if let Some(old) = self.plan_job.take() {
            self.store.read(cx).jobs().cancel(old);
        }
        self.again = hopper::packdiff::is_reinstall(&pack, &self.file);
        self.mc = hopper::packdiff::mc_change(&inst, &self.file);
        self.from = pack.version.clone();
        if self.from.is_empty() {
            self.from = hopper::instance_ops::pack_version_label(&pack.file_name);
        }
        self.to = crate::versions::version_label(&self.file);
        (self.plan, self.go, self.log) = (None, false, None);
        self.open.clear();
        self.taken.clear();
        self.load_log(&inst, pack.project_id, pack.file_id, cx);
        // Quiet: the panel shows how far it is, and it isn't a change.
        let job = self.store.read(cx).jobs().start_quiet(format!("Comparing {} with {}", inst.name, self.file.display_name));
        let id = job.id();
        self.plan_job = Some(id);
        let file = self.file.clone();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let r = hopper::packdiff::plan(&inst, &file, &job);
                    job.finish(&r.as_ref().map(|_| ()).map_err(|e| anyhow::anyhow!("{e:#}")));
                    r.map(Arc::new).map_err(|e| hopper::plain_error::plain(format!("{e:#}")))
                })
                .await;
            this.update(cx, |this, cx| {
                // Another version was picked meanwhile.
                if this.plan_job != Some(id) {
                    return;
                }
                this.plan_job = None;
                if let Ok(p) = &r {
                    this.want_icons(p, cx);
                }
                this.plan = Some(r);
                if std::mem::take(&mut this.go) {
                    this.update_now(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn want_icons(&self, p: &UpdatePlan, cx: &mut Context<Self>) {
        let urls: Vec<String> = p.owners.values().map(|o| o.icon.clone()).chain(p.mods.iter().map(|m| m.icon.clone())).chain(p.updated.iter().map(|m| m.icon.clone())).filter(|u| !u.is_empty()).collect();
        self.store.update(cx, |s, _| s.want_images_spread(&urls));
    }

    fn load_log(&self, inst: &hopper::instances::Instance, pid: u64, on: u64, cx: &mut Context<Self>) {
        let (inst, file) = (inst.clone(), self.file.clone());
        let id = file.id;
        // Going back or reinstalling: the notes of that one version.
        let one = self.back || self.again;
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    if one {
                        let blocks = hopper::source::changelog(&file)?;
                        let md = hopper::richtext::to_markdown(&blocks).into();
                        return Ok(vec![Entry { name: file.display_name.clone(), release: file.release_name(), date: file.file_date.clone(), md }]);
                    }
                    let (entries, _) = hopper::install::changelogs(&inst, pid, on, Some(&file), true)?;
                    anyhow::Ok(
                        entries
                            .iter()
                            .filter(|e| !e.installed)
                            .map(|e| Entry { name: e.name.clone(), release: e.release, date: e.date.clone(), md: hopper::richtext::to_markdown(&e.blocks).into() })
                            .collect(),
                    )
                })
                .await
                .map_err(|e: anyhow::Error| hopper::plain_error::plain(format!("{e:#}")));
            this.update(cx, |this, cx| {
                if this.file.id == id {
                    this.log = Some(r);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Follows the comparison and the update as they run.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let ended = self.job.and_then(|id| self.store.read(cx).job_state(id)).filter(|j| j.done);
        if let Some(j) = ended {
            self.job = None;
            if j.cancelled || j.error.is_some() {
                // Whatever it had done is put back: compare again.
                self.start(cx);
                self.failed = j.error.clone().filter(|_| !j.cancelled).map(hopper::plain_error::plain);
            }
            cx.notify();
        } else if self.job.is_some() || self.plan_job.is_some() || self.undoing {
            cx.notify();
        }
    }

    /// The Update button: at once, or as soon as the comparison is done.
    fn update_now(&mut self, cx: &mut Context<Self>) {
        let plan = match &self.plan {
            Some(Ok(p)) => p.clone(),
            Some(Err(_)) => return,
            None => {
                self.go = true;
                cx.notify();
                return;
            }
        };
        self.failed = None;
        let go = PackGo { plan: (*plan).clone(), back: self.back, wipe: self.wipe, backup_worlds: self.backup };
        let root = self.root.clone();
        self.job = self.store.update(cx, |s, cx| {
            let id = s.update_pack(&root, go);
            cx.notify();
            id
        });
        self.told = self.job;
        cx.notify();
    }

    /// Whether the panel itself says how job `id` went.
    pub fn tells(&self, id: u64) -> bool {
        self.told == Some(id)
    }

    /// How this panel's own update went: one to another version starts anew.
    fn done(&self, cx: &App) -> Option<Arc<PackDone>> {
        self.store.read(cx).pack_done(&self.root).filter(|d| d.plan.file.id == self.file.id && Some(d.since) != self.past)
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(done) = self.done(cx) else { return };
        self.undoing = true;
        let this = cx.weak_entity();
        crate::history_view::undo_update(&self.store, &self.root, done.since, window, cx, move |back_on, cx| {
            this.update(cx, |this, cx| {
                this.undoing = false;
                if let Some(v) = &back_on {
                    cx.emit(PackPanelEvent::Undone(v.clone()));
                    this.start(cx);
                }
                this.back_on = back_on;
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// One thing that stayed yours takes the pack's copy after all.
    fn use_packs(&mut self, done: &Arc<PackDone>, s: Stayed, window: &mut Window, cx: &mut Context<Self>) {
        let (done, root, rel) = (done.clone(), self.root.clone(), s.rel.clone());
        self.taken.insert(rel.clone());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let r = cx.background_spawn(async move { done.plan.use_packs(&root, done.since, &s) }).await;
            this.update_in(cx, |this, window, cx| {
                if let Err(e) = r {
                    this.taken.remove(&rel);
                    window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, what: &'static str, cx: &mut Context<Self>) {
        if !self.open.remove(what) {
            self.open.insert(what);
        }
        cx.notify();
    }

    // ---- drawing --------------------------------------------------------------------

    fn header(&self, title: String, line: String, cx: &mut Context<Self>) -> Div {
        h_flex()
            .flex_none()
            .items_start()
            .gap_2()
            .px_4()
            .pt_3()
            .pb_2()
            .child(v_flex().flex_1().min_w_0().child(div().text_lg().font_semibold().truncate().child(title)).child(widgets::caption(line, cx)))
            .child(
                Button::new("pack-panel-close")
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip("Close")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PackPanelEvent::Close))),
            )
    }

    /// "Stays yours": a title, and a quiet line after it.
    fn head(title: impl Into<SharedString>, line: impl Into<SharedString>, cx: &App) -> Div {
        h_flex()
            .gap_2()
            .items_baseline()
            .child(div().flex_none().text_sm().font_semibold().child(title.into()))
            .child(widgets::fine_print(line, cx).min_w_0().truncate())
    }

    /// A line of a summary: an icon, what, and a detail under it.
    fn fact(icon: IconName, color: Hsla, what: impl Into<SharedString>, detail: impl Into<SharedString>, cx: &App) -> Div {
        let detail: SharedString = detail.into();
        h_flex()
            .items_start()
            .gap_2p5()
            .py_1p5()
            .child(Icon::new(icon).small().text_color(color).flex_none().mt_1())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().child(what.into()))
                    .when(!detail.is_empty(), |c| c.child(widgets::fine_print(detail, cx))),
            )
    }

    fn wiped(&self, p: &UpdatePlan, cx: &App) -> AnyElement {
        let y = p.yours();
        let added = hopper::packdiff::added_kinds(&p.your_mods);
        let mut gone: Vec<String> = Vec::new();
        if !added.is_empty() {
            gone.push(added);
        }
        for (n, one) in [(y.configs, "config"), (y.scripts, "script"), (y.quests, "quest file")] {
            if n > 0 {
                gone.push(count(n, one));
            }
        }
        let what = if gone.is_empty() { "Everything that isn't the pack's".to_string() } else { crate::store::and_list(&gone) };
        v_flex()
            .child(Self::head("Wiped", "undo it from History", cx))
            .child(Self::fact(IconName::Trash, cx.theme().danger, what, "Pack mods you turned off or removed come back", cx))
            .child(Self::fact(IconName::Check, cx.theme().success, "Worlds, screenshots, keybinds, video settings and map data stay", "", cx))
            .into_any_element()
    }

    fn stays(&self, p: &UpdatePlan, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let (ok, muted, warning) = (theme.success, theme.muted_foreground, theme.warning);
        let yes = |what: String, detail: String| Self::fact(IconName::Check, ok, what, detail, cx);
        let y = p.yours();
        let added = hopper::packdiff::added_kinds(&p.your_mods);
        let mut rows = Vec::new();
        if !added.is_empty() {
            rows.push(yes(format!("{added} you added"), String::new()));
        }
        if y.configs > 0 {
            rows.push(yes(format!("{} you changed", count(y.configs, "config")), format!("Your settings stay, the rest of the file {}", if self.back { "goes back" } else { "updates" })));
        }
        if y.scripts > 0 {
            rows.push(yes(format!("{} you added or changed", count(y.scripts, "script")), String::new()));
        }
        if y.quests > 0 {
            rows.push(yes("Quests you added".into(), format!("They go into {}'s chapters", self.to)));
        }
        let mods: Vec<String> = [(y.off, "turned off"), (y.removed, "removed"), (y.versions, "on your own version")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, w)| format!("{n} {w}"))
            .collect();
        if !mods.is_empty() {
            rows.push(yes(format!("Pack mods as you have them: {}", mods.join(", ")), String::new()));
        }
        if y.deleted > 0 {
            rows.push(yes(format!("{} you deleted {} out", count(y.deleted, "pack script"), if y.deleted == 1 { "stays" } else { "stay" }), String::new()));
        }
        for n in &p.needed {
            let by = if n.by.is_empty() { "One of your mods" } else { n.by.as_str() };
            rows.push(yes(format!("{}, though {} drops it", n.name, self.to), format!("{by} needs it")));
        }
        if rows.is_empty() {
            rows.push(Self::fact(IconName::Check, muted, "You haven't changed anything in this pack", "", cx));
        }
        v_flex()
            .child(Self::head("Stays yours", "", cx))
            .children(rows)
            // Without the installed version there's no telling whose a file is.
            .when(!p.base_known && !self.again, |c| {
                c.child(Self::fact(IconName::TriangleAlert, warning, format!("{} couldn't be read", self.from), "Pack files you changed take the new copy. Yours go to History", cx))
            })
            .when(self.again, |c| c.child(Self::fact(IconName::RotateCcw, muted, "Pack files you changed go back to the pack's", "Yours go to History", cx)))
            .into_any_element()
    }

    /// What the pack changes; `after`: what it changed.
    fn pack(&self, p: &UpdatePlan, wipe: bool, after: bool, cx: &mut Context<Self>) -> AnyElement {
        let primary = cx.theme().primary;
        let list = p.mods_changing(wipe);
        let n = |a| list.iter().filter(|m| m.action == a).count();
        let (up, add, gone) = (n(ModAction::Update), n(ModAction::Add), n(ModAction::Remove));
        let mods = up + add + gone;
        let words = match () {
            _ if self.back => ["older", "back", "removed"],
            // Yours may well be the newer ones.
            _ if self.again => ["to the pack's version", "back", "removed"],
            _ => ["updated", "added", "removed"],
        };
        let detail = [up, add, gone].into_iter().zip(words).filter(|(n, _)| *n > 0).map(|(n, w)| format!("{n} {w}")).collect::<Vec<_>>().join(", ");
        let files = p.pack_files();
        let open = self.open.contains("mods");
        let verb = match (after, self.back, mods == 1) {
            (true, false, _) => "changed",
            (true, true, _) => "went back",
            (false, true, true) => "goes back",
            (false, true, false) => "go back",
            (false, false, true) => "changes",
            (false, false, false) => "change",
        };
        let what = match (after, self.back) {
            (true, false) => "Configs, quests and scripts updated",
            (true, true) => "Its configs, quests and scripts went back",
            (false, true) => "Its configs, quests and scripts go back",
            (false, false) => "Configs, quests and scripts update",
        };
        v_flex()
            .child(Self::head("The pack", "", cx))
            .when(mods > 0, |c| {
                c.child(
                    h_flex()
                        .gap_2()
                        .child(Self::fact(IconName::Package, primary, format!("{} {verb}", count(mods, "mod")), detail, cx).flex_1().min_w_0())
                        .child(
                            Button::new("pack-mods")
                                .outline()
                                .xsmall()
                                .label(if open { "Hide" } else { "Show" })
                                .on_click(cx.listener(|this, _, _, cx| this.toggle("mods", cx))),
                        ),
                )
            })
            .when(open, |c| c.child(self.mod_rows(list, cx)))
            .when(files > 0, |c| c.child(Self::fact(IconName::SlidersHorizontal, primary, what, count(files, "file"), cx)))
            .when(mods == 0 && files == 0, |c| c.child(Self::fact(IconName::Check, cx.theme().muted_foreground, "Nothing in the pack changes", "", cx)))
            .into_any_element()
    }

    fn mod_rows(&self, list: Vec<ModChange>, cx: &mut Context<Self>) -> AnyElement {
        let rows = Rc::new(list);
        v_flex()
            .mb_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                lazy_rows::lazy_rows(
                    Rc::new(vec![0; rows.len()]),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| rows[range].iter().map(|m| this.mod_row(m, cx)).collect()),
                )
                .keyed("pack-panel-mods"),
            )
            .into_any_element()
    }

    fn mod_row(&self, m: &ModChange, cx: &mut Context<Self>) -> AnyElement {
        let icon = self.store.read(cx).image(&m.icon).map(|p| p.to_path_buf());
        let v = |f: &str| hopper::scan::shown_version(f);
        let theme = cx.theme();
        let (what, color) = match m.action {
            ModAction::Add => (format!("Added {}", v(&m.to)), theme.success),
            ModAction::Remove => ("Removed".to_string(), theme.danger),
            // Many resource packs keep one file name, with no version in it.
            ModAction::Update if v(&m.from) == v(&m.to) => (if self.back { "Older" } else { "Updated" }.to_string(), theme.muted_foreground),
            ModAction::Update => (format!("{} → {}", v(&m.from), v(&m.to)), theme.muted_foreground),
        };
        let this = cx.weak_entity();
        h_flex()
            .id(SharedString::from(format!("pp-mod:{}:{}", m.from, m.to)))
            .hover(|s| widgets::row_hover(s, cx))
            .gap_2()
            .px_2()
            .py_1()
            .text_sm()
            .child(h_flex().flex_1().min_w_0().child(widgets::mod_link(
                SharedString::from(format!("pp-link:{}:{}", m.from, m.to)),
                m.name.clone(),
                icon.as_deref(),
                m.project,
                move |id, _, cx| {
                    this.update(cx, |_, cx| cx.emit(PackPanelEvent::Project(id))).ok();
                },
                cx,
            )))
            .child(div().flex_none().max_w(relative(0.5)).truncate().text_xs().text_color(color).child(what))
            .into_any_element()
    }

    fn whats_new(&self, cx: &mut Context<Self>) -> AnyElement {
        let body: AnyElement = match &self.log {
            None => h_flex().gap_2().py_2().child(Spinner::new().small()).child(widgets::caption("Loading the changelog", cx)).into_any_element(),
            Some(Err(e)) => widgets::fine_print(format!("The changelog couldn't be loaded: {e}"), cx).into_any_element(),
            Some(Ok(v)) if v.is_empty() => widgets::fine_print("This pack has no changelog.", cx).into_any_element(),
            Some(Ok(v)) => {
                let advice = hopper::richtext::advice(v.iter().map(|e| e.md.as_ref()));
                let warning = cx.theme().warning;
                let cards: Vec<AnyElement> = v.iter().enumerate().map(|(i, e)| self.entry(i, e, cx)).collect();
                v_flex()
                    .gap_2()
                    .when(!advice.is_empty(), |c| {
                        c.child(
                            v_flex()
                                .gap_1()
                                .px_3()
                                .py_2()
                                .rounded(cx.theme().radius)
                                .bg(warning.opacity(widgets::alpha::TINT))
                                .text_sm()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .font_semibold()
                                        .child(Icon::new(IconName::TriangleAlert).small().text_color(warning))
                                        .child("From the pack author"),
                                )
                                .children(advice.into_iter().map(|n| div().child(n))),
                        )
                    })
                    .children(cards)
                    .into_any_element()
            }
        };
        let (title, line) = if self.back || self.again {
            (format!("{}'s changelog", self.to), String::new())
        } else {
            ("What's new".to_string(), format!("{} to {}", self.from, self.to))
        };
        v_flex().gap_2().child(Self::head(title, line, cx)).child(body).into_any_element()
    }

    /// One version, long text folded as in Versions and changelogs.
    fn entry(&self, i: usize, e: &Entry, cx: &mut Context<Self>) -> AnyElement {
        use crate::versions::{self as v, Shown};
        let mode = Shown::of(i == 0, &e.md);
        let open = self.log_open.contains(&e.name);
        let key = e.name.clone();
        let toggle = cx.listener(move |this, _, _, cx| {
            if !this.log_open.remove(&key) {
                this.log_open.insert(key.clone());
            }
            cx.notify();
        });
        let fold = (mode != Shown::Whole).then(|| v::fold_row(e.name.clone(), mode, open, hopper::changelog_trim::text_lines(&e.md), toggle, cx));
        let (above, below) = if mode == Shown::Preview { (None, fold) } else { (fold, None) };
        let this = cx.weak_entity();
        v::version_card(false, false, cx)
            .p_3()
            .child(v::version_title(e.name.clone(), e.release, cx))
            .child(h_flex().child(v::version_date(&e.date, cx)))
            .children(above)
            .when(mode.builds(open), |c| {
                c.child(v::changelog_view_cut(
                    ElementId::Name(format!("pp-log:{}", e.name).into()),
                    e.md.clone(),
                    mode.cut(open),
                    &self.store,
                    move |url, _, cx| {
                        this.update(cx, |this, cx| this.open_link(url, cx)).ok();
                    },
                    cx,
                ))
            })
            .children(below)
            .into_any_element()
    }

    /// A link to a mod opens its page in the dock, others the browser.
    fn open_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let Some(link) = hopper::source::project_link(url) else {
            cx.open_url(url);
            return;
        };
        let url = url.to_string();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { hopper::source::project_from_link(&link) }).await;
            this.update(cx, |_, cx| match r {
                Ok(id) => cx.emit(PackPanelEvent::Project(id)),
                Err(_) => cx.open_url(&url),
            })
            .ok();
        })
        .detach();
    }

    /// A file that stayed yours: its mod, what happened, and a button.
    fn file_row(&self, done: &Arc<PackDone>, s: &Stayed, cx: &mut Context<Self>) -> AnyElement {
        let owner = done.plan.owners.get(&s.rel).cloned();
        let name = s.rel.rsplit('/').next().unwrap_or(&s.rel).to_string();
        let taken = self.taken.contains(&s.rel);
        let to = &done.to;
        let line = match s.why {
            _ if taken && s.why == Why::Deleted => "Back, as the pack has it".to_string(),
            _ if taken => "The pack's now, yours is in History".to_string(),
            Why::Settings => match s.settings.as_slice() {
                [d] => format!("{}: yours {}, pack {}", d.label, d.yours, d.pack),
                many => format!("{} differ: {}", count(many.len(), "setting"), many.iter().map(|d| d.label.as_str()).collect::<Vec<_>>().join(", ")),
            },
            Why::Refused => format!("{to} doesn't accept your value, so it has the pack's"),
            Why::File => format!("You and {to} changed the same lines"),
            Why::Merged => format!("Your lines and {to}'s are both in"),
            Why::Script => s.rel.rsplit_once('/').map_or("Yours", |(dir, _)| dir).to_string(),
            Why::Dropped => format!("{to} doesn't have it"),
            Why::Deleted => "You deleted it, still gone".to_string(),
            Why::Quests => format!("Your quests are in {to}'s chapter"),
            Why::PackQuests => "Pack quests you changed are the pack's again".to_string(),
        };
        let tip = match s.why {
            Why::Settings => s.settings.iter().map(|d| format!("{}\nYours: {}\nPack: {}", d.label, cut(&d.yours), cut(&d.pack))).collect::<Vec<_>>().join("\n\n"),
            _ => s.rel.clone(),
        };
        let id = |p: &str| ElementId::Name(format!("{p}:{}", s.rel).into());
        let action: AnyElement = match s.why {
            _ if taken => Icon::new(IconName::Check).small().text_color(cx.theme().success).into_any_element(),
            Why::Settings | Why::File | Why::Deleted => {
                let (done, s2) = (done.clone(), s.clone());
                Button::new(id("pp-take"))
                    .outline()
                    .xsmall()
                    .label(if s.why == Why::Deleted { "Bring back" } else { "Use pack's" })
                    .on_click(cx.listener(move |this, _, window, cx| this.use_packs(&done, s2.clone(), window, cx)))
                    .into_any_element()
            }
            // Shown, not opened: Windows would run a .js file.
            _ => {
                let path = self.root.join(&s.rel);
                Button::new(id("pp-show")).outline().xsmall().label("Show file").on_click(move |_, _, _| crate::store::reveal_path(&path)).into_any_element()
            }
        };
        let thumb = match &owner {
            Some(o) => {
                let icon = self.store.read(cx).image(&o.icon).map(|p| p.to_path_buf());
                let project = o.project;
                div()
                    .id(id("pp-owner"))
                    .flex_none()
                    .child(widgets::thumb(icon.as_deref(), rems(1.5), cx))
                    .when(project != 0, |d| d.clickable(cx).on_click(cx.listener(move |_, _, _, cx| cx.emit(PackPanelEvent::Project(project)))))
                    .into_any_element()
            }
            None => {
                let code = s.rel.starts_with("kubejs/") || s.rel.starts_with("scripts/");
                div()
                    .size(rems(1.5))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(Icon::new(if code { IconName::FileCode } else { IconName::File }).small())
                    .into_any_element()
            }
        };
        h_flex()
            .id(id("pp-row"))
            .hover(|s| widgets::row_hover(s, cx))
            .rounded(cx.theme().radius)
            .gap_2p5()
            .py_1()
            .child(thumb)
            .child(
                v_flex()
                    .id(id("pp-what"))
                    .flex_1()
                    .min_w_0()
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                    .child(div().text_sm().truncate().child(name))
                    .child(widgets::fine_print(line, cx).truncate()),
            )
            .child(div().flex_none().child(action))
            .into_any_element()
    }

    /// The files that stayed for one of `why`, when there are any.
    fn files(&self, done: &Arc<PackDone>, key: &'static str, title: &'static str, line: String, why: &[Why], cx: &mut Context<Self>) -> Option<AnyElement> {
        let all: Vec<&Stayed> = done.plan.stayed.iter().filter(|s| why.contains(&s.why)).collect();
        if all.is_empty() {
            return None;
        }
        let open = self.open.contains(key) || all.len() <= FEW + 1;
        let shown = if open { all.len() } else { FEW };
        let rows: Vec<AnyElement> = all[..shown].iter().map(|s| self.file_row(done, s, cx)).collect();
        Some(
            v_flex()
                .child(Self::head(title, line, cx))
                .children(rows)
                .when(!open, |c| {
                    c.child(h_flex().child(
                        Button::new(key).ghost().xsmall().label(format!("Show all {}", all.len())).on_click(cx.listener(move |this, _, _, cx| this.toggle(key, cx))),
                    ))
                })
                .into_any_element(),
        )
    }

    /// Before it: the summary, and the button.
    fn before(&self, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let theme = cx.theme();
        let (warning, danger, radius) = (theme.warning, theme.danger, theme.radius);
        let s = self.store.read(cx);
        let hold = s.hold_reason(&self.root);
        let group = s.is_sync_copy(&self.root) && s.lead_followed(&self.root).is_none();
        let paired = s.server_of(&self.root).map(|x| hopper::server_pack_update::paired_line(&x.name));
        let status = self.plan_job.and_then(|id| s.job_state(id)).map(|j| (widgets::job_label(&j.busy_detail(), j.progress), j.progress));
        let summary: AnyElement = match &self.plan {
            Some(Ok(p)) => {
                let p = p.clone();
                let mine = if self.wipe { self.wiped(&p, cx) } else { self.stays(&p, cx) };
                v_flex().gap_4().child(mine).child(self.pack(&p, self.wipe, false, cx)).into_any_element()
            }
            Some(Err(e)) => v_flex()
                .gap_2()
                .items_start()
                .child(div().text_sm().text_color(danger).child(e.clone()))
                .child(Button::new("pack-retry").outline().small().label("Try again").on_click(cx.listener(|this, _, _, cx| {
                    this.start(cx);
                    cx.notify();
                })))
                .into_any_element(),
            None => {
                let (label, p) = status.unwrap_or(("Comparing".into(), None));
                v_flex()
                    .gap_2()
                    .child(h_flex().gap_2().child(Spinner::new().small()).child(widgets::caption(label, cx)))
                    .when_some(p, |c, p| c.child(Progress::new("pack-plan-bar").xsmall().value(p * 100.)))
                    .into_any_element()
            }
        };
        let worlds = match &self.mc {
            Some((a, b)) => Some(format!("Minecraft goes from {a} to {b}. Worlds you open are converted and can't go back.")),
            None if self.back => Some(format!("Blocks and items that only {} has disappear from worlds you open on {}.", self.from, self.to)),
            None => None,
        };
        let body = v_flex()
            .gap_4()
            .when_some(self.failed.clone(), |c, e| c.child(div().text_sm().text_color(danger).child(format!("It didn't work, nothing changed: {e}"))))
            .when_some(self.back_on.as_ref(), |c, v| c.child(Self::fact(IconName::Check, cx.theme().success, format!("Back on {v}, exactly as it was"), "", cx)))
            .child(summary)
            .when_some(worlds, |c, w| {
                c.child(
                    v_flex()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(radius)
                        .bg(warning.opacity(widgets::alpha::TINT))
                        .child(div().text_sm().child(w))
                        .child(Checkbox::new("pack-backup").label("Back up worlds first").checked(self.backup).on_change(cx.listener(|this, v: &bool, _, cx| {
                            this.backup = *v;
                            cx.notify();
                        }))),
                )
            })
            .when(group, |c| c.child(widgets::fine_print(format!("Your group gets {} too. What they changed stays theirs.", self.to), cx)))
            .when_some(paired, |c, l| c.child(widgets::fine_print(l, cx)))
            .child(self.whats_new(cx));
        let (icon, label) = match () {
            _ if self.wipe && self.back => (IconName::Trash, format!("Wipe and roll back to {}", self.to)),
            _ if self.wipe && self.again => (IconName::Trash, "Wipe and reinstall".to_string()),
            _ if self.wipe => (IconName::Trash, "Wipe and update".to_string()),
            _ if self.back => (IconName::Undo2, format!("Roll back to {}", self.to)),
            _ if self.again => (IconName::RotateCcw, "Reinstall".to_string()),
            _ => (IconName::Download, "Update".to_string()),
        };
        let go = Button::new("pack-go").map(|b| if self.wipe { b.danger() } else { b.primary() });
        let go = go
            .w_full()
            .icon(icon)
            .label(if self.go { "Starts once compared".to_string() } else { label })
            .loading(self.go)
            .disabled(hold.is_some() || matches!(self.plan, Some(Err(_))))
            .when_some(hold, |b, h| b.tooltip(h))
            .on_click(cx.listener(|this, _, _, cx| this.update_now(cx)));
        let foot = v_flex()
            .gap_2()
            .child(Checkbox::new("pack-wipe").label("Wipe my changes").checked(self.wipe).on_change(cx.listener(|this, v: &bool, _, cx| {
                this.wipe = *v;
                cx.notify();
            })))
            .child(go);
        (body.into_any_element(), foot.into_any_element())
    }

    fn running(&self, j: &hopper::jobs::JobState, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let id = j.id;
        // The last files come one by one from CurseForge's website, whose
        // own progress starts over: the bar stays near its end meanwhile.
        let website = j.detail.contains("CurseForge website");
        let (bar, line) = if website { (1., j.detail.clone()) } else { (j.progress.unwrap_or(0.), widgets::job_label(&j.busy_detail(), j.progress).to_string()) };
        let body = v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_2()
                    .child(Progress::new("pack-bar").small().value(bar * 100.))
                    .child(widgets::caption(line, cx)),
            )
            .child(self.whats_new(cx));
        let foot = Button::new("pack-cancel").outline().w_full().label("Cancel").on_click(cx.listener(move |this, _, _, cx| {
            this.store.read(cx).jobs().cancel(id);
            cx.notify();
        }));
        (body.into_any_element(), foot.into_any_element())
    }

    fn after(&self, done: &Arc<PackDone>, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let hold = self.store.read(cx).hold_reason(&self.root);
        let success = cx.theme().success;
        let v = &done.to;
        let lists: Vec<AnyElement> = if done.wiped {
            vec![Self::fact(IconName::Check, success, "The instance is the pack's again", "Everything taken out is in History", cx).into_any_element()]
        } else {
            [
                self.files(done, "kept", "Kept yours", format!("{v} has something else"), &[Why::Settings, Why::File], cx),
                self.files(done, "scripts", "Your scripts", "if a recipe breaks, look here first".into(), &[Why::Script, Why::Merged, Why::Deleted], cx),
                self.files(done, "quests", "Your quests", String::new(), &[Why::Quests], cx),
                self.files(done, "packs", "The pack's now", "yours is in History".into(), &[Why::Refused, Why::PackQuests], cx),
                self.files(done, "dropped", "Kept, not in the pack any more", String::new(), &[Why::Dropped], cx),
            ]
            .into_iter()
            .flatten()
            .collect()
        };
        let none = lists.is_empty();
        let body = v_flex()
            .gap_4()
            .when(self.stops > 0, |c| {
                let what = format!("{} will stop the game at loading", count(self.stops, "problem"));
                c.child(Self::fact(IconName::CircleAlert, cx.theme().danger, what, "Fixes are at the bottom of the instance's page", cx))
            })
            .when(none, |c| {
                let (what, line) = if done.again { ("Pack files are the pack's again", "The ones you had changed are in History") } else { ("Nothing of yours was in the way", "") };
                c.child(Self::fact(IconName::Check, success, what, line, cx))
            })
            .children(lists)
            .child(self.pack(&done.plan, done.wiped, true, cx));
        let undo = Button::new("pack-undo")
            .outline()
            .w_full()
            .icon(IconName::Undo2)
            .label(if done.back || done.again { "Undo" } else { "Undo update" })
            .loading(self.undoing)
            .disabled(hold.is_some() || self.undoing)
            .when_some(hold, |b, h| b.tooltip(h))
            .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx)));
        let play = Button::new("pack-play")
            .success()
            .w_full()
            .icon(IconName::Play)
            .label("Play")
            .disabled(hold.is_some() || self.undoing)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PackPanelEvent::Play)));
        let foot = h_flex().gap_2().child(div().flex_1().child(undo)).child(div().flex_1().child(play));
        (body.into_any_element(), foot.into_any_element())
    }
}

/// A value for a tooltip: long lists cut short.
fn cut(v: &str) -> String {
    match v.char_indices().nth(160) {
        Some((i, _)) => format!("{}…", &v[..i]),
        None => v.to_string(),
    }
}

impl Render for PackPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.store.read(cx);
        let name = s.instance(&self.root).map(|i| i.name.clone()).unwrap_or_default();
        let running = s.pack_job(&self.root);
        let done = self.done(cx);
        let (page, title, line, (body, foot)) = if let Some((title, j)) = running {
            ("pack-run", title, "Close this any time, it keeps going".to_string(), self.running(&j, cx))
        } else if let Some(d) = done {
            let title = match () {
                _ if d.again => format!("Reinstalled {}", d.to),
                _ if d.back => format!("Rolled back to {}", d.to),
                _ => format!("Updated to {}", d.to),
            };
            let line = if self.undoing { s.counting(&self.root).unwrap_or_else(|| "Undoing".into()) } else { name };
            ("pack-done", title, line, self.after(&d, cx))
        } else {
            let title = match () {
                _ if self.back => format!("Roll back to {}", self.to),
                _ if self.again => format!("Reinstall {}", self.to),
                _ => format!("Update to {}", self.to),
            };
            ("pack-before", title, format!("{name}, now on {}", self.from), self.before(cx))
        };
        let border = cx.theme().border;
        let content = v_flex()
            .size_full()
            .child(self.header(title, line, cx))
            .child(div().id(page).flex_1().min_h_0().overflow_y_scrollbar().child(div().px_4().pt_2().pb_4().child(body)))
            .child(div().flex_none().px_4().py_3().border_t_1().border_color(border).child(foot));
        widgets::dock(SharedString::from(format!("pack-dock:{}", self.root.display())), &self.panel, |t: &mut Self| &mut t.panel, &self.store, content, window, cx)
    }
}
