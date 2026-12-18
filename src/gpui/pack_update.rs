//! The modpack update preview: what the update will do to mods and config
//! files, with a choice per file where both you and the pack changed it.

use crate::widgets::Clickable as _;
use crate::lazy_rows;
use crate::store::Store;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{InputEvent, InputState};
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

/// Collapsible groups of the preview.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    /// A folder of pack content (quests, scripts...).
    Folder(hopper::packsections::Folder),
    /// Compared: the files only the pack changed.
    PackOnly,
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

/// The summary lines that open a list (one at a time).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Mods,
    Files,
    Dropped,
    Stays,
    Edited,
}

/// Rows a list draws before "…N more".
const LIST_CAP: usize = 300;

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
    /// Pack content listed on its own: the file as words, then its folder.
    Loose,
}

/// Finished comparisons by the job that made them: (instance, pack file,
/// result), so the task list can reopen a review whose dialog was closed.
type Review = (PathBuf, cf::File, Result<UpdatePlan, String>);
static REVIEWS: std::sync::Mutex<Option<HashMap<u64, Review>>> = std::sync::Mutex::new(None);

/// Server comparisons by job, from the moment they start: (what is
/// compared, the result once there). The task list reopens one while it is
/// still downloading, and the dialog follows the job instead of owning it.
/// The pack versions, the plan, and the server it was made on (the share's
/// server, or the same folder on its Hopper Server).
type ServerResult = Result<(Vec<cf::File>, ServerPlan, ServerInfo), String>;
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
pub fn has_review(id: u64, done: bool) -> bool {
    (done && REVIEWS.lock().ok().and_then(|g| g.as_ref().map(|m| m.contains_key(&id))).unwrap_or(false))
        || server_reviews(|m| m.contains_key(&id))
        || applying(|m| m.contains_key(&id))
        || retry_of(id).is_some()
}

/// Opens the review job `id` made (or is making), without comparing again.
pub fn reopen(store: Entity<Store>, id: u64, window: &mut Window, cx: &mut App) {
    if let Some(t) = applying(|m| m.get(&id).cloned()).or_else(|| retry_of(id)) {
        show_server(store, t, None, window, cx);
        return;
    }
    if let Some((t, _)) = server_reviews(|m| m.get(&id).cloned()) {
        show_server(store, t, Some(id), window, cx);
        return;
    }
    let review = REVIEWS.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(&id).cloned()));
    if let Some((root, file, plan)) = review {
        show(store, root, file, Some(plan), window, cx);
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
}

/// The picks of a server update that failed, put back for the next try.
#[derive(Clone)]
struct Retry {
    take: HashSet<String>,
    keep_needed: HashSet<String>,
    reset_versions: bool,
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
    /// (Minecraft now, Minecraft after) when the update changes it.
    mc_change: Option<(String, String)>,
    /// Back up every world before updating (on when Minecraft changes).
    backup_worlds: bool,
    /// Reinstalling the installed version: compared without a base, so
    /// every file you changed is a conflict you can reset to the pack's.
    reinstall: bool,
    /// Compare with your changes (downloads the installed version too).
    /// Off: a quick update, like the CurseForge app.
    compare: bool,
    /// A clean update, like the CurseForge app: every pack mod and pack
    /// file becomes the pack's. Off: "Keep my changes" (pick per file).
    clean: bool,
    /// "Clean for everyone" (a group copy): the friends' settings files go
    /// back to the pack's too. Off: their changed files stay theirs.
    clean_all: bool,
    /// The pack version updated to (instance mode), to compare again.
    file: Option<cf::File>,
    /// Instance mode: the comparison job, while it runs (the button shows
    /// its progress).
    plan_job: Option<u64>,
    /// The summary line whose list is open.
    section: Option<Section>,
    /// The open list's filter tab, and (What stays) which tab.
    filter: usize,
    /// Folders opened in a file list.
    folders: HashSet<String>,
    search: Entity<InputState>,
    query: String,
    /// Dropped mods one of yours needs that you keep (file, lower case).
    keep_needed: HashSet<String>,
    _search_sub: Subscription,
    /// 0: the pack's changelog ("What's new"), 1: what the update changes.
    tab: usize,
    /// Changelogs of the versions the update brings, newest first.
    log: Option<Result<Vec<LogEntry>, String>>,
    /// Versions whose long changelog is open (the newest is always open;
    /// see `versions::folds`).
    log_open: HashSet<String>,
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let sub = cx.subscribe_in(&search, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = state.read(cx).value().trim().to_lowercase();
                cx.notify();
            }
        });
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
            mc_change: None,
            backup_worlds: false,
            reinstall: false,
            compare: false,
            clean: false,
            clean_all: false,
            file: None,
            plan_job: None,
            section: None,
            filter: 0,
            folders: HashSet::new(),
            search,
            query: String::new(),
            keep_needed: HashSet::new(),
            _search_sub: sub,
            tab: 0,
            log: None,
            log_open: HashSet::new(),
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
                        FileAction::Conflict | FileAction::KeepYours | FileAction::KeepDropped => self.take.contains(&f.rel),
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
            .children(self.friends_block(cx))
            .into_any_element()
    }

    /// How this update treats the group's PCs, from the ticks.
    fn pack_mode(&self) -> hopper::synccore::PackMode {
        use hopper::synccore::ConfigMode::{Clean, Keep};
        hopper::synccore::PackMode { here: if self.clean { Clean } else { Keep }, friends: if self.clean_all { Clean } else { Keep }, keep_off: true }
    }

    /// "Your friends": what this update does on each friend's PC, one line
    /// each (from their last status), and the tick that makes it a clean
    /// update for them too. Only for a copy kept in step with a group.
    fn friends_block(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.server.is_some() {
            return None;
        }
        let Some(Ok(plan)) = &self.plan else { return None };
        let s = self.store.read(cx);
        if !s.is_sync_copy(&self.root) {
            return None;
        }
        let sp = s.sync_pack_plan(&self.root, &plan.file.display_name, self.pack_mode())?;
        let old = s.sync_old_friends(&self.root);
        if sp.friends.is_empty() && old.is_empty() {
            return None;
        }
        let says: Vec<String> = sp.friends.iter().map(|f| f.says.clone()).collect();
        let checked = self.clean_all;
        let on = cx.listener(|this, v: &bool, _, cx| {
            this.clean_all = *v;
            cx.notify();
        });
        Some(friends_view(says, old, checked, on, cx))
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

    /// Switches between a clean update and keeping your changes, and
    /// remembers it for this instance (or server).
    fn set_clean(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.clean == on {
            return;
        }
        self.clean = on;
        let key = self.root.to_string_lossy().to_string();
        self.store.update(cx, |s, cx| {
            s.update_settings(
                |st| {
                    st.pack_update_clean.insert(key, on);
                },
                cx,
            )
        });
        self.section = None;
        // A server's clean update starts from the quick comparison: its
        // edits all give way.
        if on && self.server.is_some() && matches!(&self.plan, Some(Ok(p)) if p.compared) {
            self.set_compare(false, cx);
            return;
        }
        if self.server.is_some() && !on && self.reset_versions {
            self.pick_versions(false, cx);
        }
        if let Some(Ok(p)) = self.plan.clone() {
            self.loaded(&p, cx);
        }
        cx.notify();
    }

    /// "Clean update | Keep my changes", beside the versions line.
    fn mode_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        mode_tabs("update-mode", self.clean)
            .on_click(cx.listener(|this, ix: &usize, _, cx| this.set_clean(*ix == 0, cx)))
            .into_any_element()
    }

    /// A clean update in one card, in place of the per-file choices.
    fn clean_card(&self, plan: &UpdatePlan, cx: &mut Context<Self>) -> AnyElement {
        let server = self.server.is_some();
        let to = if server { "the server pack".to_string() } else { plan.file.display_name.clone() };
        let replaced = self.take.len();
        // "A mod … comes" / "3 mods … come".
        let count = |n: usize, one: &str, many: &str, verb1: &str, verbn: &str| {
            if n == 1 { format!("{one} {verb1}") } else { format!("{n} {many} {verbn}") }
        };
        let mut what = vec![format!("Every pack mod and pack file becomes {to}'s.")];
        if replaced > 0 {
            what.push(format!("{} the pack's copy.", count(replaced, "A file that differs", "files that differ", "takes", "take")));
        }
        let off = plan.off.len() + plan.still_off.len();
        if off > 0 {
            what.push(format!("{} back on.", count(off, "A mod you turned off", "mods you turned off", "comes", "come")));
        }
        if !plan.removed.is_empty() {
            what.push(format!("{} back.", count(plan.removed.len(), "A pack mod you removed", "pack mods you removed", "comes", "come")));
        }
        if !plan.updated.is_empty() {
            what.push(format!("{} the pack's version.", count(plan.updated.len(), "A mod you updated", "mods you updated", "takes", "take")));
        }
        if let Some(n) = self.server.as_ref().and_then(|t| t.splan.as_ref()).map(|p| p.kept_versions.len()).filter(|n| *n > 0) {
            what.push(format!("{} the pack's.", count(n, "A mod on another version", "mods on other versions", "takes", "take")));
        }
        if !plan.needed.is_empty() {
            what.push(format!("{}, though a mod you added needs it.", count(plan.needed.len(), "A mod the pack drops", "mods the pack drops", "goes", "go")));
        }
        let yours = plan.your_mods.len();
        let stays = if server {
            "Stays: the server's own mods and their files, worlds, server.properties.".to_string()
        } else if yours > 0 {
            let its = if yours == 1 { "its" } else { "their" };
            format!("Stays: {} you added and {its} files, worlds, screenshots, options.txt, servers.", hopper::packdiff::added_phrase(&plan.your_mods))
        } else {
            "Stays: worlds, screenshots, options.txt, servers.".to_string()
        };
        let theme = cx.theme();
        let (primary, radius) = (theme.primary, theme.radius);
        v_flex()
            .gap_1p5()
            .px_3()
            .py_2p5()
            .rounded(radius)
            .border_1()
            .border_color(primary.opacity(widgets::alpha::LINE))
            .bg(primary.opacity(0.04))
            .child(div().text_sm().font_semibold().child("Clean update, like the CurseForge app"))
            .child(div().text_sm().child(what.join(" ")))
            .child(div().text_sm().child(stays))
            .child(widgets::fine_print(
                if server {
                    "Anything replaced can be undone from History. Pick Keep my changes to keep the server's edits."
                } else {
                    "Anything replaced can be undone from History. Pick Keep my changes to keep your edits."
                },
                cx,
            ))
            .into_any_element()
    }

    /// Switches between the quick update and comparing with your changes,
    /// and plans again.
    fn set_compare(&mut self, on: bool, cx: &mut Context<Self>) {
        self.compare = on;
        self.section = None;
        self.open.clear();
        self.diffs.clear();
        if self.server.is_some() {
            if let Some(old) = self.server.as_mut().and_then(|t| t.job.take()) {
                server_reviews(|m| m.remove(&old));
                self.store.read(cx).jobs().cancel(old);
            }
            self.plan_server(cx);
        } else if let Some(f) = self.file.clone() {
            self.plan = None;
            self.plan(f, cx);
        }
        cx.notify();
    }

    fn plan(&mut self, file: cf::File, cx: &mut Context<Self>) {
        let Some(inst) = self.store.read(cx).instance(&self.root).cloned() else {
            return;
        };
        let compare = self.compare;
        let job = self
            .store
            .read(cx)
            .jobs()
            .start(format!("Comparing {} with {}", inst.name, file.display_name));
        self.plan_job = Some(job.id());
        self.redraw_while(job.id(), cx);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let r = hopper::packdiff::plan(&inst, &file, compare, &job);
                    job.finish(&r.as_ref().map(|_| ()).map_err(|e| anyhow::anyhow!("{e:#}")));
                    if let Ok(p) = &r {
                        // Kept even if the dialog closes meanwhile: the
                        // task reopens it.
                        if let Ok(mut g) = REVIEWS.lock() {
                            g.get_or_insert_with(HashMap::new)
                                .insert(job.id(), (inst.root.clone(), file.clone(), Ok(p.clone())));
                        }
                        job.detail("Ready to review: click to open");
                    }
                    r.map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                if let Ok(p) = &r {
                    // Another mode was picked meanwhile: its plan is coming.
                    if p.compared != this.compare {
                        return;
                    }
                    this.loaded(p, cx);
                }
                this.plan = Some(r);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Server mode: looks up the pack versions (first time), then compares
    /// the picked one's server pack with the server.
    fn plan_server(&mut self, cx: &mut Context<Self>) {
        let panels: Vec<_> = self.store.read(cx).settings().hopper_panels_on().cloned().collect();
        let compare = self.compare;
        let Some(t) = self.server.as_mut() else { return };
        t.splan = None;
        t.via = None;
        t.status = None;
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
                Ok::<_, anyhow::Error>((targets, p, server))
            })();
            job.finish(&r.as_ref().map(|_| ()).map_err(|e| anyhow::anyhow!("{e:#}")));
            match r {
                Ok(r) => {
                    server_reviews(|m| m.get_mut(&id).map(|e| e.1 = Some(Ok(r))));
                    job.detail("Ready to review: click to open");
                }
                // A failed job isn't reopened; the open dialog shows why.
                Err(e) => {
                    server_reviews(|m| m.get_mut(&id).map(|e2| e2.1 = Some(Err(format!("{e:#}")))));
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

    /// Server mode: the footer's close label and its "Update server"
    /// button, which fills with the download, then the update, as they run.
    fn server_footer(&self, cx: &App) -> (&'static str, AnyElement) {
        let Some(t) = self.server.as_ref() else {
            return ("Cancel", div().into_any_element());
        };
        let icon = IconName::ServerCog;
        if let Some(id) = t.apply {
            let j = self.store.read(cx).job_state(id);
            return ("Close", job_button("supd-go", icon, j.as_ref(), "Server updated", cx));
        }
        if t.splan.is_some() {
            return ("Cancel", go_button("supd-go", icon, "Update server").into_any_element());
        }
        let (detail, p) = t.status.clone().unwrap_or_else(|| ("Finding the server pack".into(), None));
        ("Cancel", busy_button("supd-go", icon, widgets::job_label(&detail, p), p, cx))
    }

    /// Instance mode: the same, for "Update" (or "Reinstall").
    fn instance_footer(&self, cx: &App) -> (&'static str, AnyElement) {
        let (icon, go) = if self.reinstall {
            (IconName::RotateCcw, "Reinstall")
        } else if self.clean_all && self.server.is_none() {
            (IconName::Download, "Update for everyone")
        } else {
            (IconName::Download, "Update")
        };
        let jobs = |id| self.store.read(cx).job_state(id);
        match &self.plan {
            Some(Ok(_)) => ("Cancel", go_button("upd-go", icon, go).into_any_element()),
            Some(Err(_)) => ("Cancel", go_button("upd-go", icon, go).disabled(true).into_any_element()),
            None => {
                let j = self.plan_job.and_then(jobs).filter(|j| !j.done);
                let (label, p) = j.map_or(("Comparing".into(), None), |j| (widgets::job_label(&j.busy_detail(), j.progress), j.progress));
                ("Cancel", busy_button("upd-go", icon, label, p, cx))
            }
        }
    }

    fn take_result(&mut self, id: u64, r: ServerResult) {
        match r {
            Ok((targets, p, on)) => {
                self.from = p.base.clone().unwrap_or_else(|| "this server".into());
                self.plan = Some(Ok(p.plan.clone()));
                if let Some(t) = self.server.as_mut() {
                    t.targets = targets;
                    t.splan = Some(p);
                    t.via = (on.root != t.server.root).then_some(on);
                    t.status = None;
                }
            }
            Err(e) => {
                server_reviews(|m| m.remove(&id));
                self.plan = Some(Err(e));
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

    /// Starts the update in the background and closes the dialog, as for
    /// an instance: Tasks and a toast at the end follow it. A dialog opened
    /// again while it runs shows its progress.
    fn apply_server(view: &Entity<Self>, cx: &mut App) -> bool {
        let v = view.read(cx);
        let Some(t) = &v.server else { return false };
        // Already started: the button only closes once it's done.
        if let Some(id) = t.apply {
            return v.store.read(cx).job_state(id).is_none_or(|j| j.done);
        }
        let Some(p) = t.splan.clone() else { return false };
        let shown = t.clone();
        if let Some(id) = t.job {
            server_reviews(|m| m.remove(&id));
        }
        // Applied where it was compared.
        let server = t.via.clone().unwrap_or_else(|| t.server.clone());
        // Through the web panel's own instance there's no client to carry from.
        let paired = t.inst.root != t.server.root;
        let client = paired.then(|| t.inst.clone());
        let picks = hopper::server_pack_update::Picks {
            take: v.take.clone(),
            keep: v.keep_needed.clone(),
            reset_versions: v.reset_versions,
            carry: if paired { hopper::server_pack_update::carry_for(&t.inst.root, p.pack.id) } else { Vec::new() },
        };
        let again = Retry {
            take: v.take.clone(),
            keep_needed: v.keep_needed.clone(),
            reset_versions: v.reset_versions,
            job: 0,
            error: String::new(),
        };
        let s = v.store.read(cx);
        let host = s.settings().server_host.clone();
        let anyway = s.settings().sync_anyway.clone();
        let java = hopper::launch::installer_java(std::path::Path::new(&s.settings().launcher_dir));
        let panel = hopper::panel::for_server(s.settings(), &server);
        let (shown_root, to_v) = (shown.server.root.clone(), hopper::undo::version_of(&p.plan.file.file_name));
        let failed = ServerTarget { apply: None, ..shown.clone() };
        let id = s.spawn_job_id(format!("{} → {}", server.name, p.plan.file.display_name), move |job| {
            job.announce();
            let to = hopper::undo::version_of(&p.plan.file.file_name);
            job.toast(
                hopper::jobs::pack_done_title(&server.name, &to, p.from_file_id, p.plan.file.id),
                format!("{} didn't update", server.name),
            );
            let r = hopper::server_pack_update::apply(&server, &p, &picks, &host, &java, panel.as_deref(), job);
            applying(|m| m.remove(&job.id()));
            let r = match r {
                Ok(r) => {
                    retries(|m| m.remove(&failed.server.root));
                    r
                }
                // The same plan and picks wait for the next try.
                Err(e) => {
                    let error = format!("{e:#}");
                    let retry = Some(Retry { job: job.id(), error, ..again });
                    retries(|m| m.insert(failed.server.root.clone(), ServerTarget { retry, ..failed }));
                    return Err(e);
                }
            };
            job.detail(r.summary());
            job.toast_body(format!("{}.", r.summary().trim_end_matches('.')), None);
            if let Some(b) = &r.backups {
                job.note(format!("Replaced and removed files: {}", b.display()));
            }
            match r.picks_note() {
                Some(n) => job.note(n),
                // An older Hopper Server leaves them out.
                None if !picks.carry.is_empty() => job.note(format!(
                    "Your picks for the server's files weren't sent: {} needs a newer Hopper Server. Server sync › Configs can send them.",
                    server.name
                )),
                None => {}
            }
            let Some(inst) = client else { return Ok(crate::store::Msg::ServersChanged) };
            // Server packs can ship older jars than the pack itself.
            if let (Ok((mine, _)), Ok(theirs)) = (hopper::rigsync::client_mods(&inst, &anyway), hopper::rigsync::server_mods_with_off(&server)) {
                let behind = hopper::rigsync::diff_mods(&mine, &theirs).iter().filter(|d| d.status == hopper::model::DiffStatus::ClientNewer).count();
                if let Some(n) = hopper::server_pack_update::behind_note(behind) {
                    job.note(n);
                }
            }
            // Server packs often leave out global datapacks and the
            // configs of mods new to the pack.
            if let Ok(jars) = hopper::rigsync::server_mods(&server) {
                let mods: Vec<(String, String)> = jars
                    .into_iter()
                    .filter(|m| m.side != "client" && !m.mod_id.is_empty())
                    .map(|m| (m.mod_id, m.mod_name))
                    .collect();
                let d = hopper::configdiff::drift(&inst.root, &server.root, &mods);
                if !d.is_empty() {
                    job.note(format!(
                        "Still different from your instance: {}. Review them in Server sync.",
                        d.summary()
                    ));
                }
            }
            Ok(crate::store::Msg::ServersChanged)
        });
        s.note_pack_job(&shown_root, id, to_v);
        applying(|m| m.insert(id, ServerTarget { apply: Some(id), ..shown }));
        view.update(cx, |v, cx| {
            if let Some(t) = v.server.as_mut() {
                t.apply = Some(id);
            }
            v.follow_apply(cx);
        });
        true
    }

    /// Server mode: redraws while the update runs.
    fn follow_apply(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.server.as_ref().and_then(|t| t.apply) {
            self.redraw_while(id, cx);
        }
    }

    /// Redraws while job `id` runs, so the footer button shows its progress.
    fn redraw_while(&mut self, id: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let done = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.store.read(cx).job_state(id).is_none_or(|j| j.done)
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

    /// Server mode: the version choice, loader change and caveats.
    fn server_notes(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.server.as_ref()?;
        let theme = cx.theme();
        let warn = |text: String| {
            h_flex()
                .items_start()
                .gap_2()
                .text_sm()
                .text_color(theme.warning)
                .child(Icon::new(IconName::TriangleAlert).small().flex_none().mt_1())
                .child(div().flex_1().min_w_0().child(text))
        };
        let inst_file = t.inst.pack.as_ref().map_or(0, |p| p.file_id);
        let mut c = v_flex().gap_2();
        if let Some(r) = &t.retry {
            c = c.child(warn(format!(
                "The last try didn't finish. Your picks are as you left them; Update server tries the same update again. What went wrong: {}.",
                r.error.trim_end_matches('.')
            )));
        }
        if t.targets.len() > 1 {
            let labels: Vec<String> = t
                .targets
                .iter()
                .map(|f| {
                    let whose = if f.id == inst_file { "your instance" } else { "latest" };
                    format!("{} ({whose})", f.display_name)
                })
                .collect();
            c = c.child(
                h_flex()
                    .gap_3()
                    .child(div().text_sm().child("Pack version"))
                    .child(
                        widgets::Segmented::new("server-target")
                            .xsmall()
                            .selected_index(t.pick)
                            .children(labels.into_iter().map(|l| widgets::SegItem::new().label(l)))
                            .on_click(cx.listener(|this, ix: &usize, _, cx| this.pick_target(*ix, cx))),
                    ),
            );
        }
        if let Some(f) = t.targets.get(t.pick).filter(|f| f.id != inst_file) {
            c = c.child(warn(format!(
                "Your instance is on another pack version. Players need {} to join: update the instance too.",
                f.display_name
            )));
        }
        if let Some(p) = &t.splan {
            if let Some((from, to)) = &p.loader {
                c = c.child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(Icon::new(IconName::ServerCog).small().text_color(theme.info))
                        .child(format!("NeoForge {from} → {to}: installed on the server, run.bat pointed at it.")),
                );
            }
            if let Some(n) = &p.mods_note {
                c = c.child(warn(n.clone()));
            }
            if p.plan.base_known && p.base_assumed {
                let base = p.base.clone().unwrap_or_default();
                c = c.child(
                    widgets::caption(
                        format!("No record of the server pack this server came from, so it's compared with {base} (your instance's version)."),
                        cx,
                    )
                    .text_xs(),
                );
            }
        }
        Some(c.into_any_element())
    }

    /// The plan's default picks for the files that differ, kept to tell
    /// "Suggested" apart from picks made by hand.
    fn set_defaults(&mut self, p: &UpdatePlan) {
        self.take = p.default_take();
        self.both = p.default_both();
        self.default_take = self.take.clone();
        self.default_both = self.both.clone();
    }

    /// Mine (0), the pack's (1) or both (2) for `rel`, as picked now.
    fn pick_of(&self, rel: &str) -> usize {
        if self.both.contains(rel) { 2 } else { usize::from(self.take.contains(rel)) }
    }

    /// What `p` picks for `rel`.
    fn pick_for(&self, quick: bool, rel: &str, p: Pick) -> usize {
        match p {
            Pick::Mine => 0,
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
            self.set_pick(r, v);
        }
        cx.notify();
    }

    /// "Keep my changes": the files that differ in two sections, game and
    /// mod settings, and pack content folded into folders. A quick update
    /// offers to compare first; compared, only the files you changed ask
    /// and the files only the pack changed fold into one line.
    fn choice_card(&self, plan: &UpdatePlan, cx: &mut Context<Self>) -> Option<AnyElement> {
        use hopper::packsections::{self as ps, Sections};
        let sections = Sections::of(plan);
        let content: Vec<String> = sections.content_rels().cloned().collect();
        let n = sections.settings.len() + content.len();
        let server = self.server.is_some();
        let quick = !plan.base_known;
        // A server with no old server pack to compare with: comparing would
        // change nothing.
        let has_base = self
            .server
            .as_ref()
            .is_none_or(|t| t.splan.as_ref().is_some_and(|p| p.base.is_some()));
        let can_compare = quick && !plan.compared && !self.reinstall && has_base;
        if n == 0 && !plan.compared {
            return None;
        }
        let tag = if server { "the server pack".to_string() } else { ps::version_tag(&plan.file.file_name, &plan.file.display_name) };
        let theirs = if server { "the server pack's".to_string() } else { format!("{tag}'s") };
        let theme = cx.theme();
        let (warning, muted, border, radius) = (theme.warning, theme.muted_foreground, theme.border, theme.radius);
        let surface = theme.muted.opacity(widgets::alpha::HOVER);
        let files = |n: usize| if n == 1 { "file" } else { "files" };

        // The top: what differs and why compare (quick), or how it split up.
        let top: AnyElement = if quick {
            let title = if n == 0 {
                "Compared with your changes: none clash with the pack's".to_string()
            } else if server {
                format!("{n} server {} differ from the server pack", files(n))
            } else {
                format!("{n} {} differ from {tag}", files(n))
            };
            let why = can_compare.then(|| {
                if server {
                    "Want only the files edited on the server? Hopper reads the old server pack's file list to compare (no full download).".to_string()
                } else {
                    format!(
                        "Want only the files you edited yourself? Hopper downloads {} to compare, then can also keep your settings inside the pack's new files.",
                        ps::version_tag(&self.from, &self.from)
                    )
                }
            });
            h_flex()
                .gap_3()
                .px_3()
                .py_2p5()
                .rounded(radius)
                .bg(surface)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_semibold().child(title))
                        .children(why.map(|w| widgets::fine_print(w, cx))),
                )
                .when(can_compare, |c| {
                    c.child(
                        Button::new("compare-changes")
                            .small()
                            .outline()
                            .icon(IconName::GitCompare)
                            .label("Compare with my changes")
                            .flex_none()
                            .on_click(cx.listener(|this, _, _, cx| this.set_compare(true, cx))),
                    )
                })
                .into_any_element()
        } else {
            let only = plan.count(FileAction::Update);
            let tile = |v: usize, what: String, cx: &App| {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .px_3()
                    .py_2()
                    .rounded(radius)
                    .bg(surface)
                    .child(div().text_xl().font_bold().child(v.to_string()))
                    .child(widgets::fine_print(what, cx))
            };
            let yours = if server { "changed on the server · you pick" } else { "you changed · you pick" };
            h_flex()
                .gap_2()
                .items_stretch()
                .child(tile(n, format!("{} {yours}", files(n)), cx))
                .child(tile(only, "only the pack changed · they update".into(), cx))
                .child(tile(plan.mods.len(), if plan.mods.len() == 1 { "mod updates" } else { "mods update" }.into(), cx))
                .into_any_element()
        };

        // Game and mod settings: open, one pick for the section.
        let mine_all = if server { "Keep the server's" } else { "Keep all mine" };
        let picks: Vec<(Pick, &'static str)> = if quick {
            vec![(Pick::Mine, mine_all), (Pick::Pack, "Pack's")]
        } else {
            vec![(Pick::Suggested, "Suggested"), (Pick::Mine, mine_all), (Pick::Pack, "Pack's")]
        };
        let settings_part = (!sections.settings.is_empty()).then(|| {
            let rels = std::rc::Rc::new(sections.settings.clone());
            let kinds: Vec<Pick> = picks.iter().map(|(p, _)| *p).collect();
            let selected = self.picked(quick, &rels, &kinds);
            let (title, note) = match (quick, server) {
                (true, false) => ("Game & mod settings", Some(format!("Yours and {theirs} differ"))),
                (true, true) => ("Server settings", Some("The server's and the server pack's differ".to_string())),
                (false, false) => ("Settings you changed", None),
                (false, true) => ("Settings changed on the server", None),
            };
            let r2 = rels.clone();
            let seg = widgets::Segmented::new("settings-pick")
                .xsmall()
                .when_some(selected, |s, i| s.selected_index(i))
                .children(picks.iter().map(|(_, l)| widgets::SegItem::new().label(*l)))
                .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                    if let Some(p) = kinds.get(*ix) {
                        this.pick_all(&r2, *p, cx);
                    }
                }));
            v_flex()
                .gap_1()
                .child(Self::section_head(title, rels.len(), note, Some(seg), cx))
                .child(self.conflicts("settings", (*rels).clone(), RowCtx::Settings, cx))
        });

        // Pack content: folders before comparing, the files you edited after.
        let content_part = (!content.is_empty()).then(|| {
            if quick {
                v_flex()
                    .gap_1()
                    .child(Self::section_head(
                        "Pack content",
                        content.len(),
                        Some(format!("Quests, scripts and default configs that differ from {tag}'s")),
                        None,
                        cx,
                    ))
                    .children(sections.content.iter().map(|g| {
                        let open = self.open.contains(&Group::Folder(g.folder));
                        v_flex()
                            .child(self.folder_row(g, quick, cx))
                            .when(open, |c| c.child(div().pl(rems(1.5)).child(self.conflicts(g.key, g.rels.clone(), RowCtx::InGroup, cx))))
                    }))
            } else {
                v_flex()
                    .gap_1()
                    .child(Self::section_head(
                        if server { "Pack content edited on the server" } else { "Pack content you edited" },
                        content.len(),
                        Some("The pack changed these too".into()),
                        None,
                        cx,
                    ))
                    .child(self.conflicts("content", content.clone(), RowCtx::Loose, cx))
            }
        });

        // Compared: the files only the pack changed, in one line.
        let pack_only = (!quick).then(|| ps::pack_only(plan)).filter(|g| !g.is_empty()).map(|groups| {
            let m: usize = groups.iter().map(|g| g.rels.len()).sum();
            let open = self.open.contains(&Group::PackOnly);
            let rels: Vec<String> = groups.iter().flat_map(|g| g.rels.iter().cloned()).collect();
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .id("pack-only")
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(radius)
                        .border_1()
                        .border_color(border)
                        .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).small().text_color(muted))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().child(format!("{m} {} only the pack changed", files(m))))
                                .child(widgets::fine_print(format!("{}. They take {theirs} copy.", ps::breakdown(&groups)), cx)),
                        )
                        .child(
                            Button::new("pack-only-show")
                                .xsmall()
                                .ghost()
                                .label(if open { "Hide" } else { "Show" })
                                .on_click(cx.listener(|this, _, _, cx| this.toggle(Group::PackOnly, cx))),
                        ),
                )
                .when(open, |c| c.child(self.plain_rows(rels, cx)))
        });

        let card = v_flex()
            .gap_4()
            .child(top)
            .when(plan.compared, |c| {
                c.child(
                    h_flex().child(div().flex_1()).child(
                        Button::new("back-quick")
                            .xsmall()
                            .ghost()
                            .label("Back to the quick update")
                            .on_click(cx.listener(|this, _, _, cx| this.set_compare(false, cx))),
                    ),
                )
            })
            .when(plan.compared && !plan.base_known && !self.reinstall, |c| {
                c.child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(warning)
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        .child(if server {
                            "No record of the server pack this server came from, so your edits can't be told from the pack's."
                        } else {
                            "The version you have couldn't be downloaded, so your edits can't be told from the pack's."
                        }),
                )
            })
            .children(settings_part)
            .children(content_part)
            .children(pack_only);
        Some(card.into_any_element())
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

    /// One folder of pack content: its files folded, with one pick for all
    /// of them (none picked while they differ).
    fn folder_row(&self, g: &hopper::packsections::FolderGroup, quick: bool, cx: &mut Context<Self>) -> AnyElement {
        use hopper::packsections::Folder;
        let folder = g.folder;
        let open = self.open.contains(&Group::Folder(folder));
        let rels = std::rc::Rc::new(g.rels.clone());
        let picked = self.picked(quick, &rels, &[Pick::Mine, Pick::Pack]);
        let mine = rels.iter().filter(|r| self.pick_of(r) == 0).count();
        let count = hopper::words::count(rels.len(), "file");
        let count = if picked.is_none() && mine > 0 { format!("{count} · {mine} mine") } else { count };
        // Quests and scripts show their mod's icon; other folders a folder.
        let owner = match folder {
            Folder::Other | Folder::DefaultConfigs => None,
            _ => match &self.plan {
                Some(Ok(p)) => rels.first().and_then(|r| p.owners.get(r).cloned()),
                _ => None,
            },
        };
        let icon = match owner {
            Some(o) => self.owner_icon(&format!("folder:{}", g.key), Some(o), cx),
            None => div()
                .size(rems(1.25))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::Folder).small())
                .into_any_element(),
        };
        let view = cx.entity();
        let set = {
            let rels = rels.clone();
            std::rc::Rc::new(move |v: usize, _: &mut Window, cx: &mut App| {
                let rels = rels.clone();
                view.update(cx, |this, cx| this.pick_all(&rels, if v == 1 { Pick::Pack } else { Pick::Mine }, cx))
            })
        };
        let paint = &self.paint;
        let opt = |ix: usize, label: &'static str| {
            let set = set.clone();
            crate::drag_pick::paint_option(widgets::SegItem::new().label(label), paint, "conflicts", ix, move |v, w, cx| set(v, w, cx))
        };
        let row_set = set.clone();
        let muted = cx.theme().muted_foreground;
        let mine_label = if self.server.is_some() { "Server's" } else { "Mine" };
        let r2 = rels.clone();
        crate::drag_pick::paint_row(h_flex().id(SharedString::from(format!("folder-row:{}", g.key))), paint, "conflicts", move |v, w, cx| row_set(v, w, cx))
            .hover(|s| widgets::row_hover(s, cx))
            .gap_2()
            .py_0p5()
            .child(
                h_flex()
                    .id(SharedString::from(format!("folder-open:{}", g.key)))
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .clickable(cx)
                    .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).small().text_color(muted).flex_none())
                    .child(icon)
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(g.label))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(Group::Folder(folder), cx))),
            )
            .child(div().flex_none().text_xs().text_color(muted).child(count))
            .child(
                widgets::Segmented::new(SharedString::from(format!("folder-pick:{}", g.key)))
                    .xsmall()
                    .when_some(picked, |s, i| s.selected_index(i))
                    .child(opt(0, mine_label))
                    .child(opt(1, "Pack's"))
                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                        this.pick_all(&r2, if *ix == 1 { Pick::Pack } else { Pick::Mine }, cx)
                    })),
            )
            .into_any_element()
    }

    /// Files listed without a pick (the ones only the pack changed): their
    /// name and path, built only while in view.
    fn plain_rows(&self, rels: Vec<String>, cx: &mut Context<Self>) -> AnyElement {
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
            ))
            .into_any_element()
    }

    /// The footer's "After update" line: how the files that differ end up.
    fn after_update(&self) -> Option<String> {
        if self.clean || self.server.as_ref().is_some_and(|t| t.apply.is_some()) {
            return None;
        }
        let Some(Ok(p)) = &self.plan else { return None };
        let (mut mine, mut pack, mut both) = (0, 0, 0);
        for f in p.conflicts() {
            match self.pick_of(&f.rel) {
                0 => mine += 1,
                1 => pack += 1,
                _ => both += 1,
            }
        }
        (mine + pack + both > 0).then(|| hopper::packsections::after_line(mine, pack, both, self.server.is_some()))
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
        let d = match &self.plan {
            Some(Ok(p)) => p.diff(&self.root, &rel).unwrap_or(None),
            _ => None,
        };
        self.diffs.insert(rel, d);
        cx.notify();
    }

    /// Starts the update in the background and closes the dialog: Tasks,
    /// the instance's row and a toast at the end follow it.
    fn apply(view: &Entity<Self>, cx: &mut App) -> bool {
        let v = view.read(cx);
        let Some(Ok(plan)) = &v.plan else {
            return false;
        };
        let overrides = if v.clean {
            plan.clean_decisions()
        } else {
            let mut o = plan.decisions_with(&v.take, &v.turn_on);
            plan.apply_both(&mut o, &v.both);
            o.keep_dropped = v.keep_needed.clone();
            o
        };
        let (store, root, file) = (v.store.clone(), v.root.clone(), plan.file.clone());
        let backup = v.backup_worlds;
        let clean = v.clean;
        let mode = v.pack_mode();
        // What this update decides, so every friend ends with the same files
        // (read now, while a kept file is still the player's copy).
        let picks = (!clean && store.read(cx).is_sync_copy(&root)).then(|| (plan.clone(), root.clone(), overrides.clone()));
        // The done toast says how many of the player's edits stayed, as
        // the summary's "pack files you changed: kept" counted them.
        let kept = if v.clean { 0 } else { v.edited_kept(plan) };
        let kept = match kept {
            0 => String::new(),
            1 => "1 of your edits was kept.".to_string(),
            n => format!("{n} of your edits were kept."),
        };
        if let Ok(mut g) = REVIEWS.lock()
            && let Some(m) = g.as_mut()
        {
            m.retain(|_, (r, _, _)| *r != root);
        }
        // No automatic snapshot: backups are the user's to make. Replaced
        // files still go to .hopper-backups.
        // The update runs in the background: Tasks, the instance's row and
        // a toast at the end follow it, so the dialog closes now.
        // Comparing a big pack's kept files takes a moment: not in the window.
        cx.spawn(async move |cx| {
            let picks = match picks {
                Some((plan, root, o)) => cx.background_spawn(async move { plan.picks(&root, &o) }).await,
                None => Default::default(),
            };
            store.update(cx, |s, cx| {
                if s.is_sync_copy(&root) {
                    s.sync_note_pack_mode(&root, mode, picks);
                }
                s.update_pack(&root, file, Some(overrides), backup, kept);
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Pack files the player edited that the update keeps (their copy, a
    /// file the pack dropped, or a conflict settled their way).
    fn edited_kept(&self, plan: &UpdatePlan) -> usize {
        plan.files
            .iter()
            .filter(|f| match f.action {
                FileAction::KeepYours | FileAction::KeepDropped => true,
                FileAction::Conflict => !self.take.contains(&f.rel),
                _ => false,
            })
            .count()
    }

    /// Opens a summary line's list (closing any other), or closes it.
    fn toggle_section(&mut self, s: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = if self.section == Some(s) { None } else { Some(s) };
        self.filter = 0;
        self.folders.clear();
        if !self.query.is_empty() {
            self.query.clear();
            self.search.update(cx, |i, cx| i.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Filter tabs and the search box over an open list.
    fn list_tools(&self, id: &'static str, tabs: Vec<(SharedString, Option<usize>)>, cx: &mut Context<Self>) -> Div {
        h_flex()
            .gap_2()
            .when(tabs.len() > 1, |r| {
                let filter = self.filter;
                r.child(widgets::underline_tabs(
                    id,
                    tabs,
                    filter,
                    cx.listener(|this, ix: &usize, _, cx| {
                        this.filter = *ix;
                        cx.notify();
                    }),
                    cx,
                ))
            })
            .child(div().flex_1())
            .child(
                div()
                    .w(rems(13.))
                    // Enter in the box would take the dialog's Update.
                    .on_action(|_: &gpui_kit::component::dialog::Confirm, _, _| {})
                    .child(widgets::search_input(&self.search).small().cleanable(true)),
            )
    }

    fn matches(&self, text: &str) -> bool {
        self.query.is_empty() || text.to_lowercase().contains(&self.query)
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

    /// Files grouped by their top folder, folders closed until clicked
    /// (open while searching). Each row: (path, chip, has a diff).
    fn file_tree(&self, id: &str, rows: Vec<(String, Option<(&'static str, Hsla)>, bool)>, cx: &mut Context<Self>) -> AnyElement {
        let mut by: std::collections::BTreeMap<String, Vec<(String, Option<(&'static str, Hsla)>, bool)>> =
            std::collections::BTreeMap::new();
        for r in rows.into_iter().filter(|r| self.matches(&r.0)) {
            let top = match r.0.split_once('/') {
                Some((t, _)) => format!("{t}/"),
                None => "other".to_string(),
            };
            by.entry(top).or_default().push(r);
        }
        if by.is_empty() {
            return widgets::caption(if self.query.is_empty() { "Nothing here." } else { "No match." }, cx)
                .text_xs()
                .into_any_element();
        }
        let theme = cx.theme();
        let (muted, primary, border) = (theme.muted_foreground, theme.primary, theme.border);
        let searching = !self.query.is_empty();
        let mut out = v_flex().rounded(theme.radius).border_1().border_color(border);
        for (folder, rows) in by {
            let open = searching || self.folders.contains(&folder);
            // "1,412 replaced · 640 new", or "6 files" without chips.
            let mut counts: Vec<(&'static str, usize)> = Vec::new();
            for r in &rows {
                let l = r.1.map_or("files", |c| c.0);
                match counts.iter_mut().find(|c| c.0 == l) {
                    Some(c) => c.1 += 1,
                    None => counts.push((l, 1)),
                }
            }
            let counts = counts
                .iter()
                .map(|(l, n)| match *l {
                    "files" if *n == 1 => "1 file".to_string(),
                    l => format!("{n} {}", l.to_lowercase()),
                })
                .collect::<Vec<_>>()
                .join(" · ");
            let f2 = folder.clone();
            out = out.child(
                h_flex()
                    .id(SharedString::from(format!("{id}-fold-{folder}")))
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_sm()
                    .border_b_1()
                    .border_color(border)
                    .clickable(cx)
                    .hover(move |s| s.text_color(crate::theme::ink(primary)))
                    .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(muted))
                    .child(div().flex_1().min_w_0().font_semibold().child(folder.clone()))
                    .child(div().text_xs().text_color(muted).child(counts))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.folders.remove(&f2) {
                            this.folders.insert(f2.clone());
                        }
                        cx.notify();
                    })),
            );
            if !open {
                continue;
            }
            let more = rows.len().saturating_sub(LIST_CAP);
            let mut rows = rows;
            rows.truncate(LIST_CAP);
            // Only the rows in view are built (a big folder has hundreds).
            let kinds: Vec<lazy_rows::Kind> = rows
                .iter()
                .enumerate()
                .map(|(i, (rel, chip, diffable))| {
                    if self.diffs.contains_key(rel) { lazy_rows::kind(i) } else { u32::from(*diffable) * 2 + u32::from(chip.is_some()) }
                })
                .collect();
            let (rows, id2, f2) = (std::rc::Rc::new(rows), id.to_string(), folder.clone());
            out = out.child(lazy_rows::lazy_rows(
                std::rc::Rc::new(kinds),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    rows[range].iter().map(|r| this.file_row(&id2, &f2, r, cx)).collect()
                }),
            ).keyed(format!("{id}/{folder}")));
            if more > 0 {
                out = out.child(
                    widgets::caption(format!("…{more} more in {folder}: search to narrow"), cx)
                        .text_xs()
                        .pl_6()
                        .py_1(),
                );
            }
        }
        out.into_any_element()
    }

    /// One file of [`Self::file_tree`]: its path under `folder`, its chip,
    /// "Changes" when it has a diff, and the diff when open.
    fn file_row(&self, id: &str, folder: &str, row: &(String, Option<(&'static str, Hsla)>, bool), cx: &mut Context<Self>) -> AnyElement {
        let (rel, chip, diffable) = row;
        let border = cx.theme().border;
        let diff = self.diffs.get(rel).cloned();
        let r1 = rel.clone();
        v_flex()
            .child(
                h_flex()
                    .id(SharedString::from(format!("frow:{rel}")))
                    .hover(|s| widgets::row_hover(s, cx))
                    .gap_2()
                    .pl_6()
                    .pr_2()
                    .py_0p5()
                    .border_b_1()
                    .border_color(border.opacity(0.5))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .truncate()
                            .child(rel.strip_prefix(folder).unwrap_or(rel).to_string()),
                    )
                    .children(chip.map(|(l, c)| widgets::chip(c).xsmall().child(l)))
                    .when(*diffable, |r| {
                        r.child(
                            h_flex().w(rems(6.5)).flex_none().justify_end().child(
                                Button::new(SharedString::from(format!("{id}-diff:{rel}")))
                                    .xsmall()
                                    .ghost()
                                    .label(if diff.is_some() { "Hide changes" } else { "Changes" })
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_diff(r1.clone(), cx))),
                            ),
                        )
                    }),
            )
            .when_some(diff, |c, d| c.child(Self::diff_block(d, cx).mx_2()))
            .into_any_element()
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
            .filter(|(m, _, d)| self.matches(&m.name) || self.matches(d))
            .collect();
        if rows.is_empty() {
            return widgets::caption(if self.query.is_empty() { "Nothing here." } else { "No match." }, cx)
                .text_xs()
                .into_any_element();
        }
        let theme = cx.theme();
        let border = theme.border;
        let more = rows.len().saturating_sub(LIST_CAP);
        let mut rows = rows;
        rows.truncate(LIST_CAP);
        // Only the rows in view are built.
        let kinds = std::rc::Rc::new(vec![0; rows.len()]);
        let (rows, id) = (std::rc::Rc::new(rows), id.to_string());
        v_flex()
            .rounded(theme.radius)
            .border_1()
            .border_color(border)
            .child(lazy_rows::lazy_rows(
                kinds,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    rows[range].iter().map(|r| this.mod_row(&id, r, cx)).collect()
                }),
            ))
            .when(more > 0, |c| {
                c.child(widgets::caption(format!("…{more} more: search to narrow"), cx).text_xs().px_2().py_1())
            })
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

    /// "What changes": mods, pack files and (compared) dropped files, each
    /// a line that opens its list.
    fn changes(&self, plan: &UpdatePlan, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (success, info, danger, warning, primary, muted) =
            (theme.success, theme.info, theme.danger, theme.warning, theme.primary, theme.muted_foreground);
        let count = |a: ModAction| plan.mods.iter().filter(|m| m.action == a).count();
        let (added, updated, dropped) = (count(ModAction::Add), count(ModAction::Update), count(ModAction::Remove));
        let total = added + updated + dropped;
        let open = self.section;
        let mut out = v_flex().gap_0p5().child(div().font_semibold().child("What changes"));

        // Mods.
        let mut body = h_flex().gap_1p5().flex_wrap();
        if total == 0 {
            body = body.child(div().text_color(muted).child("No mod changes"));
        } else {
            body = body.child(format!("{}:", hopper::words::count(total, "mod")));
            for (n, l, c) in [(added, "added", success), (updated, "updated", info), (dropped, "dropped", danger)] {
                if n > 0 {
                    body = body.child(widgets::chip(c).xsmall().child(format!("{n} {l}")));
                }
            }
            if !plan.needed.is_empty() {
                body = body.child(widgets::chip(warning).xsmall().child(format!("⚠ {} needed by yours", plan.needed.len())));
            }
        }
        out = out.child(
            widgets::summary_row("sum-mods", IconName::Package, info, body, (total > 0).then_some(open == Some(Section::Mods)), cx)
                .on_click(cx.listener(move |this, _, w, cx| {
                    if total > 0 {
                        this.toggle_section(Section::Mods, w, cx)
                    }
                })),
        );
        if open == Some(Section::Mods) {
            let needed: HashSet<String> = plan.needed.iter().map(|n| n.file.to_lowercase()).collect();
            let want = match self.filter {
                1 => Some(ModAction::Add),
                2 => Some(ModAction::Update),
                3 => Some(ModAction::Remove),
                _ => None,
            };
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
            let tabs = vec![
                ("All".into(), Some(total)),
                ("Added".into(), Some(added)),
                ("Updated".into(), Some(updated)),
                ("Dropped".into(), Some(dropped)),
            ];
            let needed_cards: Vec<AnyElement> = plan.needed.iter().map(|n| self.needed_card(n, cx)).collect();
            out = out.child(
                widgets::expand_area(cx)
                    .children(needed_cards)
                    .child(self.list_tools("mods-filter", tabs, cx))
                    .child(self.mod_rows("chg", rows.into_iter().map(|r| r.1).collect(), cx))
                    .when(dropped > 0, |c| c.child(widgets::caption("Dropped mods can be undone from History.", cx).text_xs())),
            );
        }

        // Pack files.
        let take = &self.take;
        let written: Vec<&hopper::packdiff::FileChange> = plan
            .files
            .iter()
            .filter(|f| match f.action {
                FileAction::Add | FileAction::Update | FileAction::Merge => true,
                FileAction::Conflict => take.contains(&f.rel),
                _ => false,
            })
            .collect();
        let new_n = written.iter().filter(|f| f.action == FileAction::Add).count();
        let merged_n = written.iter().filter(|f| f.action == FileAction::Merge).count();
        let replaced_n = written.len() - new_n;
        let what = if self.server.is_some() { "server pack files" } else { "pack files" };
        let text = if written.is_empty() {
            format!("No {what} change")
        } else if !plan.base_known {
            format!("{} {what} written: {replaced_n} replaced, {new_n} new", written.len())
        } else if merged_n > 0 {
            format!("{} {what} updated ({new_n} new, {merged_n} merged)", written.len())
        } else {
            format!("{} {what} updated ({new_n} new)", written.len())
        };
        let n_written = written.len();
        out = out.child(
            widgets::summary_row(
                "sum-files",
                IconName::FileText,
                primary,
                div().when(n_written == 0, |d| d.text_color(muted)).child(text),
                (n_written > 0).then_some(open == Some(Section::Files)),
                cx,
            )
            .on_click(cx.listener(move |this, _, w, cx| {
                if n_written > 0 {
                    this.toggle_section(Section::Files, w, cx)
                }
            })),
        );
        if open == Some(Section::Files) {
            let rows: Vec<_> = written
                .iter()
                .filter(|f| match self.filter {
                    1 => f.action != FileAction::Add,
                    2 => f.action == FileAction::Add,
                    _ => true,
                })
                .map(|f| {
                    let chip = match f.action {
                        FileAction::Add => ("New", success),
                        FileAction::Merge => ("Merged", info),
                        _ => ("Replaced", primary),
                    };
                    (f.rel.clone(), Some(chip), f.action != FileAction::Add)
                })
                .collect();
            let tabs = vec![("All".into(), None), ("Replaced".into(), Some(replaced_n)), ("New".into(), Some(new_n))];
            out = out.child(
                widgets::expand_area(cx)
                    .child(self.list_tools("files-filter", tabs, cx))
                    .child(self.file_tree("chg-files", rows, cx))
                    .child(widgets::caption("\"Changes\" shows yours against the pack's.", cx).text_xs()),
            );
        }

        // Compared: files the pack dropped that you never changed.
        let gone: Vec<String> = plan
            .files
            .iter()
            .filter(|f| f.action == FileAction::Remove)
            .map(|f| f.rel.clone())
            .collect();
        if !gone.is_empty() {
            let n = gone.len();
            out = out.child(
                widgets::summary_row(
                    "sum-dropped",
                    IconName::Archive,
                    danger,
                    div().child(format!("{} the pack dropped, unedited: undo from History", hopper::words::count(n, "file"))),
                    Some(open == Some(Section::Dropped)),
                    cx,
                )
                .on_click(cx.listener(|this, _, w, cx| this.toggle_section(Section::Dropped, w, cx))),
            );
            if open == Some(Section::Dropped) {
                let rows = gone.into_iter().map(|r| (r, Some(("Removed", danger)), false)).collect();
                out = out.child(
                    widgets::expand_area(cx)
                        .child(self.list_tools("dropped-filter", Vec::new(), cx))
                        .child(self.file_tree("chg-dropped", rows, cx)),
                );
            }
        }
        out.into_any_element()
    }

    /// "What stays": your mods and files, (compared) the files you edited,
    /// and what an update never touches.
    fn stays(&self, plan: &UpdatePlan, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (success, warning, muted) = (theme.success, theme.warning, theme.muted_foreground);
        let server = self.server.is_some();
        let open = self.section;
        let (m, f) = (plan.your_mods.len(), plan.your_files.len());
        let mut out = v_flex().gap_0p5().child(div().font_semibold().child("What stays"));
        let mut parts = Vec::new();
        if m > 0 {
            parts.push(if server {
                format!("{} not in the server pack", hopper::words::count(m, "mod"))
            } else {
                format!("{} you added", hopper::packdiff::added_kinds(&plan.your_mods))
            });
        }
        if f > 0 {
            parts.push(if server {
                format!("{f} of the server's own files")
            } else {
                format!("{f} of your own files")
            });
        }
        let any = !parts.is_empty();
        out = out.child(
            widgets::summary_row(
                "sum-stays",
                IconName::Check,
                success,
                div().when(!any, |d| d.text_color(muted)).child(if any {
                    parts.join(" · ")
                } else {
                    "Nothing you added, and no files of your own".to_string()
                }),
                any.then_some(open == Some(Section::Stays)),
                cx,
            )
            .on_click(cx.listener(move |this, _, w, cx| {
                if any {
                    this.toggle_section(Section::Stays, w, cx)
                }
            })),
        );
        if open == Some(Section::Stays) {
            let by: HashMap<String, String> = plan.needed.iter().map(|n| (n.by.to_lowercase(), n.name.clone())).collect();
            let mods_tab = if hopper::packdiff::added_packs(&plan.your_mods) { "Your mods and packs" } else { "Your mods" };
            let tabs = vec![(mods_tab.into(), Some(m)), ("Your files".into(), Some(f))];
            let list = if self.filter == 0 {
                let mut rows: Vec<_> = plan
                    .your_mods
                    .iter()
                    .map(|y| {
                        let need = by.get(&y.name.to_lowercase());
                        let detail = match need {
                            Some(d) => format!("⚠ needs {d}, which the pack drops"),
                            None => y.from.clone(),
                        };
                        (need.is_some(), (y.clone(), ("Your mod", if need.is_some() { warning } else { muted }), detail))
                    })
                    .collect();
                rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.0.name.to_lowercase().cmp(&b.1.0.name.to_lowercase())));
                self.mod_rows("stay", rows.into_iter().map(|r| r.1).collect(), cx)
            } else {
                let rows = plan.your_files.iter().map(|r| (r.clone(), None, false)).collect();
                v_flex()
                    .gap_1()
                    .child(self.file_tree("stay-files", rows, cx))
                    .child(
                        widgets::fine_print(
                            "Your scripts and packs, and the settings of mods you added: the pack doesn't ship them, so the update writes next to them, never over them.",
                            cx,
                        ),
                    )
                    .into_any_element()
            };
            out = out.child(widgets::expand_area(cx).child(self.list_tools("stay-tabs", tabs, cx)).child(list));
        }
        if let Some(k) = self.server.as_ref().and_then(|t| t.splan.as_ref()).map(|p| p.kept) {
            // Mods on your versions: the choice card at the top.
            let mut lines = Vec::new();
            if k.left_off > 0 {
                lines.push(format!("{} pack mods the server doesn't have stay off.", k.left_off));
            }
            for l in lines {
                out = out.child(widgets::caption(l, cx).text_xs().pl(rems(1.9)));
            }
        }

        // Compared: files you edited, kept.
        let take = &self.take;
        let edited: Vec<String> = plan
            .files
            .iter()
            .filter(|f| match f.action {
                FileAction::KeepYours | FileAction::KeepDropped => true,
                FileAction::Conflict => !take.contains(&f.rel),
                _ => false,
            })
            .map(|f| f.rel.clone())
            .collect();
        if !edited.is_empty() {
            let n = edited.len();
            let text = if server {
                format!("{n} pack files the server changed: kept")
            } else {
                format!("{n} pack files you changed: kept")
            };
            out = out.child(
                widgets::summary_row("sum-edited", IconName::Check, success, div().child(text), Some(open == Some(Section::Edited)), cx)
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_section(Section::Edited, w, cx))),
            );
            if open == Some(Section::Edited) {
                let rows = edited.into_iter().map(|r| (r, Some(("Changed by you", muted)), true)).collect();
                out = out.child(
                    widgets::expand_area(cx)
                        .child(self.list_tools("edited-filter", Vec::new(), cx))
                        .child(self.file_tree("stay-edited", rows, cx)),
                );
            }
        }
        if plan.mod_made > 0 {
            out = out.child(widgets::summary_row(
                "sum-made",
                IconName::Settings2,
                muted,
                div().text_color(muted).child(format!("{} the pack's mods made: never touched", hopper::words::count(plan.mod_made, "settings file"))),
                None,
                cx,
            ));
        }
        out = out.child(widgets::summary_row(
            "sum-never",
            IconName::ShieldCheck,
            muted,
            div().text_color(muted).child(if server {
                "The world, ops, whitelist and bans: never touched"
            } else {
                "Worlds, screenshots, logs, shader settings and backups: never touched"
            }),
            None,
            cx,
        ));
        out.into_any_element()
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

    /// Mods you turned off, or removed, that the update touches: each row
    /// picks between keeping your choice (the default) and the pack's.
    fn your_choices(&self, plan: &UpdatePlan, cx: &mut Context<Self>) -> Option<AnyElement> {
        if plan.off.is_empty() && plan.removed.is_empty() && plan.updated.is_empty() {
            return None;
        }
        let list = |title: &'static str,
                    note: &'static str,
                    labels: [&'static str; 2],
                    all: [&'static str; 2],
                    rows: &[hopper::packdiff::OffMod],
                    cx: &mut Context<Self>| {
            let keys: Vec<String> = rows.iter().map(|m| m.key.clone()).collect();
            let (k1, k2) = (keys.clone(), keys);
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().font_semibold().child(title))
                        .child(div().flex_1())
                        .child(
                            Button::new(SharedString::from(format!("{title}-keep")))
                                .xsmall()
                                .ghost()
                                .label(all[0])
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    for k in &k1 {
                                        this.turn_on.remove(k);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("{title}-flip")))
                                .xsmall()
                                .ghost()
                                .label(all[1])
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.turn_on.extend(k2.iter().cloned());
                                    cx.notify();
                                })),
                        ),
                )
                .child(widgets::caption(note, cx).text_xs())
                .child({
                    // Only the rows in view are built. The list's gap between
                    // rows is room under each, and the last row has none.
                    let last = rows.len().saturating_sub(1);
                    let kinds = std::rc::Rc::new((0..rows.len()).map(|i| if i == last { lazy_rows::kind(i) } else { 0 }).collect::<Vec<_>>());
                    let rows = std::rc::Rc::new(rows.to_vec());
                    lazy_rows::lazy_rows(
                        kinds,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|i| {
                                    let row = this.choice_row(title, labels, &rows[i], cx);
                                    if i < last { row.pb_1() } else { row }.into_any_element()
                                })
                                .collect()
                        }),
                    ).keyed(title)
                })
                .into_any_element()
        };
        let mut out = v_flex().gap_4();
        if !plan.off.is_empty() {
            out = out.child(list(
                "Mods you turned off",
                "The update has new files for these. They stay off unless you turn them on.",
                ["Keep off", "Turn on"],
                ["Keep all off", "Turn all on"],
                &plan.off,
                cx,
            ));
        }
        if !plan.updated.is_empty() {
            out = out.child(list(
                "Mods you updated",
                "You updated these yourself. Yours stay where the pack's file is older; where it's newer, the pack's is picked.",
                ["Keep mine", "Use the pack's"],
                ["Keep all mine", "Use all the pack's"],
                &plan.updated,
                cx,
            ));
        }
        if !plan.removed.is_empty() {
            out = out.child(list(
                "Mods you removed",
                "The pack still has these and would put them back. They stay out unless you add them back.",
                ["Leave out", "Add back"],
                ["Leave all out", "Add all back"],
                &plan.removed,
                cx,
            ));
        }
        Some(out.into_any_element())
    }

    /// One mod of a [`Self::your_choices`] list: keep your choice or take
    /// the pack's (`labels`), drag-pickable down the list.
    fn choice_row(&self, title: &'static str, labels: [&'static str; 2], m: &hopper::packdiff::OffMod, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = self.turn_on.contains(&m.key);
        let key = m.key.clone();
        let detail = if m.from.is_empty() || m.from == m.to {
            m.to.clone()
        } else {
            format!("{}  →  {}", m.from, m.to)
        };
        let detail = if m.key.starts_with("u:") {
            format!(
                "yours {}  ·  pack's {}{}",
                m.from,
                m.to,
                if m.pack_newer { " (newer)" } else { " (older)" }
            )
        } else {
            detail
        };
        // Pressed and dragged down the list: the same choice on each row.
        let view = cx.entity();
        let set = {
            let key = key.clone();
            std::rc::Rc::new(move |v: usize, _: &mut Window, cx: &mut App| {
                let key = key.clone();
                view.update(cx, |this, cx| {
                    let changed = if v == 1 { this.turn_on.insert(key) } else { this.turn_on.remove(&key) };
                    if changed {
                        cx.notify();
                    }
                })
            })
        };
        let paint = &self.paint;
        let opt = |ix: usize, label: &'static str| {
            let set = set.clone();
            crate::drag_pick::paint_option(widgets::SegItem::new().label(label), paint, title, ix, move |v, w, cx| set(v, w, cx))
        };
        let row_set = set.clone();
        crate::drag_pick::paint_row(h_flex().id(SharedString::from(format!("lrow:{}", m.key))), paint, title, move |v, w, cx| row_set(v, w, cx))
            .hover(|s| widgets::row_hover(s, cx))
            .gap_3()
            .py_0p5()
            .child(self.mod_cell(format!("cell:{}", m.key), &m.name, &m.icon, m.project, "", cx))
            .child(widgets::caption(detail, cx).text_xs().flex_1().min_w_0())
            .child(
                widgets::Segmented::new(SharedString::from(format!("pick:{}", m.key)))
                    .xsmall()
                    .selected_index(usize::from(on))
                    .child(opt(0, labels[0]))
                    .child(opt(1, labels[1]))
                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                        if *ix == 1 {
                            this.turn_on.insert(key.clone());
                        } else {
                            this.turn_on.remove(&key);
                        }
                        cx.notify();
                    })),
            )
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
            _ if server => "Server pack's".to_string(),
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
                    let ok = v != 2 || matches!(&this.plan, Some(Ok(p)) if p.can_both(&rel));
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
            RowCtx::Loose => (ps::friendly_name(&rel), ps::folder_of(&rel).label().to_string()),
        };
        let kept = ctx == RowCtx::Settings && quick && hopper::packdiff::keep_local(&rel);
        let mine_label = if server { "Server's" } else { "Mine" };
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
                    .when(kept, |d| d.child(widgets::chip(theme.muted_foreground).child("kept by default")))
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
                            .tooltip("The lines where yours and the pack's differ")
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_diff(r1.clone(), cx))),
                    )
                    .child(
                        widgets::Segmented::new(SharedString::from(format!("pick:{rel}")))
                            .xsmall()
                            .selected_index(pick)
                            .child(opt(0, mine_label))
                            .child(opt(1, "Pack's"))
                            .when(can_both, |t| t.child(opt(2, "Both")))
                            .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                                this.set_pick(&r2, *ix);
                                cx.notify();
                            })),
                    ),
            )
            .when(open_set, |c| {
                // Setting / Yours / the pack's / After update, the last
                // following the row's pick.
                let yours = if server { "Server's" } else { "Yours" };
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

    /// Mine (0), the pack's (1) or both (2) for a conflicting file. Whether it changed.
    fn set_pick(&mut self, rel: &str, v: usize) -> bool {
        let before = (self.take.contains(rel), self.both.contains(rel));
        match v {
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
        before != (self.take.contains(rel), self.both.contains(rel))
    }
}

impl Render for UpdatePreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Window-tall once loaded, less the dialog's top offset, title and
        // footer; the list takes the rest and scrolls (a max height on the
        // scroll area alone doesn't scroll).
        let total_h = (window.viewport_size().height - window.rem_size() * DIALOG_CHROME).max(window.rem_size() * 12.);
        let loaded = matches!(self.plan, Some(Ok(_)));
        let theme = cx.theme();
        let body: AnyElement = match &self.plan {
            None if self.server.is_some() => {
                let (detail, progress) = self
                    .server
                    .as_ref()
                    .and_then(|t| t.status.clone())
                    .unwrap_or_else(|| ("Finding the server pack".into(), None));
                let id = self.server.as_ref().and_then(|t| t.job).unwrap_or(0);
                v_flex()
                    .gap_2()
                    .py_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Spinner::new().small())
                            .child(div().text_sm().min_w_0().truncate().child(detail)),
                    )
                    .child(
                        gpui_kit::component::progress::Progress::new(ElementId::Name(
                            format!("server-pack-bar-{id}").into(),
                        ))
                        .loading(progress.is_none())
                        .value(progress.unwrap_or(0.) * 100.),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .pt_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(IconName::Info).xsmall())
                            .child("You can close this window: the download keeps going. Open it again from the task list (the download icon, top right), or with Server pack update."),
                    )
                    .into_any_element()
            }
            None => h_flex()
                .gap_2()
                .py_4()
                .child(Spinner::new().small())
                .child(widgets::caption(
                    if self.reinstall {
                        "Downloading this pack version and comparing it with your instance"
                    } else if self.compare {
                        "Downloading both pack versions and comparing them with your changes"
                    } else {
                        "Downloading the new version and comparing it with your instance"
                    },
                    cx,
                ))
                .into_any_element(),
            Some(Err(e)) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(e.clone())
                .into_any_element(),
            Some(Ok(plan)) => {
                let server_mode = self.server.is_some();
                let theme = cx.theme();
                let mc_change = self.mc_change.clone();
                let backup = self.backup_worlds;
                let (warning, muted, border) = (theme.warning, theme.muted_foreground, theme.border);
                let radius = theme.radius;
                let clean = self.clean.then(|| self.clean_card(&plan, cx));
                let (versions, choice, mine) = if self.clean {
                    (None, None, None)
                } else {
                    (self.versions_card(cx), self.choice_card(&plan, cx), self.your_choices(&plan, cx))
                };
                let changes = self.changes(&plan, cx);
                let stays = self.stays(&plan, cx);
                // The paired server follows: its mods at once (when set
                // to), its files and your picks for them on its update.
                let paired_line = (!server_mode)
                    .then(|| {
                        let s = self.store.read(cx);
                        let name = s.server_of(&self.root)?.name.clone();
                        Some(hopper::server_pack_update::paired_line(&name, s.settings().auto_update_servers))
                    })
                    .flatten();
                // Mods kept only on this PC: friends sync leaves them alone,
                // but an update the player starts can change them.
                let kept: Vec<String> = if server_mode {
                    Vec::new()
                } else {
                    self.store.read(cx).instance(&self.root).map_or_else(Vec::new, |i| {
                        i.only_here
                            .iter()
                            .map(|(k, kept)| {
                                i.addons.iter().find(|a| hopper::groupkey::addon_key(a) == *k).map_or_else(|| kept.name.clone(), |a| a.name.clone())
                            })
                            .filter(|n| !n.is_empty())
                            .collect()
                    })
                };
                v_flex()
                    .gap_4()
                    .when_some(mc_change, |c, (from, to)| {
                        c.child(
                            v_flex()
                                .gap_2()
                                .px_3()
                                .py_2p5()
                                .rounded(radius)
                                .border_1()
                                .border_color(warning.opacity(0.5))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .text_sm()
                                        .text_color(warning)
                                        .child(Icon::new(IconName::TriangleAlert).small())
                                        .child(format!("Minecraft {from} → {to}: worlds are converted and can't go back.")),
                                )
                                .child(
                                    gpui_kit::component::checkbox::Checkbox::new("backup-worlds")
                                        .label("Back up every world first")
                                        .checked(backup)
                                        .on_change(cx.listener(|this, v: &bool, _, cx| {
                                            this.backup_worlds = *v;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .children(clean)
                    .children(versions)
                    .children(choice)
                    .children(mine)
                    .child(changes)
                    .child(stays)
                    .when(!kept.is_empty(), |c| {
                        let n = kept.len();
                        c.child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(muted)
                                .child(Icon::new(IconName::Monitor).xsmall().flex_none())
                                .child(format!(
                                    "Only on this PC: {}. Friends' changes skip {}, but this update can change {} like any mod.",
                                    crate::store::and_list(&kept),
                                    if n == 1 { "it" } else { "them" },
                                    if n == 1 { "it" } else { "them" },
                                )),
                        )
                    })
                    .when_some(paired_line, |c, line| {
                        c.child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(muted)
                                .child(Icon::new(IconName::ServerCog).xsmall().flex_none())
                                .child(line),
                        )
                    })
                    .when(!server_mode, |c| {
                        c.child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(muted)
                                .child(Icon::new(IconName::Layers).xsmall().flex_none())
                                .child("Replaced mods and files can be undone from History. No snapshot is made: take one in History › Snapshots first if you want one."),
                        )
                    })
                    .when(server_mode, |c| {
                        c.child(
                            div()
                                .pl_3()
                                .border_l_2()
                                .border_color(border)
                                .text_xs()
                                .text_color(muted)
                                .child("Server packs often leave out global datapacks (Paxi, OpenLoader) and configs of mods new to the pack. Server sync flags what still differs afterwards."),
                        )
                    })
                    .into_any_element()
            }
        };
        let notes = self.server_notes(cx);
        let changes_label = self.changes_label();
        let tabs = TabBar::new("update-tabs")
            .underline()
            .small()
            .selected_index(self.tab)
            .child(Tab::new().label("What's new"))
            .child(Tab::new().label(changes_label))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.tab = *ix;
                cx.notify();
            }));
        let body = if self.tab == 0 { self.whats_new(cx) } else { body };
        let loaded = loaded || matches!(self.log, Some(Ok(_)));
        let peek = self.peek.clone().map(|p| {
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
        });
        let main = v_flex()
            .flex_1()
            .min_w_0()
            .when(loaded, |c| c.h(total_h))
            .gap_3()
            .children({
                let caption = match (&self.plan, &self.file) {
                    (Some(Ok(p)), _) => format!("{}  →  {}", self.from, p.file.file_name),
                    (_, Some(f)) => format!("{}  →  {}", self.from, f.file_name),
                    _ => self.from.clone(),
                };
                // The choice is fixed once the update runs.
                let bar = (self.server.as_ref().is_none_or(|t| t.apply.is_none()))
                    .then(|| self.mode_bar(cx));
                (!caption.is_empty() || bar.is_some()).then(|| {
                    h_flex()
                        .gap_3()
                        .child(widgets::caption(caption, cx).flex_1().min_w_0().truncate())
                        .children(bar)
                })
            })
            .children(notes)
            .child(tabs)
            // Loaded, the list fills the window-tall dialog and scrolls;
            // before that the "comparing" line sizes itself (a flex child
            // with no height to share collapses to nothing).
            .child(if loaded {
                div()
                    .id("update-preview")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(body)
                    .into_any_element()
            } else {
                body
            })
            .children(self.friends_line(cx));
        h_flex().items_start().gap_4().child(main).children(peek)
    }
}

impl UpdatePreview {
    /// The line above the buttons for a copy kept in step with a group: the
    /// friends get the files this update ends with.
    fn friends_line(&self, cx: &App) -> Option<AnyElement> {
        let Some(Ok(plan)) = &self.plan else { return None };
        // A clean update here only leaves the friends' files as they are.
        if self.server.is_some() || (self.clean && !self.clean_all) || !self.store.read(cx).is_sync_copy(&self.root) {
            return None;
        }
        Some(
            h_flex()
                .items_start()
                .gap_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::Users).xsmall().flex_none().mt_0p5())
                .child(div().flex_1().min_w_0().child(format!(
                    "Friends get {} with the same picks, so everyone can join the same server. Their keybinds, video and minimap settings stay theirs.",
                    plan.file.display_name
                )))
                .into_any_element(),
        )
    }
}

/// "Clean update | Keep my changes": how a pack update treats your changes
/// (index 0 is clean). Shared by this dialog and Versions and changelogs.
pub(crate) fn mode_tabs(id: &'static str, clean: bool) -> widgets::Segmented {
    widgets::Segmented::new(id)
        .selected_index(if clean { 0 } else { 1 })
        .child(widgets::SegItem::new().label("Clean update"))
        .child(widgets::SegItem::new().label("Keep my changes"))
}

/// What the choice does, in one line under it: for an instance, or a
/// server updated from server packs.
pub(crate) fn mode_note_for(clean: bool, server: bool) -> &'static str {
    if server {
        return if clean {
            "Like the CurseForge app: every pack mod and pack file becomes the server pack's. The server's own mods, worlds and server.properties stay. Undo from History."
        } else {
            "Update and Roll back show a preview first, to pick which of the server's edits stay."
        };
    }
    if clean {
        "Like the CurseForge app: every pack mod and pack file becomes the new version's. Mods you added, worlds and options.txt stay. Undo from History."
    } else {
        "Update and Roll back open a preview first, to pick which of your edits and turned-off mods stay."
    }
}

/// "After update: 3 mine · 1 pack's · undo from History" at the start of
/// the footer (empty room when there's nothing to pick).
fn after_footer(line: Option<String>, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    // The buttons' wrappers are full width and share what's left, so the
    // line takes a set half (a flex_1 one gets squeezed to nothing).
    h_flex()
        .when(line.is_some(), |d| d.w(relative(0.5)))
        .flex_none()
        .min_w_0()
        .gap_1p5()
        .text_sm()
        .children(line.map(|l| {
            [
                div().flex_none().font_semibold().child("After update").into_any_element(),
                div().min_w_0().truncate().text_color(muted).child(l).into_any_element(),
            ]
        }).into_iter().flatten())
        .into_any_element()
}

/// A dialog's main button, ready.
fn go_button(id: &'static str, icon: IconName, label: &'static str) -> Button {
    Button::new(id).primary().w_full().icon(icon).label(label)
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

/// Previews updating an instance's modpack to `file`, then updates it.
pub fn open(store: Entity<Store>, root: PathBuf, file: cf::File, window: &mut Window, cx: &mut App) {
    show(store, root, file, None, window, cx)
}

/// The dialog over a made-up plan (`--dialog update-sample`), on the
/// What's new tab (empty without a pack): nothing is downloaded.
pub fn open_sample(store: Entity<Store>, root: PathBuf, plan: UpdatePlan, window: &mut Window, cx: &mut App) {
    let file = plan.file.clone();
    show(store, root, file, Some(Ok(plan)), window, cx);
}

/// Moves an instance's modpack to a picked version (an update or a roll
/// back) from Versions and changelogs. A clean update (the instance's
/// choice, else the default in Settings) installs straight away: only the
/// new version is downloaded and everything becomes the pack's, like the
/// CurseForge app. "Keep my changes" opens the dialog to pick what stays.
pub fn switch(store: Entity<Store>, root: PathBuf, file: cf::File, window: &mut Window, cx: &mut App) {
    let Some(inst) = store.read(cx).instance(&root).cloned() else {
        return;
    };
    let reinstall = inst.pack.as_ref().is_some_and(|p| hopper::packdiff::is_reinstall(p, &file));
    // A Minecraft change converts worlds, which History can't undo: the
    // dialog asks about backing them up first.
    let mc = hopper::packdiff::mc_change(&inst, &file).is_some();
    if !store.read(cx).settings().clean_update(&root) || reinstall || mc || inst.pack.is_none() {
        return open(store, root, file, window, cx);
    }
    let job = store
        .read(cx)
        .jobs()
        .start(format!("Preparing {} → {}", inst.name, file.display_name));
    job.announce();
    job.presence(inst.name.clone(), true);
    window
        .spawn(cx, async move |cx| {
            let f2 = file.clone();
            let r = cx
                .background_spawn(async move {
                    let r = hopper::packdiff::plan(&inst, &f2, false, &job);
                    job.finish(&r.as_ref().map(|_| ()).map_err(|e| anyhow::anyhow!("{e:#}")));
                    r.map_err(|e| format!("{e:#}"))
                })
                .await;
            cx.update(|window, cx| match r {
                Ok(p) => {
                    let overrides = p.clean_decisions();
                    store.update(cx, |s, cx| {
                        s.sync_note_clean_update(&root);
                        s.update_pack(&root, file, Some(overrides), false, String::new());
                        cx.notify();
                    });
                }
                r => show(store, root, file, Some(r), window, cx),
            })
            .ok();
        })
        .detach();
}

/// The preview dialog, comparing first unless `plan` is already known.
fn show(
    store: Entity<Store>,
    root: PathBuf,
    file: cf::File,
    plan: Option<Result<UpdatePlan, String>>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(inst) = store.read(cx).instance(&root).cloned() else {
        return;
    };
    let from = inst
        .pack
        .as_ref()
        .map(|p| if p.file_name.is_empty() { p.version.clone() } else { p.file_name.clone() })
        .unwrap_or_default();
    let mc_change = hopper::packdiff::mc_change(&inst, &file);
    // Opt-in only: no automatic backups.
    let backup_worlds = false;
    let reinstall = inst.pack.as_ref().is_some_and(|p| hopper::packdiff::is_reinstall(p, &file));
    let clean = store.read(cx).settings().clean_update(&root);
    let view = cx.new(|cx| {
        let mut v = UpdatePreview::new(store, root, None, from, window, cx);
        v.clean = clean;
        v.mc_change = mc_change;
        v.backup_worlds = backup_worlds;
        v.reinstall = reinstall;
        v.file = Some(file.clone());
        match plan {
            Some(r) => {
                if let Ok(p) = &r {
                    v.loaded(p, cx);
                }
                v.plan = Some(r);
            }
            None => v.plan(file, cx),
        }
        v.load_log(cx);
        v
    });
    let title = format!("{} {}", if reinstall { "Reinstall" } else { "Update" }, inst.name);
    window.open_dialog(cx, move |dialog, window, cx| {
        let v2 = view.clone();
        let (close, go) = view.read(cx).instance_footer(cx);
        let after = after_footer(view.read(cx).after_update(), cx);
        dialog
            .title(title.clone())
            .w(rems(if view.read(cx).peek.is_some() { 86. } else { 54. }).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
            .footer(
                DialogFooter::new()
                    .child(after)
                    .child(DialogClose::new().child(Button::new("upd-cancel").outline().label(close)))
                    .child(DialogAction::new().child(go)),
            )
            .on_ok(move |_, _, cx| UpdatePreview::apply(&v2, cx))
    });
}

/// Previews updating `server` (which runs `inst`) from the pack's server
/// pack, then updates it.
pub fn open_server(store: Entity<Store>, server: ServerInfo, inst: Instance, window: &mut Window, cx: &mut App) {
    open_server_to(store, server, inst, None, window, cx)
}

/// [`open_server`] for one pack version picked in Versions and changelogs
/// (`None`: the newest, or the instance's).
pub fn open_server_to(
    store: Entity<Store>,
    server: ServerInfo,
    inst: Instance,
    file: Option<cf::File>,
    window: &mut Window,
    cx: &mut App,
) {
    // A comparison for this server still running: show that one rather
    // than downloading again. A finished one may be stale: compare anew.
    let running = server_reviews(|m| {
        m.iter()
            .filter(|(_, (t, r))| t.server.root == server.root && r.is_none())
            .max_by_key(|(id, _)| **id)
            .map(|(id, (t, _))| (*id, t.clone()))
    });
    if let Some((id, t)) = running {
        show_server(store, t, Some(id), window, cx);
        return;
    }
    // An update to it still running: show its progress.
    // An update to it that failed: the same plan and picks, to try again
    // (unless another version was asked for).
    let retry = retries(|m| m.get(&server.root).cloned())
        .filter(|t| file.as_ref().is_none_or(|f| t.splan.as_ref().is_some_and(|p| p.pack.id == f.id)));
    if let Some(t) = applying(|m| m.values().find(|t| t.server.root == server.root).cloned()).or(retry) {
        show_server(store, t, None, window, cx);
        return;
    }
    let latest = store.read(cx).pack_update(&inst).cloned();
    let t = ServerTarget {
        server,
        inst,
        latest,
        targets: file.into_iter().collect(),
        pick: 0,
        splan: None,
        via: None,
        job: None,
        status: None,
        apply: None,
        retry: None,
    };
    show_server(store, t, None, window, cx);
}

/// The server pack dialog for `t`: following its update when one runs,
/// else comparison `job`, or starting one when `None`.
fn show_server(store: Entity<Store>, t: ServerTarget, job: Option<u64>, window: &mut Window, cx: &mut App) {
    let server = t.server.clone();
    let title = format!("Update {} from the server pack", server.name);
    let clean = store.read(cx).settings().clean_update(&server.root);
    let view = cx.new(|cx| {
        let applying = t.apply.is_some();
        let retry = t.retry.clone().filter(|_| !applying && t.splan.is_some());
        let job = if applying { t.job } else { job };
        let mut v = UpdatePreview::new(store, server.root.clone(), Some(ServerTarget { job, ..t }), String::new(), window, cx);
        v.clean = clean;
        if applying || retry.is_some() {
            // Shows the plan being applied, or the one that failed, without
            // comparing again.
            let t = v.server.as_ref().and_then(|t| {
                let on = t.via.clone().unwrap_or_else(|| t.server.clone());
                t.splan.clone().map(|p| (t.targets.clone(), p, on))
            });
            if let Some(r) = t {
                v.take_result(0, Ok(r));
                if let Some(Ok(p)) = v.plan.clone() {
                    v.loaded(&p, cx);
                }
            }
            match retry {
                // The picks it had, not the plan's defaults.
                Some(r) => {
                    v.take = r.take;
                    v.keep_needed = r.keep_needed;
                    if r.reset_versions != v.reset_versions {
                        v.pick_versions(r.reset_versions, cx);
                    }
                }
                None => v.follow_apply(cx),
            }
        } else {
            match job {
                Some(_) => v.follow(cx),
                None => v.plan_server(cx),
            }
        }
        v.load_log(cx);
        v
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        let v2 = view.clone();
        let (close, go) = view.read(cx).server_footer(cx);
        let after = after_footer(view.read(cx).after_update(), cx);
        dialog
            .title(title.clone())
            .w(rems(if view.read(cx).peek.is_some() { 86. } else { 54. }).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
            .footer(
                DialogFooter::new()
                    .child(after)
                    .child(DialogClose::new().child(Button::new("supd-cancel").outline().label(close)))
                    .child(DialogAction::new().child(go)),
            )
            .on_ok(move |_, _, cx| UpdatePreview::apply_server(&v2, cx))
    });
}

/// The "Your friends" block of a pack update: what it does on each friend's
/// PC, one line each, and the tick that makes it a clean update for them too.
/// Shared with the dialog preview (`--dialog pack-friends`).
pub fn friends_view(says: Vec<String>, old: Vec<String>, clean_all: bool, on_change: impl Fn(&bool, &mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (muted, surface, radius) = (theme.muted_foreground, theme.muted.opacity(widgets::alpha::HOVER), theme.radius);
    let mut lines = v_flex().gap_1().text_sm();
    for line in says {
        lines = lines.child(div().child(line));
    }
    for name in old {
        lines = lines.child(div().text_color(muted).child(format!("{} is out of date: they get this once they update Hopper.", hopper::syncchip::hopper_of(&name))));
    }
    v_flex()
        .id("update-friends")
        .gap_2()
        .px_3()
        .py_2()
        .rounded(radius)
        .bg(surface)
        .child(div().text_sm().font_semibold().child("Your friends"))
        .child(lines)
        .child(gpui_kit::component::checkbox::Checkbox::new("clean-for-everyone").label("Clean for everyone").checked(clean_all).on_change(on_change))
        .child(div().text_xs().text_color(muted).child("Their changed settings files go back to the pack's too."))
        .into_any_element()
}
