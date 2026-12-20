//! The modpack update preview: what the update will do to mods and config
//! files, with a choice per file where both you and the pack changed it.

use crate::widgets::Clickable as _;
use crate::lazy_rows;
use crate::store::Store;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::instances::Instance;
use hopper::packdiff::{FileAction, ModAction, UpdatePlan};
use hopper::server::ServerInfo;
use hopper::server_pack_update::ServerPlan;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::widgets::{DIALOG_CHROME_FOOTER as DIALOG_CHROME, DIALOG_TOP};

/// The server update's screens.
mod server_flow;
pub use server_flow::{open_behind, open_left, open_server, open_server_to};
use server_flow::{Flow, PlanFail, show_server};

/// Collapsible groups of the preview.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    /// A folder of pack content (quests, scripts...).
    Folder(hopper::packsections::Folder),
    /// Server mode: the mods on your versions.
    Versions,
}

/// "6.2.4" from "GeOre-1.21.1-6.2.4.jar": the jar name after the mod's.
fn version_of(jar: &str) -> String {
    let j = jar.trim_end_matches(".disabled");
    let stem = hopper::serverpack::jar_stem(j).len();
    let j = j.strip_suffix(".jar").unwrap_or(j);
    j.get(stem..).unwrap_or(j).trim_start_matches(['-', '_', ' ']).to_string()
}

/// One pick for a whole section or folder of the files that differ.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    /// The plan's defaults: pack content takes the pack's copy, settings
    /// you changed keep yours (or Both).
    Suggested,
    Mine,
    Pack,
}

/// Where a file row sits, which decides how it is named.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowCtx {
    /// Game and mod settings: the mod's name, then the file's.
    Settings,
    /// Inside a folder of pack content: the file as words, then its name.
    InGroup,
}

/// Server comparisons by job, from the moment they start: (what is
/// compared, the result once there). The task list reopens one while it is
/// still downloading, and the dialog follows the job instead of owning it.
/// The pack versions, the plan, and the server it was made on (the share's
/// server, or the same folder on its Hopper Server), and whether a clean
/// update of it needs an uncompared plan.
type ServerResult = Result<(Vec<cf::File>, ServerPlan, ServerInfo, bool), PlanFail>;
type ServerReview = (ServerTarget, Option<ServerResult>);
static SERVER_REVIEWS: std::sync::Mutex<Option<HashMap<u64, ServerReview>>> = std::sync::Mutex::new(None);

fn server_reviews<T>(f: impl FnOnce(&mut HashMap<u64, ServerReview>) -> T) -> T {
    let mut g = SERVER_REVIEWS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// Server updates still running, by job: what was applied (with its plan),
/// so the dialog opens again on its progress instead of comparing anew.
static APPLYING: std::sync::Mutex<Option<HashMap<u64, ServerTarget>>> = std::sync::Mutex::new(None);

fn applying<T>(f: impl FnOnce(&mut HashMap<u64, ServerTarget>) -> T) -> T {
    let mut g = APPLYING.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// Server updates that didn't go through, by server folder: the plan and
/// the picks. Opening the dialog again tries that same update again; a new
/// comparison could come out a quick one, whose defaults overwrite the
/// server's own edits.
static RETRY: std::sync::Mutex<Option<HashMap<PathBuf, ServerTarget>>> = std::sync::Mutex::new(None);

fn retries<T>(f: impl FnOnce(&mut HashMap<PathBuf, ServerTarget>) -> T) -> T {
    let mut g = RETRY.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// The failed update job `id` left to try again.
fn retry_of(id: u64) -> Option<ServerTarget> {
    retries(|m| m.values().find(|t| t.retry.as_ref().is_some_and(|r| r.job == id)).cloned())
}

/// Whether job `id` has a review to open: a finished pack comparison, or
/// a server comparison or update, finished or still running.
pub fn has_review(id: u64) -> bool {
    server_reviews(|m| m.contains_key(&id))
        || applying(|m| m.contains_key(&id))
        || retry_of(id).is_some()
        || server_flow::has_outcome(id)
}

/// Opens the review job `id` made (or is making), without comparing again.
pub fn reopen(store: Entity<Store>, id: u64, window: &mut Window, cx: &mut App) {
    if let Some(t) = applying(|m| m.get(&id).cloned()).or_else(|| retry_of(id)) {
        show_server(store, t, None, window, cx);
        return;
    }
    if server_flow::reopen_outcome(&store, id, window, cx) {
        return;
    }
    if let Some((t, _)) = server_reviews(|m| m.get(&id).cloned()) {
        show_server(store, t, Some(id), window, cx);
        return;
    }
}

/// Server mode: a server updated from its pack's server pack.
#[derive(Clone)]
struct ServerTarget {
    server: ServerInfo,
    inst: Instance,
    /// A newer pack version than the instance's, when there is one.
    latest: Option<cf::File>,
    /// Pack versions to pick from (newest first), once looked up.
    targets: Vec<cf::File>,
    pick: usize,
    splan: Option<ServerPlan>,
    /// Where `splan` was made, when not `server` itself: the same folder on
    /// its Hopper Server, which downloads and applies the update there.
    via: Option<ServerInfo>,
    /// The comparison job this dialog follows.
    job: Option<u64>,
    /// That job's detail and progress while it runs.
    status: Option<(String, Option<f32>)>,
    /// The update job, once "Update server" was clicked: the dialog stays
    /// open and its button shows how far it got.
    apply: Option<u64>,
    /// An update of `splan` that didn't go through: the picks it had.
    retry: Option<Retry>,
    /// Opened for a clean update.
    clean: bool,
    /// A clean update needs an uncompared plan (an older Hopper Server).
    clean_quick: bool,
    /// Update to the instance's own pack version, without offering others.
    to_mine: bool,
    /// The pack version asked for has no server pack: only mods can go.
    no_pack: bool,
}

/// The picks of a server update that failed, put back for the next try.
#[derive(Clone)]
struct Retry {
    picks: server_flow::Saved,
    clean: bool,
    bring: bool,
    /// The failed job and why it failed.
    job: u64,
    error: String,
}

pub struct UpdatePreview {
    store: Entity<Store>,
    /// A choice dragged down a list (Keep mine… on several rows).
    paint: crate::drag_pick::Paint,
    /// The folder being updated: the instance, or the server.
    root: PathBuf,
    server: Option<ServerTarget>,
    from: String,
    plan: Option<Result<UpdatePlan, String>>,
    /// Conflicting files where the pack's copy wins.
    take: HashSet<String>,
    /// Conflicting settings files taking the pack's file with the settings
    /// you changed put back in.
    both: HashSet<String>,
    /// Settings files whose differing settings are listed.
    settings_open: HashSet<String>,
    /// The plan's own picks, to tell "Suggested" from picks made by hand.
    default_take: HashSet<String>,
    default_both: HashSet<String>,
    /// Server mode: mods on your versions go to the pack's too.
    reset_versions: bool,
    /// Mods you turned off to turn on, and removed ones to add back (their
    /// keys); the rest stay off or out.
    turn_on: HashSet<String>,
    /// A mod's page, beside the lists, once one was clicked.
    peek: Option<Entity<crate::browse::BrowseView>>,
    _peek_watch: Option<Subscription>,
    open: HashSet<Group>,
    /// Diffs shown under conflicting files (`None` while not text).
    diffs: HashMap<String, Option<String>>,
    /// Compare with your changes (downloads the installed version too).
    /// Off: a quick update, like the CurseForge app.
    compare: bool,
    /// A clean update, like the CurseForge app: every pack mod and pack
    /// file becomes the pack's. Off: "Keep my changes" (pick per file).
    clean: bool,
    /// The pack version updated to (instance mode), to compare again.
    file: Option<cf::File>,
    /// Dropped mods one of yours needs that you keep (file, lower case).
    keep_needed: HashSet<String>,
    /// 0: the pack's changelog ("What's new"), 1: what the update changes.
    tab: usize,
    /// Changelogs of the versions the update brings, newest first.
    log: Option<Result<Vec<LogEntry>, String>>,
    /// Versions whose long changelog is open (the newest is always open;
    /// see `versions::folds`).
    log_open: HashSet<String>,
    /// Server mode: the screen shown and what goes along.
    flow: Flow,
}

/// One version's changelog in "What's new".
#[derive(Clone)]
struct LogEntry {
    name: String,
    date: String,
    release: &'static str,
    md: SharedString,
}

/// The author's advice on updating, from the changelogs (shared with the
/// web panel).
fn advice(entries: &[LogEntry]) -> Vec<String> {
    hopper::richtext::advice(entries.iter().map(|e| e.md.as_ref()))
}

impl UpdatePreview {
    fn new(
        store: Entity<Store>,
        root: PathBuf,
        server: Option<ServerTarget>,
        from: String,
    ) -> Self {
        UpdatePreview {
            store,
            root,
            server,
            from,
            plan: None,
            take: HashSet::new(),
            both: HashSet::new(),
            settings_open: HashSet::new(),
            default_take: HashSet::new(),
            default_both: HashSet::new(),
            reset_versions: false,
            turn_on: HashSet::new(),
            paint: Default::default(),
            peek: None,
            _peek_watch: None,
            open: HashSet::new(),
            diffs: HashMap::new(),
            compare: false,
            clean: false,
            file: None,
            keep_needed: HashSet::new(),
            tab: 0,
            log: None,
            log_open: HashSet::new(),
            flow: Flow::default(),
        }
    }

    /// Loads the changelogs of the versions the update brings (the
    /// installed one's when it brings none: a reinstall).
    fn load_log(&mut self, cx: &mut Context<Self>) {
        let (inst, update) = match &self.server {
            Some(t) => (Some(t.inst.clone()), t.latest.clone()),
            None => (self.store.read(cx).instance(&self.root).cloned(), self.file.clone()),
        };
        let Some(inst) = inst else { return };
        let Some(pack) = inst.pack.clone().filter(|p| p.project_id != 0) else {
            self.log = Some(Ok(Vec::new()));
            return;
        };
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    hopper::install::changelogs(&inst, pack.project_id, pack.file_id, update.as_ref(), true)
                })
                .await;
            this.update(cx, |this, cx| {
                this.log = Some(match r {
                    Ok((entries, _)) => {
                        let new: Vec<_> = entries.iter().filter(|e| !e.installed).collect();
                        let shown: Vec<_> = if new.is_empty() { entries.iter().collect() } else { new };
                        Ok(shown
                            .into_iter()
                            .map(|e| LogEntry {
                                name: e.name.clone(),
                                date: e.date.clone(),
                                release: e.release,
                                md: hopper::richtext::to_markdown(&e.blocks).into(),
                            })
                            .collect())
                    }
                    Err(e) => Err(format!("{e:#}")),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A link in a changelog: a CurseForge or Modrinth project opens its
    /// page beside the window; anything else in the browser.
    fn open_log_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = hopper::source::project_link(url) else {
            cx.open_url(url);
            return;
        };
        let url = url.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::source::project_from_link(&link) })
                .await;
            this.update_in(cx, |this, window, cx| match r {
                Ok(p) => this.open_peek(p, window, cx),
                Err(_) => cx.open_url(&url),
            })
            .ok();
        })
        .detach();
    }

    /// The "Changes" tab's label: how big the update is, or that it's
    /// still being prepared.
    fn changes_label(&self) -> String {
        match &self.plan {
            Some(Ok(p)) => {
                let files = p
                    .files
                    .iter()
                    .filter(|f| match f.action {
                        FileAction::Add | FileAction::Update | FileAction::Merge => true,
                        FileAction::Conflict | FileAction::KeepYours | FileAction::KeepDropped => {
                            self.take.contains(&f.rel) || self.flow.mine.contains(&f.rel)
                        }
                        _ => false,
                    })
                    .count();
                format!("Changes · {} · {}", hopper::words::count(p.mods.len(), "mod"), hopper::words::count(files, "file"))
            }
            Some(Err(_)) => "Changes · couldn't prepare".into(),
            // The footer button shows how far it got.
            None => "Changes · preparing…".into(),
        }
    }

    /// "What's new": the author's advice on updating, each new version's
    /// changelog, and what Update will do.
    fn whats_new(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (warning, primary, surface, radius) =
            (theme.warning, theme.primary, theme.secondary, theme.radius);
        let body: AnyElement = match &self.log {
            None => h_flex()
                .gap_2()
                .py_3()
                .child(Spinner::new().small())
                .child(widgets::caption("Loading the changelog", cx))
                .into_any_element(),
            Some(Err(e)) => widgets::fine_print(format!("The changelog couldn't be loaded: {e}"), cx).into_any_element(),
            Some(Ok(entries)) if entries.is_empty() => widgets::caption("This pack has no changelog.", cx).into_any_element(),
            Some(Ok(entries)) => {
                let notes = advice(entries);
                let view = cx.entity();
                v_flex()
                    .gap_4()
                    .when(!notes.is_empty(), |c| {
                        c.child(
                            v_flex()
                                .gap_1()
                                .pl_3()
                                .pr_2()
                                .py_2()
                                .rounded_r(radius)
                                .border_l_2()
                                .border_color(warning)
                                .bg(warning.opacity(0.06))
                                .text_sm()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .font_semibold()
                                        .text_color(warning)
                                        .child(Icon::new(IconName::TriangleAlert).small())
                                        .child("From the pack author"),
                                )
                                .children(notes.into_iter().map(|n| div().child(n))),
                        )
                    })
                    .children(entries.iter().enumerate().map(|(i, e)| {
                        let view = view.clone();
                        // Long changelogs fold (the newest previews), as in
                        // Versions and changelogs: a dozen open ones lag.
                        use crate::versions::Shown;
                        let mode = Shown::of(i == 0, &e.md);
                        let open = self.log_open.contains(&e.name);
                        let key = e.name.clone();
                        let toggle = cx.listener(move |this, _, _, cx| {
                            if !this.log_open.remove(&key) {
                                this.log_open.insert(key.clone());
                            }
                            cx.notify();
                        });
                        let row = (mode != Shown::Whole).then(|| crate::versions::fold_row(e.name.clone(), mode, open, hopper::changelog_trim::text_lines(&e.md), toggle, cx));
                        let (above, below) = if mode == Shown::Preview { (None, row) } else { (row, None) };
                        // The card every changelog dialog uses.
                        crate::versions::version_card(false, false, cx)
                            .child(crate::versions::version_title(e.name.clone(), e.release, cx))
                            .child(h_flex().child(crate::versions::version_date(&e.date, cx)))
                            .children(above)
                            .when(mode.builds(open), |c| {
                                c.child(crate::versions::changelog_view_cut(
                                    ElementId::Name(format!("upd-log:{}", e.name).into()),
                                    e.md.clone(),
                                    mode.cut(open),
                                    &self.store,
                                    move |url, window, cx| view.update(cx, |this, cx| this.open_log_link(url, window, cx)),
                                    cx,
                                ))
                            })
                            .children(below)
                    }))
                    .into_any_element()
            }
        };
        let strip = match &self.plan {
            Some(Ok(p)) => {
                let server = self.server.is_some();
                let to = if server { "the server pack".to_string() } else { p.file.display_name.clone() };
                let mine = if server { "The server's own mods and files stay." } else { "Your own mods and files stay." };
                let rels: Vec<String> = p.conflicts().map(|f| f.rel.clone()).collect();
                let quick = !p.base_known;
                let all_mine = !rels.is_empty() && self.picked(quick, &rels, &[Pick::Mine]).is_some();
                let by_hand = self.picked(quick, &rels, &[Pick::Suggested]).is_none();
                let what = match () {
                    _ if self.clean => format!("Every pack mod and pack file becomes {to}'s, like the CurseForge app."),
                    _ if all_mine => format!("Mods update to {to}'s; your edited files stay as they are."),
                    _ if by_hand => format!("Mods update to {to}'s; files as you picked them."),
                    _ if p.base_known => format!("Mods and the pack's files update to {to}'s, keeping your edits as picked."),
                    _ => format!("Pack files are replaced with {to}'s, like the CurseForge app."),
                };
                format!("{what} {mine}")
            }
            Some(Err(_)) => "The update couldn't be prepared: see Changes.".to_string(),
            None => "Preparing the update in the background…".to_string(),
        };
        v_flex()
            .gap_3()
            .child(body)
            .child(
                h_flex()
                    .id("whats-new-strip")
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded(radius)
                    .bg(surface)
                    .text_sm()
                    .child(Icon::new(IconName::FileText).small().text_color(primary).flex_none())
                    .child(div().flex_1().min_w_0().child(strip))
                    .child(
                        Button::new("see-changes")
                            .xsmall()
                            .ghost()
                            .label("See changes ›")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tab = 1;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// A fresh plan's state: picks at their defaults, lists closed.
    fn loaded(&mut self, p: &UpdatePlan, cx: &mut Context<Self>) {
        self.set_defaults(p);
        self.turn_on = p.default_choices();
        self.compare = p.compared;
        self.keep_needed.clear();
        self.want_icons(p, cx);
        if self.clean {
            self.clean_picks(p, cx);
        }
        if self.server.is_some() {
            self.server_loaded(cx);
        }
    }

    /// A clean update's picks: every pack file that differs takes the
    /// pack's copy, mods turned off or removed come back, and on a server
    /// the mods on other versions take the pack's.
    fn clean_picks(&mut self, p: &UpdatePlan, cx: &mut Context<Self>) {
        self.take = p.clean_take();
        self.both.clear();
        self.turn_on = p.clean_choices();
        self.keep_needed.clear();
        self.open.clear();
        if self.server.is_some() && !self.reset_versions {
            self.pick_versions(true, cx);
        }
    }

    /// Server mode: looks up the pack versions (first time), then compares
    /// the picked one's server pack with the server.
    fn plan_server(&mut self, cx: &mut Context<Self>) {
        let panels: Vec<_> = self.store.read(cx).settings().hopper_panels_on().cloned().collect();
        let (compare, clean) = (self.compare, self.clean);
        let Some(t) = self.server.as_mut() else { return };
        t.clean = clean;
        t.splan = None;
        t.via = None;
        t.status = None;
        t.no_pack = false;
        // Asked for anew (another version or mode): the failed one is over.
        if t.retry.take().is_some() {
            retries(|m| m.remove(&t.server.root));
        }
        self.reset_versions = false;

        self.plan = None;
        self.diffs.clear();
        let jobs = self.store.read(cx).jobs().clone();
        let job = jobs.start(format!("Comparing {} with its server pack", t.server.name));
        let id = job.id();
        t.job = Some(id);
        let t = t.clone();
        server_reviews(|m| m.insert(id, (t.clone(), None)));
        // Runs on its own: closing the dialog doesn't stop it.
        cx.background_spawn(async move {
            let r = (|| {
                let targets = if t.targets.is_empty() {
                    hopper::server_pack_update::targets(&t.inst, t.latest.clone())?
                } else {
                    t.targets.clone()
                };
                let pick = t.pick.min(targets.len() - 1);
                // A server reached through the share that its Hopper Server
                // also runs: the server's PC downloads and compares.
                let via = hopper::hopperd::twin(&t.server, &panels);
                if via.is_some() {
                    job.detail("Comparing on the Hopper Server");
                }
                let server = via.unwrap_or_else(|| t.server.clone());
                let p = hopper::server_pack_update::plan(&server, &t.inst, &targets[pick], compare, &job)?;
                let quick = hopper::server_pack_update::clean_needs_quick(&server);
                Ok::<_, anyhow::Error>((targets, p, server, quick))
            })();
            job.finish(&r.as_ref().map(|_| ()).map_err(|e| anyhow::anyhow!("{e:#}")));
            match r {
                Ok(r) => {
                    server_reviews(|m| m.get_mut(&id).map(|e| e.1 = Some(Ok(r))));
                    job.detail("Ready to review: click to open");
                }
                // A failed job isn't reopened; the open dialog shows why.
                Err(e) => {
                    server_reviews(|m| m.get_mut(&id).map(|e2| e2.1 = Some(Err(PlanFail::of(&e)))));
                }
            }
        })
        .detach();
        self.follow(cx);
    }

    /// Shows the followed job's progress until its result is in.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.server.as_ref().and_then(|t| t.job) else { return };
        cx.spawn(async move |this, cx| {
            loop {
                let done = this
                    .update(cx, |this, cx| {
                        let Some(t) = this.server.as_mut() else { return true };
                        if t.job != Some(id) {
                            return true; // another version was picked
                        }
                        let state = this.store.read(cx).jobs().snapshot().into_iter().find(|j| j.id == id);
                        t.status = state.map(|j| (j.busy_detail(), j.progress));
                        let result = server_reviews(|m| m.get(&id).and_then(|e| e.1.clone()));
                        if let Some(r) = result {
                            this.take_result(id, r);
                            if let Some(Ok(p)) = this.plan.clone() {
                                this.loaded(&p, cx);
                            }
                        }
                        cx.notify();
                        this.plan.is_some()
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            }
        })
        .detach();
    }

    fn take_result(&mut self, id: u64, r: ServerResult) {
        match r {
            Ok((targets, p, on, clean_quick)) => {
                self.from = p.base.clone().unwrap_or_else(|| "this server".into());
                self.plan = Some(Ok(p.plan.clone()));
                if let Some(t) = self.server.as_mut() {
                    t.targets = targets;
                    t.clean_quick = clean_quick;
                    t.splan = Some(p);
                    t.via = (on.root != t.server.root).then_some(on);
                    t.status = None;
                }
            }
            Err(e) => {
                server_reviews(|m| m.remove(&id));
                if let Some(t) = self.server.as_mut() {
                    t.no_pack = e.no_pack;
                }
                self.plan = Some(Err(e.text));
            }
        }
    }

    fn pick_target(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(t) = self.server.as_mut() else { return };
        if t.pick == ix || t.targets.len() <= ix {
            return;
        }
        t.pick = ix;
        // The other version's comparison is no longer wanted.
        if let Some(old) = t.job.take() {
            server_reviews(|m| m.remove(&old));
            self.store.read(cx).jobs().cancel(old);
        }
        self.plan_server(cx);
        cx.notify();
    }

    /// The plan's default picks for the files that differ, kept to tell
    /// "Suggested" apart from picks made by hand.
    fn set_defaults(&mut self, p: &UpdatePlan) {
        self.take = if self.server.is_some() { hopper::server_flow::suggested(p) } else { p.default_take() };
        self.both = p.default_both();
        self.default_take = self.take.clone();
        self.default_both = self.both.clone();
    }

    /// Mine (0), the pack's (1) or both (2) for `rel`, as picked now. For a
    /// server 0 is its own copy and 3 the player's.
    fn pick_of(&self, rel: &str) -> usize {
        if self.flow.mine.contains(rel) {
            return 3;
        }
        if self.both.contains(rel) { 2 } else { usize::from(self.take.contains(rel)) }
    }

    /// What `p` picks for `rel`.
    fn pick_for(&self, quick: bool, rel: &str, p: Pick) -> usize {
        match p {
            Pick::Mine => 0,
            // One the pack left alone has no pack's copy to pick.
            _ if self.server.is_some() && !self.flow.has_side(rel, 1) => 0,
            Pick::Pack if self.server.is_some() => 1,
            // Without a base, your own settings (options.txt…) stay.
            Pick::Pack => usize::from(!(quick && hopper::packdiff::keep_local(rel))),
            Pick::Suggested if self.default_both.contains(rel) => 2,
            Pick::Suggested => usize::from(self.default_take.contains(rel)),
        }
    }

    /// The first of `picks` every file of `rels` has now; none when mixed.
    fn picked(&self, quick: bool, rels: &[String], picks: &[Pick]) -> Option<usize> {
        picks.iter().position(|p| rels.iter().all(|r| self.pick_of(r) == self.pick_for(quick, r, *p)))
    }

    /// Picks `p` for every file of `rels` (a section or a folder).
    fn pick_all(&mut self, rels: &[String], p: Pick, cx: &mut Context<Self>) {
        let quick = matches!(&self.plan, Some(Ok(plan)) if !plan.base_known);
        for r in rels {
            let v = self.pick_for(quick, r, p);
            self.put_pick(r, v);
        }
        self.flow_changed();
        cx.notify();
    }

    /// A number and what it counts, side by side with others at the top.
    fn tile(v: usize, what: impl Into<SharedString>, cx: &App) -> Div {
        let theme = cx.theme();
        v_flex()
            .flex_1()
            .min_w_0()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .bg(theme.foreground.opacity(widgets::alpha::HOVER))
            .child(div().text_xl().font_bold().child(v.to_string()))
            .child(widgets::fine_print(what, cx))
    }

    /// A section's title line: name, count, a note, and its pick.
    fn section_head(title: &'static str, count: usize, note: Option<String>, pick: Option<widgets::Segmented>, cx: &App) -> Div {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_2()
            .child(div().text_sm().font_semibold().flex_none().child(title))
            .child(widgets::chip(muted).child(count.to_string()))
            .child(div().flex_1().min_w_0().text_xs().text_color(muted).truncate().children(note))
            .children(pick)
    }

    /// Files listed without a pick (the ones only the pack changed): their
    /// name and path, built only while in view.
    fn plain_rows(&self, key: &'static str, rels: Vec<String>, cx: &mut Context<Self>) -> AnyElement {
        let kinds = std::rc::Rc::new(vec![0; rels.len()]);
        let rels = std::rc::Rc::new(rels);
        v_flex()
            .pl(rems(1.5))
            .child(lazy_rows::lazy_rows(
                kinds,
                cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                    let muted = cx.theme().muted_foreground;
                    range
                        .map(|i| {
                            let rel = &rels[i];
                            h_flex()
                                .gap_2()
                                .py_0p5()
                                .text_sm()
                                .child(Icon::new(IconName::File).small().text_color(muted).flex_none())
                                .child(div().flex_none().max_w(rems(18.)).truncate().child(hopper::packsections::friendly_name(rel)))
                                .child(div().flex_1().min_w_0().text_xs().text_color(muted).truncate().child(rel.clone()))
                                .into_any_element()
                        })
                        .collect()
                }),
            ).keyed(key))
            .into_any_element()
    }

    /// Server mode: keep the mods on your versions, or put them back to the
    /// pack's. The lists below count them in when reset.
    fn pick_versions(&mut self, reset: bool, cx: &mut Context<Self>) {
        let Some(sp) = self.server.as_ref().and_then(|t| t.splan.clone()) else { return };
        self.reset_versions = reset;
        let mut shown = sp.clone();
        if reset {
            shown.reset_versions();
        }
        self.plan = Some(Ok(shown.plan));
        self.flow_mods(cx);
        cx.notify();
    }

    /// Server mode: "Your choice" for the server mods that run your
    /// versions, not the pack's (laid out like the files' choice card).
    fn versions_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let held = self.server.as_ref()?.splan.as_ref()?.kept_versions.clone();
        if held.is_empty() {
            return None;
        }
        let n = held.len();
        let open = self.open.contains(&Group::Versions);
        let reset = self.reset_versions;
        // Through the web panel's own instance there's no client: the
        // versions are the server's.
        let whose = if self.server.as_ref().is_some_and(|t| t.inst.root == t.server.root) { "this server's" } else { "your" };
        let title = format!("{n} {} run {whose} versions, not the pack's", if n == 1 { "mod" } else { "mods" });
        let some = held
            .iter()
            .take(2)
            .map(|m| format!("{} {} (pack {})", m.name, version_of(&m.from), version_of(&m.to)))
            .collect::<Vec<_>>()
            .join(", ");
        let more = if n > 2 { "…" } else { "" };
        let note = if reset {
            format!("They change to the pack's versions: {some}{more}. You can undo it from History.")
        } else {
            format!("They stay as they are: {some}{more}.")
        };
        let theme = cx.theme();
        let (primary, muted, radius) = (theme.primary, theme.muted_foreground, theme.radius);
        let rows = held
            .iter()
            .map(|m| (m.clone(), ("Your mod", muted), format!("{} → {}", m.from, m.to)))
            .collect();
        let card = v_flex()
            .gap_2()
            .px_3()
            .py_2p5()
            .rounded(radius)
            .border_1()
            .border_color(primary.opacity(widgets::alpha::LINE))
            .bg(primary.opacity(0.04))
            .child(
                h_flex()
                    .gap_2()
                    .child(widgets::chip(primary).xsmall().child("Your choice"))
                    .child(div().text_sm().font_semibold().child(title)),
            )
            .child(
                h_flex().child(
                    widgets::Segmented::new("versions-pick")
                        .selected_index(usize::from(reset))
                        .child(widgets::SegItem::new().label(if whose == "your" { "Keep my versions" } else { "Keep the server's" }))
                        .child(widgets::SegItem::new().label("Use the pack's"))
                        .on_click(cx.listener(|this, ix: &usize, _, cx| this.pick_versions(*ix == 1, cx))),
                ),
            )
            .child(widgets::fine_print(note, cx))
            .child(
                h_flex()
                    .id("review-versions")
                    .gap_1()
                    .text_sm()
                    .text_color(muted)
                    .clickable(cx)
                    .hover(move |s| s.text_color(crate::theme::ink(primary)))
                    .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).small())
                    .child(if open { "Hide the mods".to_string() } else { format!("Show the {}", hopper::words::count(n, "mod")) })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(Group::Versions, cx))),
            )
            .when(open, |c| c.child(self.mod_rows("versions", rows, cx)));
        Some(card.into_any_element())
    }

    fn toggle(&mut self, g: Group, cx: &mut Context<Self>) {
        if !self.open.remove(&g) {
            self.open.insert(g);
        }
        cx.notify();
    }

    fn toggle_diff(&mut self, rel: String, cx: &mut Context<Self>) {
        if self.diffs.remove(&rel).is_some() {
            cx.notify();
            return;
        }
        if self.server_diff(&rel, cx) {
            return;
        }
        let d = match &self.plan {
            Some(Ok(p)) => p.diff(&self.root, &rel).unwrap_or(None),
            _ => None,
        };
        self.diffs.insert(rel, d);
        cx.notify();
    }

    /// A unified diff under a file row.
    fn diff_block(d: Option<String>, cx: &App) -> Div {
        let theme = cx.theme();
        let lines: Vec<String> = d
            .unwrap_or("Not a text file.".into())
            .lines()
            .take(400)
            .map(str::to_string)
            .collect();
        v_flex()
            .my_1()
            .p_3()
            .rounded(theme.radius)
            .bg(theme.muted)
            .font_family(theme.mono_font_family.clone())
            .text_xs()
            .children(lines.into_iter().map(|l| {
                let color = if l.starts_with('+') && !l.starts_with("+++") {
                    theme.success
                } else if l.starts_with('-') && !l.starts_with("---") {
                    theme.danger
                } else if l.starts_with("@@") {
                    theme.info
                } else {
                    theme.muted_foreground
                };
                div()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_color(color)
                    .child(l.replace('\t', "    "))
            }))
    }

    /// A dropped mod one of yours needs: a warning, and a button to keep it.
    fn needed_card(&self, n: &hopper::packdiff::Needed, cx: &mut Context<Self>) -> AnyElement {
        let kept = self.keep_needed.contains(&n.file.to_lowercase());
        let theme = cx.theme();
        let warning = theme.warning;
        let view = cx.entity();
        let open = move |p: u64, w: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| this.open_peek(p, w, cx));
        };
        let img = |u: &str, cx: &Context<Self>| self.store.read(cx).image(u).map(|p| p.to_path_buf());
        let (by_img, img2) = (img(&n.by_icon, cx), img(&n.icon, cx));
        let to = if self.server.is_some() { "the new server pack".to_string() } else { self.plan_name() };
        let file = n.file.to_lowercase();
        v_flex()
            .gap_1p5()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(warning.opacity(0.4))
            .bg(warning.opacity(0.05))
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .font_semibold()
                    .text_color(warning)
                    .child(Icon::new(IconName::TriangleAlert).small())
                    .child("The pack drops a mod one of yours needs"),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .text_sm()
                    .child(widgets::mod_link(
                        SharedString::from(format!("need-by:{}", n.file)),
                        n.by.clone(),
                        by_img.as_deref(),
                        n.by_project,
                        open.clone(),
                        cx,
                    ))
                    .child("needs")
                    // The period sits against the name.
                    .child(h_flex().child(widgets::mod_link(
                        SharedString::from(format!("need:{}", n.file)),
                        n.name.clone(),
                        img2.as_deref(),
                        n.project,
                        open,
                        cx,
                    )).child("."))
            )
            .child(div().text_sm().child(format!("{to} no longer includes it. Without it the game won't start.")))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new(SharedString::from(format!("keep-need:{}", n.file)))
                            .xsmall()
                            .outline()
                            .label(if kept { "Remove it with the pack".to_string() } else { format!("Keep {}", n.name) })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.keep_needed.remove(&file) {
                                    this.keep_needed.insert(file.clone());
                                }
                                this.flow_mods(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        widgets::fine_print(
                            if kept {
                                "Kept: it counts as one of your mods from now on, so later updates leave it alone."
                            } else {
                                "Removed with the pack unless you keep it."
                            },
                            cx,
                        ),
                    ),
            )
            .into_any_element()
    }

    /// The version updated to, by name.
    fn plan_name(&self) -> String {
        match &self.plan {
            Some(Ok(p)) => p.file.display_name.clone(),
            _ => "the new version".into(),
        }
    }

    /// A list of mods with a chip each: (change, chip, detail).
    fn mod_rows(&self, id: &str, rows: Vec<(hopper::packdiff::ModChange, (&'static str, Hsla), String)>, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<_> = rows
            .into_iter()
            .collect();
        if rows.is_empty() {
            return widgets::caption("Nothing here.", cx)
                .text_xs()
                .into_any_element();
        }
        let theme = cx.theme();
        let border = theme.border;
        // Only the rows in view are built.
        let kinds = std::rc::Rc::new(vec![0; rows.len()]);
        let (rows, id, key) = (std::rc::Rc::new(rows), id.to_string(), id.to_string());
        v_flex()
            .rounded(theme.radius)
            .border_1()
            .border_color(border)
            .child(lazy_rows::lazy_rows(
                kinds,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    rows[range].iter().map(|r| this.mod_row(&id, r, cx)).collect()
                }),
            ).keyed(key))
            .into_any_element()
    }

    /// One mod of [`Self::mod_rows`].
    fn mod_row(&self, id: &str, row: &(hopper::packdiff::ModChange, (&'static str, Hsla), String), cx: &mut Context<Self>) -> AnyElement {
        let (m, (label, color), detail) = row;
        let border = cx.theme().border;
        h_flex()
            .id(SharedString::from(format!("mrow:{id}:{}:{}:{}", m.name, m.from, m.to)))
            .hover(|s| widgets::row_hover(s, cx))
            .gap_3()
            .px_2()
            .py_0p5()
            .border_b_1()
            .border_color(border.opacity(0.5))
            .child(self.mod_cell(format!("{id}:{}:{}:{}", m.name, m.from, m.to), &m.name, &m.icon, m.project, &m.folder, cx))
            .child(widgets::caption(detail.clone(), cx).text_xs().flex_1().min_w_0().truncate())
            .child(widgets::chip(*color).xsmall().child(*label))
            .into_any_element()
    }

    /// The mods `plan` adds, updates and drops (all, or one kind), the ones
    /// another mod still needs first, then by name.
    fn change_rows(&self, plan: &UpdatePlan, want: Option<ModAction>, cx: &App) -> Vec<(hopper::packdiff::ModChange, (&'static str, Hsla), String)> {
        let theme = cx.theme();
        let (success, info, danger, warning) = (theme.success, theme.info, theme.danger, theme.warning);
        let needed: HashSet<String> = plan.needed.iter().map(|n| n.file.to_lowercase()).collect();
        let mut rows: Vec<_> = plan
            .mods
            .iter()
            .filter(|m| want.is_none_or(|a| m.action == a))
            .map(|m| {
                let need = m.action == ModAction::Remove && needed.contains(&m.from.to_lowercase());
                let kept = need && self.keep_needed.contains(&m.from.to_lowercase());
                let chip = match m.action {
                    ModAction::Add => ("Added", success),
                    ModAction::Update => ("Updated", info),
                    ModAction::Remove if kept => ("Kept", warning),
                    ModAction::Remove => ("Dropped", danger),
                };
                let detail = match m.action {
                    ModAction::Update => format!("{}  →  {}", m.from, m.to),
                    ModAction::Add => m.to.clone(),
                    ModAction::Remove if need => format!("⚠ one of yours needs it · {}", m.from),
                    ModAction::Remove => m.from.clone(),
                };
                (need, (m.clone(), chip, detail))
            })
            .collect();
        rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.0.name.to_lowercase().cmp(&b.1.0.name.to_lowercase())));
        rows.into_iter().map(|r| r.1).collect()
    }

    /// Fetches the icons of every mod the plan lists.
    fn want_icons(&self, p: &UpdatePlan, cx: &mut Context<Self>) {
        let urls: Vec<String> = p
            .mods
            .iter()
            .map(|m| m.icon.clone())
            .chain(p.off.iter().chain(&p.removed).chain(&p.updated).map(|m| m.icon.clone()))
            .chain(p.owners.values().map(|o| o.icon.clone()))
            .filter(|u| !u.is_empty())
            .collect();
        self.store.update(cx, |s, _| {
            for u in &urls {
                s.want_image(u);
            }
        });
    }

    /// Opens a mod's page beside the lists.
    fn open_peek(&mut self, project: u64, window: &mut Window, cx: &mut Context<Self>) {
        if project == 0 {
            return;
        }
        let root = match &self.server {
            Some(t) => t.inst.root.clone(),
            None => self.root.clone(),
        };
        let store = self.store.clone();
        if self.peek.is_none() {
            let p = cx.new(|cx| crate::browse::BrowseView::peek(store, window, cx));
            // Its own close button empties it: then the panel goes.
            // (Only once it showed one: it's empty while the first loads.)
            let mut shown = false;
            self._peek_watch = Some(cx.observe(&p, move |this, p, cx| {
                match p.read(cx).selected_id() {
                    Some(_) => shown = true,
                    None if shown => {
                        this.peek = None;
                        this._peek_watch = None;
                        cx.notify();
                    }
                    None => {}
                }
            }));
            self.peek = Some(p);
        }
        let Some(peek) = self.peek.clone() else { return };
        peek.update(cx, |p, cx| p.peek_project(root, Some(project), cx));
        cx.notify();
    }

    /// A mod's icon and name; a click opens its page beside the lists.
    /// `folder` is where the file lives ("mods", "resourcepacks", "shaderpacks",
    /// or "" when unknown). A real icon wins; without one, packs and shaders
    /// show the icon of their tab (same as the instance page), not the cube.
    fn mod_cell(&self, id: String, name: &str, icon: &str, project: u64, folder: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let path = self.store.read(cx).image(icon).map(|p| p.to_path_buf());
        let theme = cx.theme();
        let kind_icon = match folder {
            "resourcepacks" => Some(IconName::Paintbrush),
            "shaderpacks" => Some(IconName::Sun),
            "datapacks" => Some(IconName::Database),
            _ => None,
        };
        let thumb = match (path.as_deref(), kind_icon) {
            (None, Some(k)) => div()
                .size(rems(1.25))
                .flex_none()
                .rounded(theme.radius)
                .overflow_hidden()
                .bg(theme.muted)
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(Icon::new(k).small())
                .into_any_element(),
            (p, _) => widgets::thumb(p, rems(1.25), cx),
        };
        h_flex()
            .id(SharedString::from(id))
            .w_56()
            .flex_none()
            .min_w_0()
            .gap_2()
            .child(thumb)
            .child(div().min_w_0().text_sm().truncate().child(name.to_string()))
            .when(project != 0, |d| {
                d.clickable_roomy(cx)
                    .hover(|s| s.text_color(crate::theme::ink(theme.primary)))

                    .on_click(cx.listener(move |this, _, window, cx| this.open_peek(project, window, cx)))
            })
    }

    /// Files to pick for, `key` telling the lists apart. Only the rows in
    /// view are built: without the installed version every differing file
    /// is listed, often hundreds. A row with its settings or diff open has
    /// a height of its own; the rest share one by what they show.
    fn conflicts(&self, key: &str, rows: Vec<String>, ctx: RowCtx, cx: &mut Context<Self>) -> AnyElement {
        let plan = match &self.plan {
            Some(Ok(p)) => Some(p),
            _ => None,
        };
        let quick = plan.is_some_and(|p| !p.base_known);
        let last = rows.len().saturating_sub(1);
        let kinds: Vec<lazy_rows::Kind> = rows
            .iter()
            .enumerate()
            .map(|(i, rel)| {
                // The last row has no gap under it: a height of its own too.
                if i == last || self.settings_open.contains(rel) || self.diffs.contains_key(rel) {
                    lazy_rows::kind(i)
                } else {
                    let sets = plan.is_some_and(|p| p.settings.get(rel).is_some_and(|s| !s.is_empty()));
                    let chip = ctx == RowCtx::Settings && quick && hopper::packdiff::keep_local(rel);
                    u32::from(sets) | (u32::from(chip) << 1)
                }
            })
            .collect();
        let rows = std::rc::Rc::new(rows);
        lazy_rows::lazy_rows(
            std::rc::Rc::new(kinds),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let row = this.conflict_row(&rows[i], ctx, cx);
                        // The list's gap between rows, as room under each.
                        if i < last { row.pb_1() } else { row }.into_any_element()
                    })
                    .collect()
            }),
        )
        .keyed(key)
        .into_any_element()
    }

    /// One file of [`Self::conflicts`]: its mod and name, Mine / Pack's
    /// (/ Both), and its settings table or diff when open.
    fn conflict_row(&self, rel: &str, ctx: RowCtx, cx: &mut Context<Self>) -> Div {
        use hopper::packsections as ps;
        let plan = match &self.plan {
            Some(Ok(p)) => Some(p),
            _ => None,
        };
        let rel = rel.to_string();
        let server = self.server.is_some();
        let quick = plan.is_some_and(|p| !p.base_known);
        let compared = plan.is_some_and(|p| p.compared);
        let can_both = plan.is_some_and(|p| p.can_both(&rel));
        let settings = plan.and_then(|p| p.settings.get(&rel).cloned()).unwrap_or_default();
        let theirs = match plan {
            _ if server => "Pack's".to_string(),
            Some(p) => format!("{}'s", ps::version_tag(&p.file.file_name, &p.file.display_name)),
            None => "Pack's".to_string(),
        };
        let pick = self.pick_of(&rel);
        let diff = self.diffs.get(&rel).cloned();
        let (r1, r2, r3) = (rel.clone(), rel.clone(), rel.clone());
        // Pressed and dragged down the list: the same side on each file.
        let view = cx.entity();
        let set = {
            let rel = rel.clone();
            std::rc::Rc::new(move |v: usize, _: &mut Window, cx: &mut App| {
                let rel = rel.clone();
                view.update(cx, |this, cx| {
                    let ok = if this.server.is_some() {
                        this.flow.has_side(&rel, v)
                    } else {
                        v != 2 || matches!(&this.plan, Some(Ok(p)) if p.can_both(&rel))
                    };
                    if ok && this.set_pick(&rel, v) {
                        cx.notify();
                    }
                })
            })
        };
        let paint = &self.paint;
        let opt = |ix: usize, label: &'static str| {
            let set = set.clone();
            crate::drag_pick::paint_option(widgets::SegItem::new().label(label), paint, "conflicts", ix, move |v, w, cx| set(v, w, cx))
        };
        let row_set = set.clone();
        let n_set = settings.len();
        let mine_n = settings.iter().filter(|d| d.changed_by_you).count();
        let open_set = self.settings_open.contains(&rel);
        let theme = cx.theme().clone();
        let owner = plan.and_then(|p| p.owners.get(&rel).cloned());
        let file = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        // Settings read as their mod; pack content as the file's name.
        let (name, aside) = match ctx {
            RowCtx::Settings => (owner.as_ref().map_or_else(|| ps::friendly_name(&rel), |o| o.name.clone()), file),
            RowCtx::InGroup => (ps::friendly_name(&rel), file),
        };
        let kept = ctx == RowCtx::Settings && quick && hopper::packdiff::keep_local(&rel);
        let opts: Vec<(usize, &'static str)> = if server {
            self.flow.options(&rel)
        } else {
            [(0, "Mine"), (1, "Pack's"), (2, "Both")].into_iter().take(if can_both { 3 } else { 2 }).collect()
        };
        let mine_too = server && self.flow.has_side(&rel, 3);
        let cell = |w: f32| div().w(rems(w)).flex_none().min_w_0().truncate();
        let mono = theme.mono_font_family.clone();
        v_flex()
            .child(
                crate::drag_pick::paint_row(h_flex().id(SharedString::from(format!("crow:{rel}"))), paint, "conflicts", move |v, w, cx| row_set(v, w, cx))
                    .hover(|s| widgets::row_hover(s, cx))
                    .gap_2()
                    .py_0p5()
                    .child(self.owner_icon(&rel, owner, cx))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .text_sm()
                            .child(div().min_w_0().flex_shrink_0().max_w(rems(18.)).truncate().child(name))
                            .child(div().flex_1().min_w_0().text_xs().text_color(theme.muted_foreground).truncate().child(aside)),
                    )
                    .when(kept && !server, |d| d.child(widgets::chip(theme.muted_foreground).child("kept by default")))
                    .when(mine_too, |d| d.child(widgets::chip(theme.warning).child("You changed it too")))
                    .when(n_set > 0, |d| {
                        d.child(
                            Button::new(SharedString::from(format!("sets:{rel}")))
                                .xsmall()
                                .ghost()
                                .label(if mine_n > 0 {
                                    format!("{mine_n} of yours · {n_set} {}", if n_set == 1 { "differs" } else { "differ" })
                                } else {
                                    format!("{} {}", hopper::words::count(n_set, "setting"), if n_set == 1 { "differs" } else { "differ" })
                                })
                                .tooltip("The settings where yours and the pack's differ")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.settings_open.remove(&r3) {
                                        this.settings_open.insert(r3.clone());
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!("diff:{rel}")))
                            .xsmall()
                            .ghost()
                            .label(if diff.is_some() { "Hide lines" } else { "Lines" })
                            .tooltip(if server { "The lines where the server's and the pack's differ" } else { "The lines where yours and the pack's differ" })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_diff(r1.clone(), cx))),
                    )
                    .child(
                        widgets::Segmented::new(SharedString::from(format!("pick:{rel}")))
                            .xsmall()
                            .when_some(opts.iter().position(|o| o.0 == pick), |s, i| s.selected_index(i))
                            .children(opts.iter().map(|o| opt(o.0, o.1)))
                            .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                                if let Some(o) = opts.get(*ix) {
                                    this.set_pick(&r2, o.0);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when(open_set, |c| {
                // Setting / Yours / the pack's / After update, the last
                // following the row's pick.
                let yours = "Yours";
                let foot = if can_both {
                    Some(format!("Both: {theirs} new file with the settings you changed put back."))
                } else if quick && !compared {
                    Some("Mine keeps all of yours. Compare first to keep only the ones you changed.".to_string())
                } else {
                    None
                };
                c.child(
                    v_flex()
                        .ml(rems(1.75))
                        .mt_0p5()
                        .mb_1()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .rounded(theme.radius)
                        .bg(theme.muted.opacity(widgets::alpha::HOVER))
                        .text_xs()
                        .child(
                            h_flex()
                                .gap_2()
                                .text_color(theme.muted_foreground)
                                .child(cell(14.).child("Setting"))
                                .child(cell(9.).child(yours))
                                .child(cell(9.).child(theirs.clone()))
                                .child(div().flex_1().min_w_0().truncate().child("After update")),
                        )
                        .children(settings.iter().take(200).map(|s| {
                            let (after, kept_yours) = match pick {
                                0 => (s.yours.clone(), false),
                                1 => (s.pack.clone(), false),
                                _ if s.changed_by_you => (s.yours.clone(), true),
                                _ => (s.pack.clone(), false),
                            };
                            h_flex()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .w(rems(14.))
                                        .flex_none()
                                        .min_w_0()
                                        .gap_1()
                                        .child(div().min_w_0().truncate().child(s.label.clone()))
                                        .when(s.changed_by_you, |d| d.child(widgets::chip(theme.primary).child("you changed it"))),
                                )
                                .child(cell(9.).font_family(mono.clone()).child(s.yours.clone()))
                                .child(cell(9.).font_family(mono.clone()).child(s.pack.clone()))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(div().min_w_0().truncate().font_family(mono.clone()).font_semibold().child(after))
                                        .when(kept_yours, |d| d.child(div().flex_none().text_color(theme.muted_foreground).child("kept yours"))),
                                )
                        }))
                        .children(foot.map(|f| div().pt_0p5().text_color(theme.muted_foreground).child(f))),
                )
            })
            .when_some(diff, |c, d| c.child(Self::diff_block(d, cx)))
    }

    /// The icon of the mod a conflicting file belongs to, in front of its
    /// path; a click opens the mod's page beside the lists. A file no mod
    /// owns gets a plain file icon in a slot of the same size, so every
    /// path starts at the same place and doesn't look like a mod whose
    /// picture is missing.
    fn owner_icon(&self, rel: &str, owner: Option<hopper::configowner::FileOwner>, cx: &mut Context<Self>) -> AnyElement {
        let size = rems(1.25);
        let Some(o) = owner else {
            let muted = cx.theme().muted_foreground;
            return div()
                .size(size)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_color(muted)
                .child(Icon::new(IconName::File).small())
                .into_any_element();
        };
        let path = self.store.read(cx).image(&o.icon).map(|p| p.to_path_buf());
        let project = o.project;
        // The handlers sit on the fixed-size box itself (a wrapper squeezed
        // below it would only click at its start).
        div()
            .id(SharedString::from(format!("owner:{rel}")))
            .size(size)
            .flex_none()
            .child(widgets::thumb(path.as_deref(), size, cx))
            .tooltip({
                let name = SharedString::from(o.name.clone());
                move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(w, cx)
            })
            .when(project != 0, |d| {
                d.clickable(cx).on_click(cx.listener(move |this, _, window, cx| this.open_peek(project, window, cx)))
            })
            .into_any_element()
    }

    /// Picks `v` (see [`Self::pick_of`]) for one file. Whether it changed.
    fn set_pick(&mut self, rel: &str, v: usize) -> bool {
        let changed = self.put_pick(rel, v);
        if changed {
            self.flow_changed();
        }
        changed
    }

    fn put_pick(&mut self, rel: &str, v: usize) -> bool {
        let before = self.pick_of(rel);
        self.flow.mine.remove(rel);
        match v {
            3 => {
                self.take.remove(rel);
                self.flow.mine.insert(rel.to_string());
            }
            1 => {
                self.take.insert(rel.to_string());
                self.both.remove(rel);
            }
            2 => {
                self.take.remove(rel);
                self.both.insert(rel.to_string());
            }
            _ => {
                self.take.remove(rel);
                self.both.remove(rel);
            }
        }
        before != self.pick_of(rel)
    }
}

impl Render for UpdatePreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Window-tall once loaded, less the dialog's top offset, title and
        // footer; the list takes the rest and scrolls (a max height on the
        // scroll area alone doesn't scroll).
        let total_h = (window.viewport_size().height - window.rem_size() * DIALOG_CHROME).max(window.rem_size() * 12.);
        self.render_server(total_h, cx)
    }
}

impl UpdatePreview {
    /// "What's new | Changes · 78 mods · 947 files".
    fn tabs(&self, cx: &mut Context<Self>) -> TabBar {
        TabBar::new("update-tabs")
            .underline()
            .small()
            .selected_index(self.tab)
            .child(Tab::new().label("What's new"))
            .child(Tab::new().label(self.changes_label()))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.tab = *ix;
                cx.notify();
            }))
    }

    /// A mod's page beside the lists, once one was clicked.
    fn peek_column(&self, total_h: Pixels, cx: &mut Context<Self>) -> Option<Div> {
        self.peek.clone().map(|p| {
            // The page's saved width can be wider than this column, which
            // pushed it out past the dialog's edge.
            if p.read(cx).cap_dock(Some(30.)) {
                p.update(cx, |_, cx| cx.notify());
            }
            v_flex()
                .w(rems(30.))
                .flex_none()
                .h(total_h)
                .gap_2()
                .child(div().flex_1().min_h_0().child(p))
        })
    }

}

/// A dialog's main button while its job runs: filled as far as it got.
/// Outline, like every other button that fills (the fill wouldn't show on
/// a filled one); loading keeps it from being clicked.
/// While the pack comes through the download window, a click brings the
/// window up instead.
fn busy_button(id: &'static str, icon: IconName, label: String, p: Option<f32>, cx: &App) -> AnyElement {
    let window = crate::fetch_progress::job_waits_on_window(&label);
    let b = Button::new(id).outline().w_full().icon(icon).label(label);
    let b = if window {
        b.icon(IconName::Hourglass)
            .tooltip("Getting it from the CurseForge website. Click to show the download window")
            .on_click(|_, _, _| {
                crate::fetch_progress::show_window();
            })
    } else {
        b.loading(true)
    };
    widgets::progress_fill(b, p, cx).w_full().into_any_element()
}

/// A dialog's main button following job `j`: its progress while it runs,
/// then a green `done` mark (or why it failed).
fn job_button(id: &'static str, icon: IconName, j: Option<&hopper::jobs::JobState>, done: &'static str, cx: &App) -> AnyElement {
    match j {
        Some(j) if !j.done => busy_button(id, icon, widgets::job_label(&j.busy_detail(), j.progress), j.progress, cx),
        Some(j) if j.error.is_some() => Button::new(id)
            .danger()
            .outline()
            .w_full()
            .icon(IconName::TriangleAlert)
            .label("Failed: details in the task list")
            .disabled(true)
            .into_any_element(),
        _ => widgets::done_mark(SharedString::from(format!("{id}-done")), done, false, cx)
            .w_full()
            .h(rems(2.))
            .justify_center()
            .into_any_element(),
    }
}

/// Moves an instance's modpack to `file` (an update, or an older version) in
/// the Library's update panel ([`crate::pack_panel`]), from anywhere.
/// `listed`: the pack's files where they're at hand. Only they tell that a
/// Modrinth version is older than the installed one.
pub fn open(store: Entity<Store>, root: PathBuf, file: cf::File, listed: &[cf::File], _: &mut Window, cx: &mut App) {
    store.update(cx, |s, cx| {
        let back = s.instance(&root).and_then(|i| Some((i, i.pack.as_ref()?))).is_some_and(|(i, p)| {
            p.file_id != file.id && hopper::file_age::Age::installed(i, p.project_id, p.file_id, listed).newer_than(&file.age())
        });
        s.ask_pack(root, file, back);
        cx.notify();
    });
}
