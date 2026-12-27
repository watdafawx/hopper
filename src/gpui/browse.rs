//! The Browse page: search CurseForge or Modrinth, read a project, and
//! install it into an instance (or a modpack as a new instance).

use crate::widgets::Clickable as _;
use crate::part::Part;
use crate::store::{Msg, Store};
use crate::widgets;

/// The result card's hover group: the changelog shows while it's hovered.
const BROWSE_ROW: &str = "browse-row";
use gpui_kit::assets::IconName;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::TabBar;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::browse::{ServerFiles, dependencies, human_count, installed_as};
use hopper::cf::{self, Loader, SortField};
use hopper::install::Plan;
use hopper::instances::Instance;
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

#[path = "did_you_mean.rs"]
mod did_you_mean;

const CLASSES: [(u32, IconName, &str); 6] = [
    (cf::CLASS_MODS, IconName::Puzzle, "Mods"),
    (cf::CLASS_MODPACKS, IconName::Package, "Modpacks"),
    (
        cf::CLASS_RESOURCE_PACKS,
        IconName::Paintbrush,
        "Resource packs",
    ),
    (cf::CLASS_SHADERS, IconName::Sun, "Shaders"),
    (cf::CLASS_DATAPACKS, IconName::Database, "Data packs"),
    (cf::CLASS_WORLDS, IconName::Globe, "Worlds"),
];

/// Something still on its way, or what came back.
/// Everything one author made, opened from a "by …" link.
struct AuthorPanel {
    /// The project the link was on (its site and author).
    of: cf::Mod,
    name: String,
    projects: Load<Vec<cf::Mod>>,
}

/// A plan is for one project in one instance, as its mod list stood.
type PlanKey = (u64, PathBuf, usize);

enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

/// A project's description (`richtext::to_segments`) and its files.
struct Detail {
    segments: Rc<Vec<hopper::richtext::Segment>>,
    /// Every image the description shows, in order (cached by the store).
    images: Rc<Vec<String>>,
}

/// A project's page as asked for (see [`BrowseView::want_page`]): its
/// description and, from Modrinth, its full gallery.
struct Page {
    segments: Rc<Vec<hopper::richtext::Segment>>,
    images: Rc<Vec<String>>,
    shots: Option<Vec<cf::Screenshot>>,
}

enum PageLoad {
    Pending,
    Ready(Rc<Page>),
    Failed(String),
}

/// How long a page asked for ahead (a hovered result) is shown as it is.
const PAGE_FRESH: Duration = Duration::from_secs(5 * 60);

/// How long the mouse rests on a result before its page and pictures are
/// asked for, so they're there when it's clicked.
const PREFETCH_DWELL: Duration = Duration::from_millis(150);

/// The most full-size pictures an open peek loads ahead for the viewer.
const WARM_MAX: usize = 12;

/// How long an ended install keeps its button busy, unless the instance
/// shows the project sooner.
const PENDING_LINGER: Duration = Duration::from_secs(4);

/// How long Browse keeps its place (results, scroll, open project) for a
/// return to the same instance's Add content, after the page was left.
const RESUME_FOR: Duration = Duration::from_secs(15 * 60);

/// (instance root, resource packs rather than data packs, mod count).
type TargetsKey = (PathBuf, bool, usize);

/// An install started from Browse.
struct Pending {
    project: u64,
    /// The file picked from the Files list; `None` for the newest fitting.
    file: Option<u64>,
    /// The instance it goes into; `None` for a modpack (a new instance).
    target: Option<PathBuf>,
    /// Its job, found right after it started.
    job: Option<u64>,
    /// When the job ended.
    ended: Option<Instant>,
    /// Set by the job when a data pack went into a server on a Hopper
    /// Server (see [`Browse::sent`]).
    sent: Arc<AtomicBool>,
}

/// What one Browse type (Mods, Resource packs…) was showing when it was
/// left, to come back to.
struct TypeMemory {
    text: String,
    sort: SortField,
    category: Option<u64>,
    game_version: String,
    loader: Loader,
    /// The query the results answer (see [`BrowseView::query_key`]).
    key: String,
    results: Vec<cf::Mod>,
    total: u32,
    fetched: usize,
    stalled: bool,
    scroll: ListOffset,
}

/// How a project's panel was left: its scroll and tab.
#[derive(Clone, Copy, Default)]
struct PeekSpot {
    scroll: Point<Pixels>,
    tab: usize,
}

/// The project panel's Comments tab (after Description, Files and
/// Dependencies), shown for CurseForge projects only.
const COMMENTS_TAB: usize = 3;

/// Only CurseForge has comments: not Modrinth, GitHub or a link.
fn has_comments(m: &cf::Mod) -> bool {
    m.modrinth.is_none() && !hopper::modrinth::is_mr(m.id) && !hopper::sources::is_src(m.id)
}

/// A project's comments as far as they've loaded (`hopper::cfcomments`).
#[derive(Default)]
struct Comments {
    pages: Vec<std::sync::Arc<hopper::cfcomments::Page>>,
    busy: bool,
    failed: bool,
}

/// The GitHub repo whose issues the Issues tab lists: the project's issue
/// tracker link when it's on GitHub, else a mod from GitHub's own repo.
fn issues_repo(m: &cf::Mod) -> Option<String> {
    hopper::ghissues::repo_of_mod(m)
}

/// The Issues tab's place: after Comments where that shows.
fn issues_tab(m: &cf::Mod) -> usize {
    COMMENTS_TAB + usize::from(has_comments(m))
}

/// One list of a repo's issues (a filter and a search) as far as it's
/// loaded (`hopper::ghissues`).
#[derive(Default)]
struct Issues {
    pages: Vec<std::sync::Arc<hopper::ghissues::Page>>,
    busy: bool,
    error: Option<hopper::ghissues::Error>,
}

/// Which list: repo, filter, search words.
type IssuesKey = (String, hopper::ghissues::Filter, String);

/// What picking a project panel tab may need to ask for: its comments, or
/// (at the Issues tab's place) its repo's issues.
#[derive(Clone)]
struct TabWants {
    id: u64,
    comments: bool,
    issues: Option<(usize, String)>,
}

fn tab_wants(m: &cf::Mod) -> TabWants {
    TabWants { id: m.id, comments: has_comments(m), issues: issues_repo(m).map(|r| (issues_tab(m), r)) }
}

/// The list a history place showed when it was left: stepping back brings
/// it (every page loaded, same scroll spot) instead of asking again.
#[derive(Clone)]
struct Snap {
    /// The query the results answer (see [`BrowseView::query_key`]).
    key: String,
    results: Vec<cf::Mod>,
    total: u32,
    fetched: usize,
    stalled: bool,
    scroll: ListOffset,
}

/// A place in Browse's own history: what back and forward step through.
#[derive(Clone)]
struct Place {
    /// Names the place in the app's history (see `nav::Loc::Browse`).
    id: u64,
    class: u32,
    text: String,
    category: Option<u64>,
    sort: SortField,
    game_version: String,
    loader: Loader,
    modrinth: bool,
    bookmarked: bool,
    project: Option<u64>,
    /// Not part of where the place is, only what it showed.
    snap: Option<Snap>,
    /// How far the open project's panel was scrolled.
    peek_scroll: Point<Pixels>,
}

impl PartialEq for Place {
    fn eq(&self, o: &Self) -> bool {
        self.class == o.class
            && self.text == o.text
            && self.category == o.category
            && self.sort == o.sort
            && self.game_version == o.game_version
            && self.loader == o.loader
            && self.modrinth == o.modrinth
            && self.bookmarked == o.bookmarked
            && self.project == o.project
    }
}

/// How many places Browse's history keeps.
const HISTORY_KEEP: usize = 100;

/// How many history places keep the list they showed (the rest are searched
/// again when stepped back to): each holds every loaded result.
const SNAP_KEEP: usize = 8;

/// How many projects Browse keeps what it loaded for (page, files,
/// dependencies, install plan, comments). Past that the one touched longest
/// ago is let go; opening it again asks again.
const RECENT_KEEP: usize = 30;

/// What Browse's caches held at the last trim, for the memory log
/// (`HOPPER_MEMLOG`), which has no handle on the view.
pub(crate) static CACHE_REPORT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// What Browse knows of an instance's global pack folders (Paxi…).
#[derive(Default)]
struct GlobalPacks {
    /// The folders' stamp when `matches` was read.
    stamp: Option<u64>,
    /// Pack file → the project it is, as found.
    matches: Vec<(PathBuf, u64, &'static str)>,
    checked: Option<Instant>,
    busy: bool,
}

/// What Browse asks the rest of the app to do.
pub enum BrowseEvent {
    OpenInstance(PathBuf),
    /// Add the CurseForge key.
    OpenSettings,
}

impl EventEmitter<BrowseEvent> for BrowseView {}

gpui_kit::actions!(
    browse,
    [ResultUp, ResultDown, ResultPageUp, ResultPageDown, ResultFirst, ResultLast, ResultEnter, ResultClose]
);

/// The results list's keys, while it has focus (Down from the search box
/// moves there).
pub fn bind_keys(cx: &mut App) {
    let ctx = Some("BrowseResults");
    cx.bind_keys([
        KeyBinding::new("up", ResultUp, ctx),
        KeyBinding::new("down", ResultDown, ctx),
        KeyBinding::new("pageup", ResultPageUp, ctx),
        KeyBinding::new("pagedown", ResultPageDown, ctx),
        KeyBinding::new("home", ResultFirst, ctx),
        KeyBinding::new("end", ResultLast, ctx),
        KeyBinding::new("enter", ResultEnter, ctx),
        KeyBinding::new("escape", ResultClose, ctx),
    ]);
}

/// How far PageUp / PageDown move the selection.
const PAGE_STEP: isize = 5;

/// The results list's last row (the end that loads the next page).
const LIST_END: u64 = u64::MAX;

/// What every row of one render of the results list draws from, worked
/// out once for the rows in view.
struct RowsFor {
    target: Option<std::sync::Arc<Instance>>,
    global: HashMap<u64, &'static str>,
    /// The bookmarks, when they're shown instead of the search results.
    saved: Option<Vec<cf::Mod>>,
    /// Paired Hopper Servers, snapshotted once per render instead of per card.
    panels: Vec<(String, String)>,
    /// Bookmarked project ids (CurseForge numeric ids, Modrinth string ids),
    /// snapshotted once per render instead of locking the bookmarks mutex twice per card.
    bookmarked_cf: HashSet<u64>,
    bookmarked_mr: HashSet<String>,
}

impl RowsFor {
    fn is_bookmarked(&self, m: &cf::Mod) -> bool {
        match &m.modrinth {
            Some(id) => self.bookmarked_mr.contains(id),
            None => self.bookmarked_cf.contains(&m.id),
        }
    }
}

/// Per-card formatted metadata cached across scroll frames so `stats()`
/// doesn't re-parse dates or re-sort game versions/loaders on every scroll tick.
#[derive(Clone)]
struct CardMeta {
    downloads: SharedString,
    updated: SharedString,
    mc_version: Option<SharedString>,
    loaders: Vec<&'static str>,
}

/// Separate view for the results list's vertical scrollbar so its fade-in/out
/// animation frames (`window.request_animation_frame`) notify only this layer
/// instead of busting the cached `results` Part and rebuilding every visible card.
struct ListScrollbar {
    list: ListState,
    results: WeakEntity<Part<BrowseView>>,
    last_scroll: Rc<Cell<(usize, u32)>>,
}

impl Render for ListScrollbar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (list, results, last_scroll) =
            (self.list.clone(), self.results.clone(), self.last_scroll.clone());
        div()
            .size_full()
            .vertical_scrollbar(&self.list)
            .child(
                // Runs in paint, after `results` Part has already updated
                // `last_scroll` if it rendered this frame. A mismatch here
                // means a scrollbar thumb drag or track click mutated
                // `ListState` without notifying `results`.
                canvas(
                    |_, _, _| {},
                    move |_, _, _, cx| {
                        let top = list.logical_scroll_top();
                        let key = (top.item_ix, f32::from(top.offset_in_item).to_bits());
                        if last_scroll.get() != key {
                            last_scroll.set(key);
                            let results = results.clone();
                            cx.defer(move |cx| {
                                results.update(cx, |_, cx| cx.notify()).ok();
                            });
                        }
                    },
                )
                .absolute()
                .size_0(),
            )
    }
}

/// How long the mouse rests on a result before Browse works out what
/// installing it would add, so rows sliding under a still mouse while
/// the list scrolls don't each start a lookup.
const PLAN_DWELL: Duration = Duration::from_millis(250);

/// The row a key move lands on: `step` from `cur` (nothing picked counts
/// as just above the first row), kept inside a list of `len`.
fn step_row(cur: Option<usize>, step: isize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let at = cur.map_or(-1, |c| c as isize);
    Some(at.saturating_add(step).clamp(0, len as isize - 1) as usize)
}

/// Whether a page that gave `got` results (`fetched` so far, of `total`)
/// and still left the key's wanted row missing should be followed by
/// another request: only while the server still has more and gave some.
fn reload_for_key(got: usize, fetched: usize, total: u32) -> bool {
    got > 0 && (fetched as u32) < total.min(10_000)
}

/// The sort a fresh Browse starts on: the one set in Settings, else the
/// one picked last.
fn start_sort(st: &hopper::settings::Settings) -> SortField {
    let key = if st.browse_sort.is_empty() { &st.last_sort } else { &st.browse_sort };
    SortField::from_key(key).unwrap_or(SortField::Popularity)
}

pub struct BrowseView {
    store: Entity<Store>,
    /// Redraws a few times a second while installs run, for the Install
    /// buttons' progress (not every frame: see `install_button`).
    install_tick: Option<Task<()>>,
    modrinth: bool,
    class: u32,
    search: Entity<InputState>,
    text: String,
    game_version: String,
    loader: Loader,
    sort: SortField,
    category: Option<u64>,
    results: Vec<cf::Mod>,
    total: u32,
    /// The "Min downloads" slider's notch, as a count; 0 is Any.
    min_downloads: u64,
    min_slider: Entity<SliderState>,
    /// The last CurseForge read found few projects over the minimum: more
    /// are read on "Load more", not by scrolling.
    stalled: bool,
    loading: bool,
    error: Option<String>,
    /// Bumped per search, so a slow answer to an old one is dropped.
    generation: u64,
    /// Bumped per new query (not per page), so a check for new entries
    /// is dropped once the query changed.
    query_gen: u64,
    /// The results list (only the rows in view are built), and so its
    /// scroll position, kept while Browse is hidden.
    list: ListState,
    /// The project ids the list was last laid out for, then [`LIST_END`],
    /// so a change splices just what changed and keeps the scroll spot.
    list_ids: std::cell::RefCell<Vec<u64>>,
    /// The result the mouse rests on, waiting [`PLAN_DWELL`] before its
    /// plan is worked out.
    hover_plan: Option<(u64, Task<()>)>,
    /// When Browse was last left for another page.
    left: Option<Instant>,
    /// Entries that turned up on page one since the list was loaded,
    /// found on a return to it; shown on a click of the "new" chip.
    fresh: Vec<cf::Mod>,
    _check: Option<Task<()>>,
    selected: Option<cf::Mod>,
    /// The results picked with Ctrl / Shift click, to install together, in
    /// the order picked: kept across searches, so they're held whole.
    picks: Vec<cf::Mod>,
    pick_keys: crate::selection::Selection,
    /// (target, type) the picks were made for: another lets go of them.
    picks_for: (Option<PathBuf>, u32),
    /// The results list, focused for its arrow keys.
    list_focus: FocusHandle,
    /// A key move past the last result asked for the next page: the row
    /// to pick once it arrives.
    key_want: Option<usize>,
    /// How many results the server has handed over for this query: where
    /// the next page starts. Not `results.len()`, which loses rows that
    /// were already listed (a page of repeats must still move on) and
    /// gains the "new" ones put on top.
    fetched: usize,
    /// Projects whose loaded pages are kept, the one touched last at the back
    /// (see [`Self::touch_project`]).
    recent: VecDeque<u64>,
    detail: HashMap<u64, Load<Detail>>,
    /// Each project's files, asked apart from its page (there can be a
    /// thousand, 50 a request), so the description doesn't wait for them.
    file_lists: HashMap<u64, Load<Vec<cf::File>>>,
    /// Pages asked for, by project, with when (see [`Self::want_page`]).
    pages: HashMap<u64, (std::time::Instant, PageLoad)>,
    /// Slim projects (bookmarks) whose full record was asked for this run.
    looked_up: HashSet<u64>,
    /// Pictures the open peek queued, called off when it closes or moves on.
    peek_images: Vec<String>,
    /// The peek whose full-size pictures were queued ahead, and whether its
    /// page was in by then.
    warmed: Option<(u64, bool)>,
    deps: HashMap<u64, Vec<(cf::Mod, u32)>>,
    /// What installing a project into an instance also downloads.
    plans: HashMap<PlanKey, Load<Rc<Plan>>>,
    /// Loose packs (instance, project) whose files were looked up for an
    /// Update offer already: asked once per panel session.
    loose_checked: HashSet<(PathBuf, u64)>,
    /// (instance, pack type) whose pack folder was looked up on opening.
    cold_checked: HashSet<(PathBuf, u32)>,
    /// What each plan's file needs, with versions, held against what the
    /// instance has. It follows the plan (a few ranged reads of the file),
    /// and a failed lookup leaves the card as the plan alone drew it.
    checks: HashMap<PlanKey, Load<Rc<hopper::depcheck::Check>>>,
    /// The author whose projects the panel lists, over the project.
    author: Option<AuthorPanel>,
    categories: HashMap<u32, Vec<cf::Category>>,
    versions: Vec<String>,
    /// The instance installs go into.
    target: Option<PathBuf>,
    /// Where data packs (or global resource packs) go, inside the target.
    dest: Option<String>,
    /// Opened from a server list to host a pack: the place to host on
    /// (`None` = this PC, `Some(id)` = a paired Hopper Server). It goes first
    /// in each pack's host menu. Cleared by any other way into Browse.
    host_for: Option<Option<String>>,
    /// Projects already in the target's global pack folders (Paxi…).
    global: HashMap<PathBuf, HashMap<u64, &'static str>>,
    /// Data packs put into a server on a Hopper Server since this search: the
    /// panel keeps no record of data packs, so their cards are marked here,
    /// as its web page marks them.
    sent: HashSet<(PathBuf, u64)>,
    global_info: HashMap<PathBuf, GlobalPacks>,
    /// Looks at the global pack folders every second while packs are shown.
    _global_poll: Option<Task<()>>,
    /// Each type's last search, filters and scroll.
    memory: HashMap<u32, TypeMemory>,
    /// The type just switched to, if it had a memory, and what to show
    /// again when the query is still the same.
    restored: Option<TypeMemory>,
    /// The query the results on show answer.
    results_key: String,
    /// The text last searched for (the box may hold more, still typed).
    searched_text: String,
    /// Where the list scrolls to once its rows are laid out again.
    scroll_after: std::cell::Cell<Option<ListOffset>>,
    /// Back and forward inside Browse.
    hist: Vec<Place>,
    hist_at: usize,
    /// The id the next new place gets.
    next_place: u64,
    /// Set while stepping through history (a step shouldn't re-stash).
    stepping: bool,
    /// The project panel's scroll, kept per history place.
    detail_scroll: ScrollHandle,
    /// The panel's compact bar, pinned once the Install bar scrolls away.
    sticky: Sticky,
    /// A history place's panel scroll, put back once its page is drawn.
    peek_scroll_after: Option<Point<Pixels>>,
    /// Where the retry last put the panel, and how many frames it has tried:
    /// the page may be shorter than the spot until its images and fonts are
    /// laid out, which would clamp the scroll to the top for good.
    peek_scroll_set: (Point<Pixels>, u32),
    /// How each project's panel was left (scroll, tab), for Back and
    /// Forward, in Browse and in a peek docked beside a list.
    peek_spots: HashMap<u64, PeekSpot>,
    /// A Back or Forward step is opening this project: put its spot back.
    restore_spot: Option<u64>,
    /// A description link being looked up: the panel shows a skeleton.
    opening: Option<String>,
    /// The source changed without a window at hand: the search box's
    /// placeholder follows on the next draw.
    source_ui: bool,
    /// Projects the history can open again.
    hist_projects: HashMap<u64, cf::Mod>,
    /// Pack folders of the target, for (root, resource packs?, mod count).
    pack_targets: Option<(TargetsKey, Vec<(String, String)>)>,
    /// A paired server's data pack folders, as its panel lists them.
    server_folders: HashMap<PathBuf, Vec<(String, String)>>,
    /// A server picked as the target whose mod list isn't read yet: its
    /// version and loader narrow the search once it arrives.
    filters_wait: Option<PathBuf>,
    /// Installs started here that are still running or just ended.
    pending: Vec<Pending>,
    searched: bool,
    /// Text to put in the search box once a window is at hand.
    pending_query: Option<String>,
    /// The file a curseforge.com Install link asked for.
    link_file: Option<cf::File>,
    /// Description, Files, Dependencies, Comments or Issues in the project
    /// panel.
    detail_tab: usize,
    /// CurseForge projects' comments, asked for when their tab opens.
    comments: HashMap<u64, Comments>,
    /// GitHub issues, asked for when the Issues tab opens or its search
    /// or filter changes.
    issues: HashMap<IssuesKey, Issues>,
    /// The Issues tab's filter and search box, and the words searched for
    /// (the box's text once typing pauses, or Enter).
    issues_filter: hopper::ghissues::Filter,
    issues_search: Entity<InputState>,
    issues_query: String,
    /// Another project was opened: its box starts empty (cleared as it
    /// draws, which has the window).
    issues_reset: bool,
    _issues_debounce: Option<Task<()>>,
    /// The open project's description, a view of its own so its GIFs
    /// redraw it alone.
    desc: Entity<widgets::DescView>,
    /// The filter and results columns (made on first draw, see [`Part`]).
    parts: Option<(Entity<Part<Self>>, Entity<Part<Self>>, Entity<Part<Self>>)>,
    /// Fingerprint of the inputs `filters()` reads, so the cached `filters`
    /// Part is only invalidated when filter state actually changes.
    last_filters_sig: Option<u64>,
    /// Separate view for the results list's scrollbar (see [`ListScrollbar`]).
    list_scrollbar: Option<Entity<ListScrollbar>>,
    /// Last observed scroll position of `self.list`, shared with `ListScrollbar`
    /// so scrollbar drags/clicks still notify the cached `results` Part without
    /// double-rendering normal wheel scroll frames.
    last_list_scroll: Rc<Cell<(usize, u32)>>,
    /// Single on-demand popup menu for card right-clicks and "Make a server"
    /// dropdowns, avoiding per-card `ContextMenu` / `Popover` entity overhead.
    card_menu: Option<(Point<Pixels>, Entity<PopupMenu>, Subscription)>,
    /// Cached per-project card display strings (`downloads`, relative date,
    /// MC version, loaders), cleared on new queries.
    card_meta: std::cell::RefCell<HashMap<u64, CardMeta>>,
    /// Where the results and the panel drew animated logos, and the layer
    /// that plays them over the page (see `logos.rs`). A peek has no layer
    /// of its own: the page it's docked in may share its (see
    /// [`Self::set_logos`]).
    logos: crate::logos::Slots,
    logo_layer: Option<Entity<crate::logos::LogoLayer>>,
    /// Open the first result when it arrives (`--detail`, for scripted runs).
    open_first: bool,
    /// The Minecraft version list was asked for (on first showing, not at
    /// start: most sessions never open Browse).
    versions_asked: bool,
    /// Only the project panel, docked beside an instance's mod list.
    peek: bool,
    /// Counts [`Self::peek_project`] calls, so a click outside the peek
    /// that opened another mod doesn't also close the panel.
    peeks: u64,
    /// Set by a left press outside the peek: `peeks` at that moment. The
    /// release closes the panel unless that click opened something.
    blur_armed: Option<u64>,
    /// The project panel's place in the right-hand dock (its width).
    dock: widgets::SidePanel,
    /// The filter column, resizable.
    filters_panel: widgets::SidePanel,
    /// The filters stepped aside for a project beside the results (set
    /// while drawing): the results then offer a Filters button.
    filters_hidden: std::cell::Cell<bool>,
    /// The results column's width in rem (set while drawing the page): the
    /// cards and the sort bar give way to it (`card_level`, `sort_level`),
    /// whatever made it narrow: zoom, a small window, the filters or a
    /// project beside it.
    results_room: Cell<f32>,
    /// Where the search row ends and where the page starts, in window px
    /// (measured after layout): the Filters drawer opens under the row, so
    /// the button that closes it stays in view.
    bar_bottom: Rc<Cell<f32>>,
    page_top: Rc<Cell<f32>>,
    /// The Filters button opened them over the results.
    filters_open: bool,
    /// The list shows the saved bookmarks instead of search results.
    bookmarked: bool,
    /// Typo help: "Did you mean X?" and its name lists.
    suggest: did_you_mean::Suggest,
    /// Modrinth packs' server files, once looked up (`None`: it has none).
    server_files: HashMap<u64, Option<ServerFiles>>,
    _debounce: Option<Task<()>>,
    _search: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl BrowseView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(store.clone(), window, cx);
        let slots = view.logos.clone();
        view.logo_layer = Some(cx.new(|cx| crate::logos::LogoLayer::new(store, slots, window, cx)));
        view.open_first = std::env::args().any(|a| a == "--detail");
        view
    }

    /// Marks this peek's animated logos in `slots`, which the page it's
    /// docked in plays (see `logos.rs`).
    pub fn set_logos(&mut self, slots: crate::logos::Slots) {
        self.logos = slots;
    }

    /// A Browse that shows only the project panel (see [`Self::peek_project`]).
    pub fn peek(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(store, window, cx);
        view.peek = true;
        view
    }

    fn build(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let modrinth = store.read(cx).settings().browse_modrinth;
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder(modrinth)));
        let issues_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search issues"));
        let desc = cx.new(|cx| widgets::DescView::new(store.clone(), window, cx));
        // A description's link to another project opens it here.
        let me = cx.entity().downgrade();
        desc.update(cx, |d, _| {
            d.on_project = Some(std::sync::Arc::new(move |url, link, _, cx| {
                me.update(cx, |b, cx| b.open_desc_project(url, link, cx)).ok();
            }))
        });
        let subs = vec![
            cx.observe(&store, |this, _, cx| {
                this.check_pending(cx);
                // Packs added or removed (here, in a tab, or on disk).
                this.want_global(cx);
                this.server_arrived(cx);
                cx.notify()
            }),
            cx.subscribe_in(&search, window, |this, state, event, _, cx| match event {
                InputEvent::Change => {
                    let text = state.read(cx).value().trim().to_string();
                    // Text put in by Browse itself (a restored search) was
                    // searched for already.
                    if text != this.text {
                        this.text = text;
                        this.close_for_query(cx);
                        this.search_soon(cx);
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.close_for_query(cx);
                    this.run_search(false, cx);
                }
                _ => {}
            }),
            // GitHub answers few searches a minute: one once typing pauses,
            // or right away on Enter.
            cx.subscribe_in(&issues_search, window, |this, state, event, _, cx| match event {
                InputEvent::Change => {
                    let text = state.read(cx).value().trim().to_string();
                    this._issues_debounce = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(500)).await;
                        this.update(cx, |this, cx| this.search_issues(text, cx)).ok();
                    }));
                }
                InputEvent::PressEnter { .. } => {
                    this._issues_debounce = None;
                    let text = state.read(cx).value().trim().to_string();
                    this.search_issues(text, cx);
                }
                _ => {}
            }),
        ];
        let sort = start_sort(store.read(cx).settings()).for_source(modrinth);
        let min_downloads = store.read(cx).settings().browse_min_downloads;
        let notch = cf::MIN_DOWNLOADS.iter().position(|n| *n == min_downloads).unwrap_or(0);
        let min_slider = cx.new(|_| {
            SliderState::new().min(0.).max((cf::MIN_DOWNLOADS.len() - 1) as f32).step(1.).default_value(notch as f32)
        });
        let mut subs = subs;
        subs.push(cx.subscribe(&min_slider, |this, _, e: &SliderEvent, cx| match e {
            // The count beside the heading follows the drag; the list on release.
            SliderEvent::Change(_) => cx.notify(),
            SliderEvent::Release(v) => this.set_min_downloads(v.end(), cx),
        }));
        Self {
            min_downloads,
            min_slider,
            stalled: false,
            install_tick: None,
            store,
            modrinth,
            class: cf::CLASS_MODPACKS,
            search,
            text: String::new(),
            game_version: String::new(),
            loader: Loader::Any,
            sort,
            category: None,
            results: Vec::new(),
            total: 0,
            loading: false,
            error: None,
            generation: 0,
            query_gen: 0,
            // Keep overdraw modest (about one card ahead) so pagination and
            // fast scrolling don't measure 6 off-screen cards in one frame.
            list: ListState::new(1, ListAlignment::Top, px(120.)),
            list_ids: std::cell::RefCell::new(vec![LIST_END]),
            hover_plan: None,
            left: None,
            fresh: Vec::new(),
            _check: None,
            selected: None,
            picks: Vec::new(),
            pick_keys: Default::default(),
            picks_for: (None, 0),
            list_focus: cx.focus_handle(),
            key_want: None,
            fetched: 0,
            recent: VecDeque::new(),
            detail: HashMap::new(),
            file_lists: HashMap::new(),
            pages: HashMap::new(),
            looked_up: HashSet::new(),
            peek_images: Vec::new(),
            warmed: None,
            deps: HashMap::new(),
            plans: HashMap::new(),
            loose_checked: HashSet::new(),
            cold_checked: HashSet::new(),
            checks: HashMap::new(),
            author: None,
            categories: HashMap::new(),
            versions: Vec::new(),
            target: None,
            dest: None,
            host_for: None,
            global: HashMap::new(),
            sent: HashSet::new(),
            global_info: HashMap::new(),
            _global_poll: None,
            memory: HashMap::new(),
            restored: None,
            results_key: String::new(),
            searched_text: String::new(),
            scroll_after: Default::default(),
            hist: Vec::new(),
            hist_at: 0,
            next_place: 1,
            stepping: false,
            detail_scroll: ScrollHandle::new(),
            sticky: Sticky::default(),
            peek_scroll_after: None,
            peek_scroll_set: (Point::default(), 0),
            peek_spots: HashMap::new(),
            restore_spot: None,
            opening: None,
            source_ui: false,
            hist_projects: HashMap::new(),
            pack_targets: None,
            server_folders: HashMap::new(),
            filters_wait: None,
            pending: Vec::new(),
            searched: false,
            pending_query: None,
            link_file: None,
            open_first: false,
            versions_asked: false,
            peek: false,
            peeks: 0,
            blur_armed: None,
            dock: widgets::SidePanel::new(widgets::DOCK),
            filters_panel: widgets::SidePanel::new(FILTERS_PANEL),
            filters_hidden: std::cell::Cell::new(false),
            results_room: Cell::new(RESULTS_WIDE),
            bar_bottom: Rc::new(Cell::new(0.)),
            page_top: Rc::new(Cell::new(0.)),
            filters_open: false,
            bookmarked: false,
            suggest: Default::default(),
            server_files: HashMap::new(),
            detail_tab: 0,
            comments: HashMap::new(),
            issues: HashMap::new(),
            issues_filter: Default::default(),
            issues_search,
            issues_query: String::new(),
            issues_reset: false,
            _issues_debounce: None,
            desc,
            parts: None,
            last_filters_sig: None,
            list_scrollbar: None,
            last_list_scroll: Rc::new(Cell::new((0, 0))),
            card_menu: None,
            card_meta: Default::default(),
            logos: Default::default(),
            logo_layer: None,
            _debounce: None,
            _search: None,
            _subscriptions: subs,
        }
    }

    /// The page became visible: search once, the first time. Installs go
    /// into `fallback` (the instance picked in the Library) until another
    /// is chosen.
    /// Searches Modrinth (or CurseForge), and remembers it.
    pub fn set_source(&mut self, modrinth: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.modrinth == modrinth {
            return;
        }
        self.modrinth = modrinth;
        self.sort = self.sort.for_source(modrinth);
        self.category = None;
        self.search
            .update(cx, |s, cx| s.set_placeholder(placeholder(modrinth), window, cx));
        self.store
            .update(cx, |s, cx| s.update_settings(|st| st.browse_modrinth = modrinth, cx));
        self.refilter(cx);
    }

    pub fn shown(&mut self, fallback: Option<PathBuf>, cx: &mut Context<Self>) {
        self.want_global(cx);
        if self.target.is_none()
            && let Some(root) = fallback
        {
            if self.class == cf::CLASS_MODPACKS {
                // Don't narrow modpacks to the instance's version; its
                // filters apply once another type is picked.
                self.target = Some(root);
            } else {
                self.set_target(root, cx);
            }
            self.want_global(cx);
            self.searched = false;
        }
        if !self.searched {
            self.run_search(false, cx);
        }
    }

    /// Opens Browse for adding `class` content to an instance; data packs
    /// go to `dest` when given.
    pub fn browse_for(
        &mut self,
        root: PathBuf,
        class: u32,
        dest: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // Back to the same instance's Add content soon after leaving:
        // carry on where the list was, and look for anything new.
        if self.class == class && self.dest == dest && self.can_resume(Some(&root)) {
            self.check_new(cx);
            self.want_global(cx);
            return;
        }
        self.host_for = None;
        self.switch_class(class);
        if class == cf::CLASS_WORLDS {
            // Modrinth has no worlds.
            self.modrinth = false;
        }
        self.set_target(root, cx);
        self.dest = dest;
        self.want_global(cx);
        self.search_or_restore(cx);
    }

    /// The query the filters describe, as text, to tell whether a list
    /// still answers it.
    fn query_key(&self) -> String {
        let s = self.search_params();
        format!(
            "{}|{}|{}|{:?}|{:?}|{:?}|{}|{}",
            s.class_id, s.text, s.game_version, s.loader, s.category, s.sort, self.modrinth, s.min_downloads
        )
    }

    /// Makes `class` the type shown: what the old type was showing is
    /// kept, and the new one's last state comes back (or a clear search).
    fn switch_class(&mut self, class: u32) {
        if self.class == class {
            return;
        }
        if self.peek {
            self.class = class;
            return;
        }
        self.remember_type();
        self.class = class;
        self.dest = None;
        self.bookmarked = false;
        match self.memory.remove(&class) {
            Some(m) => {
                self.text = m.text.clone();
                self.sort = m.sort.for_source(self.modrinth);
                self.category = m.category;
                self.game_version = m.game_version.clone();
                self.loader = m.loader;
                self.restored = Some(m);
            }
            None => {
                self.text.clear();
                self.category = None;
                self.restored = None;
            }
        }
        // The box shows the type's text (a clear one when it had none).
        self.pending_query = Some(self.text.clone());
    }

    fn remember_type(&mut self) {
        let m = TypeMemory {
            text: self.text.clone(),
            sort: self.sort,
            category: self.category,
            game_version: self.game_version.clone(),
            loader: self.loader,
            key: self.results_key.clone(),
            results: self.results.clone(),
            total: self.total,
            fetched: self.fetched,
            stalled: self.stalled,
            scroll: self.list.logical_scroll_top(),
        };
        self.memory.insert(self.class, m);
    }

    /// Shows what the type had when it was left, when its query is the
    /// one now (the instance may have moved the filters); else searches.
    fn search_or_restore(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.restored.take()
            && !m.results.is_empty()
            && m.key == self.query_key()
        {
            self.searched = true;
            self.query_gen += 1;
            self.generation += 1;
            self.loading = false;
            self.error = None;
            self.fresh.clear();
            self.card_meta.borrow_mut().clear();
            self._check = None;
            self.results_key = m.key;
            self.searched_text = self.text.clone();
            self.results = m.results;
            self.fetched = m.fetched;
            self.stalled = m.stalled;
            self.total = m.total;
            self.scroll_after.set(Some(m.scroll));
            self.load_categories(cx);
            self.want_server_files(cx);
            cx.notify();
            return;
        }
        self.refilter(cx);
    }

    /// Whether Browse still holds a list for `root` (the instance picked in
    /// the Library) from a visit that ended less than [`RESUME_FOR`] ago.
    fn can_resume(&self, root: Option<&Path>) -> bool {
        !self.bookmarked
            && self.error.is_none()
            && !self.results.is_empty()
            && self.target.as_deref() == root
            && self.left.is_some_and(|t| t.elapsed() < RESUME_FOR)
    }

    /// Back to Browse from the nav: where it was left when that was soon
    /// enough and for the same instance (checking for new entries), else
    /// a fresh Browse.
    pub fn resume_or_reset(&mut self, root: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_resume(root.as_deref()) {
            self.check_new(cx);
            return;
        }
        if self.target != root {
            // Installs go into the instance picked now (see `shown`).
            self.target = None;
        }
        self.reset(window, cx);
    }

    /// Another page took Browse's place.
    pub fn hidden(&mut self) {
        self.left = Some(Instant::now());
    }

    /// Asks for page one of the current query again and keeps what the
    /// list doesn't have yet: added at once when the list is at its top,
    /// else behind the "new" chip so the list doesn't move.
    fn check_new(&mut self, cx: &mut Context<Self>) {
        let query_gen = self.query_gen;
        let s = self.search_params();
        let modrinth = self.modrinth;
        self._check = Some(cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::source::search(&s, modrinth) })
                .await;
            this.update(cx, |this, cx| {
                let Ok((mods, page)) = r else { return };
                if this.query_gen != query_gen || this.bookmarked {
                    return;
                }                let new: Vec<cf::Mod> = mods
                    .into_iter()
                    .filter(|m| !this.results.iter().any(|r| r.id == m.id))
                    .collect();
                this.total = page.total_count;
                if new.is_empty() {
                    return;
                }
                let urls: Vec<String> = new
                    .iter()
                    .filter_map(|m| m.icon().map(str::to_string))
                    .collect();
                this.store
                    .update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
                this.fresh = new;
                let top = this.list.logical_scroll_top();
                if top.item_ix == 0 && top.offset_in_item <= px(1.) {
                    this.show_fresh();
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Puts the new entries at the top of the list and scrolls there.
    fn show_fresh(&mut self) {
        let fresh = std::mem::take(&mut self.fresh);
        self.results.retain(|r| !fresh.iter().any(|m| m.id == r.id));
        self.results.splice(0..0, fresh);
        self.list.scroll_to(ListOffset::default());
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Opens the project a curseforge:// Install link points at, ready to
    /// install that file.
    pub fn open_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let Some(link) = hopper::links::parse(url) else {
            self.error = Some(format!("Not an install link: {url}"));
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let m = cf::get_mod(link.project_id)?;
                    let f = match link.file_id {
                        Some(id) => Some(cf::file(link.project_id, id)?),
                        None => None,
                    };
                    anyhow::Ok((m, f))
                })
                .await;
            this.update(cx, |this, cx| match r {
                Ok((m, f)) => {
                    this.modrinth = false;
                    this.switch_class(m.class_id.unwrap_or(cf::CLASS_MODS));
                    this.restored = None;
                    this.link_file = f;
                    this.open_detail(m, cx);
                    this.run_search(false, cx);
                }
                Err(e) => {
                    this.error = Some(format!("Couldn't open that link: {e:#}"));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// A CurseForge or Modrinth page link from outside Hopper (a clicked or
    /// copied link): the project's panel, with the linked file ready to
    /// install when the link names one. A link that finds no project goes
    /// to the browser, so it's never lost.
    pub fn open_web_link(&mut self, url: String, cx: &mut Context<Self>) {
        let Some(link) = hopper::modlinks::parse(&url) else {
            cx.open_url(&url);
            return;
        };
        self.opening = Some(url.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { hopper::modlinks::resolve(&link) }).await;
            this.update(cx, |this, cx| {
                if this.opening.as_deref() != Some(url.as_str()) {
                    return;
                }
                match r {
                    Ok((m, f)) => {
                        this.link_file = f;
                        this.show_mod(m, cx);
                    }
                    Err(e) => {
                        log::warn!("mod link {url}: {e:#}");
                        this.opening = None;
                        cx.open_url(&url);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens a project's page, installing into `root`.
    pub fn open_project(&mut self, root: PathBuf, project: u64, cx: &mut Context<Self>) {
        self.set_target(root, cx);
        self.show_project(project, cx);
    }

    /// Opens a project's page by id, where Browse installs now (a link in a
    /// description).
    pub fn show_project(&mut self, project: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::source::get_mod(project) })
                .await;
            this.update(cx, |this, cx| match r {
                Ok(m) => this.show_mod(m, cx),
                Err(e) => {
                    this.error = Some(cf::explain(&e, |e| {
                        format!("Couldn't load that project. Check your connection and try again. ({e:#})")
                    }));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows `m` in the panel, with its source and type's list behind it.
    fn show_mod(&mut self, m: cf::Mod, cx: &mut Context<Self>) {
        self.source_quiet(m.modrinth.is_some(), cx);
        self.switch_class(m.class_id.unwrap_or(cf::CLASS_MODS));
        self.restored = None;
        self.open_detail(m, cx);
        if !self.peek {
            self.run_search(false, cx);
        }
    }

    /// A description's link to a project: its panel shows a skeleton at
    /// once, then the project, found by the link's slug in one lookup; the
    /// list loads behind it. One that can't be found opens in the browser.
    fn open_desc_project(&mut self, url: String, link: hopper::source::ProjectLink, cx: &mut Context<Self>) {
        self.opening = Some(url.clone());
        cx.notify();
        let started = Instant::now();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::source::mod_from_link(&link) })
                .await;
            this.update(cx, |this, cx| {
                if this.opening.as_deref() != Some(url.as_str()) {
                    return;
                }
                match r {
                    Ok(m) => {
                        log::info!("description link {url}: shown in {} ms", started.elapsed().as_millis());
                        this.show_mod(m, cx);
                    }
                    Err(e) => {
                        log::warn!("description link {url}: {e:#}");
                        this.opening = None;
                        cx.open_url(&url);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows only `category` of `class`, with no search: a click on a
    /// project's category.
    fn filter_category(&mut self, class: u32, category: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_class(class);
        self.category = Some(category);
        self.restored = None;
        self.text.clear();
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.refilter(cx);
    }

    /// Category links for `m`'s stats; none in a panel beside the Library,
    /// which has no filters.
    fn on_category(&self, m: &cf::Mod, cx: &Context<Self>) -> Option<OnCategory> {
        if self.peek {
            return None;
        }
        let (view, class) = (cx.entity(), m.class_id.unwrap_or(self.class));
        Some(Rc::new(move |id, window, cx| {
            view.update(cx, |this, cx| this.filter_category(class, id, window, cx))
        }))
    }

    /// The project whose panel is open.
    pub fn selected_id(&self) -> Option<u64> {
        self.selected.as_ref().map(|m| m.id)
    }

    /// What Discord shows for this Browse (or peek): the type listed and
    /// site, or the project open. Never the search text.
    pub(crate) fn presence(&self) -> hopper::discord::Doing {
        use hopper::discord::{Doing, Kind};
        let kind = |c: u32| match c {
            cf::CLASS_MODPACKS => Kind::Modpacks,
            cf::CLASS_RESOURCE_PACKS => Kind::ResourcePacks,
            cf::CLASS_SHADERS => Kind::Shaders,
            cf::CLASS_DATAPACKS => Kind::DataPacks,
            cf::CLASS_WORLDS => Kind::Worlds,
            _ => Kind::Mods,
        };
        match &self.selected {
            Some(m) => Doing::Project {
                kind: kind(m.class_id.unwrap_or(self.class)),
                modrinth: m.modrinth.is_some(),
                name: m.name.clone(),
                version: String::new(),
                icon_url: m.logo.as_ref().and_then(|l| l.icon()).map(str::to_string),
                page_url: Some(m.page()),
            },
            None => Doing::Browsing { kind: kind(self.class), modrinth: self.modrinth },
        }
    }

    /// Where Browse is, for back and forward: the type shown and the
    /// project open.
    pub(crate) fn nav_loc(&self) -> (u32, Option<&cf::Mod>) {
        (self.class, self.selected.as_ref())
    }

    /// Goes back (or forward) to a place `nav_loc` gave.
    pub(crate) fn nav_restore(&mut self, class: u32, project: Option<cf::Mod>, cx: &mut Context<Self>) {
        if class != self.class {
            self.browse_class(class, cx);
        }
        match project {
            Some(m) if self.selected_id() != Some(m.id) => self.open_detail(m, cx),
            Some(_) => {}
            None => {
                self.stash_peek();
                self.selected = None;
                self.author = None;
            }
        }
        cx.notify();
    }

    /// Whether the project panel is open.
    pub fn is_open(&self) -> bool {
        self.selected.is_some() || self.author.is_some() || (self.peek && self.error.is_some())
    }

    /// Closes the project panel, whatever it shows (a project, an author, a
    /// load error). The one way to shut a peek from outside its own X: a
    /// click beside it, or another panel taking the dock. Keeps how far
    /// it was scrolled, as its own close does.
    pub fn dismiss_peek(&mut self, cx: &mut Context<Self>) {
        self.stash_peek();
        self.selected = None;
        self.author = None;
        self.error = None;
        cx.notify();
    }

    /// What a page with this peek docked beside it lays out by: whether
    /// it's open, and on which project.
    fn shown_key(&self) -> (bool, Option<u64>) {
        (self.is_open(), self.selected_id())
    }

    /// The project panel of `project` (`None` closes it), for an instance
    /// installed at `root`. Clicking the open one again closes it.
    pub fn peek_project(&mut self, root: PathBuf, project: Option<u64>, cx: &mut Context<Self>) {
        self.error = None;
        self.peeks += 1;
        match project {
            // The open panel stays up until the new project arrives.
            Some(p) if self.selected.as_ref().is_none_or(|m| m.id != p) => {
                self.open_project(root, p, cx)
            }
            _ => {
                self.stash_peek();
                self.selected = None;
            }
        }
        cx.notify();
    }

    /// Everything the author of `project` made, in the peek beside the page
    /// of the instance at `root` (the author link of a mod row). The panel
    /// is Browse's own author panel, so each project in it opens the way it
    /// does there.
    pub fn peek_author(&mut self, root: PathBuf, project: u64, cx: &mut Context<Self>) {
        self.set_target(root, cx);
        self.error = None;
        self.peeks += 1;
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { hopper::source::get_mod(project) }).await;
            this.update(cx, |this, cx| match r {
                Ok(m) => this.open_author(m, cx),
                Err(e) => {
                    this.error = Some(cf::explain(&e, |e| {
                        format!("Couldn't load that author. Check your connection and try again. ({e:#})")
                    }));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Like [`Self::peek_project`], for a Back or Forward step: the project
    /// comes back scrolled as far as it was, on the tab it was on.
    pub fn peek_back(&mut self, root: PathBuf, project: Option<u64>, cx: &mut Context<Self>) {
        self.restore_spot = project;
        self.peek_project(root, project, cx);
    }

    /// Searches for `text` (the box shows it on the next frame).
    pub fn find(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text.clone();
        self.pending_query = Some(text);
        self.close_for_query(cx);
        self.run_search(false, cx);
    }

    /// Puts `q` in the search box.
    pub fn set_query(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.text = q.trim().to_string();
        let q = q.to_string();
        self.search.update(cx, |s, cx| s.set_value(q, window, cx));
        self.close_for_query(cx);
        self.run_search(false, cx);
    }

    /// Back to a fresh Browse (the nav's Browse button): Modpacks, no
    /// search, every filter cleared.
    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.class = cf::CLASS_MODPACKS;
        self.category = None;
        self.game_version.clear();
        self.loader = Loader::Any;
        self.sort = start_sort(self.store.read(cx).settings()).for_source(self.modrinth);
        self.dest = None;
        self.selected = None;
        self.link_file = None;
        self.text.clear();
        self.memory.clear();
        self.restored = None;
        self.bookmarked = false;
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.refilter(cx);
    }

    /// Opens Browse on a class with no instance in mind.
    pub fn browse_class(&mut self, class: u32, cx: &mut Context<Self>) {
        self.host_for = None;
        self.browse_class_inner(class, cx);
    }

    /// Modpacks, to host one: `place` goes first in each pack's host menu.
    pub fn browse_packs_for_server(&mut self, place: Option<String>, cx: &mut Context<Self>) {
        self.host_for = Some(place);
        self.browse_class_inner(cf::CLASS_MODPACKS, cx);
    }

    fn browse_class_inner(&mut self, class: u32, cx: &mut Context<Self>) {
        if self.class == class {
            self.category = None;
            self.run_search(false, cx);
            return;
        }
        self.switch_class(class);
        self.search_or_restore(cx);
    }

    fn set_target(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let inst = store.instance(&root);
        let server = store.server(&root).map(|s| s.name.clone());
        self.filters_wait = None;
        if let Some(inst) = inst.filter(|i| !i.game_version.is_empty()) {
            self.game_version = inst.game_version.clone();
            self.loader = hopper::install::loader_of(inst);
        } else if let Some(name) = server {
            self.filters_wait = Some(root.clone());
            self.store.update(cx, |s, _| s.open_server_mods(&root, &name));
        } else if let Some(inst) = inst {
            self.game_version = inst.game_version.clone();
            self.loader = hopper::install::loader_of(inst);
        }
        self.want_server_folders(&root, cx);
        self.target = Some(root);
        self.dest = None;
    }

    /// The server waited for ([`Self::filters_wait`]) has been read.
    fn server_arrived(&mut self, cx: &mut Context<Self>) {
        let Some(root) = &self.filters_wait else { return };
        if self.target.as_ref() != Some(root) {
            self.filters_wait = None;
            return;
        }
        let Some(inst) = self.store.read(cx).instance(root) else { return };
        let (version, loader) = (inst.game_version.clone(), hopper::install::loader_of(inst));
        if version.is_empty() {
            return;
        }
        self.filters_wait = None;
        self.game_version = version;
        self.loader = loader;
        self.want_global(cx);
        self.refilter(cx);
    }

    /// Whether "Install into" offers servers: a Hopper Server takes mods and
    /// data packs.
    fn offers_servers(&self) -> bool {
        matches!(self.class, cf::CLASS_MODS | cf::CLASS_DATAPACKS)
    }

    /// What to pick under "Install into" when nothing is.
    fn pick_what(&self, cx: &App) -> &'static str {
        target_noun(self.offers_servers() && !self.store.read(cx).servers().is_empty())
    }

    /// Asks a paired server's panel where its data packs can go (the folders
    /// are on its machine), each time it's picked: worlds come and go.
    fn want_server_folders(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(h) = crate::store::on_hopper_server(root) else { return };
        let root = root.to_path_buf();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::hopperd::Client::for_remote(&h)?.datapack_folders(&h.id) })
                .await;
            this.update(cx, |this, cx| {
                match r {
                    Ok(dirs) => {
                        this.server_folders.insert(root, dirs);
                        cx.notify();
                    }
                    Err(e) => log::warn!("data pack folders: {e:#}"),
                }
            })
            .ok();
        })
        .detach();
    }

    /// The instance installs go to, shared with the store until it changes
    /// (the peek draws from it several times a redraw; a big pack's copy
    /// each time was most of the peek's frame).
    fn target(&self, cx: &App) -> Option<std::sync::Arc<Instance>> {
        self.target.as_ref().and_then(|t| self.store.read(cx).instance_shared(t))
    }

    fn category_key(&self) -> u32 {
        self.class | if self.modrinth { 1 << 31 } else { 0 }
    }

    // ---- loading -------------------------------------------------------

    fn load_versions(&mut self, cx: &mut Context<Self>) {
        crate::wakes::hit(&crate::wakes::VERSIONS);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { cf::minecraft_versions() })
                .await;
            this.update(cx, |this, cx| {
                match r {
                    Ok(v) => this.versions = v,
                    Err(e) => log::warn!("Minecraft versions: {e:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_categories(&mut self, cx: &mut Context<Self>) {
        let key = self.category_key();
        if self.categories.contains_key(&key) {
            return;
        }
        self.categories.insert(key, Vec::new());
        let (class, modrinth) = (self.class, self.modrinth);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    if modrinth {
                        hopper::modrinth::categories(class)
                    } else {
                        cf::categories(class)
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                if let Ok(c) = r {
                    let urls: Vec<String> = c.iter().map(|c| c.icon_url.clone()).collect();
                    this.categories.insert(key, c);
                    this.store
                        .update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A new search closes the project page open beside the list: it
    /// belongs to the results the search is replacing.
    fn close_for_query(&mut self, cx: &mut Context<Self>) {
        if !self.peek && self.is_open() {
            self.dismiss_peek(cx);
        }
    }

    /// Searches once typing pauses.
    fn search_soon(&mut self, cx: &mut Context<Self>) {
        self._debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            this.update(cx, |this, cx| this.run_search(false, cx)).ok();
        }));
    }

    fn run_search(&mut self, append: bool, cx: &mut Context<Self>) {
        self.searched = true;
        if self.bookmarked {
            // The saved list filters as you type; nothing to ask for.
            cx.notify();
            return;
        }
        self.load_categories(cx);
        if !self.modrinth && cf::api_key().is_none() {
            self.error = Some(
                "Searching CurseForge needs an API key: paste yours in Settings → CurseForge & Modrinth (it works right away), or switch to Modrinth."
                    .into(),
            );
            cx.notify();
            return;
        }
        self.generation += 1;
        self.loading = true;
        let generation = self.generation;
        if !append {
            // A new query starts at the top, with nothing "new" pending.
            self.stash_list();
            self.query_gen += 1;
            self.fresh.clear();
            self.card_meta.borrow_mut().clear();
            self._check = None;
            self.key_want = None;
            self.list.scroll_to(ListOffset::default());
            self.scroll_after.set(Some(ListOffset::default()));
            self.results_key = self.query_key();
            self.searched_text = self.text.clone();
            self.sent.clear();
        }
        let s = cf::Search {
            index: if append { self.fetched as u32 } else { 0 },
            ..self.search_params()
        };
        let modrinth = self.modrinth;
        let sifting = self.sifting();
        let from = s.index as usize;
        self._search = Some(cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::source::search(&s, modrinth) })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match r {
                    Ok((mods, page)) => {
                        let got = mods.len();
                        let urls: Vec<String> = mods
                            .iter()
                            .filter_map(|m| m.icon().map(str::to_string))
                            .collect();
                        if append {
                            // Skip any the "new" check already put on top.
                            let mods: Vec<cf::Mod> = mods
                                .into_iter()
                                .filter(|m| !this.results.iter().any(|r| r.id == m.id))
                                .collect();
                            this.results.extend(mods);
                        } else {
                            this.results = mods;
                            // The new list starts at the top.
                            this.scroll_after.set(Some(ListOffset::default()));
                        }
                        // Sifted pages say how far they read; others, how many they gave.
                        this.fetched = if sifting { (page.index + page.page_size) as usize } else { from + got };
                        this.stalled = sifting && got < cf::SIFT_FILL;
                        if !append {
                            this.fuzzy_results(cx);
                        }
                        this.total = page.total_count;
                        this.error = None;
                        if std::mem::take(&mut this.open_first)
                            && let Some(m) = this.results.first().cloned()
                        {
                            this.open_detail(m, cx);
                        }
                        if let Some(ix) = this.key_want.take().filter(|_| append) {
                            if ix < this.results.len() {
                                this.key_pick(ix, cx);
                            } else if !this.stalled && reload_for_key(got, this.fetched, page.total_count) {
                                // The page held only rows already listed:
                                // the key is still waiting, ask for the next.
                                this.key_want = Some(ix);
                                this.run_search(true, cx);
                            }
                        }
                        this.store
                            .update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
                        this.want_server_files(cx);
                    }
                    Err(e) => {
                        this.key_want = None;
                        this.error = Some(cf::explain(&e, |e| {
                            format!("Couldn't load results. Check your connection and try again. ({e:#})")
                        }))
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// The search the filters describe, from its first result.
    fn search_params(&self) -> cf::Search {
        cf::Search {
            class_id: self.class,
            text: self.text.clone(),
            game_version: self.game_version.clone(),
            loader: if matches!(self.class, cf::CLASS_MODS | cf::CLASS_MODPACKS) {
                self.loader
            } else {
                Loader::Any
            },
            category: self.category,
            sort: self.sort.for_source(self.modrinth),
            index: 0,
            min_downloads: self.min_downloads,
        }
    }

    /// Whether the pages are sifted here (CurseForge with a minimum).
    fn sifting(&self) -> bool {
        !self.modrinth && !self.bookmarked && self.min_downloads > 0
    }

    /// Whether the site has results past the ones read.
    fn has_more(&self) -> bool {
        let read = if self.sifting() { self.fetched } else { self.results.len() };
        !self.bookmarked && (read as u32) < self.total.min(10_000)
    }

    fn set_min_downloads(&mut self, notch: f32, cx: &mut Context<Self>) {
        let n = cf::MIN_DOWNLOADS[(notch.round() as usize).min(cf::MIN_DOWNLOADS.len() - 1)];
        if n == self.min_downloads {
            return;
        }
        self.min_downloads = n;
        self.store.update(cx, |s, cx| s.update_settings(|st| st.browse_min_downloads = n, cx));
        self.refilter(cx);
    }

    /// Looks up which Modrinth packs in the results have server files, in
    /// one request per page.
    fn want_server_files(&mut self, cx: &mut Context<Self>) {
        let versions: Vec<(u64, u64)> = self
            .results
            .iter()
            .filter(|m| {
                m.modrinth.is_some()
                    && m.class_id == Some(cf::CLASS_MODPACKS)
                    && m.main_file_id != 0
                    && !self.server_files.contains_key(&m.id)
            })
            .map(|m| (m.id, m.main_file_id))
            .collect();
        if versions.is_empty() {
            return;
        }
        // Asked for; a failed lookup shows no badge rather than asking again.
        for (p, _) in &versions {
            self.server_files.insert(*p, None);
        }
        cx.spawn(async move |this, cx| {
            let ids: Vec<u64> = versions.iter().map(|(_, v)| *v).collect();
            let r = cx
                .background_spawn(async move { hopper::browse::modrinth_server_files_for(&ids) })
                .await;
            this.update(cx, |this, cx| match r {
                Ok(found) => {
                    this.server_files.extend(found);
                    cx.notify();
                }
                Err(e) => log::warn!("Modrinth server files: {e:#}"),
            })
            .ok();
        })
        .detach();
    }

    /// The server files of a pack, as far as known: CurseForge's from the
    /// project's files, Modrinth's once looked up.
    fn server_files_of(&self, m: &cf::Mod) -> Option<ServerFiles> {
        if m.modrinth.is_some() {
            return self.server_files.get(&m.id).cloned().flatten();
        }
        if m.class_id.is_some_and(|c| c != cf::CLASS_MODPACKS) {
            return None;
        }
        hopper::browse::curse_server_files(m).or_else(|| match self.file_lists.get(&m.id) {
            Some(Load::Ready(files)) => hopper::browse::curse_server_files_in(m.id, m.main_file_id, files),
            _ => None,
        })
    }

    /// A modpack's server control, the same on cards and on the pack's
    /// page: a chip saying what a server gets (the author's server files,
    /// or one built from the client pack) and one "Make a server" button.
    /// Its menu says where (this PC or a paired Hopper Server, the place
    /// Browse was opened for first) and offers the server files' download.
    fn server_badge(
        &self,
        m: &cf::Mod,
        id: ElementId,
        long: bool,
        panels_override: Option<&[(String, String)]>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !hopper::browse::is_modpack(m, self.class) {
            return None;
        }
        let files = self.server_files_of(m);
        // A Modrinth pack not looked up yet may still have server files.
        if files.is_none() && m.modrinth.is_some() && !self.server_files.contains_key(&m.id) {
            return None;
        }
        let theme = cx.theme();
        // A card beside the open side panel is narrow: the chip goes and the
        // button is an icon (its tooltip says the same), so the title keeps
        // its room.
        let compact = !long && (self.is_open() || card_level(self.results_room.get()) >= 1);
        let chip = match &files {
            Some(_) => widgets::chip(theme.success).child("Server files"),
            None => widgets::chip(theme.warning).child("From client pack"),
        };
        let (store, name, pack) = (self.store.clone(), m.name.clone(), m.clone());
        let panels = match panels_override {
            Some(p) => p.to_vec(),
            None => paired_panels(&self.store, cx),
        };
        let host_for = self.host_for.clone();
        let button = Button::new(id).xsmall().outline().icon(IconName::Server).when(!compact, |b| b.label("Make a server"));
        let button = match (&files, panels.is_empty()) {
            // Nowhere else to put it and nothing else to offer: one click.
            (None, true) => button
                .tooltip("This pack has no server files: Hopper builds a server on this PC from the pack, leaving client-only mods out")
                .on_click(move |_, window, cx| {
                    // Not a click on the card: the page stays as it is.
                    cx.stop_propagation();
                    store.update(cx, |s, cx| s.set_server_tools(true, cx));
                    crate::host_dialog::open_for_client_pack(store.clone(), pack.clone(), None, window, cx)
                })
                .into_any_element(),
            _ if !long => {
                let (m, panels, files) = (pack, panels, files);
                button
                    .tooltip(if files.is_some() {
                        "Make a server from the pack author's server files"
                    } else {
                        "This pack has no server files: Hopper builds a server from the pack, leaving client-only mods out"
                    })
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_server_menu(m.clone(), files.clone(), panels.clone(), e.position(), window, cx);
                    }))
                    .into_any_element()
            }
            _ => button
                .tooltip(if files.is_some() {
                    "Make a server from the pack author's server files"
                } else {
                    "This pack has no server files: Hopper builds a server from the pack, leaving client-only mods out"
                })
                .dropdown_menu(move |mut menu, _, _| {
                    // Hosting is using server tools: it turns them on.
                    for (panel, label) in host_places(&panels, &host_for, "On this PC…", "On ") {
                        let (s, n, p) = (store.clone(), name.clone(), pack.clone());
                        let f = files.clone();
                        menu = menu.item(PopupMenuItem::new(label).icon(IconName::Server).on_click(move |_, window, cx| {
                            s.update(cx, |s, cx| s.set_server_tools(true, cx));
                            match &f {
                                Some(f) => crate::host_dialog::open_for_files(s.clone(), f.clone(), n.clone(), panel.clone(), window, cx),
                                None => crate::host_dialog::open_for_client_pack(s.clone(), p.clone(), panel.clone(), window, cx),
                            }
                        }));
                    }
                    if let Some(f) = files.clone() {
                        let (s1, n1, pid) = (store.clone(), name.clone(), pack.id);
                        let (s2, p2, at) = (store.clone(), pack.clone(), host_for.clone().flatten());
                        menu = menu
                            .separator()
                            .item(
                                PopupMenuItem::new("Build from the client pack instead…")
                                    .icon(IconName::ServerCog)
                                    .on_click(move |_, window, cx| {
                                        s2.update(cx, |s, cx| s.set_server_tools(true, cx));
                                        crate::host_dialog::open_for_client_pack(s2.clone(), p2.clone(), at.clone(), window, cx)
                                    }),
                            )
                            .item(PopupMenuItem::new("Download the server files…").icon(IconName::Download).on_click(
                                move |_, _, cx| {
                                    s1.update(cx, |s, _| s.note_server_files(pid));
                                    crate::dialogs::save_server_files(s1.clone(), f.clone(), n1.clone(), cx)
                                },
                            ));
                    }
                    menu
                })
                .into_any_element(),
        };
        Some(h_flex().flex_none().gap_1p5().items_center().when(!compact, |r| r.child(chip)).child(button).into_any_element())
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        self.stash_list();
        self.results.clear();
        self.run_search(false, cx);
    }

    /// Looks for the target's projects in its global pack folders (Paxi…),
    /// again whenever the folders changed: a pack deleted drops its
    /// "In Paxi" badge at once, one added is looked up.
    fn want_global(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.class, cf::CLASS_RESOURCE_PACKS | cf::CLASS_DATAPACKS) {
            return;
        }
        let Some(inst) = self.target(cx) else { return };
        if self._global_poll.is_none() {
            // Packs also change on disk, with no word to the store (a file
            // deleted by hand, or by a mod).
            self._global_poll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |this, cx| this.want_global(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        let info = self.global_info.entry(inst.root.clone()).or_default();
        // Called on every store change: look at the folders at most this often.
        if info.busy || info.checked.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        info.checked = Some(Instant::now());
        let stamp = hopper::instance_ops::global_packs_stamp(&inst);
        if info.stamp == Some(stamp) {
            return;
        }
        let before = info.matches.len();
        info.matches.retain(|(p, _, _)| p.exists());
        if info.matches.len() != before {
            self.rebuild_global(&inst.root);
            cx.notify();
        }
        let Some(info) = self.global_info.get_mut(&inst.root) else { return };
        info.busy = true;
        cx.spawn(async move |this, cx| {
            let root = inst.root.clone();
            let found = cx
                .background_spawn(async move { hopper::instance_ops::global_pack_matches(&inst) })
                .await;
            this.update(cx, |this, cx| {
                if let Some(info) = this.global_info.get_mut(&root) {
                    // A lookup that failed (offline) leaves out files that
                    // are still there: keep what was known of them.
                    let old = std::mem::take(&mut info.matches);
                    info.matches = found;
                    for m in old {
                        if m.0.exists() && !info.matches.iter().any(|n| n.0 == m.0) {
                            info.matches.push(m);
                        }
                    }
                    info.stamp = Some(stamp);
                    info.busy = false;
                }
                this.rebuild_global(&root);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn rebuild_global(&mut self, root: &Path) {
        let ids = self
            .global_info
            .get(root)
            .map(|i| i.matches.iter().map(|(_, id, name)| (*id, *name)).collect())
            .unwrap_or_default();
        self.global.insert(root.to_path_buf(), ids);
    }

    // ---- history -------------------------------------------------------

    fn place(&self) -> Place {
        Place {
            id: 0,
            class: self.class,
            text: self.searched_text.clone(),
            category: self.category,
            sort: self.sort,
            game_version: self.game_version.clone(),
            loader: self.loader,
            modrinth: self.modrinth,
            bookmarked: self.bookmarked,
            project: self.selected_id(),
            snap: None,
            peek_scroll: Point::default(),
        }
    }

    /// Keeps the list as it is now (results, pages loaded, scroll spot) on
    /// the place being left, before a new query replaces it.
    fn stash_list(&mut self) {
        if self.stepping || self.results.is_empty() || self.bookmarked {
            return;
        }
        let snap = Snap {
            key: self.results_key.clone(),
            results: self.results.clone(),
            total: self.total,
            fetched: self.fetched,
            stalled: self.stalled,
            scroll: self.list.logical_scroll_top(),
        };
        if let Some(p) = self.hist.get_mut(self.hist_at) {
            p.snap = Some(snap);
        }
        self.trim_snaps();
    }

    /// Lets go of the lists of the places farthest from this one, past
    /// [`SNAP_KEEP`]; stepping to one searches again.
    fn trim_snaps(&mut self) {
        while self.hist.iter().filter(|p| p.snap.is_some()).count() > SNAP_KEEP {
            let at = self.hist_at;
            let far = self.hist.iter().enumerate().filter(|(_, p)| p.snap.is_some()).max_by_key(|(i, _)| i.abs_diff(at)).map(|(i, _)| i);
            match far {
                Some(i) => self.hist[i].snap = None,
                None => break,
            }
        }
    }

    /// Notes that project `id` was looked at (opened, hovered ahead, planned),
    /// and lets go of what was loaded for the one looked at longest ago when
    /// more than [`RECENT_KEEP`] are held. The open project is never let go.
    fn touch_project(&mut self, id: u64) {
        if let Some(i) = self.recent.iter().position(|r| *r == id) {
            self.recent.remove(i);
        }
        self.recent.push_back(id);
        let open = self.selected_id();
        let mut dropped = false;
        while self.recent.len() > RECENT_KEEP {
            let Some(i) = self.recent.iter().position(|r| Some(*r) != open) else { break };
            let old = self.recent.remove(i).unwrap_or_default();
            self.detail.remove(&old);
            self.file_lists.remove(&old);
            self.pages.remove(&old);
            self.deps.remove(&old);
            self.comments.remove(&old);
            self.server_files.remove(&old);
            self.plans.retain(|k, _| k.0 != old);
            self.checks.retain(|k, _| k.0 != old);
            dropped = true;
        }
        if dropped {
            // The history keeps the projects it can step back to, no more.
            let kept: HashSet<u64> = self.hist.iter().filter_map(|p| p.project).chain(open).collect();
            self.hist_projects.retain(|id, _| kept.contains(id));
            hopper::heap::trim_soon();
        }
        if let Ok(mut r) = CACHE_REPORT.lock() {
            *r = format!(
                "browse caches: recent {}, pages {}, detail {}, files {}, deps {}, plans {}, checks {}, comments {}, history {} ({} lists), results {}",
                self.recent.len(),
                self.pages.len(),
                self.detail.len(),
                self.file_lists.len(),
                self.deps.len(),
                self.plans.len(),
                self.checks.len(),
                self.comments.len(),
                self.hist.len(),
                self.hist.iter().filter(|p| p.snap.is_some()).count(),
                self.results.len(),
            );
        }
    }

    /// Keeps how far the open project's panel is scrolled (and its tab),
    /// on the project and on the place being left.
    fn stash_peek(&mut self) {
        let (id, at) = (self.selected_id(), self.detail_scroll.offset());
        if let Some(id) = id {
            self.peek_spots.insert(id, PeekSpot { scroll: at, tab: self.detail_tab });
        }
        if let Some(p) = self.hist.get_mut(self.hist_at)
            && id.is_some()
            && p.project == id
        {
            p.peek_scroll = at;
        }
    }

    /// Switches between CurseForge and Modrinth where no window is at hand
    /// (history, a link): the search box follows on the next draw.
    fn source_quiet(&mut self, modrinth: bool, cx: &mut Context<Self>) {
        if self.modrinth == modrinth {
            return;
        }
        self.modrinth = modrinth;
        self.sort = self.sort.for_source(modrinth);
        self.source_ui = true;
        if !self.peek {
            self.store
                .update(cx, |s, cx| s.update_settings(|st| st.browse_modrinth = modrinth, cx));
        }
    }

    /// Notes where Browse is, when it's a new place (a search, a type,
    /// a category, a sort, a filter, the open project). The app's history
    /// holds the order; Browse keeps what each place showed.
    pub(crate) fn note_place(&mut self) {
        if self.peek || !self.searched {
            return;
        }
        let mut here = self.place();
        if self.hist.get(self.hist_at) == Some(&here) {
            return;
        }
        if let Some(m) = &self.selected {
            self.hist_projects.entry(m.id).or_insert_with(|| m.clone());
        }
        here.id = self.next_place;
        self.next_place += 1;
        self.hist.push(here);
        if self.hist.len() > HISTORY_KEEP {
            self.hist.remove(0);
        }
        self.hist_at = self.hist.len() - 1;
    }

    /// The place Browse is at, for the app's history (0 before a search).
    pub(crate) fn place_id(&self) -> u64 {
        self.hist.get(self.hist_at).map_or(0, |p| p.id)
    }

    /// Goes back (or forward) to a place `place_id` gave. False when it's
    /// gone (too old).
    pub(crate) fn goto_place(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.hist.iter().position(|p| p.id == id) else { return false };
        if at == self.hist_at && self.hist[at] == self.place() {
            return true;
        }
        // The place left keeps its list and scroll spots for the way back.
        self.stash_list();
        self.stash_peek();
        self.stepping = true;
        self.opening = None;
        // The list moves out of the history (it is stashed again on leaving)
        // instead of being held twice.
        let snap = self.hist[at].snap.take();
        let p = self.hist[at].clone();
        self.hist_at = at;
        self.source_quiet(p.modrinth, cx);
        if p.class != self.class {
            self.remember_type();
            self.class = p.class;
        }
        self.restored = None;
        self.bookmarked = p.bookmarked;
        self.category = p.category;
        self.sort = p.sort;
        self.game_version = p.game_version;
        self.loader = p.loader;
        self.dest = None;
        self.text = p.text.clone();
        self.pending_query = Some(p.text.clone());
        self.want_global(cx);
        let key = self.query_key();
        if !self.results.is_empty() && self.results_key == key && !self.bookmarked {
            // Same query as the list on screen (only the open project
            // differs): leave the list, and its scroll spot, alone.
        } else if let Some(snap) = snap.filter(|n| n.key == key && !self.bookmarked) {
            self.query_gen += 1;
            self.generation += 1;
            self.loading = false;
            self.error = None;
            self.fresh.clear();
            self.card_meta.borrow_mut().clear();
            self._check = None;
            self.results_key = snap.key;
            self.searched_text = p.text;
            self.results = snap.results;
            self.fetched = snap.fetched;
            self.stalled = snap.stalled;
            self.total = snap.total;
            self.scroll_after.set(Some(snap.scroll));
            self.load_categories(cx);
            self.want_server_files(cx);
        } else {
            self.refilter(cx);
        }
        self.restore_spot = p.project;
        match p.project {
            Some(id) if self.selected_id() != Some(id) => match self.hist_projects.get(&id).cloned() {
                Some(m) => self.open_detail(m, cx),
                None => self.selected = None,
            },
            Some(_) => {}
            None => {
                self.selected = None;
                self.author = None;
            }
        }
        // Not opened here (the same project, or one gone from memory):
        // nothing to put back later.
        self.restore_spot = None;
        if p.project.is_some() {
            self.detail_scroll.set_offset(p.peek_scroll);
            self.peek_scroll_after = Some(p.peek_scroll);
            self.peek_scroll_set = (Point::default(), 0);
        }
        self.stepping = false;
        cx.notify();
        true
    }

    fn open_detail(&mut self, m: cf::Mod, cx: &mut Context<Self>) {
        let id = m.id;
        self.touch_project(id);
        crate::img_log::want("peek", &format!("peek:{id}"));
        self.opening = None;
        let back = self.restore_spot.take().filter(|r| *r == id).and_then(|r| self.peek_spots.get(&r).copied());
        if self.selected_id() != Some(id) {
            self.drop_peek_images(cx);
            // Another project: the one left keeps its scroll and tab for
            // Back; the new one starts at its top, unless Back or Forward
            // is bringing it back to where it was.
            if !self.stepping {
                self.stash_peek();
            }
            let spot = back.unwrap_or_default();
            self.detail_scroll.set_offset(spot.scroll);
            self.peek_scroll_after = back.map(|b| b.scroll);
            self.peek_scroll_set = (Point::default(), 0);
            self.detail_tab = spot.tab;
            // Its issues start unsearched, open ones first.
            self.issues_query.clear();
            self.issues_filter = Default::default();
            self.issues_reset = true;
            self._issues_debounce = None;
            self.tab_opened(&m, self.detail_tab, cx);
        }
        // Files for the current Minecraft and loader filters (they follow the
        // target instance); the newest 50 overall are mostly other loaders.
        let gv = self.game_version.clone();
        let class = m.class_id.unwrap_or(cf::CLASS_MODS);
        let loader = if class == cf::CLASS_MODS {
            self.loader
        } else {
            Loader::Any
        };
        let urls: Vec<String> = m
            .screenshots
            .iter()
            .map(|s| s.thumb().to_string())
            .chain(m.icon().map(str::to_string))
            .collect();
        // The strip and icon show first, ahead of everything else queued.
        let mut mine = Vec::new();
        self.store.update(cx, |s, _| {
            for u in &urls {
                if s.want_image_in(u, crate::store::Lane::Now) {
                    mine.push(u.clone());
                }
            }
        });
        self.peek_images.extend(mine);
        self.want_plan(&m, cx);
        // The first comments load behind the peek, so the tab is there when
        // picked and shows its count. A failure stays quiet: the tab asks
        // again when opened. Asked once per project, not on every reopen.
        if has_comments(&m) && !self.comments.contains_key(&id) {
            self.want_comments(id, false, cx);
        }
        if m.modrinth.is_some()
            && m.class_id == Some(cf::CLASS_MODPACKS)
            && !matches!(self.server_files.get(&id), Some(Some(_)))
        {
            // A bookmark (or a hit not looked up yet): ask its versions.
            self.server_files.insert(id, None);
            cx.spawn(async move |this, cx| {
                let r = cx
                    .background_spawn(async move { hopper::browse::modrinth_latest_server_files(id) })
                    .await;
                this.update(cx, |this, cx| {
                    if let Ok(found) = r {
                        this.server_files.insert(id, found);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        self.author = None;
        // A bookmark is only a short record: ask for the full project (dates,
        // categories, versions, loaders, license, gallery) and fill the same
        // peek in. Offline, the saved fields stay.
        if hopper::bookmarks::is_slim(&m)
            && !hopper::sources::is_src(id)
            && self.looked_up.insert(id)
        {
            let saved = m.clone();
            cx.spawn(async move |this, cx| {
                let merged = cx
                    .background_spawn(async move {
                        let r = hopper::source::get_mod(id);
                        hopper::bookmarks::merge_lookup(&saved, r)
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if hopper::bookmarks::is_slim(&merged) {
                        // Failed: asked again the next time it opens.
                        this.looked_up.remove(&id);
                        return;
                    }
                    // The saved list shows the fresh count and author next time.
                    let _ = hopper::bookmarks::with(|b| b.refresh(&merged));
                    let urls: Vec<String> = merged
                        .screenshots
                        .iter()
                        .map(|s| s.thumb().to_string())
                        .chain(merged.icon().map(str::to_string))
                        .collect();
                    if let Some(h) = this.hist_projects.get_mut(&id) {
                        *h = merged.clone();
                    }
                    if this.selected_id() == Some(id) {
                        // The page may have brought a fuller gallery already.
                        let shots = this.selected.as_ref().map(|s| s.screenshots.clone()).unwrap_or_default();
                        let mut merged = merged;
                        if shots.len() > merged.screenshots.len() {
                            merged.screenshots = shots;
                        }
                        let mut mine = Vec::new();
                        this.store.update(cx, |s, _| {
                            for u in &urls {
                                if s.want_image_in(u, crate::store::Lane::Now) {
                                    mine.push(u.clone());
                                }
                            }
                        });
                        this.peek_images.extend(mine);
                        this.selected = Some(merged);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        self.selected = Some(m);
        // Shown before (Back to it): keep its page while it's asked again,
        // so the panel can scroll back to where it was.
        if !matches!(self.detail.get(&id), Some(Load::Ready(_))) {
            self.detail.insert(id, Load::Loading);
        }
        if !matches!(self.file_lists.get(&id), Some(Load::Ready(_))) {
            self.file_lists.insert(id, Load::Loading);
        }
        // The description and gallery show as soon as they're in (at once
        // when a hover asked for them); the files follow on their own.
        self.want_page(id, cx);
        self.show_page(id, cx);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    // The player opened this page: a GitHub mod's files are
                    // asked for again, not taken from a recent answer.
                    let mut files = hopper::source::files_checked(id, &gv, loader, hopper::sources::Check::Manual)?;
                    hopper::modrinth::only_data_pack_files(id, class, &mut files);
                    // Dependencies of the newest release that fits, like
                    // CurseForge's Relations tab.
                    let deps = files
                        .iter()
                        .find(|f| f.release_type == 1)
                        .or(files.first())
                        .map(dependencies)
                        .unwrap_or_default();
                    anyhow::Ok((files, deps))
                })
                .await;
            this.update(cx, |this, cx| {
                match r {
                    Ok((files, deps)) => {
                        let urls: Vec<String> = deps
                            .iter()
                            .filter_map(|(d, _)| d.icon().map(str::to_string))
                            .collect();
                        this.store.update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
                        this.deps.insert(id, deps);
                        // A newer file here that the update check missed
                        // (CurseForge's project index can lag a fresh file)
                        // joins the target's updates, as Versions does.
                        let cf_project = !hopper::modrinth::is_mr(id) && !hopper::sources::is_src(id);
                        if let Some(t) = this
                            .target(cx)
                            .filter(|t| cf_project && t.addons.iter().any(|a| a.project_id == id))
                        {
                            let fit: Vec<cf::File> = files
                                .iter()
                                .filter(|f| f.fits(&t.game_version, hopper::install::loader_of(&t)))
                                .cloned()
                                .collect();
                            this.store.update(cx, |s, cx| {
                                if s.note_update(&t.root, &fit, id) {
                                    cx.notify();
                                }
                            });
                        }
                        this.file_lists.insert(id, Load::Ready(files));
                    }
                    Err(e) => {
                        this.file_lists.insert(id, Load::Failed(format!("{e:#}")));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Asks for project `id`'s page (description and gallery), unless it's
    /// here and fresh or already on its way. A hover asks ahead of the
    /// click; opening it then shows the page at once.
    fn want_page(&mut self, id: u64, cx: &mut Context<Self>) {
        match self.pages.get(&id) {
            Some((_, PageLoad::Pending)) => return,
            Some((at, PageLoad::Ready(_))) if at.elapsed() < PAGE_FRESH => return,
            _ => {}
        }
        if self.pages.len() > 64 {
            self.pages
                .retain(|_, (at, p)| matches!(p, PageLoad::Pending) || at.elapsed() < PAGE_FRESH);
        }
        self.touch_project(id);
        self.pages.insert(id, (std::time::Instant::now(), PageLoad::Pending));
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let (desc, shots) = hopper::source::page(id)?;
                    let images = hopper::richtext::images(&desc);
                    anyhow::Ok((hopper::richtext::to_segments(&desc), images, shots))
                })
                .await;
            this.update(cx, |this, cx| {
                let load = match r {
                    Ok((segments, images, shots)) => PageLoad::Ready(Rc::new(Page {
                        segments: Rc::new(segments),
                        images: Rc::new(images),
                        shots,
                    })),
                    Err(e) => PageLoad::Failed(format!("{e:#}")),
                };
                this.pages.insert(id, (std::time::Instant::now(), load));
                if this.selected_id() == Some(id) {
                    this.show_page(id, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Puts project `id`'s page into the open peek once it's in: the full
    /// gallery (Modrinth's search hits carry 350px copies), the description
    /// and its pictures, the first few with the strip.
    fn show_page(&mut self, id: u64, cx: &mut Context<Self>) {
        let page = match self.pages.get(&id) {
            Some((_, PageLoad::Ready(p))) => p.clone(),
            Some((_, PageLoad::Failed(e))) => {
                // Shown before: what it had stays.
                if !matches!(self.detail.get(&id), Some(Load::Ready(_))) {
                    self.detail.insert(id, Load::Failed(e.clone()));
                }
                return;
            }
            _ => return,
        };
        let mut mine = Vec::new();
        if let Some(shots) = page.shots.as_ref().filter(|s| !s.is_empty()) {
            if let Some(m) = self.selected.as_mut().filter(|m| m.id == id) {
                m.screenshots = shots.clone();
            }
            if let Some(m) = self.hist_projects.get_mut(&id) {
                m.screenshots = shots.clone();
            }
            self.store.update(cx, |s, _| {
                for x in shots {
                    if s.want_image_in(x.thumb(), crate::store::Lane::Now) {
                        mine.push(x.thumb().to_string());
                    }
                }
            });
        }
        // In page order, so what's on screen first comes first. The
        // description's GIFs play (see `anim_tick`).
        self.store.update(cx, |s, _| {
            for (i, k) in page.images.iter().enumerate() {
                let lane = if i < 4 { crate::store::Lane::Now } else { crate::store::Lane::Soon };
                if s.want_anim_in(k, lane) {
                    mine.push(k.clone());
                }
            }
        });
        self.peek_images.extend(mine);
        self.detail.insert(
            id,
            Load::Ready(Detail {
                segments: page.segments.clone(),
                images: page.images.clone(),
            }),
        );
        // The gallery may have changed: its full-size pictures are queued again.
        self.warmed = None;
        if self.selected_id() == Some(id)
            && let Some(at) = self.peek_scroll_after
        {
            self.detail_scroll.set_offset(at);
        }
    }

    /// Puts the panel back where Back or Forward left it. The offset is
    /// clamped to the page's height each frame, and a page that was just
    /// drawn is shorter than it ends up (images and text still laying out),
    /// so the spot is asked for again each frame until the page is tall
    /// enough, or the user scrolls, or it has had its chance.
    fn restore_peek_scroll(&mut self, window: &mut Window) {
        let Some(want) = self.peek_scroll_after else { return };
        if self.selected.is_none() || self.author.is_some() || want.y == px(0.) {
            self.peek_scroll_after = None;
            return;
        }
        let ready = self.selected.as_ref().is_some_and(|m| matches!(self.detail.get(&m.id), Some(Load::Ready(_))));
        let (last, tries) = self.peek_scroll_set;
        let now = self.detail_scroll.offset();
        // Scrolled further down than where it was put: the user (a clamp
        // only ever pulls it back up).
        if tries > 0 && now.y < last.y - px(2.) {
            self.peek_scroll_after = None;
            return;
        }
        if tries > 300 {
            self.peek_scroll_after = None;
            return;
        }
        if !ready {
            self.peek_scroll_set = (now, tries + 1);
            window.request_animation_frame();
            return;
        }
        let room = self.detail_scroll.max_offset().y;
        let fits = -want.y <= room + px(1.);
        // Held for a couple of frames at full height: it stays.
        if fits && tries >= 2 && (now.y - want.y).abs() <= px(1.) {
            self.peek_scroll_after = None;
            return;
        }
        self.detail_scroll.set_offset(want);
        self.peek_scroll_set = (want, tries + 1);
        window.request_animation_frame();
    }

    /// A hovered result: its page, icon and gallery strip load ahead.
    fn prefetch(&mut self, m: &cf::Mod, cx: &mut Context<Self>) {
        self.want_page(m.id, cx);
        let urls: Vec<String> = m
            .screenshots
            .iter()
            .map(|s| s.thumb().to_string())
            .chain(m.icon().map(str::to_string))
            .collect();
        self.store.update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
    }

    /// While a peek is open its gallery's full-size pictures load in the
    /// background, a couple at a time behind everything on screen (see
    /// `Lane::Later`), so the viewer opens on a sharp picture. The first
    /// [`WARM_MAX`] only; animated ones play from the whole file, which can
    /// be huge, so they wait to be opened.
    fn warm_viewer(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(m) = self.selected.as_ref() else { return };
        let ready = matches!(self.detail.get(&m.id), Some(Load::Ready(_)));
        if self.warmed == Some((m.id, ready)) {
            return;
        }
        self.warmed = Some((m.id, ready));
        // A Modrinth hit's gallery is the small copies until its page is in.
        if m.modrinth.is_some() && !ready {
            return;
        }
        let cap = crate::image_viewer::cap(window);
        let keys: Vec<String> = m
            .screenshots
            .iter()
            .map(|s| s.url.as_str())
            .filter(|u| !hopper::imgcache::path_for(u).is_some_and(|p| hopper::imgcache::maybe_animated(&p)))
            .take(WARM_MAX)
            .map(|u| crate::image_viewer::still_key(u, cap))
            .collect();
        let mut mine = Vec::new();
        self.store.update(cx, |s, _| {
            for k in &keys {
                if s.want_image_in(k, crate::store::Lane::Later) {
                    mine.push(k.clone());
                }
            }
        });
        self.peek_images.extend(mine);
    }

    /// Calls off the pictures the peek queued that haven't started: it
    /// closed or moved to another project.
    fn drop_peek_images(&mut self, cx: &mut Context<Self>) {
        self.warmed = None;
        if self.peek_images.is_empty() {
            return;
        }
        let gone = std::mem::take(&mut self.peek_images);
        self.store.update(cx, |s, _| s.cancel_images(&gone));
    }

    /// Lists everything by the author of `m` in the panel.
    fn open_author(&mut self, m: cf::Mod, cx: &mut Context<Self>) {
        let name = m.author().to_string();
        if name.is_empty() {
            return;
        }
        self.author = Some(AuthorPanel {
            of: m.clone(),
            name: name.clone(),
            projects: Load::Loading,
        });
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::source::author_projects(&m) })
                .await;
            this.update(cx, |this, cx| {
                let Some(a) = this.author.as_mut().filter(|a| a.name == name) else { return };
                a.projects = match r {
                    Ok(v) => {
                        let urls: Vec<String> =
                            v.iter().filter_map(|m| m.icon().map(str::to_string)).collect();
                        this.store
                            .update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
                        Load::Ready(v)
                    }
                    Err(e) => Load::Failed(format!("{e:#}")),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The panel's close X: the full header, the compact bar and the author
    /// page all build it here, so it looks and works the same in each.
    fn close_button(&self, id: &'static str, cx: &Context<Self>) -> Button {
        Button::new(id).ghost().small().icon(IconName::X).tooltip("Close").on_click(cx.listener(|this, _, _, cx| {
            this.stash_peek();
            this.selected = None;
            this.author = None;
            cx.notify();
        }))
    }

    /// "by …", opening the author's projects. `small` for the compact bar
    /// over the open project.
    fn author_link(&self, m: &cf::Mod, id: ElementId, small: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        if m.author().is_empty() {
            return div().into_any_element();
        }
        let (m1, hover) = (m.clone(), theme.primary);
        div()
            .id(id)
            // In a narrow card the author is cut short well before the
            // project's name is (the name is what's read).
            .flex_shrink(8.)
            .min_w(rems(3.))
            .truncate()
            .when(small, |d| d.text_xs())
            .when(!small, |d| d.text_sm())
            .text_color(theme.muted_foreground)
            .clickable(cx)
            .hover(move |s| s.text_color(hover).underline())
            .child(format!("by {}", m.author()))
            .on_click(cx.listener(move |this, _, _, cx| {
                // Not a click on the card under it.
                cx.stop_propagation();
                this.open_author(m1.clone(), cx);
            }))
            .into_any_element()
    }

    /// The plan key for installing `m` into `target`, when the install
    /// resolves dependencies (not modpacks, worlds or data packs).
    fn plan_key(&self, m: &cf::Mod, target: &Instance) -> Option<PlanKey> {
        let class = m.class_id.unwrap_or(self.class);
        let plain = !hopper::browse::is_modpack(m, self.class)
            && !matches!(class, cf::CLASS_WORLDS | cf::CLASS_DATAPACKS);
        plain.then(|| (m.id, target.root.clone(), target.addons.len()))
    }

    /// Whether the panel of `m` has an install row: all but modpacks (they
    /// make a new instance, with their own buttons).
    fn has_install_card(&self, m: &cf::Mod) -> bool {
        !hopper::browse::is_modpack(m, self.class)
    }

    fn plan_for(&self, m: &cf::Mod, target: Option<&Instance>) -> Option<&Load<Rc<Plan>>> {
        self.plans.get(&self.plan_key(m, target?)?)
    }

    /// Works out what installing `m` into the target would add, once.
    fn want_plan(&mut self, m: &cf::Mod, cx: &mut Context<Self>) {
        let Some(inst) = self.target(cx) else { return };
        let Some(key) = self.plan_key(m, &inst) else { return };
        if installed_as(&inst, m).is_some() {
            self.want_loose_update(m, &inst, cx);
            return;
        }
        if self.plans.contains_key(&key) {
            return;
        }
        self.touch_project(m.id);
        // Installing changes the mod count in the key: the plans and checks
        // of the older counts are no use any more.
        self.plans.retain(|k, _| !(k.0 == key.0 && k.1 == key.1));
        self.checks.retain(|k, _| !(k.0 == key.0 && k.1 == key.1));
        self.plans.insert(key.clone(), Load::Loading);
        let (m, class) = (m.clone(), Some(m.class_id.unwrap_or(self.class)));
        cx.spawn(async move |this, cx| {
            let (inst2, m2) = (inst.clone(), m.clone());
            let r = cx
                .background_spawn(async move {
                    let f = hopper::install::best_file(m.id, class, &inst)?
                        .ok_or_else(|| anyhow::anyhow!(hopper::browse::NO_FILE))?;
                    let p = hopper::install::plan(&inst, &m, &f, None)?;
                    Ok::<_, anyhow::Error>((p, f))
                })
                .await;
            this.update(cx, |this, cx| {
                let load = match r {
                    Ok((p, f)) => {
                        // Mods only: a resource pack's needs have no ranges.
                        if m2.class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS {
                            this.want_check(key.clone(), (*inst2).clone(), m2, f, p.clone(), cx);
                        }
                        let urls: Vec<String> = p
                            .extra()
                            .iter()
                            .filter_map(|(d, _)| d.icon().map(str::to_string))
                            .chain(p.kept.iter().filter(|k| !k.icon.is_empty()).map(|k| k.icon.clone()))
                            .collect();
                        this.store
                            .update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
                        Load::Ready(Rc::new(p))
                    }
                    Err(e) => Load::Failed(format!("{e:#}")),
                };
                this.plans.insert(key, load);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A newer file for `m` when it's a pack in the instance's folders with
    /// no record (the Packs tab's flow: the file's project is looked up, then
    /// its versions). `None` while that isn't known, or for a recorded mod.
    fn loose_update(&self, m: &cf::Mod, t: &Instance) -> Option<(hopper::instance_ops::PackFile, crate::pack_lookup::Found)> {
        // Mods and modpacks are always recorded; nothing loose to look at.
        if m.id == 0
            || matches!(m.class_id, Some(cf::CLASS_MODS | cf::CLASS_MODPACKS))
            || hopper::browse::installed_addon(t, m).is_some()
        {
            return None;
        }
        let files = hopper::browse::loose_files(t).files_of(m);
        // The lookup may have found it on the other site: same project by slug or name.
        crate::pack_lookup::update_among(&files, |p| hopper::browse::LooseProject::of(p).is(m))
    }

    /// The Update button for a pack with no record: replaces its file, as
    /// the Packs tab does. One look for the list row, the peek's bar and the
    /// page's bar.
    fn loose_update_button(
        &self,
        id: ElementId,
        m: &cf::Mod,
        root: &Path,
        p: hopper::instance_ops::PackFile,
        f: crate::pack_lookup::Found,
        cx: &App,
    ) -> Button {
        let (store, root) = (self.store.clone(), root.to_path_buf());
        site_primary(Button::new(id), m.modrinth.is_some(), cx)
            .small()
            .icon(IconName::Download)
            .label("Update")
            .tooltip("A newer file is out; replaces the installed one")
            .on_click(move |_, _, cx| {
                // Not a click on the card: the page stays as it is.
                cx.stop_propagation();
                crate::pack_lookup::update(&store, root.clone(), &p, &f, None, cx)
            })
    }

    /// Opening Browse on a pack type: looks up the instance's pack files
    /// once (one batched lookup, then their versions), so rows offer Update
    /// for packs with no record without the Packs tab having run. Rows only
    /// read the answers; none asks the network.
    fn want_cold_lookup(&mut self, cx: &mut Context<Self>) {
        let class = self.class;
        let Some(root) = self.target.clone() else { return };
        if !matches!(class, cf::CLASS_RESOURCE_PACKS | cf::CLASS_SHADERS) || self.cold_checked.contains(&(root.clone(), class)) {
            return;
        }
        // Not before the instance is known to the store: asked again next frame.
        let Some(inst) = self.target(cx) else { return };
        self.cold_checked.insert((root, class));
        let files: Vec<_> = hopper::browse::loose_pack_paths(&inst, class).iter().map(|p| crate::pack_lookup::file_at(p)).collect();
        if files.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let work = cx
                .background_spawn(async move {
                    crate::pack_lookup::look_up(&files, class, &|_| {});
                    crate::pack_lookup::check_versions(&files, &inst)
                })
                .await;
            if work {
                this.update(cx, |_, cx| cx.notify()).ok();
            }
        })
        .detach();
    }

    /// Looks up the loose files of `m` and their versions, once, so the
    /// panel can offer Update where the Packs tab would (it redraws as the
    /// answers land).
    fn want_loose_update(&mut self, m: &cf::Mod, t: &Instance, cx: &mut Context<Self>) {
        if m.id == 0 || hopper::browse::installed_addon(t, m).is_some() {
            return;
        }
        if !self.loose_checked.insert((t.root.clone(), m.id)) {
            return;
        }
        let files: Vec<_> = hopper::browse::loose_files(t).files_of(m).iter().map(|p| crate::pack_lookup::file_at(p)).collect();
        if files.is_empty() {
            return;
        }
        let (class, inst) = (m.class_id.unwrap_or(self.class), t.clone());
        cx.spawn(async move |this, cx| {
            let work = cx
                .background_spawn(async move {
                    crate::pack_lookup::look_up(&files, class, &|_| {});
                    crate::pack_lookup::check_versions(&files, &inst)
                })
                .await;
            if work {
                this.update(cx, |_, cx| cx.notify()).ok();
            }
        })
        .detach();
    }

    /// Reads what the plan's files need (versions) off the network, once,
    /// after the plan shows. Never holds the Install button.
    fn want_check(&mut self, key: PlanKey, inst: Instance, m: cf::Mod, f: cf::File, p: Plan, cx: &mut Context<Self>) {
        if self.checks.contains_key(&key) {
            return;
        }
        self.checks.insert(key.clone(), Load::Loading);
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { hopper::depcheck::check(&inst, &m, &f, &p) }).await;
            this.update(cx, |this, cx| {
                let load = match r {
                    Ok(c) => {
                        let urls: Vec<String> = c.needs.iter().filter(|n| !n.icon.is_empty()).map(|n| n.icon.clone()).collect();
                        this.store.update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
                        Load::Ready(Rc::new(c))
                    }
                    // Offline or slow: the card stays as the plan drew it.
                    Err(e) => Load::Failed(format!("{e:#}")),
                };
                this.checks.insert(key, load);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn install(
        &mut self,
        m: cf::Mod,
        file: Option<cf::File>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.install_as(m, file, false, window, cx)
    }

    /// Whether Install offers "Install for me only" for `m` (right-click,
    /// Shift-click): the target is a pack kept the same as friends (a group
    /// copy, or shared with a friend), and `m` lands in its mods, resource
    /// packs or shaders. Otherwise Install is the only action.
    fn offers_for_me(&self, m: &cf::Mod, cx: &App) -> bool {
        let class = m.class_id.unwrap_or(self.class);
        if hopper::browse::is_modpack(m, self.class) || ![cf::CLASS_MODS, cf::CLASS_RESOURCE_PACKS, cf::CLASS_SHADERS].contains(&class) {
            return false;
        }
        let Some(t) = self.target.as_ref() else { return false };
        self.store.read(cx).synced_with(t).is_some()
    }

    /// Install's right-click menu where it offers "… for me only", with
    /// the hint in its tooltip (`tip`: what it said before, if anything).
    /// The button's own click reads Shift ([`Self::install_click`]).
    fn install_with_menu(&self, b: Button, m: &cf::Mod, file: Option<cf::File>, label: &str, tip: Option<SharedString>, cx: &Context<Self>) -> AnyElement {
        if !self.offers_for_me(m, cx) {
            return match tip {
                Some(t) => b.tooltip(t).into_any_element(),
                None => b.into_any_element(),
            };
        }
        let hint = widgets::for_me_tip(tip.as_deref(), label);
        let (view, m, label) = (cx.entity(), m.clone(), label.to_string());
        div()
            .flex_none()
            .context_menu(move |menu, _, _| {
                let (v1, v2, m1, m2, f1, f2) = (view.clone(), view.clone(), m.clone(), m.clone(), file.clone(), file.clone());
                menu.item(PopupMenuItem::new(label.clone()).icon(IconName::Download).on_click(move |_, window, cx| {
                    v1.update(cx, |this, cx| this.install_as(m1.clone(), f1.clone(), false, window, cx))
                }))
                .item(PopupMenuItem::new(format!("{label} for me only")).icon(IconName::Monitor).on_click(move |_, window, cx| {
                    v2.update(cx, |this, cx| this.install_as(m2.clone(), f2.clone(), true, window, cx))
                }))
            })
            .child(b.tooltip(hint))
            .into_any_element()
    }

    /// A click on Install: Shift makes it "for me only" where that's offered.
    fn install_click(&mut self, m: cf::Mod, file: Option<cf::File>, e: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let only_here = e.modifiers().shift && self.offers_for_me(&m, cx);
        self.install_as(m, file, only_here, window, cx)
    }

    /// Installs `m` (`file`, else the best one); `only_here`: "Install for
    /// me only", kept out of friends sync with what it brings along.
    fn install_as(
        &mut self,
        m: cf::Mod,
        file: Option<cf::File>,
        only_here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let browsing = m.class_id.unwrap_or(self.class);
        let pack = hopper::browse::is_modpack(&m, browsing);
        let picked = file.as_ref().map(|f| f.id);
        let server_file = file.as_ref().map(|f| server_id(f.id, f.modrinth.as_ref().map(|v| v.version_id.as_str())));
        let (pending, _, fetch) = self.install_state(m.id, pack, cx);
        // The download window is on it (or it failed there): show the
        // window, or try again.
        if let Some(v) = fetch {
            crate::fetch_progress::click(&self.store, &v, cx);
            return;
        }
        if pending {
            return;
        }
        let target = self.target(cx);
        if !pack && target.is_none() {
            window.push_notification(
                Notification::warning(format!("Pick {} to install into.", self.pick_what(cx))),
                cx,
            );
            return;
        }
        let only_here = only_here && !pack && target.is_some();
        // The job marks the mod and what it brings along (saved before any
        // file lands) and takes the marks back if the install fails, so
        // nothing is marked here ahead of it.
        let rel = target.as_ref().and_then(|t| self.dest_for_class(t, browsing, cx));
        let dest = target.as_ref().zip(rel.as_ref()).map(|(t, d)| t.root.join(d));
        let title = match &target {
            Some(t) if only_here => format!("Installing {} into {}, only on this PC", m.name, t.name),
            Some(t) if !pack => format!("Installing {} into {}", m.name, t.name),
            _ => format!("Installing {}", m.name),
        };
        let root = PathBuf::from(&self.store.read(cx).settings().instances_root);
        // Into an instance: it counts as busy until done, so nothing else
        // changes it meanwhile. A modpack makes a new instance.
        let into = target.as_ref().filter(|_| !pack).map(|t| t.root.clone());
        let project = m.id;
        let server_project = server_id(m.id, m.modrinth.as_deref());
        let pack_name = m.name.clone();
        // Into a server on a Hopper Server: its panel installs the picked
        // file, else the best one.
        let remote = into.as_ref().and_then(|r| crate::store::on_hopper_server(r).map(|h| (r.clone(), h)));
        let local = move |job: &hopper::jobs::Job| {
            if pack {
                job.announce();
                job.presence(pack_name.clone(), false);
            }
            let place = hopper::browse::Placement {
                instances_root: &root,
                target: target.map(|t| (*t).clone()),
                dest,
                only_here,
            };
            // Website-only files (the project or a dependency) land on the
            // instance's pending list; the download window gets their pages.
            // A new pack's instance is read once it exists.
            let before = place.target.as_ref().map(|i| crate::store::Before::at(&i.root)).unwrap_or_default();
            let (changed, line) = hopper::browse::install_project(&m, file, browsing, place, job)?;
            job.detail(line);
            Ok(Msg::added(changed, &before, Some(project)))
        };
        type Work = Box<dyn FnOnce(&hopper::jobs::Job) -> anyhow::Result<Msg> + Send>;
        let sent = Arc::new(AtomicBool::new(false));
        let mark = sent.clone();
        let work: Work = match remote {
            Some((at, h)) => Box::new(move |job: &hopper::jobs::Job| {
                let c = hopper::hopperd::Client::for_remote(&h)?;
                let mut body = server_install_body(&h.id, browsing, rel);
                body["project"] = server_project.into();
                body["file"] = server_file.into();
                let v = c.run_job(SERVER_INSTALL, body, job)?;
                mark.store(browsing == cf::CLASS_DATAPACKS, Relaxed);
                job.detail(v["line"].as_str().unwrap_or_default().to_string());
                Ok(Msg::InstanceChanged(at))
            }),
            None => Box::new(local),
        };
        let store = self.store.read(cx);
        match &into {
            Some(r) => store.spawn_instance_job(r, title.clone(), work),
            None => store.spawn_job(title.clone(), work),
        }
        // The job just started: the newest unfinished one with this title.
        let job = store
            .jobs()
            .snapshot()
            .iter()
            .filter(|j| j.title == title && !j.done)
            .map(|j| j.id)
            .max();
        self.pending.push(Pending {
            project,
            file: picked,
            target: into,
            job,
            ended: None,
            sent,
        });
        self.tick_installs(cx);
        cx.notify();
    }

    /// Keeps the Install buttons' progress moving while installs run.
    fn tick_installs(&mut self, cx: &mut Context<Self>) {
        if self.install_tick.is_none() {
            self.install_tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    let more = this
                        .update(cx, |this, cx| {
                            let more = this.pending.iter().any(|p| p.ended.is_none());
                            if more {
                                cx.notify();
                            } else {
                                this.install_tick = None;
                            }
                            more
                        })
                        .unwrap_or(false);
                    if !more {
                        break;
                    }
                }
            }));
        }
    }

    /// Whether an install of `project` into the current target (or as a new
    /// instance, for a modpack) is under way, and why one can't start now.
    /// (installing now, why it can't, how far the install is).
    /// The project's pending install against the file `file` from the
    /// Files list: (it's this file, it's another of its files).
    fn file_pending(&self, project: u64, pack: bool, file: u64) -> (bool, bool) {
        let into = if pack { None } else { self.target.as_ref() };
        match self.pending.iter().find(|p| p.project == project && p.target.as_ref() == into) {
            Some(p) if p.file == Some(file) => (true, false),
            Some(_) => (false, true),
            None => (false, false),
        }
    }

    fn install_state(&self, project: u64, pack: bool, cx: &App) -> (bool, Option<f32>, Option<crate::fetch_progress::FetchView>) {
        let into = if pack { None } else { self.target.as_ref() };
        // Website-only files of this install, in the download window. A
        // pack's are in the instance it made.
        let fetch = match into {
            Some(r) => self.store.read(cx).fetch_view(Some(r), project),
            None if pack => self.store.read(cx).fetch_view(None, project),
            None => None,
        };
        let p = self
            .pending
            .iter()
            .find(|p| p.project == project && p.target.as_ref() == into && p.ended.is_none());
        let pending = self
            .pending
            .iter()
            .any(|p| p.project == project && p.target.as_ref() == into);
        let progress = p
            .and_then(|p| p.job)
            .and_then(|j| self.store.read(cx).job_state(j))
            .filter(|j| !j.done)
            .and_then(|j| j.progress);
        (pending, progress, fetch)
    }

    /// Lets go of installs that ended: at once when they failed or the
    /// instance shows the project, else a few seconds after.
    fn check_pending(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_empty() {
            return;
        }
        let store = self.store.read(cx);
        let jobs = store.jobs().snapshot();
        let now = Instant::now();
        let mut ended_now = false;
        let mut failed = Vec::new();
        for (i, p) in self.pending.iter_mut().enumerate() {
            if p.ended.is_some() {
                continue;
            }
            let state = p.job.and_then(|id| jobs.iter().find(|j| j.id == id));
            if state.is_none_or(|j| j.done) {
                p.ended = Some(now);
                ended_now = true;
                if state.is_some_and(|j| j.error.is_some()) {
                    failed.push(i);
                }
                if p.sent.load(Relaxed)
                    && let Some(target) = &p.target
                {
                    self.sent.insert((target.clone(), p.project));
                }
            }
        }
        let installed = |p: &Pending| match &p.target {
            Some(r) => store
                .instance(r)
                .is_some_and(|i| i.addons.iter().any(|a| a.project_id == p.project)),
            None => store
                .instances()
                .iter()
                .any(|i| i.pack.as_ref().is_some_and(|k| k.project_id == p.project)),
        };
        let mut i = 0;
        self.pending.retain(|p| {
            let keep = match p.ended {
                None => true,
                Some(t) => !failed.contains(&i) && now - t < PENDING_LINGER && !installed(p),
            };
            i += 1;
            keep
        });
        if ended_now {
            // Look again once the linger is over, even if nothing else
            // redraws the page.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PENDING_LINGER).await;
                this.update(cx, |this, cx| {
                    this.check_pending(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// The data pack / resource pack folder for `inst`: the saved choice,
    /// else the first suggestion.
    fn dest_for(&mut self, inst: &Instance, cx: &App) -> Option<String> {
        self.dest_for_class(inst, self.class, cx)
    }

    /// [`Self::dest_for`] for a project of `class`.
    fn dest_for_class(&mut self, inst: &Instance, class: u32, cx: &App) -> Option<String> {
        let rp = match class {
            cf::CLASS_RESOURCE_PACKS => true,
            cf::CLASS_DATAPACKS => false,
            _ => return None,
        };
        if let Some(d) = self.dest.as_ref().filter(|_| class == self.class) {
            return Some(d.clone());
        }
        let key = format!("{}{}", if rp { "rp:" } else { "" }, inst.root.display());
        let saved = self
            .store
            .read(cx)
            .settings()
            .datapack_dest
            .get(&key)
            .cloned();
        let targets = self.pack_targets(inst, rp);
        // A server takes only the folders it lists.
        let gone = !rp && self.server_folders.contains_key(&inst.root) && !targets.iter().any(|(_, d)| Some(d) == saved.as_ref());
        saved.filter(|_| !gone).or_else(|| targets.first().map(|(_, d)| d.clone()))
    }

    /// Where resource packs (`rp`) or data packs can go in `inst`. Reads
    /// the mods folder, so it is kept until the instance or class changes.
    fn pack_targets(&mut self, inst: &Instance, rp: bool) -> Vec<(String, String)> {
        if !rp && crate::store::on_hopper_server(&inst.root).is_some() {
            return self.server_folders.get(&inst.root).cloned().unwrap_or_default();
        }
        let key = (inst.root.clone(), rp, inst.addons.len());
        if let Some((k, t)) = &self.pack_targets
            && *k == key
        {
            return t.clone();
        }
        let mut t = if rp {
            hopper::instance_ops::resourcepack_targets(inst)
        } else {
            hopper::instance_ops::datapack_targets(inst)
        };
        t.retain(|(_, d)| !d.split('/').any(|part| part.starts_with(".hopper-")));
        self.pack_targets = Some((key, t.clone()));
        t
    }

    // ---- filters -------------------------------------------------------

    /// CurseForge | Modrinth, the picked one in its site's color.
    fn source_switch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, fg, hover, track, radius) =
            (theme.muted_foreground, theme.foreground, theme.list_hover, theme.muted, theme.radius);
        let side = |modrinth: bool, label: &'static str| {
            let on = self.modrinth == modrinth;
            let color = site_color(modrinth);
            h_flex()
                .id(if modrinth { "source-mr" } else { "source-cf" })
                .flex_1()
                .h_8()
                .justify_center()
                .gap_1p5()
                .rounded(radius)
                .text_sm()
                .clickable(cx)
                .child(crate::brand::site_icon(modrinth).small().text_color(if on { gpui_kit::white() } else { color }))
                .child(label)
                .map(|d| {
                    if on {
                        d.bg(color).text_color(gpui_kit::white()).font_semibold()
                    } else {
                        d.text_color(muted).hover(move |s| s.bg(hover).text_color(fg))
                    }
                })
                .on_click(cx.listener(move |this, _, window, cx| this.set_source(modrinth, window, cx)))
        };
        h_flex()
            .p_0p5()
            .gap_0p5()
            .rounded(cx.theme().radius_lg)
            .bg(track)
            .child(side(false, "CurseForge"))
            .child(side(true, "Modrinth"))
    }

    fn section(title: &'static str, cx: &App) -> Div {
        v_flex().gap_1p5().child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(cx.theme().muted_foreground)
                .child(title),
        )
    }

    /// The stepped "Min downloads" slider: a dot per step (the small ones
    /// are the halves) and the whole steps named under it.
    fn min_downloads_filter(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let last = cf::MIN_DOWNLOADS.len() - 1;
        let at = (self.min_slider.read(cx).value().end().round() as usize).min(last);
        // Drawn here: the kit's slider has a thicker, tinted bar and no steps.
        // It sits invisible on top and takes the drag.
        let here = |i: usize| relative(i as f32 / last as f32);
        let lit = theme.primary.blend(white().opacity(0.6));
        let dots = (0..=last).map(|i| {
            let d = if i % 2 == 0 { px(6.) } else { px(4.) };
            div()
                .absolute()
                .left(here(i))
                .ml(-d / 2.)
                .top(px(10.) - d / 2.)
                .size(d)
                .rounded_full()
                .bg(if i <= at { lit } else { theme.muted_foreground.opacity(0.75) })
        });
        let drawn = div()
            .relative()
            .h(px(20.))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(8.))
                    .h(px(4.))
                    .rounded_full()
                    .bg(theme.muted_foreground.opacity(0.25))
                    .child(div().h_full().w(here(at)).rounded_full().bg(theme.primary)),
            )
            .children(dots)
            .child(
                div()
                    .absolute()
                    .left(here(at))
                    .ml(px(-8.))
                    .top(px(2.))
                    .size(px(16.))
                    .rounded_full()
                    .border_2()
                    .border_color(theme.sidebar)
                    .bg(theme.primary),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-2.))
                    .opacity(0.)
                    .cursor_pointer()
                    .child(Slider::new(&self.min_slider)),
            );
        let names = (0..=last).step_by(2).map(|i| {
            let text = cf::min_label(cf::MIN_DOWNLOADS[i]);
            let name = div().absolute().top_0().text_xs().text_color(theme.muted_foreground).whitespace_nowrap();
            if i == 0 {
                name.left_0().child(text)
            } else if i == last {
                name.right_0().child(text)
            } else {
                name.left(relative(i as f32 / last as f32))
                    .ml(rems(-1.5))
                    .w(rems(3.))
                    .flex()
                    .justify_center()
                    .child(text)
            }
        });
        v_flex()
            .gap_1p5()
            .child(
                h_flex()
                    .justify_between()
                    .text_xs()
                    .font_semibold()
                    .child(div().text_color(theme.muted_foreground).child("MIN DOWNLOADS"))
                    .child(div().text_color(if at == 0 { theme.foreground } else { theme.primary }).child(match cf::MIN_DOWNLOADS[at] {
                        0 => "Any".to_string(),
                        n => format!("{}+", cf::min_label(n)),
                    })),
            )
            .child(
                // Room at both ends for the thumb.
                v_flex()
                    .px_2()
                    .child(drawn)
                    .child(div().relative().h(rems(1.)).children(names)),
            )
    }

    fn load_more_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("browse-load-more")
            .small()
            .outline()
            .label("Load more")
            .on_click(cx.listener(|this, _, _, cx| this.run_search(true, cx)))
    }

    fn filters(
        &mut self,
        target: Option<&Instance>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let rem = window.rem_size();
        // Each instance with its icon, for the Install into list.
        let (instances, target_name): (Vec<(PathBuf, String, Option<PathBuf>)>, Option<String>) = {
            let store = self.store.read(cx);
            let mut list: Vec<_> = store
                .instances()
                .iter()
                .map(|i| {
                    let icon = i.icon.as_deref().and_then(|u| store.image(u)).map(Path::to_path_buf);
                    (i.root.clone(), i.name.clone(), icon)
                })
                .collect();
            // Then the servers, as their "Add mods" targets them.
            if self.offers_servers() {
                for s in store.servers() {
                    if store.instances().iter().all(|i| i.root != s.root) {
                        list.push((s.root.clone(), format!("{} (server)", s.name), None));
                    }
                }
            }
            // A server still being read has no instance to name it by.
            let name = self.target.as_ref().and_then(|t| store.server(t)).map(|s| s.name.clone());
            (list, name)
        };
        let classes = v_flex()
            .gap_0p5()
            .children(CLASSES.iter().map(|(id, icon, name)| {
                let (id, active) = (*id, self.class == *id && !self.bookmarked);
                h_flex()
                    .id(ElementId::Name(format!("class:{name}").into()))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .text_sm()
                    .clickable(cx)
                    .when(active, |r| widgets::row_selected(r, cx).font_medium())
                    .when(!active, |r| r.hover(|s| widgets::row_hover(s, cx)))
                    .child(Icon::new(*icon).small())
                    .child(*name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if std::mem::take(&mut this.bookmarked) && this.class == id {
                            this.refilter(cx);
                        } else if this.class != id {
                            if this.class == cf::CLASS_MODPACKS
                                && this.game_version.is_empty()
                                && this.loader == Loader::Any
                                && let Some(root) = this.target.clone()
                            {
                                this.set_target(root, cx);
                            }
                            this.switch_class(id);
                            this.want_global(cx);
                            this.search_or_restore(cx);
                        }
                    }))
            }))
            .child({
                let n = hopper::bookmarks::with(|b| b.list().len());
                let active = self.bookmarked;
                h_flex()
                    .id("class:bookmarked")
                    .mt_1()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .text_sm()
                    .clickable(cx)
                    .when(active, |r| widgets::row_selected(r, cx).font_medium())
                    .when(!active, |r| r.hover(|s| widgets::row_hover(s, cx)))
                    .child(Icon::new(IconName::Bookmark).small())
                    .child(div().flex_1().child("Bookmarked"))
                    .when(n > 0, |r| {
                        r.child(div().text_xs().text_color(theme.muted_foreground).child(n.to_string()))
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.show_bookmarks(cx)))
            });

        let view = cx.entity();
        let pick_target = {
            let view = view.clone();
            let roots: Vec<PathBuf> = instances.iter().map(|(r, ..)| r.clone()).collect();
            Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                let root = roots.get(ix).cloned();
                view.update(cx, |this, cx| {
                    if let Some(root) = root {
                        this.set_target(root, cx);
                        this.want_global(cx);
                        this.refilter(cx);
                    }
                });
            })
        };
        let target_items: Vec<(String, bool, Option<widgets::PickIcon>)> = instances
            .iter()
            .map(|(r, n, icon)| (n.clone(), self.target.as_ref() == Some(r), icon.clone().map(widgets::PickIcon::Image)))
            .collect();

        let dest_picker = target.and_then(|inst| {
            let rp = match self.class {
                cf::CLASS_RESOURCE_PACKS => true,
                cf::CLASS_DATAPACKS => false,
                _ => return None,
            };
            let mut targets = self.pack_targets(inst, rp);
            // A server's folders are its own: none to browse to, and nothing
            // to show before its panel has listed them.
            let server = !rp && crate::store::on_hopper_server(&inst.root).is_some();
            if server && targets.is_empty() {
                return None;
            }
            let current = self.dest_for(inst, cx);
            if let Some(c) = &current
                && !targets.iter().any(|(_, d)| d == c)
            {
                targets.push((format!("Folder: {c}"), c.clone()));
            }
            let label = current
                .as_ref()
                .and_then(|c| targets.iter().find(|(_, d)| d == c).map(|(l, _)| l.clone()))
                .unwrap_or_else(|| "Pick a folder".into());
            let items: Vec<(String, bool)> = targets
                .iter()
                .map(|(l, d)| (l.clone(), current.as_ref() == Some(d)))
                .chain((!server).then(|| ("Other folder…".to_string(), false)))
                .collect();
            let (view, root, key) = (
                view.clone(),
                inst.root.clone(),
                format!("{}{}", if rp { "rp:" } else { "" }, inst.root.display()),
            );
            let dirs: Vec<String> = targets.into_iter().map(|(_, d)| d).collect();
            let pick = Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                let (view, root, key) = (view.clone(), root.clone(), key.clone());
                match dirs.get(ix).cloned() {
                    Some(d) => view.update(cx, |this, cx| this.set_dest(key, d, cx)),
                    None => {
                        let paths = cx.prompt_for_paths(PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: Some("Use this folder".into()),
                        });
                        cx.spawn(async move |cx| {
                            let Ok(Ok(Some(paths))) = paths.await else {
                                return;
                            };
                            let Some(p) = paths.into_iter().next() else {
                                return;
                            };
                            view.update(cx, |this, cx| match p.strip_prefix(&root) {
                                Ok(rel) => {
                                    this.set_dest(key, rel.to_string_lossy().replace('\\', "/"), cx)
                                }
                                Err(_) => {
                                    this.error = Some("Pick a folder inside the instance.".into());
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
                }
            });
            Some(
                Self::section(
                    if rp {
                        "RESOURCE PACKS GO TO"
                    } else {
                        "DATA PACKS GO TO"
                    },
                    cx,
                )
                .child(widgets::picker("dest", label, items, rem, pick)),
            )
        });

        let versions: Vec<(String, bool)> =
            std::iter::once(("Any version".to_string(), self.game_version.is_empty()))
                .chain(
                    self.versions
                        .iter()
                        .map(|v| (v.clone(), *v == self.game_version)),
                )
                .collect();
        let version_list: Vec<String> = self.versions.clone();
        let pick_version = {
            let view = view.clone();
            Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                let v = if ix == 0 {
                    String::new()
                } else {
                    version_list.get(ix - 1).cloned().unwrap_or_default()
                };
                view.update(cx, |this, cx| {
                    this.game_version = v;
                    this.refilter(cx);
                });
            })
        };
        let loaders: Vec<(String, bool, Option<widgets::PickIcon>)> = Loader::ALL
            .iter()
            .map(|l| (l.name().to_string(), *l == self.loader, crate::brand::loader(l.name())))
            .collect();
        let pick_loader = {
            let view = view.clone();
            Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.loader = Loader::ALL[ix];
                    this.refilter(cx);
                });
            })
        };

        let cats = self
            .categories
            .get(&self.category_key())
            .cloned()
            .unwrap_or_default();
        let store = self.store.read(cx);
        let cat_row = |id: Option<u64>, name: String, icon: Option<PathBuf>| {
            let active = self.category == id;
            h_flex()
                .id(ElementId::Name(format!("cat:{name}").into()))
                .gap_2()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .text_sm()
                .clickable(cx)
                .when(active, |r| widgets::row_selected(r, cx).font_medium())
                .when(!active, |r| r.hover(|s| widgets::row_hover(s, cx)))
                .when_some(icon, |r, p| r.child(img(crate::thumbs::source_in(crate::thumbs::Cat::Browse, &p, crate::thumbs::Want::Rems(rems(1.)), cx)).size_4().flex_none()))
                .child(div().truncate().child(name))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.category = id;
                    this.refilter(cx);
                }))
        };
        let categories = v_flex()
            .gap_0p5()
            .child(cat_row(None, "All".into(), None))
            .children(cats.into_iter().map(|c| {
                let icon = store.image(&c.icon_url).map(Path::to_path_buf);
                cat_row(Some(c.id), c.name, icon)
            }));

        let (side_bg, side_border) = (theme.sidebar.opacity(0.6), theme.sidebar_border);
        let content = v_flex()
            .id("browse-filters")
            .size_full()
            .px_4()
            .py_4()
            .gap_5()
            .child(self.source_switch(cx))
            .child(Self::section("TYPE", cx).child(classes))
            // A modpack installs as its own new instance.
            .when(self.class != cf::CLASS_MODPACKS || self.bookmarked, |r| {
                let section = Self::section("INSTALL INTO", cx);
                r.child(if target_items.is_empty() {
                    section.child(widgets::caption("You have no instances yet.", cx))
                } else {
                    section.child(widgets::picker_with(
                        "target",
                        target
                            .as_ref()
                            .map(|t| t.name.clone())
                            .or(target_name)
                            .unwrap_or_else(|| format!("Pick {}", self.pick_what(cx))),
                        None,
                        target_items,
                        rem,
                        pick_target,
                    ))
                })
            })
            .when(!self.bookmarked, |r| r.children(dest_picker))
            .when(!self.bookmarked, |r| r.child(Self::section("MINECRAFT", cx).child(widgets::picker(
                "version",
                if self.game_version.is_empty() {
                    "Any version".into()
                } else {
                    self.game_version.clone()
                },
                versions,
                rem,
                pick_version,
            ))))
            .when(
                !self.bookmarked && matches!(self.class, cf::CLASS_MODS | cf::CLASS_MODPACKS),
                |r| {
                    r.child(Self::section("LOADER", cx).child(widgets::picker_with(
                        "loader",
                        self.loader.name().into(),
                        crate::brand::loader(self.loader.name()),
                        loaders,
                        rem,
                        pick_loader,
                    )))
                },
            )
            .when(!self.bookmarked, |r| r.child(self.min_downloads_filter(cx)))
            .when(!self.bookmarked, |r| r.child(Self::section("CATEGORY", cx).child(categories)))
            .overflow_y_scrollbar();
        let store = self.store.clone();
        widgets::side_panel(
            "browse-filters-resize",
            &self.filters_panel,
            |b| &mut b.filters_panel,
            &store,
            content,
            window,
            cx,
        )
        // Lets the page's site color through (see `render`).
        .bg(side_bg)
        .border_r_1()
        .border_color(side_border)
    }

    fn set_dest(&mut self, key: String, dir: String, cx: &mut Context<Self>) {
        self.dest = Some(dir.clone());
        self.store.update(cx, |s, cx| {
            s.update_settings(
                |st| {
                    st.datapack_dest.insert(key, dir);
                },
                cx,
            )
        });
        cx.notify();
    }

    // ---- results -------------------------------------------------------

    fn result_card(
        &self,
        m: &cf::Mod,
        rows: &RowsFor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = rows.target.as_deref();
        let global = &rows.global;
        let saved = rows.is_bookmarked(m);
        let store = self.store.read(cx);
        let theme = cx.theme();
        let icon = m.icon().and_then(|u| store.image(u)).map(Path::to_path_buf);
        let open_now = self.selected.as_ref().is_some_and(|s| s.id == m.id);
        // While results are picked, the highlight means "picked"; the open
        // one keeps only the quiet fill.
        let picked = if self.picks.is_empty() { open_now } else { self.pick_keys.contains(&m.id.to_string()) };
        let is_pack = hopper::browse::is_modpack(m, self.class);
        let have_pack = is_pack
            .then(|| {
                store
                    .instances()
                    .iter()
                    .find(|i| i.pack.as_ref().is_some_and(|p| p.project_id == m.id))
                    .map(|i| i.root.clone())
            })
            .flatten();
        let tracked = !matches!(m.class_id, Some(cf::CLASS_WORLDS | cf::CLASS_DATAPACKS));
        let installed = target
            .filter(|_| tracked)
            .and_then(|t| installed_as(t, m))
            .or_else(|| global.get(&m.id).copied())
            .or_else(|| {
                let sent = target.is_some_and(|t| self.sent.contains(&(t.root.clone(), m.id)));
                sent.then_some(if m.modrinth.is_some() { "Modrinth" } else { "CurseForge" })
            });
        // Installed here, but there's a newer file: the instance's update
        // list has it, or (fresher) the search hit's own file index does.
        let update = target.filter(|_| installed.is_some()).and_then(|t| {
            let a = t.addons.iter().find(|a| a.project_id == m.id && !a.locked)?;
            let listed = store
                .updates(&t.root)
                .and_then(|u| u.ready())
                .and_then(|v| v.iter().find(|u| u.project_id == m.id).cloned());
            let newer = listed.is_some()
                || (m.modrinth.is_none()
                    && hopper::install::newer_file_id(t, a, m, hopper::install::loader_of(t).api_id())
                        .is_some_and(|b| b > a.file_id));
            newer.then(|| (t.root.clone(), listed))
        });
        // A pack with no record here: what the Packs tab's lookup found for it
        // (cached answers only; a row never asks the network).
        let loose = target
            .filter(|_| tracked && installed.is_some() && update.is_none() && have_pack.is_none())
            .and_then(|t| self.loose_update(m, t).map(|u| (t.root.clone(), u)));
        // Installed here but turned off: updates keep it off.
        let off = target
            .filter(|_| tracked && installed.is_some())
            .is_some_and(|t| t.addons.iter().any(|a| a.project_id == m.id && !a.enabled));
        let id = |p: &str| ElementId::Name(format!("{p}:{}", m.id).into());
        let (pending, progress, fetch) = self.install_state(m.id, is_pack, cx);

        let action: AnyElement = if let Some(root) = have_pack {
            let (m1, m2) = (m.clone(), root);
            // A newer pack version: update it here, with its changelog.
            let pack_update = store
                .instance(&m2)
                .and_then(|i| store.pack_update(i))
                .cloned()
                .map(|f| {
                    let (s1, s2, r1, r2, f1, pid) =
                        (self.store.clone(), self.store.clone(), m2.clone(), m2.clone(), f.clone(), m.id);
                    widgets::split(
                        widgets::split_lead(
                            site_primary(Button::new(id("pack-update")), m.modrinth.is_some(), cx)
                                .small()
                                .icon(IconName::Download)
                                .label("Update")
                                .tooltip(format!("Update the pack to {}", f.display_name))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    crate::pack_update::open(s1.clone(), r1.clone(), f1.clone(), &[], window, cx)
                                }),
                        ),
                        id("pack-changes"),
                        site_tint(m.modrinth.is_some()),
                        gpui_kit::component::Size::Small,
                        "What changed in the pack",
                        move |_, window, cx| {
                            cx.stop_propagation();
                            crate::versions::open(s2.clone(), r2.clone(), pid, true, Some(f.clone()), window, cx)
                        },
                        cx,
                    )
                });
            h_flex()
                .gap_2()
                .map(|r| match pack_update {
                    Some(u) => r.child(u),
                    None => r.child(widgets::chip(cx.theme().success).small().child("Installed")),
                })
                .child(
                    Button::new(id("open"))
                        .small()
                        .outline()
                        .label("Open")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(BrowseEvent::OpenInstance(m2.clone()))
                        })),
                )
                .child({
                    // Rarely needed: kept out of the row, behind a menu.
                    let view = cx.entity();
                    let busy = pending;
                    Button::new(id("pack-more"))
                        .small()
                        .ghost()
                        .icon(IconName::Ellipsis)
                        .tooltip("More")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .dropdown_menu(move |menu, _, _| {
                            let (view, m1) = (view.clone(), m1.clone());
                            menu.item(
                                PopupMenuItem::new("Install again")
                                    .icon(IconName::Download)
                                    .disabled(busy)
                                    .on_click(move |_, window, cx| {
                                        view.update(cx, |this, cx| this.install(m1.clone(), None, window, cx))
                                    }),
                            )
                        })
                })
                .into_any_element()
        } else if let Some((root, listed)) = update {
            let m1 = m.clone();
            let (store, log_root, pid) = (self.store.clone(), root.clone(), m.id);
            let log_file = listed.as_ref().map(|u| u.file.clone());
            // Yours → offered, as the Mods tab's row says it.
            let change = listed.as_ref().map(|u| u.versions());
            let modrinth = m.modrinth.is_some();
            let unlock = listed.as_ref().and_then(|u| self.unlock_button(id("unlock"), target?, m, &u.file, cx));
            let vlocked = unlock.is_some();
            let lead = install_button(
                widgets::split_lead(site_primary(Button::new(id("update")), m.modrinth.is_some(), cx).small().icon(IconName::Download)),
                "Update",
                pending,
                progress,
                fetch.as_ref(),
                cx,
            )
            .when(fetch.is_none(), |b| {
                b.tooltip(if off {
                    "A newer file is out; replaces the installed one, which stays disabled"
                } else {
                    "A newer file is out; replaces the installed one"
                })
            })
            .on_click(cx.listener(move |this, _, w, cx| {
                // Not a click on the card: the page stays as it is.
                cx.stop_propagation();
                // The new file comes through the download window: show it,
                // or try again.
                if let Some(v) = &fetch {
                    crate::fetch_progress::click(&this.store, v, cx);
                    return;
                }
                match &listed {
                    Some(u) => {
                        crate::addons::run_updates_toasted(&this.store.clone(), &root, vec![u.clone()], w, cx);
                        cx.notify();
                    }
                    // Not in the instance's list yet: install the newest
                    // file over the old one.
                    None => this.install(m1.clone(), None, w, cx),
                }
            }));
            let split = widgets::split(
                match unlock {
                    Some(b) => widgets::split_lead(b.small()),
                    None => lead,
                },
                id("changes"),
                if vlocked { widgets::Tint::Outline } else { site_tint(m.modrinth.is_some()) },
                gpui_kit::component::Size::Small,
                "What changed",
                move |_, window, cx| {
                    cx.stop_propagation();
                    crate::versions::open(store.clone(), log_root.clone(), pid, false, log_file.clone(), window, cx)
                },
                cx,
            );
            h_flex()
                .gap_2()
                .when_some(change, |r, (old, new)| {
                    r.child(
                        // The site's colour, like the button beside it.
                        widgets::chip(if vlocked { cx.theme().muted_foreground } else if modrinth { cx.theme().success } else { cx.theme().primary })
                            .max_w(rems(14.))
                            .child(format!("{old} → {new}")),
                    )
                })
                .child(split)
                .into_any_element()
        } else if let Some((root, (p, f))) = loose {
            h_flex()
                .gap_2()
                .child(self.loose_update_button(id("update"), m, &root, p, f, cx))
                .into_any_element()
        } else if let Some(src) = installed {
            let site = matches!(src, "Modrinth" | "CurseForge");
            let same = (src == "Modrinth") == m.modrinth.is_some();
            let text = if !site {
                format!("In {src}")
            } else if same {
                "Installed".into()
            } else {
                format!("Installed ({src})")
            };
            widgets::chip(cx.theme().success).small().child(text).into_any_element()
        } else {
            let m1 = m.clone();
            // What else it downloads, once hovering or the panel worked it out.
            let extra: Vec<String> = match self.plan_for(m, target) {
                Some(Load::Ready(p)) => p.extra().iter().map(|(d, _)| d.name.clone()).collect(),
                _ => Vec::new(),
            };
            let tip: SharedString = format!("Also downloads {}", and_list(&extra)).into();
            h_flex()
                .gap_2()
                .when(!extra.is_empty(), |r| {
                    let tip = tip.clone();
                    r.child(
                        h_flex()
                            .id(id("deps"))
                            .gap_1()
                            .px_1p5()
                            .py_0p5()
                            .rounded(crate::theme::radius_sm())
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.muted)
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(Icon::new(IconName::Layers).xsmall().text_color(theme.muted_foreground))
                            .child(match extra.len() {
                                1 => "+1 dep".to_string(),
                                n => format!("+{n} deps"),
                            })
                            .tooltip(move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                            }),
                    )
                })
                .child({
                    let b = install_button(
                        site_primary(Button::new(id("install")), m.modrinth.is_some(), cx).small().icon(IconName::Download),
                        "Install",
                        pending,
                        progress,
                        fetch.as_ref(),
                        cx,
                    )
                    .when(!is_pack && target.is_none(), |b| b.disabled(true))
                    .on_click(cx.listener(move |this, e: &ClickEvent, w, cx| {
                        // Not a click on the card: no peek.
                        cx.stop_propagation();
                        this.install_click(m1.clone(), None, e, w, cx)
                    }));
                    self.install_with_menu(b, m, None, "Install", (!extra.is_empty()).then_some(tip), cx)
                })
                // The newest file's notes, only on the hovered row so the
                // list stays quiet; the space is kept so Install doesn't move.
                .when(target.is_some(), |r| {
                    let m2 = m.clone();
                    r.child(
                        div().invisible().group_hover(BROWSE_ROW, |s| s.visible()).child(
                            Button::new(id("changes"))
                                .small()
                                .ghost()
                                .icon(IconName::ScrollText)
                                .tooltip("What the newest version changed")
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    // Not a click on the card: the page stays as it is.
                                    cx.stop_propagation();
                                    this.open_changelog(&m2, w, cx)
                                })),
                        ),
                    )
                })
                .into_any_element()
        };

        let open = m.clone();
        let hovered = m.clone();
        // Narrow column: the actions go in a row under the text (level 2),
        // and then the picture goes too (level 3), so the title keeps its
        // width instead of being cut to a letter.
        let level = card_level(self.results_room.get());
        let stacked = level >= 2;
        let actions = h_flex()
            .flex_none()
            .gap_1()
            .children(self.server_badge(m, id("server"), false, Some(&rows.panels), cx))
            .when(off, |r| {
                let tip: SharedString = match target {
                    Some(t) => format!("Disabled in {}. Updating keeps it disabled.", t.name),
                    None => "Disabled. Updating keeps it disabled.".to_string(),
                }
                .into();
                r.child(
                    widgets::pill("Disabled", theme.warning, false)
                        .id(id("off"))
                        .mr_1()
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                        }),
                )
            })
            .child(action)
            .child(self.bookmark_button_state(m, saved, id("bookmark"), cx));
        let (actions_beside, actions_under) = if stacked { (None, Some(actions)) } else { (Some(actions), None) };
        h_flex()
            .id(id("card"))
            .group(BROWSE_ROW)
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over {
                    let m = hovered.clone();
                    let wait = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(PREFETCH_DWELL).await;
                        this.update(cx, |this, cx| this.prefetch(&m, cx)).ok();
                        cx.background_executor().timer(PLAN_DWELL - PREFETCH_DWELL).await;
                        this.update(cx, |this, cx| {
                            this.hover_plan = None;
                            this.want_plan(&m, cx);
                        })
                        .ok();
                    });
                    this.hover_plan = Some((hovered.id, wait));
                } else if this.hover_plan.as_ref().is_some_and(|(id, _)| *id == hovered.id) {
                    this.hover_plan = None;
                }
            }))
            .gap_4()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .clickable(cx)
            .border_color(theme.border)
            .when(picked, |r| match m.modrinth {
                Some(_) => widgets::card_selected_in(r, theme.success),
                None => widgets::card_selected_in(r, theme.primary).bg(theme.list_active),
            })
            .when(!picked, |r| r.hover(|s| widgets::row_hover(s, cx)))
            .when(!picked && open_now, |r| widgets::row_hover(r, cx))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.list_focus.focus(window, cx);
                let held = e.modifiers();
                if (held.control || held.platform || held.shift) && !hopper::browse::is_modpack(&open, this.class) {
                    this.pick(&open, held, cx);
                    return;
                }
                this.pick_keys.mark(&open.id.to_string());
                this.open_detail(open.clone(), cx);
            }))
            .when(level < 3, |r| r.child(crate::logos::thumb(&self.logos, m.icon(), icon.as_deref(), rems(3.5), cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().font_semibold().truncate().child(m.name.clone()))
                            .child(self.author_link(m, id("author"), false, cx))
                            .children(widgets::featured_chip(m, cx))
                            // The saved list mixes both sites.
                            .when(self.bookmarked, |r| {
                                r.child(widgets::site_tag(m.modrinth.is_some()))
                            }),
                    )
                    .child(div().text_sm().truncate().child(m.summary.clone()))
                    .child(self.card_stats(m, cx).pt_0p5())
                    .children(actions_under.map(|a| a.pt_1())),
            )
            .children(actions_beside)
            .on_mouse_down(MouseButton::Right, {
                let m = m.clone();
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_card_menu(m.clone(), saved, e.position, window, cx);
                })
            })
            .into_any_element()
    }

    /// Opens Versions and changelogs for a browse card's newest compatible file:
    /// the hover's plan already has it, else it's looked up now.
    fn open_changelog(&mut self, m: &cf::Mod, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inst) = self.target(cx) else { return };
        let ready = self.plan_key(m, &inst).and_then(|k| match self.plans.get(&k) {
            Some(Load::Ready(p)) => p.steps.iter().find(|(pm, _)| pm.id == m.id).map(|(_, f)| f.clone()),
            _ => None,
        });
        let (store, root) = (self.store.clone(), inst.root.clone());
        let is_pack = hopper::browse::is_modpack(m, self.class);
        let class = m.class_id.unwrap_or(self.class);
        let all_files = match self.file_lists.get(&m.id) {
            Some(Load::Ready(files)) => files.clone(),
            _ => Vec::new(),
        };
        let view = cx.entity();
        let m_install = m.clone();
        let on_install: std::sync::Arc<dyn Fn(cf::File, &mut Window, &mut App) + Send + Sync> =
            std::sync::Arc::new(move |f, window, cx| {
                view.update(cx, |this, cx| this.install(m_install.clone(), Some(f), window, cx));
            });
        if let Some(f) = ready {
            return crate::versions::open_browse(
                store,
                Some(root),
                m,
                f.clone(),
                Some(f.id),
                all_files,
                class,
                is_pack,
                Some(on_install),
                window,
                cx,
            );
        }
        let m_owned = m.clone();
        let id = m.id;
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::install::best_file(id, Some(class), &inst) })
                .await;
            this.update_in(cx, |_, window, cx| match r {
                Ok(Some(f)) => crate::versions::open_browse(
                    store,
                    Some(root),
                    &m_owned,
                    f.clone(),
                    Some(f.id),
                    all_files,
                    class,
                    is_pack,
                    Some(on_install),
                    window,
                    cx,
                ),
                Ok(None) => window.push_notification(
                    Notification::error("There's no file for this Minecraft version and loader."),
                    cx,
                ),
                Err(e) => window.push_notification(
                    Notification::error(format!("Couldn't look up the changelog: {e:#}")),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    /// Saves `m` for later, or forgets it.
    fn toggle_bookmark(&mut self, m: &cf::Mod, window: &mut Window, cx: &mut Context<Self>) {
        let class = self.class;
        if let Err(e) = hopper::bookmarks::with(|b| b.toggle(m, class)) {
            window.push_notification(
                Notification::error(format!("Couldn't save the bookmark: {e:#}")),
                cx,
            );
        }
        cx.notify();
    }

    /// The bookmark toggle for `m`: filled once it's saved.
    fn bookmark_button(&self, m: &cf::Mod, id: ElementId, cx: &Context<Self>) -> Button {
        let saved = hopper::bookmarks::with(|b| b.has(m));
        self.bookmark_button_state(m, saved, id, cx)
    }

    fn bookmark_button_state(&self, m: &cf::Mod, saved: bool, id: ElementId, cx: &Context<Self>) -> Button {
        let m = m.clone();
        Button::new(id)
            .small()
            .ghost()
            .icon(if saved {
                IconName::BookmarkCheck
            } else {
                IconName::Bookmark
            })
            .when(saved, |b| b.text_color(cx.theme().primary))
            .tooltip(if saved {
                "Bookmarked: click to remove"
            } else {
                "Bookmark for later"
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                // Not a click on the card: the page stays as it is.
                cx.stop_propagation();
                this.toggle_bookmark(&m, window, cx)
            }))
    }

    /// Lists the bookmarks instead of search results.
    fn show_bookmarks(&mut self, cx: &mut Context<Self>) {
        self.bookmarked = true;
        let urls: Vec<String> = hopper::bookmarks::with(|b| {
            b.list().iter().map(|b| b.icon.clone()).filter(|u| !u.is_empty()).collect()
        });
        self.store
            .update(cx, |s, _| urls.iter().for_each(|u| s.want_image(u)));
        cx.notify();
    }

    /// The bookmarks matching the search box, newest first.
    fn bookmark_results(&self) -> Vec<cf::Mod> {
        let q = self.text.to_lowercase();
        hopper::bookmarks::with(|b| {
            b.list()
                .iter()
                .filter(|b| {
                    hopper::fuzzy::words_match(&q, &[&b.name, &b.summary, &b.author])
                })
                .map(|b| b.to_mod())
                .collect()
        })
    }

    /// The search box (and the Filters toggle), above the results' part:
    /// inside it, each blink of the caret laid out every result again.
    fn search_row(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div().px_6().pt_5().child(
            h_flex().gap_2()
            // Where this row ends, for the Filters drawer to open under.
            .relative()
            .child(measure_bottom(&self.bar_bottom))
            .child(
            div()
                .flex_1()
                .min_w_0()
                // Down from the search box goes into the results.
                .capture_action(cx.listener(|this, _: &gpui_kit::component::input::MoveDown, w, cx| {
                    if !this.shown_results().is_empty() {
                        cx.stop_propagation();
                        this.list_focus.focus(w, cx);
                        if this.selected.is_none() {
                            this.key_move(1, w, cx);
                        }
                    }
                }))
                .child(
                    widgets::search_input(&self.search)
                        .prefix(Icon::new(IconName::Search).small())
                        .cleanable(true),
                ),
            )
            // The filters stepped aside for the project panel:
            // this brings them back over the list.
            .when(self.filters_hidden.get(), |r| {
                r.child(
                    Button::new("browse-filters-toggle")
                        .outline()
                        .icon(IconName::SlidersHorizontal)
                        .label("Filters")
                        .selected(self.filters_open)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.filters_open = !this.filters_open;
                            cx.notify();
                        })),
                )
            }),
        )
    }

    fn results_header(
        &self,
        target: Option<&Instance>,
        saved_len: Option<usize>,
        some_need_target: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_pack = self.class == cf::CLASS_MODPACKS;
        let room = self.results_room.get();
        let short_count = room < COUNT_SHORT;
        let note = match saved_len {
            Some(0) if self.text.is_empty() => {
                "No bookmarks yet: click the bookmark beside a project's Install to save it here.".to_string()
            }
            Some(n) => format!("{n} bookmarked"),
            None => {
                // CurseForge's total counts what the minimum leaves out too.
                let count = if self.sifting() {
                    format!("{} shown", self.results.len())
                } else {
                    format!("{} results", total_label(self.total))
                };
                let min = match self.min_downloads {
                    0 => String::new(),
                    n => format!(" · {}+ downloads", cf::min_label(n)),
                };
                if short_count { format!("{count}{min}") } else { format!("{count}{min} on ") }
            }
        };
        // The site's name, in its color, after "results on".
        let site_name = (saved_len.is_none() && !short_count).then(|| {
            div()
                .flex_none()
                .text_sm()
                .text_color(site_color(self.modrinth))
                .child(if self.modrinth { "Modrinth" } else { "CurseForge" })
        });
        let mut tail = String::new();
        // Browsing the other site than the target's pack: what's installed
        // from here doesn't come from where the pack's mods do.
        let off_site = target
            .filter(|_| !self.bookmarked && !is_pack)
            .and_then(|t| t.pack.as_ref().map(|p| ((t.name.clone(), t.root.to_string_lossy().into_owned()), hopper::modrinth::is_mr(p.project_id))))
            .filter(|(_, pack_mr)| *pack_mr != self.modrinth);
        if some_need_target && target.is_none() {
            tail.push_str(&format!(" · pick {} on the left to install", self.pick_what(cx)));
        }
        let sort_bar = saved_len.is_none().then(|| self.sort_bar(sort_level(room), cx));
        let did_you_mean = self.did_you_mean_row(saved_len.is_none(), cx);
        let theme = cx.theme();
        // Under the search row (`search_row`, drawn by the page).
        v_flex()
            .px_6()
            .pt_2()
            .pb_3()
            .gap_2()
            .children(did_you_mean)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        // Narrow (beside a project), the count is cut
                        // short instead of running under Sort.
                        h_flex()
                            .min_w_0()
                            .overflow_hidden()
                            .child(widgets::caption(note, cx).min_w_0().truncate())
                            .children(site_name)
                            .when(!tail.is_empty(), |r| r.child(widgets::caption(tail, cx))),
                    )
                    .when(self.loading && saved_len.is_none(), |r| r.child(Spinner::new().xsmall()))
                    .when_some(sort_bar, |r, b| r.child(div().flex_1()).child(b)),
            )
            .when_some(self.error.clone(), |r, e| {
                let retry = e.starts_with("Couldn't load results");
                r.child(
                    h_flex()
                        .gap_2()
                        .child(div().min_w_0().text_sm().text_color(theme.danger).child(e.clone()))
                        .children(widgets::cf_key_fix("search-cf-key", &e))
                        .when(retry, |r| {
                            r.child(
                                Button::new("search-retry")
                                    .xsmall()
                                    .outline()
                                    .icon(IconName::RefreshCw)
                                    .label("Retry")
                                    .on_click(cx.listener(|this, _, _, cx| this.run_search(false, cx))),
                            )
                        }),
                )
            })
            .when_some(off_site, |r, ((name, place), pack_mr)| {
                let (here, home) = if self.modrinth {
                    ("Modrinth", "CurseForge")
                } else {
                    ("CurseForge", "Modrinth")
                };
                let key = hopper::settings::notice_key(&place, "off-site", here);
                let body = h_flex()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.warning.opacity(0.4))
                        .bg(theme.warning.opacity(0.08))
                        .text_sm()
                        .text_color(theme.warning)
                        .child(Icon::new(IconName::TriangleAlert).small().flex_none())
                        .child(div().flex_1().min_w_0().child(format!(
                            "You're browsing {here}. {name} is a {home} pack: mods installed from here (and what they need) come from {here}."
                        )))
                        .child(
                            Button::new("browse-switch-site")
                                .small()
                                .outline()
                                .label(format!("Switch to {home}"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_source(pack_mr, window, cx)
                                })),
                        );
                r.children(widgets::closable_notice(
                    body,
                    key,
                    widgets::Closed::Chip,
                    format!("{name} is a {home} pack"),
                    theme.warning,
                    &self.store,
                    cx,
                ))
            })
            .when(!self.modrinth && cf::api_key().is_none(), |r| {
                r.child(
                    Button::new("browse-open-settings")
                        .small()
                        .outline()
                        .label("Open Settings")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(BrowseEvent::OpenSettings))),
                )
            })
            .when(!self.bookmarked && self.modrinth && self.class == cf::CLASS_WORLDS, |r| {
                r.child(widgets::caption(
                    "Modrinth doesn't host worlds; switch to CurseForge for maps.",
                    cx,
                ))
            })
    }

    fn results_body(&self, target: Option<std::sync::Arc<Instance>>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let top = self.list.logical_scroll_top();
        self.last_list_scroll.set((top.item_ix, f32::from(top.offset_in_item).to_bits()));
        let global = target
            .as_ref()
            .and_then(|t| self.global.get(&t.root))
            .cloned()
            .unwrap_or_default();
        let saved = self.bookmarked.then(|| self.bookmark_results());
        self.sync_list(saved.as_deref().unwrap_or(&self.results));
        // The saved list says its own emptiness in the line above it.
        let void = if saved.is_some() {
            ResultsVoid::Rows
        } else {
            results_void(self.results.len(), self.searched, self.loading, self.error.is_some(), &self.searched_text)
        };
        let (bookmarked_cf, bookmarked_mr) = hopper::bookmarks::with(|b| {
            let mut cf_ids = HashSet::new();
            let mut mr_ids = HashSet::new();
            for item in b.list() {
                if item.modrinth.is_empty() {
                    cf_ids.insert(item.id);
                } else {
                    mr_ids.insert(item.modrinth.clone());
                }
            }
            (cf_ids, mr_ids)
        });
        let panels = paired_panels(&self.store, cx);
        div()
            .relative()
            .size_full()
            .child(match void {
                // Nothing to list yet: the shapes of rows while the
                // first search runs, or why it came back empty.
                ResultsVoid::Skeleton => v_flex()
                    .size_full()
                    .px_6()
                    .child(widgets::skeleton_rows(8, rems(4.), cx))
                    .into_any_element(),
                ResultsVoid::NoResults(..) if self.sifting() && self.has_more() => v_flex()
                    .items_center()
                    .gap_2()
                    .child(widgets::empty_state(
                        IconName::SearchX,
                        format!("Nothing with {}+ downloads yet", cf::min_label(self.min_downloads)),
                        Some("Load more to look further, or lower Min downloads.".into()),
                        cx,
                    ))
                    .child(self.load_more_button(cx))
                    .into_any_element(),
                ResultsVoid::NoResults(title, hint) => {
                    let hint = match self.min_downloads {
                        0 => hint.to_string(),
                        n => format!("Lower Min downloads ({}+) or change the other filters.", cf::min_label(n)),
                    };
                    widgets::empty_state(IconName::SearchX, title, Some(hint.into()), cx)
                        .into_any_element()
                }
                ResultsVoid::Rows => self
                    .result_list(
                        Rc::new(RowsFor { target, global, saved: saved.clone(), panels, bookmarked_cf, bookmarked_mr }),
                        cx,
                    )
                    .into_any_element(),
            })
            .when(!self.fresh.is_empty() && saved.is_none(), |r| {
                let n = self.fresh.len();
                r.child(
                    h_flex().absolute().top_2().left_0().right_0().justify_center().child(
                        // Occluded, so the click doesn't also open the card below.
                        div().occlude().child(
                            site_primary(Button::new("browse-fresh"), self.modrinth, cx)
                                .small()
                                .icon(IconName::ArrowUp)
                                .label(if n == 1 { "1 new result".to_string() } else { format!("{n} new results") })
                                .tooltip("Back to the top, with the new ones")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_fresh();
                                    cx.notify();
                                })),
                        ),
                    ),
                )
            })
    }

    /// What the list shows: the saved bookmarks or the search results.
    fn shown_results(&self) -> Vec<cf::Mod> {
        if self.bookmarked { self.bookmark_results() } else { self.results.clone() }
    }

    /// Moves the picked result by `step` rows with the keys, opening it
    /// beside the list like a click. Up from the first row goes back to
    /// the search box; Down past the last asks for the next page.
    fn key_move(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.shown_results().len();
        let cur = self.key_row();
        if step < 0 && cur.is_none_or(|c| c == 0) {
            self.focus_search(window, cx);
            return;
        }
        let Some(ix) = step_row(cur, step, len) else { return };
        let more = self.has_more() && !self.stalled;
        if step > 0 && more && cur.is_some_and(|c| c as isize + step >= len as isize) {
            self.key_want = Some(len);
            if !self.loading {
                self.run_search(true, cx);
            }
        }
        self.key_pick(ix, cx);
    }

    /// Home / End: the first or last row loaded.
    fn key_jump(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.shown_results().len();
        if len > 0 {
            self.key_pick(ix.min(len - 1), cx);
        }
    }

    /// Where the picked project sits in the list, if it's there.
    fn key_row(&self) -> Option<usize> {
        let s = self.selected.as_ref()?;
        self.shown_results().iter().position(|m| m.id == s.id)
    }

    /// Picks row `ix` of the list and scrolls it into view.
    fn key_pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(m) = self.shown_results().into_iter().nth(ix) else { return };
        if self.selected.as_ref().is_none_or(|s| s.id != m.id) {
            self.open_detail(m, cx);
        }
        // `scroll_to_reveal_item` sums measured heights and stops short when
        // `ix` hasn't been laid out yet (below the list's overdraw); jump
        // directly to `ix` in that case.
        if self.list.bounds_for_item(ix).is_none() {
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.) });
        } else {
            self.list.scroll_to_reveal_item(ix);
        }
        cx.notify();
    }

    /// Enter: install the picked result when its row offers Install, else
    /// open one (the first when none is picked). Nothing else for an
    /// installed one: the panel beside it is already open.
    fn key_enter(&mut self, _: &ResultEnter, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.selected.clone().filter(|_| self.key_row().is_some()) else {
            self.key_move(1, window, cx);
            return;
        };
        let target = self.target(cx);
        if self.can_install(&m, target.as_deref(), cx) {
            self.install(m, None, window, cx);
        }
    }

    /// Whether `m`'s row shows a ready Install button (not installed, no
    /// pack made from it, nothing running for it, somewhere to put it).
    /// Mirrors the cases in [`Self::result_card`].
    fn can_install(&self, m: &cf::Mod, target: Option<&Instance>, cx: &App) -> bool {
        let store = self.store.read(cx);
        let is_pack = hopper::browse::is_modpack(m, self.class);
        if is_pack && store.instances().iter().any(|i| i.pack.as_ref().is_some_and(|p| p.project_id == m.id)) {
            return false;
        }
        let tracked = !matches!(m.class_id, Some(cf::CLASS_WORLDS | cf::CLASS_DATAPACKS));
        let installed = target.filter(|_| tracked).and_then(|t| installed_as(t, m)).is_some()
            || target.and_then(|t| self.global.get(&t.root)).is_some_and(|g| g.contains_key(&m.id))
            || target.is_some_and(|t| self.sent.contains(&(t.root.clone(), m.id)));
        let (pending, _, _) = self.install_state(m.id, is_pack, cx);
        !installed && !pending && (is_pack || target.is_some())
    }

    /// A Ctrl or Shift click on a result: what can be installed goes into
    /// (or out of) the picks.
    fn pick(&mut self, m: &cf::Mod, held: Modifiers, cx: &mut Context<Self>) {
        let target = self.target(cx);
        let shown = self.shown_results();
        let order: Vec<String> = shown.iter().map(|m| m.id.to_string()).collect();
        self.pick_keys.click(&m.id.to_string(), held, &order);
        // A range runs over rows that can't be picked: drop them, and add
        // the new ones in the order the list shows them.
        for r in &shown {
            let key = r.id.to_string();
            if self.pick_keys.contains(&key) && !self.picks.iter().any(|p| p.id == r.id) {
                if !hopper::browse::is_modpack(r, self.class) && self.can_install(r, target.as_deref(), cx) {
                    self.picks.push(r.clone());
                } else {
                    self.pick_keys.keys_mut().remove(&key);
                }
            }
        }
        let keys = &self.pick_keys;
        self.picks.retain(|p| keys.contains(&p.id.to_string()));
        cx.notify();
    }

    fn clear_picks(&mut self, cx: &mut Context<Self>) {
        self.picks.clear();
        self.pick_keys = Default::default();
        cx.notify();
    }

    /// Lets go of picks made for another instance or type, and of ones that
    /// have been installed since.
    fn prune_picks(&mut self, cx: &mut Context<Self>) {
        let now = (self.target.clone(), self.class);
        if self.picks_for != now {
            self.picks_for = now;
            if !self.picks.is_empty() {
                self.clear_picks(cx);
            }
            self.pick_keys = Default::default();
            return;
        }
        if self.picks.is_empty() {
            return;
        }
        // Not while the instance isn't read yet: nothing would look installable.
        let Some(target) = self.target(cx) else { return };
        let gone: Vec<u64> = self.picks.iter().filter(|m| !self.can_install(m, Some(&target), cx)).map(|m| m.id).collect();
        if !gone.is_empty() {
            self.picks.retain(|m| !gone.contains(&m.id));
            for id in gone {
                self.pick_keys.keys_mut().remove(&id.to_string());
            }
            cx.notify();
        }
    }

    /// The bulk bar's Install: one task and one toast for all the picks. A
    /// single pick goes the way its own Install button does.
    fn install_picks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target(cx) else { return };
        let picks = std::mem::take(&mut self.picks);
        self.pick_keys = Default::default();
        cx.notify();
        if let [m] = picks.as_slice() {
            return self.install(m.clone(), None, window, cx);
        }
        let browsing = self.class;
        let items: Vec<(cf::Mod, Option<PathBuf>)> = picks
            .into_iter()
            .map(|m| {
                let class = m.class_id.unwrap_or(browsing);
                let dest = self.dest_for_class(&target, class, cx).map(|d| target.root.join(d));
                (m, dest)
            })
            .collect();
        let classes: Vec<u32> = items.iter().map(|(m, _)| m.class_id.unwrap_or(browsing)).collect();
        // A server takes what the picks are (one search, so all alike), not
        // the tab's type, and a data pack's folder as a path inside it.
        let kind = classes[0];
        let rel = self.dest_for_class(&target, kind, cx);
        let what = hopper::browse::count_noun(&classes, items.len());
        let title = format!("Installing {what} into {}", target.name);
        let into = target.root.clone();
        let projects: Vec<u64> = items.iter().map(|(m, _)| m.id).collect();
        let inst = (*target).clone();
        // Into a server on a Hopper Server: its panel installs each.
        let remote = crate::store::on_hopper_server(&into).map(|h| (into.clone(), h));
        type Work = Box<dyn FnOnce(&hopper::jobs::Job) -> anyhow::Result<Msg> + Send>;
        let sent = Arc::new(AtomicBool::new(false));
        let mark = sent.clone();
        let work: Work = match remote {
            // One job there, so it is one History row, as on its web page.
            Some((at, h)) => Box::new(move |job: &hopper::jobs::Job| {
                let c = hopper::hopperd::Client::for_remote(&h)?;
                let failed = format!("{what} didn't install");
                job.toast(format!("Installed {what}."), failed.clone());
                let mut body = server_install_body(&h.id, kind, rel);
                body["projects"] = items.iter().map(|(m, _)| server_id(m.id, m.modrinth.as_deref())).collect::<Vec<_>>().into();
                let v = c.run_job(SERVER_INSTALL, body, job)?;
                if let Some(title) = v["title"].as_str() {
                    job.toast(title.to_string(), failed);
                }
                let missed = v["body"].as_str().filter(|b| !b.is_empty());
                // With some missed, which ones went in isn't said: none marked.
                mark.store(kind == cf::CLASS_DATAPACKS && missed.is_none(), Relaxed);
                if let Some(missed) = missed {
                    job.toast_body(missed.to_string(), None);
                }
                Ok(Msg::InstanceChanged(at))
            }),
            None => Box::new(move |job: &hopper::jobs::Job| {
                let root = inst.root.clone();
                let before = crate::store::Before::at(&root);
                let done = hopper::browse::install_projects(&items, browsing, inst, job)?;
                job.detail(done.title);
                Ok(Msg::added(root, &before, None))
            }),
        };
        let store = self.store.read(cx);
        store.spawn_instance_job(&into, title.clone(), work);
        // The job just started: every card of the batch follows it.
        let job = store.jobs().snapshot().iter().filter(|j| j.title == title && !j.done).map(|j| j.id).max();
        for project in projects {
            self.pending.push(Pending { project, file: None, target: Some(into.clone()), job, ended: None, sent: sent.clone() });
        }
        self.tick_installs(cx);
    }

    /// "3 selected · Install 3 · ✕", over the bottom of the results.
    fn pick_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let n = self.picks.len();
        // Some may come from an earlier search: the button names them all.
        let names: Vec<String> = self.picks.iter().map(|m| m.name.clone()).collect();
        let install = site_primary(Button::new("browse-picks-install"), self.modrinth, cx)
            .small()
            .icon(IconName::Download)
            .label(format!("Install {n}"))
            .tooltip(and_list(&names))
            .on_click(cx.listener(|this, _, window, cx| this.install_picks(window, cx)))
            .into_any_element();
        let view = cx.entity().downgrade();
        crate::selection::bar_pinned(
            "browse-picks",
            n,
            Vec::new(),
            vec![install],
            None,
            move |_, _, cx| {
                view.update(cx, |this, cx| this.clear_picks(cx)).ok();
            },
            cx,
        )
    }

    /// Splices the list's rows to match `shown`, so only rows that changed
    /// are measured again and the scroll spot stays (a new query scrolls
    /// to the top itself).
    fn sync_list(&self, shown: &[cf::Mod]) {
        let ids: Vec<u64> = shown.iter().map(|m| m.id).chain([LIST_END]).collect();
        let mut old = self.list_ids.borrow_mut();
        if *old == ids {
            if ids.len() > 1
                && let Some(at) = self.scroll_after.take()
            {
                self.list.scroll_to(at);
            }
            return;
        }
        let pre = old.iter().zip(&ids).take_while(|(a, b)| a == b).count();
        let max_suf = old.len().min(ids.len()) - pre;
        let suf = old.iter().rev().zip(ids.iter().rev()).take(max_suf).take_while(|(a, b)| a == b).count();
        self.list.splice(pre..old.len() - suf, ids.len() - pre - suf);
        *old = ids;
        // Once there are rows to scroll among: a new query's top, or a
        // type's remembered spot.
        if old.len() > 1
            && let Some(at) = self.scroll_after.take()
        {
            self.list.scroll_to(at);
        }
    }

    /// The result cards. Only the rows in view (and a screen's worth
    /// around them) are built, so a scroll frame costs the same with a
    /// hundred results loaded as with ten.
    fn result_list(&self, rows: Rc<RowsFor>, cx: &mut Context<Self>) -> Stateful<Div> {
        let view = cx.entity().downgrade();
        v_flex()
            .id("browse-results")
            .track_focus(&self.list_focus)
            .key_context("BrowseResults")
            .on_action(cx.listener(|this, _: &ResultUp, w, cx| this.key_move(-1, w, cx)))
            .on_action(cx.listener(|this, _: &ResultDown, w, cx| this.key_move(1, w, cx)))
            .on_action(cx.listener(|this, _: &ResultPageUp, w, cx| this.key_move(-PAGE_STEP, w, cx)))
            .on_action(cx.listener(|this, _: &ResultPageDown, w, cx| this.key_move(PAGE_STEP, w, cx)))
            .on_action(cx.listener(|this, _: &ResultFirst, w, cx| this.key_jump(0, w, cx)))
            .on_action(cx.listener(|this, _: &ResultLast, w, cx| this.key_jump(usize::MAX, w, cx)))
            .on_action(cx.listener(Self::key_enter))
            .on_action(cx.listener(|this, _: &ResultClose, _, cx| {
                // Picks go first; the open project stays.
                if !this.picks.is_empty() {
                    this.clear_picks(cx);
                    return;
                }
                this.stash_peek();
                this.selected = None;
                this.author = None;
                cx.notify();
            }))
            .size_full()
            .child(
                list(self.list.clone(), move |ix, _, cx| {
                    view.update(cx, |this, cx| this.result_row(ix, &rows, cx))
                        .unwrap_or_else(|_| div().into_any_element())
                })
                .size_full(),
            )
    }

    /// Row `ix` of the list: a card, or after the last one the end, which
    /// asks for the next page once it nears the view.
    fn result_row(&self, ix: usize, rows: &RowsFor, cx: &mut Context<Self>) -> AnyElement {
        let shown = rows.saved.as_deref().unwrap_or(&self.results);
        if let Some(m) = shown.get(ix) {
            return div()
                .px_6()
                .pb_2()
                .child(self.result_card(m, rows, cx))
                .into_any_element();
        }
        let searching = rows.saved.is_none();
        let more = searching && !self.loading && !self.results.is_empty() && self.has_more();
        let (more, ask) = (more && !self.stalled, more && self.stalled);
        v_flex().w_full()
            .px_6()
            .pb_4()
            .when(more, |r| {
                let view = cx.entity().downgrade();
                r.child(
                    canvas(
                        move |bounds, window, cx| {
                            if bounds.top() < window.viewport_size().height + px(800.) {
                                cx.defer(move |cx| {
                                    view.update(cx, |this, cx| {
                                        if !this.loading {
                                            this.run_search(true, cx);
                                        }
                                    })
                                    .ok();
                                });
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .w_full()
                    .h(px(1.)),
                )
            })
            .when(ask, |r| r.child(h_flex().w_full().justify_center().py_3().child(self.load_more_button(cx))))
            .when(searching && self.loading && !self.results.is_empty(), |r| {
                r.child(
                    h_flex()
                        .justify_center()
                        .gap_2()
                        .py_3()
                        .child(Spinner::new().small())
                        .child(widgets::caption("Loading more", cx)),
                )
            })
            .into_any_element()
    }

    /// The sorts as a row of icons right of the results count: the picked
    /// one in the site's color with its name, the rest named on hover.
    fn sort_bar(&self, level: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, fg, hover, track, radius) =
            (theme.muted_foreground, theme.foreground, theme.list_hover, theme.muted, theme.radius);
        let color = site_color(self.modrinth);
        let active = self.sort.for_source(self.modrinth);
        let icon_of = |f: SortField| match f {
            SortField::Popularity => IconName::Flame,
            SortField::Featured => IconName::Star,
            SortField::TotalDownloads => IconName::Download,
            SortField::LastUpdated => IconName::RefreshCw,
            SortField::Released => IconName::Sparkles,
            SortField::Name => IconName::ArrowDownAZ,
        };
        let fields: Vec<SortField> =
            SortField::ALL.iter().copied().filter(|f| !self.modrinth || f.supported_on_modrinth()).collect();
        // Narrowest: one button; its menu has the same choices.
        if level >= 3 {
            let view = cx.entity();
            return Button::new("browse-sort")
                .small()
                .outline()
                .icon(Icon::new(icon_of(active)).text_color(color))
                .dropdown_caret(true)
                .tooltip(format!("Sort: {}", active.name()))
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.label("Sort by");
                    for f in fields.clone() {
                        let v = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(f.name()).icon(icon_of(f)).checked(f == active).on_click(move |_, _, cx| {
                                v.update(cx, |this, cx| {
                                    if this.sort != f {
                                        this.sort = f;
                                        this.store.update(cx, |s, cx| {
                                            s.update_settings(|st| st.last_sort = f.key().to_string(), cx)
                                        });
                                        this.refilter(cx);
                                    }
                                })
                            }),
                        );
                    }
                    menu
                })
                .into_any_element();
        }
        let buttons: Vec<AnyElement> = fields
            .iter()
            .copied()
            .map(|f| {
                let on = f == active;
                let icon = icon_of(f);
                let name = f.name();
                h_flex()
                    .id(ElementId::Name(format!("sort-{name}").into()))
                    .h_7()
                    .px_2()
                    .gap_1p5()
                    .rounded(radius)
                    .text_sm()
                    .clickable(cx)
                    .child(Icon::new(icon).small())
                    .map(|d| {
                        if on && level < 2 {
                            d.bg(color.opacity(0.15)).text_color(color).font_medium().child(name)
                        } else if on {
                            // The chosen field as its icon: the name is in the tooltip.
                            d.bg(color.opacity(0.15)).text_color(color).tooltip(move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(name).build(w, cx)
                            })
                        } else {
                            d.text_color(muted)
                                .hover(move |s| s.bg(hover).text_color(fg))
                                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name).build(w, cx))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.sort != f {
                            this.sort = f;
                            this.store.update(cx, |s, cx| {
                                s.update_settings(|st| st.last_sort = f.key().to_string(), cx)
                            });
                            this.refilter(cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        h_flex()
            .flex_none()
            .gap_2()
            .when(level == 0, |r| r.child(div().text_xs().font_semibold().text_color(muted).child("SORT")))
            .child(
                h_flex()
                    .p_0p5()
                    .gap_0p5()
                    .rounded(cx.theme().radius_lg)
                    .bg(track)
                    .children(buttons),
            )
            .into_any_element()
    }

    // ---- detail --------------------------------------------------------

    fn detail(&self, m: &cf::Mod, target: Option<&Instance>, width: f32, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let banner = self.link_banner(m, target, cx);
        // Built only while its tab is open.
        let mut comments = (self.detail_tab == COMMENTS_TAB && has_comments(m)).then(|| self.comments_tab(m, cx));
        let mut issues = issues_repo(m)
            .filter(|_| self.detail_tab == issues_tab(m))
            .map(|repo| self.issues_view(&repo, cx));
        let store = self.store.read(cx);
        let theme = cx.theme();
        let icon = m.icon().and_then(|u| store.image(u)).map(Path::to_path_buf);
        // A mod from GitHub, Maven or a link: its own page and facts.
        let origin = if hopper::sources::is_src(m.id) { hopper::sources::page::origin(m.id) } else { None };
        let page = origin.as_ref().map_or_else(|| m.page(), |o| o.page.clone());
        let site_label = match &origin {
            Some(o) => o.open_label().to_string(),
            None => format!("Open on {}", if m.modrinth.is_some() { "Modrinth" } else { "CurseForge" }),
        };
        let site_fg = if origin.is_some() { theme.foreground } else { site_color(m.modrinth.is_some()) };
        let site_fg_plain = theme.foreground;
        // The viewer shows the full image; the strip's small copy stands in
        // while it loads.
        let gallery: Vec<crate::image_viewer::Shot> = m
            .screenshots
            .iter()
            .map(|s| crate::image_viewer::Shot {
                url: s.url.clone(),
                thumb: Some(s.thumb().to_string()),
                title: s.title.clone(),
            })
            .collect();
        let store_e = self.store.clone();
        let shots: Vec<AnyElement> = m
            .screenshots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let p = store.image(s.thumb())?.to_path_buf();
                let (gallery, store_e) = (gallery.clone(), store_e.clone());
                Some(
                    div()
                        .id(ElementId::Name(format!("shot:{}", s.url).into()))
                        .flex_none()
                        .w_40()
                        .h_24()
                        .rounded(theme.radius)
                        .overflow_hidden()
                        .clickable(cx)
                        .child(img(crate::thumbs::source_in(crate::thumbs::Cat::Gallery, &p, crate::thumbs::Want::Rems(rems(10.)), cx)).size_full().rounded(theme.radius).object_fit(ObjectFit::Cover))
                        .on_click(move |_, window, cx| {
                            crate::image_viewer::open(store_e.clone(), gallery.clone(), i, window, cx)
                        })
                        .on_aux_click(widgets::picture_aux(crate::picture::Picture::Web(s.url.clone())))
                        .into_any_element(),
                )
            })
            .collect();
        if !shots.is_empty() {
            crate::img_log::once("strip-first", &format!("peek:{}", m.id));
        }
        if !m.screenshots.is_empty() && shots.len() == m.screenshots.len() {
            crate::img_log::once(&format!("strip-all({})", shots.len()), &format!("peek:{}", m.id));
        }

        // Whether `install_card` shows: every project but a modpack.
        let has_card = self.has_install_card(m);
        let header = h_flex()
            .relative()
            .gap_4()
            .items_start()
            .child(crate::logos::thumb(&self.logos, m.icon(), icon.as_deref(), rems(4.), cx))
            .child(
                // One spacing scale: the byline hugs the name, rows sit 8px
                // apart and the buttons 12px under the last row.
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_xl().font_semibold().line_height(rems(1.5)).pr(rems(6.)).child(widgets::selectable_text(ElementId::Name(format!("detail-name:{}", m.id).into()), m.name.clone())))
                    .children(widgets::featured_chip(m, cx).map(|c| h_flex().mt_1().child(c)))
                    .child(div().mt_0p5().child(match &origin {
                        Some(o) => source_byline(m, o, cx),
                        None => self.author_link(m, "detail-author".into(), false, cx),
                    }))
                    .child(match &origin {
                        Some(o) => source_stats(o, cx).flex_wrap().gap_y_2().mt_2(),
                        None => stats(m, true, self.on_category(m, cx), cx).flex_wrap().gap_y_2().mt_2(),
                    })
                    .children(facts(m, target, cx).map(|f| f.mt_2()))
                    .child(
                        h_flex()
                            .mt_3()
                            .gap_1()
                            .flex_wrap()
                            .child({
                                // Open on the site, and copy the link beside
                                // it: the same page, one click away.
                                // GitHub's logo for a mod from GitHub; a
                                // plain link icon for other links.
                                let icon = match &origin {
                                    Some(o) => match o.kind {
                                        hopper::sources::Kind::GitHub => crate::brand::git_host_icon("GitHub")
                                            .unwrap_or_else(|| IconName::ExternalLink.into()),
                                        _ => IconName::ExternalLink.into(),
                                    },
                                    None => crate::brand::site_icon(m.modrinth.is_some()),
                                };
                                widgets::link_pill("site", icon, site_label, page, site_fg).into_any_element()
                            })
                            .children(self.server_badge(m, "detail-server".into(), true, None, cx))
                            .children(m.links.extra().into_iter().map(|(label, url)| {
                                let url = url.to_string();
                                // The source link carries its git host's logo
                                // and name (`cf::git_host`).
                                let icon = match label {
                                    "Source" => IconName::Code.into(),
                                    "Issues" => IconName::Bug.into(),
                                    "Wiki" => IconName::BookOpen.into(),
                                    "Discord" => IconName::MessageCircle.into(),
                                    host => crate::brand::git_host_icon(host).unwrap_or_else(|| IconName::Code.into()),
                                };
                                widgets::link_pill(label, icon, label, url, site_fg_plain)
                            }))
                    ),
            )
            // Without an Install bar the compact bar shows once the
            // header has scrolled away.
            .when(!has_card, |h| h.child(page_mark(self.sticky.fold.clone(), true)))
            // Bookmark and close sit over the name's line only, so the rows
            // under the byline get the panel's whole width.
            .child(
                h_flex()
                    .absolute()
                    .top_0()
                    .right_0()
                    .gap_0p5()
                    .child(self.bookmark_button(m, "detail-bookmark".into(), cx))
                    .child(self.close_button("close-detail", cx)),
            );

        // The tabs' labels, here and in the compact bar.
        let files_label = match self.file_lists.get(&m.id) {
            Some(Load::Ready(f)) => format!("Files {}", f.len()),
            _ => "Files".to_string(),
        };
        let n_deps = self.deps.get(&m.id).map_or(0, |d| d.len());
        let body: AnyElement = match self.detail.get(&m.id) {
            None | Some(Load::Loading) => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Loading", cx))
                .into_any_element(),
            Some(Load::Failed(e)) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(e.clone())
                .into_any_element(),
            Some(Load::Ready(_)) => {
                let file_list = self.file_lists.get(&m.id);
                let no_files = Vec::new();
                let all_files = match file_list {
                    Some(Load::Ready(f)) => f,
                    _ => &no_files,
                };
                let installed = target
                    .as_ref()
                    .and_then(|t| t.addons.iter().find(|a| a.project_id == m.id));
                let installed_file = installed.map(|a| a.file_id);
                // Newer or older than the installed file: CurseForge ids
                // grow with each upload; Modrinth's are hashes, so its files
                // go by date.
                let age = |f: &hopper::cf::File| installed.map(|a| file_age(f, a));
                let locked = installed.is_some_and(|a| a.locked);
                let is_pack = hopper::browse::is_modpack(m, self.class);
                let can = is_pack || target.is_some();
                let (pending, progress, fetch) = self.install_state(m.id, is_pack, cx);
                let fits_target = |f: &hopper::cf::File| {
                    target
                        .as_ref()
                        .is_none_or(|t| f.fits(&t.game_version, hopper::install::loader_of(t)))
                };
                // The newest file that would update the installed one gets
                // the filled button; other newer ones say Update outlined.
                let newest_file = target.and_then(|t| self.newest_update(m, t)).cloned();
                // A version the player locked out isn't the one to press.
                let newest = newest_file.as_ref().filter(|f| installed.is_none_or(|a| lock_line(a, f).is_none())).map(|f| f.id);
                let installed_pack = is_pack
                    && target
                        .as_ref()
                        .and_then(|t| t.pack.as_ref())
                        .is_some_and(|p| p.project_id == m.id);
                let installed_in_target = installed_pack || (!is_pack && installed.is_some());
                let pack_upd = installed_pack
                    .then(|| target.and_then(|t| self.store.read(cx).pack_update(t).cloned()))
                    .flatten();
                let browse_class = m.class_id.unwrap_or(self.class);
                let view_for_log = cx.entity();
                let files = v_flex()
                    .gap_0p5()
                    .children(all_files.iter().take(40).map(|f| {
                        let fits = fits_target(f);
                        // One file for many versions: its range, not just the first two it lists.
                        let many = f.many_versions_text();
                        let versions = f.many_versions().unwrap_or_else(|| {
                            f.game_versions
                                .iter()
                                .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
                                .take(2)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", ")
                        });
                        let (m1, f1) = (m.clone(), f.clone());
                        let (store, log_root, log_file) =
                            (self.store.clone(), target.as_ref().map(|t| t.root.clone()), f.clone());
                        let log_id = ElementId::Name(format!("log:{}", f.id).into());
                        let open_log: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)> = if installed_in_target
                            && let Some(root) = log_root.clone()
                        {
                            let pid = m.id;
                            let upd = if installed_pack { pack_upd.clone() } else { newest_file.clone() };
                            Box::new(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                                crate::versions::open_for_file(
                                    store.clone(),
                                    root.clone(),
                                    pid,
                                    installed_pack,
                                    upd.clone(),
                                    log_file.clone(),
                                    window,
                                    cx,
                                )
                            })
                        } else {
                            let m_log = m.clone();
                            let view_files = view_for_log.clone();
                            let on_install: Option<std::sync::Arc<dyn Fn(cf::File, &mut Window, &mut App) + Send + Sync>> =
                                can.then(|| {
                                    let view = view_for_log.clone();
                                    let m_inst = m.clone();
                                    let f: std::sync::Arc<dyn Fn(cf::File, &mut Window, &mut App) + Send + Sync> =
                                        std::sync::Arc::new(move |file: cf::File, window: &mut Window, cx: &mut App| {
                                            view.update(cx, |this, cx| this.install(m_inst.clone(), Some(file), window, cx));
                                        });
                                    f
                                });
                            Box::new(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                                // Read on the click: a copy per row, per
                                // frame, took 30 ms on a 1,000-file project.
                                let all = match view_files.read(cx).file_lists.get(&m_log.id) {
                                    Some(Load::Ready(files)) => files.clone(),
                                    _ => Vec::new(),
                                };
                                crate::versions::open_browse(
                                    store.clone(),
                                    log_root.clone(),
                                    &m_log,
                                    log_file.clone(),
                                    newest,
                                    all,
                                    browse_class,
                                    is_pack,
                                    on_install.clone(),
                                    window,
                                    cx,
                                )
                            })
                        };
                        let action: AnyElement = if installed_file == Some(f.id) {
                            widgets::split(
                                widgets::split_lead(widgets::chip(cx.theme().success).xsmall().h_5().child("Installed")),
                                log_id,
                                widgets::Tint::Success,
                                gpui_kit::component::Size::XSmall,
                                "Changelog",
                                open_log,
                                cx,
                            )
                            .into_any_element()
                        } else {
                            // Only the file being installed shows it; the
                            // others wait for it.
                            let (this_file, other_file) =
                                if pending { self.file_pending(m.id, is_pack, f.id) } else { (false, false) };
                            // Same words as Versions and changelogs: newer
                            // files update, older ones roll back; another
                            // loader's or Minecraft version's file switches.
                            let label = match age(f) {
                                None => "Install".to_string(),
                                Some(std::cmp::Ordering::Greater) if fits => {
                                    format!("Update to {}", crate::versions::version_label(f))
                                }
                                Some(std::cmp::Ordering::Less) if fits => {
                                    format!("Roll back to {}", crate::versions::version_label(f))
                                }
                                Some(_) => "Switch".to_string(),
                            };
                            let filled = newest == Some(f.id);
                            let tint = if filled { widgets::Tint::Primary } else { widgets::Tint::Outline };
                            let b = Button::new(ElementId::Name(format!("file:{}", f.id).into())).xsmall();
                            let lead = install_button(
                                widgets::split_lead(if filled { b.primary().icon(IconName::Download) } else { b.outline() }),
                                &label,
                                this_file,
                                progress.filter(|_| this_file),
                                fetch.as_ref().filter(|v| v.file_ids.contains(&f.id)),
                                cx,
                            )
                            .when(!can || locked || other_file, |b| b.disabled(true))
                            .when(other_file, |b| b.tooltip("Another version of it is installing"))
                            .when(locked, |b| b.tooltip("Locked: unlock it in the Mods tab to switch versions"))
                            .when(!locked && installed.is_some_and(|a| a.locks_out(&f.file_name)), |b| {
                                b.icon(IconName::Lock).tooltip("You locked this version out. Click to install it anyway.")
                            })
                                .on_click(cx.listener(move |this, e: &ClickEvent, w, cx| {
                                    this.install_click(m1.clone(), Some(f1.clone()), e, w, cx)
                                }));
                            // A button that can't be clicked offers no menu either.
                            let lead = if !can || locked || other_file {
                                lead.into_any_element()
                            } else {
                                self.install_with_menu(lead, m, Some(f.clone()), &label, None, cx)
                            };
                            widgets::split(lead, log_id, tint, gpui_kit::component::Size::XSmall, "Changelog", open_log, cx)
                                .into_any_element()
                        };
                        // A pack version's own server zip.
                        let server_pack = f.server_pack_file_id.filter(|id| *id != 0).map(|sp| {
                            let (store, pid, name) = (self.store.clone(), m.id, f.display_name.clone());
                            Button::new(ElementId::Name(format!("sp:{}", f.id).into()))
                                .xsmall()
                                .ghost()
                                .icon(IconName::Server)
                                .tooltip("Download the server pack for this version")
                                .on_click(move |_, _, cx| {
                                    crate::dialogs::save_server_pack(store.clone(), pid, sp, name.clone(), cx)
                                })
                        });
                        h_flex()
                            .gap_3()
                            .px_2()
                            .py_1p5()
                            .rounded(theme.radius)
                            .hover(|s| s.bg(theme.list_hover))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_sm()
                                            .truncate()
                                            .when(!fits, |d| d.text_color(theme.muted_foreground))
                                            .child(f.display_name.clone()),
                                    )
                                    .child(
                                        widgets::caption(
                                            // When it came out, as the stats say it ("2 days ago", a date).
                                            match hopper::time::relative(&f.file_date) {
                                                d if d.is_empty() => format!("{} · {versions}", f.release_name()),
                                                d => format!("{} · {versions} · {d}", f.release_name()),
                                            },
                                            cx,
                                        )
                                        .text_xs(),
                                    )
                                    .when_some(many, |c, text| c.child(widgets::many_versions_line(text, cx))),
                            )
                            .when(m.modrinth.is_none() && f.has_server_files(), |r| {
                                r.child(widgets::server_files_chip(format!("srv-file-{}", f.id), cx))
                            })
                            .children(server_pack)
                            .child(action)
                    }));
                let deps = self.deps.get(&m.id).cloned().unwrap_or_default();
                let dep_rows = v_flex()
                    .gap_0p5()
                    .children(deps.into_iter().map(|(d, rel)| {
                        let icon = d.icon().and_then(|u| store.image(u)).map(Path::to_path_buf);
                        let have = target
                            .as_ref()
                            .is_some_and(|t| installed_as(t, &d).is_some());
                        let tag = match rel {
                            cf::DEP_REQUIRED => widgets::chip(cx.theme().warning).xsmall().child("Required"),
                            cf::DEP_INCOMPATIBLE => widgets::chip(cx.theme().danger).xsmall().child("Incompatible"),
                            _ => widgets::chip(cx.theme().muted_foreground).xsmall().child("Optional"),
                        };
                        let open = d.clone();
                        h_flex()
                            .id(ElementId::Name(format!("dep:{}", d.id).into()))
                            .gap_3()
                            .px_2()
                            .py_1p5()
                            .rounded(theme.radius)
                            .clickable(cx)
                            .hover(|s| s.bg(theme.list_hover))
                            .on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.open_detail(open.clone(), cx)
                                }),
                            )
                            .child(crate::logos::thumb(&self.logos, d.icon(), icon.as_deref(), rems(1.75), cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .truncate()
                                    .child(d.name.clone()),
                            )
                            .child(tag)
                            .when(have, |r| {
                                r.child(widgets::chip(cx.theme().success).xsmall().child("Installed"))
                            })
                    }));
                // Files (and the dependencies read from them) still coming,
                // or failed: say so in their tabs.
                let files_state: Option<AnyElement> = match file_list {
                    Some(Load::Ready(_)) => None,
                    Some(Load::Failed(e)) => {
                        Some(div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element())
                    }
                    _ => Some(
                        h_flex()
                            .gap_2()
                            .child(Spinner::new().small())
                            .child(widgets::caption("Loading", cx))
                            .into_any_element(),
                    ),
                };
                let tab = self.detail_tab;
                let wants = tab_wants(m);
                v_flex()
                    .gap_4()
                    .child(
                        div()
                            .relative()
                            .child(
                                self.peek_tabs("detail-tabs", m, &files_label, n_deps, width, window, cx)
                                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                                        this.detail_tab = *ix;
                                        this.tab_picked(&wants, *ix, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(page_mark(self.sticky.tabs.clone(), true)),
                    )
                    .map(|c| match (tab, files_state) {
                        (COMMENTS_TAB, _) if comments.is_some() => c.children(comments.take()),
                        (_, _) if issues.is_some() => c.children(issues.take()),
                        (1 | 2, Some(wait)) => c.child(wait),
                        (1, _) => c.child(files),
                        (2, _) if n_deps == 0 => c.child(widgets::caption("No dependencies.", cx)),
                        (2, _) => c.child(dep_rows),
                        _ => c.child(self.desc.clone()),
                    })
                    .into_any_element()
            }
        };

        let page = v_flex()
            .id("browse-detail")
            .relative()
            .w_full()
            .px_5()
            .py_5()
            .gap_4()
            .child(page_mark(self.sticky.top.clone(), false))
            .child(header)
            // Install and what stops it come first: on screen without
            // scrolling past the screenshots.
            .children(banner)
            // Turned off in the instance: updating or switching keeps it off.
            .children(
                target
                    .as_ref()
                    .filter(|t| t.addons.iter().any(|a| a.project_id == m.id && !a.enabled))
                    .map(|t| {
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .text_color(theme.warning)
                            .items_start()
                            .child(Icon::new(IconName::Info).small().flex_none())
                            .child(div().flex_1().min_w_0().child(format!(
                                "Off in {}. Updating or switching versions keeps it off; turn it on in the Mods tab.",
                                t.name
                            )))
                    }),
            )
            .when(m.allow_mod_distribution == Some(false), |r| {
                r.child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.warning)
                        .items_start()
                        .child(Icon::new(IconName::TriangleAlert).small().flex_none())
                        .child(div().flex_1().min_w_0().child(
                            "The author only allows downloads from the CurseForge website. Install opens its page in Hopper's download window and adds the file when it arrives.",
                        )),
                )
            })
            .children(self.install_card(m, target, cx).map(|c| {
                div().relative().child(c).child(page_mark(self.sticky.fold.clone(), true))
            }))
            .when(!shots.is_empty(), |r| {
                // A set height: the scroll wrapper otherwise stretches to
                // fill the column, leaving gaps around the thumbnails.
                r.child(
                    div().flex_none().w_full().h_24().child(
                        h_flex()
                            .id("shots")
                            .size_full()
                            .gap_2()
                            .children(shots)
                            .overflow_x_scrollbar(),
                    ),
                )
            })
            .child(body);
        // The compact bar, once the project has loaded: scrolling redraws
        // this panel anyway, so it's one comparison a frame.
        let fade = match self.detail.get(&m.id) {
            Some(Load::Ready(_)) => self.sticky.update(m.id, -self.detail_scroll.offset().y),
            _ => 0.,
        };
        let bar = (fade > 0. || self.sticky.shown.get())
            .then(|| self.sticky_bar(m, target, width, fade, files_label, n_deps, window, cx));
        // While it fades, draw the next frame too.
        let fading = self.sticky.flipped.get().is_some_and(|at| at.elapsed() < STICKY_FADE);
        // A scroll handle of Browse's own, so Back can put the panel's
        // scroll back.
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("browse-detail-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.detail_scroll)
                    .child(page),
            )
            .children(bar)
            .when(fading, |d| {
                d.child(canvas(|_, _, _| {}, |_, _, window, _| window.request_animation_frame()).absolute().size_0())
            })
            .vertical_scrollbar(&self.detail_scroll)
            .into_any_element()
    }
}

impl BrowseView {
    /// The project panel's tab row (Description, Files, Dependencies,
    /// Comments, Issues), here and in its compact bar. `width` is the panel's
    /// in rem; the row gets that less the page's side padding, and shrinks
    /// to icons (`widgets::fit_tabs`) rather than cutting its last tab off.
    fn peek_tabs(&self, id: &'static str, m: &cf::Mod, files_label: &str, n_deps: usize, width: f32, window: &Window, cx: &App) -> TabBar {
        let rem: f32 = window.rem_size().into();
        // The page's `px_5` on both sides, and the dock's 1px left border.
        let avail = (width - 2. * 1.25) * rem - 1.;
        let tab = |label: String, icon| widgets::FitTab { label: label.into(), icon };
        let mut tabs = vec![
            tab("Description".into(), IconName::FileText),
            tab(files_label.to_string(), IconName::Download),
            tab(format!("Dependencies {n_deps}"), IconName::Layers),
        ];
        if has_comments(m) {
            tabs.push(tab(self.comments_label(m.id), IconName::MessageCircle));
        }
        if tab_wants(m).issues.is_some() {
            tabs.push(tab("Issues".into(), IconName::Bug));
        }
        widgets::fit_tabs(id, tabs, self.detail_tab, avail, window, cx)
    }

    /// The Comments tab's label: the total once the first page is in, else
    /// no number (not 0).
    fn comments_label(&self, id: u64) -> String {
        match self.comments.get(&id).and_then(|c| c.pages.first()) {
            Some(p) => format!("Comments {}", p.total),
            None => "Comments".to_string(),
        }
    }

    /// A tab of project `m`'s panel is showing: ask for what it lists.
    fn tab_opened(&mut self, m: &cf::Mod, ix: usize, cx: &mut Context<Self>) {
        self.tab_picked(&tab_wants(m), ix, cx);
    }

    fn tab_picked(&mut self, wants: &TabWants, ix: usize, cx: &mut Context<Self>) {
        if wants.comments && ix == COMMENTS_TAB {
            self.want_comments(wants.id, false, cx);
            self.want_comment_avatars(wants.id, crate::store::Lane::Soon, cx);
        }
        if let Some((at, repo)) = &wants.issues
            && *at == ix
        {
            self.want_issues(repo.clone(), false, cx);
        }
    }

    /// The repo the open project's Issues tab lists, while that tab shows.
    fn shown_issues_repo(&self) -> Option<String> {
        let m = self.selected.as_ref()?;
        issues_repo(m).filter(|_| self.detail_tab == issues_tab(m))
    }

    /// The search box's words, once typing pauses (or on Enter).
    fn search_issues(&mut self, text: String, cx: &mut Context<Self>) {
        if text == self.issues_query {
            return;
        }
        self.issues_query = text;
        if let Some(repo) = self.shown_issues_repo() {
            self.want_issues(repo, false, cx);
        }
        cx.notify();
    }

    fn set_issues_filter(&mut self, f: hopper::ghissues::Filter, cx: &mut Context<Self>) {
        self.issues_filter = f;
        if let Some(repo) = self.shown_issues_repo() {
            self.want_issues(repo, false, cx);
        }
        cx.notify();
    }

    /// Asks for the first page of `repo`'s issues for the current filter
    /// and search (again, after a failure), or with `more` the next page.
    /// One request per list at a time; pages already had come from
    /// `ghissues`' session cache without asking GitHub.
    fn want_issues(&mut self, repo: String, more: bool, cx: &mut Context<Self>) {
        let (filter, query) = (self.issues_filter, self.issues_query.clone());
        let key: IssuesKey = (repo.clone(), filter, query.clone());
        let l = self.issues.entry(key.clone()).or_default();
        if l.busy {
            return;
        }
        let page = l.pages.len() as u32 + 1;
        let go = if more { l.pages.last().is_some_and(|p| p.more) } else { l.pages.is_empty() };
        if !go {
            return;
        }
        l.busy = true;
        l.error = None;
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::ghissues::page(&repo, filter, &query, page) })
                .await;
            this.update(cx, |this, cx| {
                let l = this.issues.entry(key.clone()).or_default();
                l.busy = false;
                match r {
                    Ok(p) => {
                        if l.pages.len() as u32 + 1 == page {
                            l.pages.push(p);
                        }
                    }
                    Err(e) => l.error = Some(e),
                }
                // A page of only pull requests shows nothing: look a little
                // further before saying there are no issues.
                let empty = l.pages.iter().all(|p| p.issues.is_empty());
                if empty && l.error.is_none() && l.pages.len() < 3 && l.pages.last().is_some_and(|p| p.more) {
                    this.want_issues(key.0, true, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The Issues tab: `repo`'s GitHub issues with a search box and the
    /// Open / Closed / All filter, 20 at a time, each opening on GitHub.
    fn issues_view(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        use hopper::ghissues::{Error, Filter, Issue};
        let filter = self.issues_filter;
        let query = self.issues_query.clone();
        let l = self.issues.get(&(repo.to_string(), filter, query.clone()));
        let mut seen = HashSet::new();
        // A later page can repeat the end of the one before when issues
        // came in meanwhile.
        let list: Vec<&Issue> = l
            .into_iter()
            .flat_map(|l| &l.pages)
            .flat_map(|p| &p.issues)
            .filter(|i| seen.insert(i.number))
            .collect();
        let busy = l.is_none_or(|l| l.busy);
        let error = l.and_then(|l| l.error);
        let more = l.and_then(|l| l.pages.last()).is_some_and(|p| p.more);
        let total = l.and_then(|l| l.pages.first()).and_then(|p| p.total);
        let site = hopper::ghissues::site_url(repo, filter, &query);
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        let (muted, border) = (theme.muted_foreground, theme.border);
        // GitHub's own colours for the two states, from the theme: green
        // for open, purple for closed (lifted on dark themes to read).
        let open_c = theme.success;
        let closed_c = if dark { hsla(theme.magenta.h, theme.magenta.s, theme.magenta.l.max(0.7), 1.) } else { crate::theme::ink(theme.magenta) };
        let label_c = |hex: &str| -> Hsla {
            match u32::from_str_radix(hex, 16) {
                Ok(n) if hex.len() == 6 => {
                    let c: Hsla = rgb(n).into();
                    // A label's own colour, light enough to read on a dark
                    // page (light themes darken it in `chip`).
                    if dark { hsla(c.h, c.s, c.l.max(0.68), 1.) } else { c }
                }
                _ => muted,
            }
        };
        let lower = |s: String| -> String {
            let mut c = s.chars();
            c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
        };
        let row = |i: &Issue, first: bool| -> AnyElement {
            let url = i.url.clone();
            // "by" is who opened it, so a closed one names them before
            // when it closed: "#12 by alex · closed 2 weeks ago".
            let by = if i.author.is_empty() { String::new() } else { format!(" by {}", i.author) };
            let meta = if i.open || i.closed == 0 {
                format!("#{} · opened {}{by}", i.number, lower(hopper::time::relative_secs(i.created)))
            } else {
                format!("#{}{by} · closed {}", i.number, lower(hopper::time::relative_secs(i.closed)))
            };
            h_flex()
                .id(ElementId::Name(format!("issue:{}", i.number).into()))
                .gap_2p5()
                .items_start()
                .px_2()
                .py_2p5()
                .rounded(cx.theme().radius)
                .when(!first, |r| r.border_t_1().border_color(border))
                .hover(|s| widgets::row_hover(s, cx))
                .clickable(cx)
                .tooltip({
                    let url = url.clone();
                    move |w, cx| gpui_kit::component::tooltip::Tooltip::new(url.clone()).build(w, cx)
                })
                .on_click(move |_, _, cx| cx.open_url(&url))
                .child(
                    // As tall as one line of the title (an empty character
                    // sets it), so the icon sits on the first line at any zoom.
                    h_flex()
                        .flex_none()
                        .text_sm()
                        .items_center()
                        .child(
                            Icon::new(if i.open { IconName::CircleDot } else { IconName::CircleCheck })
                                .small()
                                .text_color(if i.open { open_c } else { closed_c }),
                        )
                        .child(div().w_0().overflow_hidden().child("\u{200b}")),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(div().text_sm().font_semibold().child(i.title.clone()))
                        .when(!i.labels.is_empty(), |c| {
                            c.child(h_flex().flex_wrap().gap_1().children(
                                i.labels.iter().map(|lb| widgets::chip(label_c(&lb.color)).child(lb.name.clone())),
                            ))
                        })
                        .child(
                            h_flex()
                                .gap_3()
                                .min_w_0()
                                .text_xs()
                                .text_color(muted)
                                .child(div().min_w_0().truncate().child(meta))
                                .when(i.comments > 0, |r| {
                                    r.child(
                                        h_flex()
                                            .flex_none()
                                            .gap_1()
                                            .child(Icon::new(IconName::MessageSquare).xsmall())
                                            .child(i.comments.to_string()),
                                    )
                                }),
                        ),
                )
                .into_any_element()
        };
        let body: AnyElement = if !list.is_empty() {
            v_flex().children(list.iter().enumerate().map(|(n, i)| row(i, n == 0))).into_any_element()
        } else if busy {
            widgets::skeleton_rows(5, rems(2.5), cx).into_any_element()
        } else if error == Some(Error::Busy) {
            widgets::empty_state(
                IconName::Clock,
                hopper::ghissues::BUSY,
                Some("GitHub only answers a few searches a minute. They're still on its page.".into()),
                cx,
            )
            .into_any_element()
        } else if error.is_some() {
            widgets::empty_state(
                IconName::TriangleAlert,
                hopper::ghissues::LOAD_FAILED,
                Some("GitHub didn't answer. They're still on its page.".into()),
                cx,
            )
            .into_any_element()
        } else {
            widgets::empty_state(
                IconName::SearchX,
                "No issues match",
                Some(if query.is_empty() { "Nothing here for this filter.".into() } else { "Try other words, or All.".into() }),
                cx,
            )
            .into_any_element()
        };
        let danger = cx.theme().danger;
        v_flex()
            .gap_3()
            .child(widgets::search_input(&self.issues_search).cleanable(true))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        widgets::Segmented::new("issues-filter")
                            .xsmall()
                            .selected_index(Filter::ALL.iter().position(|f| *f == filter).unwrap_or(0))
                            .children(Filter::ALL.map(|f| widgets::SegItem::new().label(f.label())))
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                this.set_issues_filter(Filter::ALL[*ix % 3], cx);
                            })),
                    )
                    .child(div().flex_1())
                    .children(total.filter(|_| !list.is_empty()).map(|t| {
                        widgets::caption(if t == 1 { "1 found".to_string() } else { format!("{} found", human_count(t as f64)) }, cx)
                    })),
            )
            .child(body)
            .when(!list.is_empty() && error.is_some(), |c| {
                c.child(div().text_sm().text_color(danger).child(error.map(|e| e.to_string()).unwrap_or_default()))
            })
            .child(
                h_flex()
                    .gap_2()
                    .when(more && !list.is_empty(), |r| {
                        let repo = repo.to_string();
                        r.child(
                            Button::new("issues-more")
                                .small()
                                .outline()
                                .label(if busy { "Loading…" } else { "Show more" })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| this.want_issues(repo.clone(), true, cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("issues-site")
                            .small()
                            .ghost()
                            .icon(IconName::ExternalLink)
                            .label("Open issues on GitHub")
                            .tooltip(site.clone())
                            .on_click(move |_, _, cx| cx.open_url(&site)),
                    ),
            )
            .into_any_element()
    }

    /// Asks for the pictures of the people in project `id`'s loaded comments.
    fn want_comment_avatars(&mut self, id: u64, lane: crate::store::Lane, cx: &mut Context<Self>) {
        let Some(c) = self.comments.get(&id) else { return };
        let urls: Vec<String> = c
            .pages
            .iter()
            .flat_map(|p| p.comments.iter())
            .flat_map(|c| std::iter::once(c).chain(&c.replies))
            .filter_map(|c| c.avatar.clone())
            .collect();
        self.store.update(cx, |s, _| {
            urls.iter().for_each(|u| {
                s.want_image_in(u, lane);
            })
        });
    }

    /// Asks for project `id`'s first page of comments (again, after a
    /// failure), or with `more` its next page. One request at a time.
    fn want_comments(&mut self, id: u64, more: bool, cx: &mut Context<Self>) {
        let c = self.comments.entry(id).or_default();
        if c.busy {
            return;
        }
        let page = c.pages.len() as u32;
        let go = if more { c.pages.last().is_some_and(|p| p.more()) } else { c.pages.is_empty() };
        if !go {
            return;
        }
        c.busy = true;
        c.failed = false;
        // Asked ahead (the tab isn't showing): its pictures wait behind the
        // ones the peek is drawing.
        let lane = if self.detail_tab == COMMENTS_TAB { crate::store::Lane::Soon } else { crate::store::Lane::Later };
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { hopper::cfcomments::page(id, page) }).await;
            this.update(cx, |this, cx| {
                let c = this.comments.entry(id).or_default();
                c.busy = false;
                match r {
                    Ok(p) => {
                        if c.pages.len() as u32 == page {
                            c.pages.push(p);
                        }
                        // Asked ahead, only the text is kept: the avatars
                        // come when the tab is picked (see `tab_picked`).
                        if this.detail_tab == COMMENTS_TAB && this.selected_id() == Some(id) {
                            this.want_comment_avatars(id, lane, cx);
                        }
                    }
                    Err(_) => c.failed = true,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The Comments tab: CurseForge's comments, pinned first, as plain
    /// text (never the site's HTML), with "Show more" and a link to them on
    /// the site, which is also where a failed load points.
    fn comments_tab(&self, m: &cf::Mod, cx: &mut Context<Self>) -> AnyElement {
        use hopper::cfcomments::{Comment, LOAD_FAILED};
        let id = m.id;
        let c = self.comments.get(&id);
        // A later page can repeat the end of the one before when comments
        // came in meanwhile.
        let mut seen = HashSet::new();
        let list: Vec<&Comment> = c
            .into_iter()
            .flat_map(|c| &c.pages)
            .flat_map(|p| &p.comments)
            .filter(|c| seen.insert(c.id))
            .collect();
        let busy = c.is_none_or(|c| c.busy);
        let failed = c.is_some_and(|c| c.failed);
        let more = c.and_then(|c| c.pages.last()).is_some_and(|p| p.more());
        let url = hopper::cfcomments::site_url(&m.page());
        let store = self.store.read(cx);
        let one = |c: &Comment, cx: &App| -> Div {
            let theme = cx.theme();
            let pic = c.avatar.as_deref().and_then(|u| store.image(u)).map(Path::to_path_buf);
            // A removed comment shows no one's picture or initials.
            let avatar = Avatar::new()
                .small()
                .when(!c.removed, |a| a.name(c.author.clone()))
                .when_some(pic.filter(|_| !c.removed), |a, p| a.src(p));
            let posted = (c.posted > 0).then(|| hopper::time::relative_secs(c.posted));
            h_flex()
                .gap_2p5()
                .items_start()
                .child(avatar)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .min_w_0()
                                .child(div().text_sm().font_semibold().truncate().child(if c.removed {
                                    "Removed".to_string()
                                } else {
                                    c.author.clone()
                                }))
                                .when(c.is_by(&m.authors), |r| r.child(author_chip(cx)))
                                .when(c.pinned, |r| {
                                    r.child(widgets::chip(theme.primary).child(
                                        h_flex().gap_1().child(Icon::new(IconName::Pin).xsmall()).child("Pinned"),
                                    ))
                                })
                                .children(posted.map(|p| {
                                    div().flex_none().text_xs().text_color(theme.muted_foreground).child(p)
                                })),
                        )
                        .child(if c.removed {
                            div().text_sm().text_color(theme.muted_foreground).child("This comment was removed.")
                        } else {
                            div().text_sm().child(c.text.clone())
                        })
                        .children(c.replies.iter().map(|r| div().pt_2().child(one_reply(r, &m.authors, store, cx)))),
                )
        };
        // Replies draw the same way, one level down (core lists a whole thread
        // at that one level).
        // Marks what the project's own author wrote, in a reply too.
        fn author_chip(cx: &App) -> impl IntoElement {
            widgets::chip(cx.theme().info).child("Author")
        }
        fn one_reply(c: &Comment, authors: &[cf::Author], store: &Store, cx: &App) -> Div {
            let theme = cx.theme();
            let pic = c.avatar.as_deref().and_then(|u| store.image(u)).map(Path::to_path_buf);
            let avatar = Avatar::new().name(c.author.clone()).small().when_some(pic, |a, p| a.src(p));
            h_flex()
                .gap_2()
                .items_start()
                .child(avatar)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .min_w_0()
                                .child(div().text_sm().font_semibold().truncate().child(c.author.clone()))
                                .when(c.is_by(authors), |r| r.child(author_chip(cx)))
                                .when(c.posted > 0, |r| {
                                    r.child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(hopper::time::relative_secs(c.posted)),
                                    )
                                }),
                        )
                        .child(div().text_sm().child(c.text.clone())),
                )
        }
        let border = cx.theme().border;
        let body: AnyElement = if !list.is_empty() {
            v_flex()
                .children(list.iter().enumerate().map(|(i, c)| {
                    one(c, cx).py_3().when(i > 0, |r| r.border_t_1().border_color(border))
                }))
                .into_any_element()
        } else if busy {
            widgets::skeleton_rows(4, rems(2.5), cx).into_any_element()
        } else if failed {
            widgets::empty_state(
                IconName::TriangleAlert,
                LOAD_FAILED,
                Some("CurseForge didn't answer. They're still on its page.".into()),
                cx,
            )
            .into_any_element()
        } else {
            widgets::empty_state(
                IconName::MessageSquareOff,
                "No comments",
                Some("Nobody has commented yet, or comments are off.".into()),
                cx,
            )
            .into_any_element()
        };
        let danger = cx.theme().danger;
        v_flex()
            .gap_2()
            .child(body)
            .when(!list.is_empty() && failed, |c| c.child(div().text_sm().text_color(danger).child(LOAD_FAILED)))
            .child(
                h_flex()
                    .gap_2()
                    .when(more && !list.is_empty(), |r| {
                        r.child(
                            Button::new("comments-more")
                                .small()
                                .outline()
                                .label(if busy { "Loading…" } else { "Show more" })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| this.want_comments(id, true, cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("comments-site")
                            .small()
                            .ghost()
                            .icon(IconName::ExternalLink)
                            .label("Open comments on CurseForge")
                            .tooltip(url.clone())
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            )
            .into_any_element()
    }

    /// The panel listing everything one author made.
    fn author_panel(&self, target: Option<&Instance>, cx: &mut Context<Self>) -> AnyElement {
        let Some(a) = self.author.as_ref() else { return div().into_any_element() };
        let store = self.store.read(cx);
        let theme = cx.theme();
        let site = if a.of.modrinth.is_some() { "Modrinth" } else { "CurseForge" };
        let url = a.of.authors.first().map(|x| x.url.clone()).filter(|u| !u.is_empty());
        let initial: String = a.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let summary = match &a.projects {
            Load::Ready(v) => format!(
                "{} projects · {} downloads",
                v.len(),
                human_count(v.iter().map(|m| m.download_count).sum())
            ),
            Load::Loading => "Loading projects".into(),
            Load::Failed(_) => format!("On {site}"),
        };

        let back = self.selected.as_ref().map(|s| {
            h_flex().child(
                Button::new("author-back")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowLeft)
                    .label(format!("Back to {}", s.name))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.author = None;
                        cx.notify();
                    })),
            )
        });
        let header = h_flex()
            .gap_4()
            .items_start()
            .child(
                div()
                    .size(rems(4.))
                    .flex_none()
                    .rounded_full()
                    .bg(theme.primary.opacity(0.15))
                    .border_1()
                    .border_color(theme.primary.opacity(0.4))
                    .text_color(crate::theme::ink(theme.primary))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_2xl()
                    .font_semibold()
                    .child(initial),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_xl().font_semibold().truncate().child(widgets::selectable_text(ElementId::Name(format!("author-name:{}", a.of.id).into()), a.name.clone())))
                    .child(widgets::caption(summary, cx))
                    .children(url.map(|u| {
                        h_flex().pt_1().child(
                            Button::new("author-site")
                                .small()
                                .outline()
                                .text_color(site_color(a.of.modrinth.is_some()))
                                .icon(IconName::ExternalLink)
                                .label(format!("Open on {site}"))
                                .on_click(move |_, _, cx| cx.open_url(&u)),
                        )
                    })),
            )
            .child(self.close_button("close-author", cx));

        let body: AnyElement = match &a.projects {
            Load::Loading => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Loading", cx))
                .into_any_element(),
            Load::Failed(e) => div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element(),
            Load::Ready(v) if v.is_empty() => widgets::caption("No projects found.", cx).into_any_element(),
            Load::Ready(v) => v_flex()
                .gap_1()
                .children(v.iter().map(|m| {
                    let icon = m.icon().and_then(|u| store.image(u)).map(Path::to_path_buf);
                    let current = m.id == a.of.id;
                    let have = target.is_some_and(|t| installed_as(t, m).is_some());
                    let (cls_icon, cls) = class_label(m.class_id.unwrap_or(cf::CLASS_MODS));
                    let open = m.clone();
                    h_flex()
                        .id(ElementId::Name(format!("by:{}", m.id).into()))
                        .gap_3()
                        .p_2()
                        .rounded(theme.radius)
                        .clickable(cx)
                        .when(current, |r| widgets::row_selected(r, cx))
                        .when(!current, |r| r.hover(|s| widgets::row_hover(s, cx)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                this.list_focus.focus(window, cx);
                this.open_detail(open.clone(), cx);
            }))
                        .child(crate::logos::thumb(&self.logos, m.icon(), icon.as_deref(), rems(2.75), cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(div().text_sm().font_semibold().truncate().child(m.name.clone()))
                                        .when(have, |r| {
                                            r.child(widgets::chip(cx.theme().success).xsmall().child("Installed"))
                                        }),
                                )
                                .child(widgets::caption(m.summary.clone(), cx).text_xs())
                                .child(
                                    h_flex()
                                        .gap_3()
                                        .text_xs()
                                        .child(stat(cls_icon, cls, cx))
                                        .child(stat(IconName::Download, human_count(m.download_count), cx))
                                        .child(stat(
                                            IconName::RefreshCw,
                                            hopper::time::relative(&m.date_modified),
                                            cx,
                                        )),
                                ),
                        )
                }))
                .into_any_element(),
        };

        v_flex()
            .id("browse-author")
            .size_full()
            .px_5()
            .py_5()
            .gap_5()
            .children(back)
            .child(header)
            .child(body)
            .overflow_y_scrollbar()
            .into_any_element()
    }

    /// The newest file that would update the installed one and fits the
    /// instance: the Files tab's filled Update.
    fn newest_update(&self, m: &cf::Mod, t: &Instance) -> Option<&cf::File> {
        let a = t.addons.iter().find(|a| a.project_id == m.id)?;
        let Some(Load::Ready(files)) = self.file_lists.get(&m.id) else { return None };
        let fits = || {
            files.iter().filter(|f| {
                f.fits(&t.game_version, hopper::install::loader_of(t))
                    // Only the update check reads such a jar before offering it.
                    && !f.mixed_era(&t.game_version)
            })
        };
        // A beta is no update on releases only (the list flags it instead).
        let channel = t.settings.release_channel.max(1);
        let max = hopper::install::update_max(channel, a.release_type, fits().any(|f| f.release_type <= channel));
        fits()
            .filter(|f| {
                f.id != a.file_id && f.release_type <= max && file_age(f, a) == std::cmp::Ordering::Greater
            })
            .max_by(|x, y| x.file_date.cmp(&y.file_date).then(x.id.cmp(&y.id)))
    }

    /// `offered` is a version the player keeps out (or they ignore all the
    /// mod's updates): what takes the lock off, where Update would be.
    /// Its tooltip says why there's no Update.
    fn unlock_button(&self, id: impl Into<ElementId>, t: &Instance, m: &cf::Mod, offered: &cf::File, cx: &Context<Self>) -> Option<Button> {
        let a = t.addons.iter().find(|a| a.project_id == m.id)?;
        let all = a.locked;
        let label = if all { "Allow updates".to_string() } else { format!("Unlock {}", crate::versions::version_label(offered)) };
        let (tip, root, file) = (lock_line(a, offered)?, t.root.clone(), a.file_name.clone());
        Some(Button::new(id).outline().icon(IconName::LockOpen).label(label).tooltip(tip).on_click(cx.listener(move |this, _, window, cx| {
            // Not a click on the card: the page stays as it is.
            cx.stop_propagation();
            let r = this.store.update(cx, |s, cx| {
                cx.notify();
                if all { s.set_locked_many(&root, std::slice::from_ref(&file), false) } else { s.set_version_lock(&root, &file, None) }
            });
            if let Err(e) = r {
                window.push_notification(Notification::error(e), cx);
            }
            cx.notify();
        })))
    }

    /// The compact bar's button, in the same state as the page's own:
    /// Install while the Install bar shows, Update when a newer file fits,
    /// else Installed. Nothing where the page has no such button.
    fn sticky_action(&self, m: &cf::Mod, target: Option<&Instance>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = target?;
        if hopper::browse::is_modpack(m, self.class) {
            return None;
        }
        let (pending, progress, fetch) = self.install_state(m.id, false, cx);
        let installed = t.addons.iter().find(|a| a.project_id == m.id);
        let m1 = m.clone();
        let locked = installed.is_some_and(|a| a.locked);
        let button = |file: Option<cf::File>, label: &str, cx: &mut Context<Self>| {
            let b = install_button(
                site_primary(Button::new("sticky-install"), m.modrinth.is_some(), cx).small().icon(IconName::Download),
                label,
                pending,
                progress,
                fetch.as_ref(),
                cx,
            )
            .flex_none()
            .min_w(rems(6.5))
            .when(locked, |b| b.disabled(true).tooltip("Locked: unlock it in the Mods tab to switch versions"))
            .on_click({
                let (m1, file) = (m1.clone(), file.clone());
                cx.listener(move |this, e: &ClickEvent, w, cx| this.install_click(m1.clone(), file.clone(), e, w, cx))
            });
            if locked { b.into_any_element() } else { self.install_with_menu(b, m, file, label, None, cx) }
        };
        if installed_as(t, m).is_none() {
            // No file fits: the panel's own row says so; no button here.
            if matches!(self.plan_for(m, target), Some(Load::Failed(e)) if e == hopper::browse::NO_FILE) {
                return None;
            }
            return Some(button(None, "Install", cx));
        }
        if let Some(f) = self.newest_update(m, t).cloned() {
            if let Some(b) = self.unlock_button("sticky-unlock", t, m, &f, cx) {
                return Some(b.small().flex_none().into_any_element());
            }
            return Some(button(Some(f), "Update", cx));
        }
        // A pack with no record here: Update replaces its file, as in the panel.
        if let Some((p, f)) = self.loose_update(m, t) {
            return Some(
                self.loose_update_button("sticky-install".into(), m, &t.root, p, f, cx)
                    .flex_none()
                    .min_w(rems(6.5))
                    .into_any_element(),
            );
        }
        Some(
            widgets::chip(cx.theme().success)
                .flex_none()
                .child(h_flex().gap_1().child(Icon::new(IconName::CircleCheck).xsmall()).child("Installed"))
                .into_any_element(),
        )
    }

    /// The compact bar pinned over the top of the project panel once its
    /// Install bar has scrolled away: icon, name, author, downloads when
    /// there's room, the Install button and the tabs. `fade` runs 0 to 1.
    fn sticky_bar(
        &self,
        m: &cf::Mod,
        target: Option<&Instance>,
        width: f32,
        fade: f32,
        files_label: String,
        n_deps: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let action = self.sticky_action(m, target, cx);
        let wants = tab_wants(m);
        let icon = m.icon().and_then(|u| self.store.read(cx).image(u)).map(Path::to_path_buf);
        let theme = cx.theme();
        // Narrow panels drop the downloads first; the name and author
        // truncate; Install and the tabs always stay.
        let show_downloads = width >= 30.;
        let e = 1. - (1. - fade).powi(3);
        let height = self.sticky.height.clone();
        v_flex()
            .id("sticky-bar")
            .absolute()
            .top(px(-6. * (1. - e)))
            .left_0()
            .right_0()
            .opacity(e)
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .shadow_md()
            // Clicks and wheel turns on the bar stay on it.
            .occlude()
            .child(
                canvas(move |b, _, _| height.set(b.size.height), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                h_flex()
                    .gap_2p5()
                    .px_5()
                    .pt_2()
                    .items_center()
                    .child(crate::logos::thumb(&self.logos, m.icon(), icon.as_deref(), rems(1.75), cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_semibold().truncate().child(widgets::selectable_text(ElementId::Name(format!("sticky-name:{}", m.id).into()), m.name.clone())))
                            .child(h_flex().child(self.author_link(m, "sticky-author".into(), true, cx))),
                    )
                    .when(show_downloads, |r| {
                        r.child(stat(IconName::Download, human_count(m.download_count), cx).text_xs())
                    })
                    .children(action)
                    // The same X as the full header's, at the same right gap.
                    .child(self.close_button("sticky-close", cx).flex_none()),
            )
            .child(
                self.peek_tabs("sticky-tabs", m, &files_label, n_deps, width, window, cx)
                    .px_5()
                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                        this.detail_tab = *ix;
                        this.tab_picked(&wants, *ix, cx);
                        // Past the page's own tabs, tuck them under the
                        // bar so the new tab reads from its start.
                        if let Some(tabs) = this.sticky.down_page(&this.sticky.tabs) {
                            let under = tabs - this.sticky.height.get();
                            let mut at = this.detail_scroll.offset();
                            if -at.y > under {
                                at.y = -under;
                                this.detail_scroll.set_offset(at);
                            }
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// The panel's install box: where it goes and every mod it pulls in.
    fn install_card(&self, m: &cf::Mod, target: Option<&Instance>, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_install_card(m) {
            return None;
        }
        // Always there, with a state of its own (hopper::browse::
        // peek_install_state): never hidden because a lookup hasn't run for
        // this project, instance or type yet.
        let class = m.class_id.unwrap_or(self.class);
        let looked = target.and_then(|t| self.plan_key(m, t).map(|k| self.plans.get(&k)));
        let (plan, load) = match looked {
            // Worlds and data packs: no lookup, the button says what it does.
            None if target.is_some() => (None, hopper::browse::PlanLoad::Ready),
            Some(Some(Load::Loading)) => (None, hopper::browse::PlanLoad::Loading),
            Some(Some(Load::Failed(e))) => (None, hopper::browse::PlanLoad::Failed(e.as_str())),
            Some(Some(Load::Ready(p))) => (Some(p), hopper::browse::PlanLoad::Ready),
            _ => (None, hopper::browse::PlanLoad::Missing),
        };
        let update = target.and_then(|t| self.newest_update(m, t).cloned());
        // A pack with no record here: the Packs tab's update replaces its file.
        let loose = target.and_then(|t| self.loose_update(m, t));
        let state = hopper::browse::peek_install_state(m, class, target, load, update.is_some() || loose.is_some());
        // The newer file is one the player keeps out: say so, and offer to
        // take the lock off instead of a filled Update that ignores it.
        let held = target.zip(update.as_ref()).and_then(|(t, f)| lock_line(t.addons.iter().find(|a| a.project_id == m.id)?, f));
        let unlock = target.zip(update.as_ref()).filter(|_| held.is_some()).and_then(|(t, f)| self.unlock_button("panel-unlock", t, m, f, cx));
        let store = self.store.read(cx);
        let theme = cx.theme();
        let (pending, progress, fetch) = self.install_state(m.id, false, cx);
        // A no-break space: "127 MB" never splits over two lines.
        let size = |b: u64| hopper::instance_ops::human_bytes(b).replace(' ', "\u{a0}");
        // What the files say they need, once read: versions per needed mod.
        let check: Option<Rc<hopper::depcheck::Check>> = target.and_then(|t| self.plan_key(m, t)).and_then(|k| match self.checks.get(&k) {
            Some(Load::Ready(c)) => Some(c.clone()),
            _ => None,
        });
        let game = target.map(|t| t.game_version.clone()).unwrap_or_default();
        let updates = check.as_ref().map_or(0, |c| c.updates().count());
        let problems = check.as_ref().map_or(0, |c| c.problems().count());
        let chip_of = |label: String, tone: hopper::depcheck::Tone| -> AnyElement {
            use hopper::depcheck::Tone;
            let color = match tone {
                Tone::Ok => theme.success,
                Tone::Up => theme.primary,
                Tone::Bad => theme.danger,
                Tone::Unknown => theme.muted_foreground,
            };
            widgets::chip(color).child(label).into_any_element()
        };
        let into = target.map(|t| t.name.clone());
        let line = |text: String, color: Hsla| {
            div().text_sm().text_color(color).child(text).into_any_element()
        };

        let summary: AnyElement = match &state {
            hopper::browse::PeekInstall::PickInstance => {
                line(format!("Pick {} under Install into", self.pick_what(cx)), theme.muted_foreground)
            }
            hopper::browse::PeekInstall::Installed { update: newer } => line(
                match (&held, *newer) {
                    (Some(l), _) => l.clone(),
                    (None, true) => "A newer file fits".into(),
                    (None, false) => "Already in this instance".into(),
                },
                theme.muted_foreground,
            ),
            hopper::browse::PeekInstall::Checking => h_flex()
                .gap_2()
                .child(Spinner::new().xsmall())
                .child(widgets::caption("Checking what it needs", cx))
                .into_any_element(),
            hopper::browse::PeekInstall::NoFile { mc, loader } => {
                line(hopper::browse::no_file_text(mc, *loader), theme.warning)
            }
            hopper::browse::PeekInstall::Failed(e) => widgets::caption(e.clone(), cx).into_any_element(),
            hopper::browse::PeekInstall::Ready if plan.is_none() => {
                line("Ready to install".into(), theme.muted_foreground)
            }
            hopper::browse::PeekInstall::Ready => {
                let Some(p) = plan else { unreachable!() };
                let n = p.extra().len();
                let total: u64 = p.steps.iter().map(|(_, f)| f.file_length).sum::<u64>() + check.as_ref().map_or(0, |c| c.update_bytes());
                let mods = |n: usize| if n == 1 { "1 required mod".to_string() } else { format!("{n} required mods") };
                // None until the check has a result: loading or failed is not "all good".
                let unchecked = check.as_ref().map(|c| c.unchecked());
                let (calm_text, verified) = hopper::depcheck::calm_line(&size(total), unchecked);
                let text = match (n, updates) {
                    _ if problems > 0 => "Won't start as it is: see below".to_string(),
                    (0, 0) => calm_text,
                    (n, 0) => format!("Also downloads {} · {} total", mods(n), size(total)),
                    (0, u) => format!("Updates {} · {} total", if u == 1 { "1 mod it needs".to_string() } else { format!("{u} mods it needs") }, size(total)),
                    (n, u) => format!("Also downloads {} and updates {u} · {} total", mods(n), size(total)),
                };
                let calm = n == 0 && updates == 0 && problems == 0 && verified;
                // Wraps under its icon in a narrow panel instead of running
                // on under the button.
                h_flex()
                    .gap_1p5()
                    .items_start()
                    .text_sm()
                    .text_color(if calm {
                        theme.success
                    } else if problems > 0 || updates > 0 {
                        theme.warning
                    } else {
                        theme.muted_foreground
                    })
                    .child(
                        Icon::new(if problems > 0 {
                            IconName::TriangleAlert
                        } else if calm {
                            IconName::CircleCheck
                        } else {
                            IconName::Layers
                        })
                            .xsmall()
                            .flex_none()
                            .mt_1(),
                    )
                    .child(div().flex_1().min_w_0().child(text))
                    .into_any_element()
            }
        };

        // The file about to go in lists many Minecraft versions: say so.
        let many = plan
            .filter(|_| matches!(state, hopper::browse::PeekInstall::Ready))
            .and_then(|p| p.steps.first())
            .filter(|(pm, _)| pm.id == m.id)
            .and_then(|(_, f)| f.many_versions_text());
        let m1 = m.clone();
        // The button sits right of the title while the title keeps 12rem,
        // else it wraps onto its own line below; text never runs under it.
        let head = h_flex()
            .flex_wrap()
            .gap_x_3()
            .gap_y_2()
            .child(
                v_flex()
                    .flex_grow_1()
                    .flex_shrink(1.)
                    .flex_basis(rems(12.))
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_1()
                            .min_w_0()
                            .child(div().flex_none().text_color(theme.muted_foreground).child(
                                match &state {
                                    hopper::browse::PeekInstall::Installed { .. } => "In",
                                    _ => "Into",
                                },
                            ))
                            .child(div().min_w_0().font_semibold().truncate().child(into.unwrap_or_else(|| "…".into()))),
                    )
                    .child(summary)
                    .when_some(many, |c, text| c.child(widgets::many_versions_line(text, cx))),
            )
            .children(match &state {
                hopper::browse::PeekInstall::PickInstance => None,
                hopper::browse::PeekInstall::Installed { update: false } => Some(
                    widgets::chip(theme.success)
                        .flex_none()
                        .child(h_flex().gap_1().child(Icon::new(IconName::CircleCheck).xsmall()).child("Installed"))
                        .into_any_element(),
                ),
                _ if unlock.is_some() => unlock.map(|b| b.flex_none().into_any_element()),
                s => {
                    let (label, file) = match (s, update) {
                        (hopper::browse::PeekInstall::Installed { .. }, f) => ("Update", f),
                        _ => (if problems > 0 { "Install anyway" } else { "Install" }, None),
                    };
                    // Nothing to install while no file fits.
                    let off = matches!(s, hopper::browse::PeekInstall::NoFile { .. });
                    let b = install_button(
                        site_primary(Button::new("panel-install"), m.modrinth.is_some(), cx).icon(IconName::Download),
                        label,
                        pending,
                        progress,
                        fetch.as_ref(),
                        cx,
                    )
                    .flex_none()
                    // One width from "Install" to "Installing 100%": the header
                    // doesn't jump as the percent grows.
                    .min_w(rems(8.))
                    .when(off, |b| b.disabled(true))
                    .on_click({
                        let file = file.clone();
                        let loose = loose.clone().filter(|_| file.is_none());
                        let (store, root) = (self.store.clone(), target.map(|t| t.root.clone()));
                        cx.listener(move |this, e: &ClickEvent, w, cx| match (&loose, &root) {
                            // No record to update: replace the file, as the Packs tab does.
                            (Some((p, f)), Some(root)) => crate::pack_lookup::update(&store, root.clone(), p, f, None, cx),
                            _ => this.install_click(m1.clone(), file.clone(), e, w, cx),
                        })
                    });
                    // "Install anyway" reads "Install anyway for me only".
                    Some(if off || (loose.is_some() && file.is_none()) { b.into_any_element() } else { self.install_with_menu(b, m, file, label, None, cx) })
                }
            });

        // A bar closing the header, not a boxed card: a line above and
        // below, the panel's full width.
        let mut card = v_flex()
            .gap_3()
            .py_3()
            .border_t_1()
            .border_b_1()
            .border_color(theme.border)
            .child(head)
            // The download window's step, with Show window, or Retry and
            // "Pick the file myself" when it failed.
            .when_some(fetch.as_ref(), |c, v| c.child(crate::fetch_progress::status_line(&self.store, v, "panel-fetch", cx)));

        if let Some(p) = plan.filter(|_| matches!(state, hopper::browse::PeekInstall::Ready)) {
            let kept_on: Vec<&hopper::install::Kept> = p.kept.iter().filter(|k| k.on).collect();
            let conflicts: Vec<&hopper::depcheck::Need> = check
                .as_ref()
                .map(|c| c.needs.iter().filter(|n| n.kind == hopper::depcheck::Kind::Conflict).collect())
                .unwrap_or_default();
            if !p.extra().is_empty() || !kept_on.is_empty() || !conflicts.is_empty() {
                // Past two mods the rows shrink to one line each (icon, name,
                // size or "Installed") so a long list doesn't push the page down.
                let compact = p.extra().len() + kept_on.len() + conflicts.len() > 2;
                let (ico, row_py) = if compact { (rems(1.25), px(2.)) } else { (rems(1.75), px(6.)) };
                let rows = p.extra().iter().map(|(d, f)| {
                    let icon = d.icon().and_then(|u| store.image(u)).map(Path::to_path_buf);
                    let by = p.by.get(&d.id).filter(|b| **b != m.name);
                    let need = check.as_ref().and_then(|c| c.of(d.id));
                    let chip = need.and_then(|n| n.chip());
                    let open = d.clone();
                    h_flex()
                        .id(ElementId::Name(format!("plan:{}", d.id).into()))
                        .gap_3()
                        .px_2()
                        .py(row_py)
                        .items_center()
                        .rounded(theme.radius)
                        .clickable(cx)
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                this.list_focus.focus(window, cx);
                this.open_detail(open.clone(), cx);
            }))
                        .child(crate::logos::thumb(&self.logos, d.icon(), icon.as_deref(), ico, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(d.name.clone()))
                                .when(!compact || chip.is_some() || need.is_some_and(|n| !n.range.is_empty()), |c| c.child(
                                    widgets::caption(
                                        match (by, need.map(|n| n.detail(&game)), mod_for_pack(m, d)) {
                                            (Some(b), Some(t), _) => format!("Needed by {b} · {t}"),
                                            (None, Some(t), _) => t,
                                            (Some(b), None, _) => format!("Needed by {b}"),
                                            (None, None, true) => "Required mod, goes in the mods folder".to_string(),
                                            (None, None, false) => "Required".to_string(),
                                        },
                                        cx,
                                    )
                                    .whitespace_normal()
                                    .text_xs(),
                                )),
                        )
                        .child(match chip.clone() {
                            Some((label, tone)) => chip_of(label, tone),
                            None => widgets::caption(size(f.file_length), cx).text_xs().flex_none().into_any_element(),
                        })
                });
                // Mods the instance already has: the same row, with
                // "Already installed" where the download size would be.
                let have_rows = kept_on.iter().map(|k| {
                    let need = check.as_ref().and_then(|c| c.of(k.id));
                    let chip = need.and_then(|n| n.chip());
                    let url = (!k.icon.is_empty()).then_some(k.icon.as_str());
                    let icon = url.and_then(|u| store.image(u)).map(Path::to_path_buf);
                    let id = k.id;
                    h_flex()
                        .id(ElementId::Name(format!("plan-have:{}", k.id).into()))
                        .gap_3()
                        .px_2()
                        .py(row_py)
                        .items_center()
                        .rounded(theme.radius)
                        .when(id != 0, |r| {
                            r.clickable(cx)
                                .hover(|s| s.bg(theme.list_hover))
                                .on_click(cx.listener(move |this, _, _, cx| this.show_project(id, cx)))
                        })
                        .child(crate::logos::thumb(&self.logos, url, icon.as_deref(), ico, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(k.name.clone()))
                                .when(!compact || chip.is_some() || need.is_some_and(|n| !n.range.is_empty()), |c| {
                                    c.child(widgets::caption(need.map_or("Required".to_string(), |n| n.detail(&game)), cx).whitespace_normal().text_xs())
                                }),
                        )
                        .child(match chip.clone() {
                            Some((label, tone)) => chip_of(label, tone),
                            None => widgets::caption(if compact { "Installed" } else { "Already installed" }, cx)
                                .text_xs()
                                .flex_none()
                                .into_any_element(),
                        })
                });
                // Installed mods this file and they won't take each other.
                let conflict_rows = conflicts.iter().map(|n| {
                    let url = (!n.icon.is_empty()).then_some(n.icon.as_str());
                    let icon = url.and_then(|u| store.image(u)).map(Path::to_path_buf);
                    let id = n.id;
                    h_flex()
                        .id(ElementId::Name(format!("plan-conflict:{}", n.id).into()))
                        .gap_3()
                        .px_2()
                        .py(row_py)
                        .items_center()
                        .rounded(theme.radius)
                        .when(id != 0, |r| {
                            r.clickable(cx)
                                .hover(|s| s.bg(theme.list_hover))
                                .on_click(cx.listener(move |this, _, _, cx| this.show_project(id, cx)))
                        })
                        .child(crate::logos::thumb(&self.logos, url, icon.as_deref(), ico, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(n.name.clone()))
                                .child(widgets::caption(n.detail(&game), cx).whitespace_normal().text_xs()),
                        )
                        .children(n.chip().map(|(label, tone)| chip_of(label, tone)))
                });
                // Folds shut by default when it is long, or when nothing is
                // downloaded; the player's own choice is kept in settings.
                let (open_key, shut_key) = ("install-deps:open", "install-deps:closed");
                let groups = &self.store.read(cx).settings().collapsed_groups;
                let n_rows = p.extra().len() + kept_on.len() + conflicts.len();
                let open = if groups.contains(open_key) {
                    true
                } else if groups.contains(shut_key) {
                    false
                } else {
                    // A problem is never folded away by default.
                    problems > 0 || (!p.extra().is_empty() && n_rows <= 3)
                };
                let flip = {
                    let store = self.store.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        store.update(cx, |s, cx| {
                            s.update_settings(
                                |st| {
                                    let (on, off) = if open { (shut_key, open_key) } else { (open_key, shut_key) };
                                    st.collapsed_groups.remove(off);
                                    st.collapsed_groups.insert(on.to_string());
                                },
                                cx,
                            )
                        })
                    }
                };
                let title = if !p.extra().is_empty() {
                    "ALSO DOWNLOADS"
                } else if !kept_on.is_empty() {
                    "ALREADY IN THIS INSTANCE"
                } else {
                    "WON'T WORK TOGETHER"
                };
                card = card.child(
                    v_flex()
                        .gap_0p5()
                        .pt_3()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .id("plan-deps-fold")
                                .gap_1p5()
                                .px_2()
                                .pb_1()
                                .rounded(theme.radius)
                                .text_xs()
                                .font_semibold()
                                .text_color(theme.muted_foreground)
                                .clickable(cx)
                                .hover(|s| s.text_color(theme.foreground))
                                .on_click(flip)
                                .child(
                                    Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                                        .xsmall(),
                                )
                                .child(title),
                        )
                        .when(open, |c| {
                            c.children(rows).when(!p.extra().is_empty() && !kept_on.is_empty(), |c| {
                                c.child(
                                    div()
                                        .px_2()
                                        .pt_2()
                                        .pb_1()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(theme.muted_foreground)
                                        .child("ALREADY IN THIS INSTANCE"),
                                )
                            })
                            .children(have_rows)
                            .when(!conflicts.is_empty() && (!p.extra().is_empty() || !kept_on.is_empty()), |c| {
                                c.child(
                                    div()
                                        .px_2()
                                        .pt_2()
                                        .pb_1()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(theme.muted_foreground)
                                        .child("WON'T WORK TOGETHER"),
                                )
                            })
                            .children(conflict_rows)
                        }),
                );
            }
            let line = |icon: IconName, color: Hsla, text: String| {
                h_flex()
                    .gap_1p5()
                    .px_2()
                    .text_xs()
                    .text_color(color)
                    .items_start()
                    .child(Icon::new(icon).xsmall().flex_none())
                    .child(div().flex_1().min_w_0().child(text))
            };
            let off: Vec<String> = p.kept.iter().filter(|k| !k.on).map(|k| k.name.clone()).collect();
            if !off.is_empty() {
                card = card.child(line(
                    IconName::RotateCcw,
                    theme.warning,
                    format!("Turns back on: {}", and_list(&off)),
                ));
            }
            for n in p.notes.iter().chain(&p.suggest) {
                card = card.child(line(IconName::TriangleAlert, theme.warning, n.clone()));
            }
        }
        Some(card.into_any_element())
    }

    /// "Opened from curseforge.com" (or modrinth.com): the linked file,
    /// ready to install.
    fn link_banner(
        &self,
        m: &cf::Mod,
        target: Option<&Instance>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let f = self.link_file.clone().filter(|f| f.mod_id == m.id)?;
        let pack = hopper::browse::is_modpack(m, self.class);
        let have = target.is_some_and(|t| {
            t.addons
                .iter()
                .any(|a| a.file_id == f.id && a.project_id == m.id)
        });
        let ready = pack || target.is_some();
        let (pending, progress, fetch) = self.install_state(m.id, pack, cx);
        let theme = cx.theme();
        let m2 = m.clone();
        let key = hopper::settings::notice_key("browse", "opened-link", &f.id.to_string());
        let primary = theme.primary;
        let body = crate::crash_help::callout(theme.primary, cx)
                .child(div().font_semibold().child(if hopper::modrinth::is_mr(m.id) {
                    "Opened from modrinth.com"
                } else {
                    "Opened from curseforge.com"
                }))
                .child(div().text_sm().child(f.display_name.clone()))
                .child(if have {
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.success)
                        .child(Icon::new(IconName::CircleCheck).small())
                        .child("Already installed")
                        .into_any_element()
                } else {
                    h_flex()
                        .gap_3()
                        .child(
                            install_button(
                                site_primary(Button::new("link-install"), m.modrinth.is_some(), cx).small().icon(IconName::Download),
                                if pack { "Install as a new instance" } else { "Install this file" },
                                pending,
                                progress,
                                fetch.as_ref(),
                                cx,
                            )
                            .when(!ready, |b| b.disabled(true))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.link_file = None;
                                    this.install(m2.clone(), Some(f.clone()), w, cx)
                                })),
                        )
                        .when(!ready, |r| {
                            r.child(widgets::caption(format!("Pick {} under Install into", self.pick_what(cx)), cx))
                        })
                        .into_any_element()
                });
        widgets::closable_notice(body, key, widgets::Closed::Gone, "", primary, &self.store, cx)
    }
}

/// Whether `dep` is a mod that pack `m` (a resource pack, say) needs: it
/// installs into the mods folder, not beside the pack.
fn mod_for_pack(m: &cf::Mod, dep: &cf::Mod) -> bool {
    let is_mod = |m: &cf::Mod| m.class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS;
    !is_mod(m) && is_mod(dep)
}

/// An install button: "Installing 42%" with an hourglass while its install
/// runs, filling from the left at full contrast (`widgets::busy_button`),
/// and off with the reason while the instance can't be changed.
/// Not a spinner: an animation redraws the whole column it sits in (every
/// card, or the panel and its description) each frame, which dropped
/// frames through every install. The tasks button shows it's moving.
/// While the download window gets its website-only files (`fetch`), it
/// shows that instead (`fetch_progress::button`).
fn install_button(
    b: Button,
    label: &str,
    pending: bool,
    progress: Option<f32>,
    fetch: Option<&crate::fetch_progress::FetchView>,
    cx: &App,
) -> Button {
    if let Some(v) = fetch {
        return crate::fetch_progress::button(b, v, cx);
    }
    let b = b.label(match (pending, progress) {
        (true, Some(p)) => format!("Installing {}%", (p * 100.0).floor() as u32),
        (true, None) => "Installing…".to_string(),
        _ => label.to_string(),
    });
    if pending {
        return widgets::busy_button(b.icon(IconName::Hourglass), progress, cx);
    }
    b
}

/// The project panel's compact bar (name, Install and the tabs), pinned
/// at the top once the Install bar has scrolled away.
///
/// Scrolling already redraws the panel each frame, so the bar costs one
/// comparison per frame: the scroll offset against where the Install bar
/// ends, measured as the page paints. It lies over the page, so showing
/// it moves nothing.
#[derive(Default)]
struct Sticky {
    /// The project it was worked out for; another one starts hidden.
    project: Cell<u64>,
    shown: Cell<bool>,
    /// When it last showed or hid, for the fade.
    flipped: Cell<Option<Instant>>,
    /// Where, on screen, the page's top and the ends of its Install bar
    /// and tabs were last painted (`page_mark`); and the bar's height.
    top: Rc<Cell<Option<Pixels>>>,
    fold: Rc<Cell<Option<Pixels>>>,
    tabs: Rc<Cell<Option<Pixels>>>,
    height: Rc<Cell<Pixels>>,
}

/// Whether file `f` is newer or older than the installed one: only
/// CurseForge ids grow with each upload; Modrinth, GitHub and link files go
/// by tag and date (`hopper::file_age`).
fn file_age(f: &cf::File, a: &hopper::instances::Addon) -> std::cmp::Ordering {
    f.age().cmp(&hopper::file_age::Age::of_addon(a))
}

/// How long the bar takes to fade and slide in or out.
const STICKY_FADE: Duration = Duration::from_millis(120);
/// It shows this far past the fold and hides this far before it, so a
/// scroll resting on the line doesn't flicker it.
const STICKY_SLACK: f32 = 12.;

impl Sticky {
    /// Whether it shows at this scroll, and how far into its fade it is
    /// (0 hidden, 1 shown).
    fn update(&self, project: u64, scrolled: Pixels) -> f32 {
        if self.project.get() != project {
            self.project.set(project);
            self.shown.set(false);
            self.flipped.set(None);
        }
        let was = self.shown.get();
        let now = self.down_page(&self.fold).is_some_and(|f| {
            if was { scrolled > f - px(STICKY_SLACK) } else { scrolled > f + px(STICKY_SLACK) }
        });
        if now != was {
            self.shown.set(now);
            self.flipped.set(Some(Instant::now()));
        }
        let t = self.flipped.get().map_or(1., |at| (at.elapsed().as_secs_f32() / STICKY_FADE.as_secs_f32()).min(1.));
        if now { t } else { 1. - t }
    }

    /// How far a mark sits below the page's top: the same at any scroll.
    fn down_page(&self, mark: &Cell<Option<Pixels>>) -> Option<Pixels> {
        Some(mark.get()? - self.top.get()?)
    }
}

/// A zero-height mark at the top or bottom of the element it's put in
/// (which must be `relative`), recording where on screen it was painted.
/// Measured against the page's own top mark, so the scroll handle isn't
/// read while its container is laying out.
fn page_mark(cell: Rc<Cell<Option<Pixels>>>, bottom: bool) -> AnyElement {
    canvas(move |b, _, _| cell.set(Some(b.origin.y)), |_, _, _, _| {})
    .absolute()
    .left_0()
    .w_full()
    .h_0()
    .map(|c| if bottom { c.bottom_0() } else { c.top_0() })
    .into_any_element()
}

/// An icon and a value, for a project's stats, colored by what it counts
/// so a glance finds the downloads (blue), last update (green) or age
/// (yellow) without reading a row of gray.
fn stat(icon: IconName, text: impl Into<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    let color = match icon {
        IconName::Download => theme.info,
        IconName::RefreshCw => theme.success,
        IconName::Clock => theme.warning,
        _ => theme.muted_foreground,
    };
    h_flex()
        .gap_1()
        .flex_none()
        .text_color(crate::theme::ink(color).opacity(0.9))
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(text.into())
}

/// "1.21.1" and the loader (logo + name) a modpack's newest file is for.
/// Empty when search didn't say.
fn pack_runs_on(m: &cf::Mod, cx: &App) -> Vec<Div> {
    let theme = cx.theme();
    let mut out = Vec::new();
    // Text, not an icon: the cube is the Modpacks icon, and there is no
    // Minecraft icon Hopper may bundle.
    if let Some(v) = m.game_versions().into_iter().next() {
        out.push(h_flex().flex_none().text_color(crate::theme::ink(theme.muted_foreground).opacity(0.9)).child(format!("MC {v}")));
    }
    for name in m.loaders().into_iter().take(2) {
        let logo = match crate::brand::loader(name) {
            Some(widgets::PickIcon::Svg(path, color)) => Icon::new(IconName::Blocks).path(path).xsmall().text_color(color),
            _ => Icon::new(IconName::Blocks).xsmall().text_color(theme.muted_foreground),
        };
        out.push(h_flex().gap_1().flex_none().text_color(crate::theme::ink(theme.muted_foreground).opacity(0.9)).child(logo).child(name));
    }
    out
}

/// What a click on a category does: filters Browse by it.
type OnCategory = Rc<dyn Fn(u64, &mut Window, &mut App)>;

/// The paired Hopper Servers a pack can be hosted on, as (id, name).
/// Where a pack can be hosted: this PC, then each paired Hopper Server, with
/// `first` (the place Browse was opened for) moved to the top. `suffix` is
/// "…" after a panel's name.
fn host_places(
    panels: &[(String, String)],
    first: &Option<Option<String>>,
    local: &str,
    prefix: &str,
) -> Vec<(Option<String>, String)> {
    let mut v: Vec<(Option<String>, String)> = std::iter::once((None, local.to_string()))
        .chain(panels.iter().map(|(id, n)| (Some(id.clone()), format!("{prefix}{n}…"))))
        .collect();
    if let Some(f) = first {
        if let Some(i) = v.iter().position(|(p, _)| p == f) {
            let item = v.remove(i);
            v.insert(0, item);
        }
    }
    v
}

fn paired_panels(store: &Entity<Store>, cx: &App) -> Vec<(String, String)> {
    store.read(cx).settings().hopper_panels_on().map(|p| (p.id.clone(), p.name.clone())).collect()
}

/// Downloads, last update and categories; `full` adds when it came out
/// and words for each. With `on_cat`, each category is a link.
/// Who made a mod from GitHub or a link, and where it comes from. Not a
/// link to an author page: those sites have none to list.
fn source_byline(m: &cf::Mod, o: &hopper::sources::page::Origin, cx: &App) -> AnyElement {
    let author = m.author();
    let line = if author.is_empty() || author == o.name {
        o.name.clone()
    } else {
        format!("by {author} · {}", o.name)
    };
    widgets::caption(line, cx).text_sm().into_any_element()
}

/// The peek's facts for a mod from GitHub or a link: stars, the last
/// release and the license where the source says.
fn source_stats(o: &hopper::sources::page::Origin, cx: &App) -> Div {
    let released = hopper::time::relative(&o.released);
    h_flex()
        .gap_3()
        .text_xs()
        .min_w_0()
        .child(stat(if o.kind == hopper::sources::Kind::GitHub { IconName::Code } else { IconName::Link }, o.kind.label(), cx))
        .when_some(o.stars, |r, n| r.child(stat(IconName::Star, format!("{} stars", human_count(n as f64)), cx)))
        .when(!released.is_empty(), |r| {
            r.child(stat(IconName::RefreshCw, format!("Released {}", released.to_lowercase()), cx))
        })
        .when(!o.license.is_empty(), |r| r.child(stat(IconName::BookOpen, o.license.clone(), cx)))
}

impl BrowseView {
    fn open_popup_menu(
        &mut self,
        at: Point<Pixels>,
        build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut build = Some(build);
        let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
            match build.take() {
                Some(f) => f(menu, window, cx),
                None => menu,
            }
        });
        menu.focus_handle(cx).focus(window, cx);
        let sub = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.card_menu = None;
            cx.notify();
        });
        self.card_menu = Some((at, menu, sub));
        cx.notify();
    }

    fn open_card_menu(
        &mut self,
        m: cf::Mod,
        saved: bool,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity();
        let site = if m.modrinth.is_some() { "Modrinth" } else { "CurseForge" };
        self.open_popup_menu(
            at,
            move |menu, _, _| {
                let (v1, v2, m1, m2) = (view.clone(), view.clone(), m.clone(), m.clone());
                let (url1, url2) = (m.page(), m.page());
                menu.item(
                    PopupMenuItem::new("Open").icon(IconName::PanelRight).on_click(move |_, _, cx| {
                        v1.update(cx, |this, cx| this.open_detail(m1.clone(), cx))
                    }),
                )
                .item(
                    PopupMenuItem::new(if saved { "Remove bookmark" } else { "Bookmark" })
                        .icon(if saved { IconName::BookmarkCheck } else { IconName::Bookmark })
                        .on_click(move |_, window, cx| {
                            v2.update(cx, |this, cx| this.toggle_bookmark(&m2, window, cx))
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(format!("Open on {site}"))
                        .icon(IconName::ExternalLink)
                        .on_click(move |_, _, cx| cx.open_url(&url1)),
                )
                .item(
                    PopupMenuItem::new("Copy link").icon(IconName::Copy).on_click(move |_, _, cx| {
                        crate::clip_watch::ignore(&url2);
                        cx.write_to_clipboard(ClipboardItem::new_string(url2.clone()))
                    }),
                )
            },
            window,
            cx,
        );
    }

    fn open_server_menu(
        &mut self,
        pack: cf::Mod,
        files: Option<ServerFiles>,
        panels: Vec<(String, String)>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (store, name, host_for) = (self.store.clone(), pack.name.clone(), self.host_for.clone());
        self.open_popup_menu(
            at,
            move |mut menu, _, _| {
                for (panel, label) in host_places(&panels, &host_for, "On this PC…", "On ") {
                    let (s, n, p) = (store.clone(), name.clone(), pack.clone());
                    let f = files.clone();
                    menu = menu.item(PopupMenuItem::new(label).icon(IconName::Server).on_click(move |_, window, cx| {
                        s.update(cx, |s, cx| s.set_server_tools(true, cx));
                        match &f {
                            Some(f) => crate::host_dialog::open_for_files(s.clone(), f.clone(), n.clone(), panel.clone(), window, cx),
                            None => crate::host_dialog::open_for_client_pack(s.clone(), p.clone(), panel.clone(), window, cx),
                        }
                    }));
                }
                if let Some(f) = files {
                    let (s1, n1, pid) = (store.clone(), name.clone(), pack.id);
                    let (s2, p2, at) = (store.clone(), pack.clone(), host_for.clone().flatten());
                    menu = menu
                        .separator()
                        .item(
                            PopupMenuItem::new("Build from the client pack instead…")
                                .icon(IconName::ServerCog)
                                .on_click(move |_, window, cx| {
                                    s2.update(cx, |s, cx| s.set_server_tools(true, cx));
                                    crate::host_dialog::open_for_client_pack(s2.clone(), p2.clone(), at.clone(), window, cx)
                                }),
                        )
                        .item(PopupMenuItem::new("Download the server files…").icon(IconName::Download).on_click(
                            move |_, _, cx| {
                                s1.update(cx, |s, _| s.note_server_files(pid));
                                crate::dialogs::save_server_files(s1.clone(), f.clone(), n1.clone(), cx)
                            },
                        ));
                }
                menu
            },
            window,
            cx,
        );
    }

    fn card_stats(&self, m: &cf::Mod, cx: &Context<Self>) -> Div {
        let meta = {
            let mut cache = self.card_meta.borrow_mut();
            cache
                .entry(m.id)
                .or_insert_with(|| CardMeta {
                    downloads: human_count(m.download_count).into(),
                    updated: hopper::time::relative(&m.date_modified).to_lowercase().into(),
                    mc_version: if hopper::browse::is_modpack(m, 0) {
                        m.game_versions().into_iter().next().map(|v| format!("MC {v}").into())
                    } else {
                        None
                    },
                    loaders: if hopper::browse::is_modpack(m, 0) {
                        m.loaders().into_iter().take(2).collect()
                    } else {
                        Vec::new()
                    },
                })
                .clone()
        };
        stats_card(m, &meta, self.on_category(m, cx), cx)
    }

    /// Fingerprint of every input `filters()` reads, so the cached `filters`
    /// Part is invalidated only when filter state actually changes.
    fn filters_sig(&mut self, target: Option<&Instance>, cx: &App) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.modrinth.hash(&mut h);
        self.class.hash(&mut h);
        self.bookmarked.hash(&mut h);
        self.game_version.hash(&mut h);
        std::mem::discriminant(&self.loader).hash(&mut h);
        self.category.hash(&mut h);
        self.target.hash(&mut h);
        self.dest.hash(&mut h);
        if let Some(inst) = target {
            self.dest_for(inst, cx).hash(&mut h);
        }
        self.versions.len().hash(&mut h);
        self.versions.first().hash(&mut h);
        self.versions.last().hash(&mut h);
        let cat_key = self.category_key();
        let store = self.store.read(cx);
        if let Some(cats) = self.categories.get(&cat_key) {
            cats.len().hash(&mut h);
            cats.first().map(|c| c.id).hash(&mut h);
            cats.last().map(|c| c.id).hash(&mut h);
            cats.iter().filter(|c| store.image(&c.icon_url).is_some()).count().hash(&mut h);
        } else {
            0usize.hash(&mut h);
        }
        for s in store.servers() {
            s.root.hash(&mut h);
            s.name.hash(&mut h);
        }
        let insts = store.instances();
        insts.len().hash(&mut h);
        for i in insts {
            i.root.hash(&mut h);
            i.name.hash(&mut h);
            i.icon.as_deref().and_then(|u| store.image(u)).is_some().hash(&mut h);
        }
        hopper::bookmarks::with(|b| b.list().len()).hash(&mut h);
        cx.theme().theme_name().hash(&mut h);
        store.settings().zoom.hash(&mut h);
        h.finish()
    }
}

fn stats_card(m: &cf::Mod, meta: &CardMeta, on_cat: Option<OnCategory>, cx: &App) -> Div {
    let cats: Vec<(u64, &str)> = m.categories.iter().take(3).map(|c| (c.id, c.name.as_str())).collect();
    let (muted, fg) = (cx.theme().muted_foreground, cx.theme().foreground);
    let n = cats.len();
    let names = cats.into_iter().enumerate().map(|(i, (id, name))| {
        let text = if i + 1 < n { format!("{name},") } else { name.to_string() };
        let fit = |d: Div| d.min_w_0().truncate().flex_shrink(1000f32.powi(i as i32));
        match &on_cat {
            Some(f) => {
                let f = f.clone();
                fit(div())
                    .id(ElementId::Name(format!("cat:{}:{id}", m.id).into()))
                    .clickable(cx)
                    .hover(move |s| s.text_color(fg).underline())
                    .child(text)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        f(id, window, cx)
                    })
                    .into_any_element()
            }
            None => fit(div()).child(text).into_any_element(),
        }
    });
    let cats: Vec<AnyElement> = names.collect();
    let theme = cx.theme();
    let mut runs_on = Vec::new();
    if let Some(v) = &meta.mc_version {
        runs_on.push(h_flex().flex_none().text_color(crate::theme::ink(theme.muted_foreground).opacity(0.9)).child(v.clone()));
    }
    for &name in &meta.loaders {
        let logo = match crate::brand::loader(name) {
            Some(widgets::PickIcon::Svg(path, color)) => Icon::new(IconName::Blocks).path(path).xsmall().text_color(color),
            _ => Icon::new(IconName::Blocks).xsmall().text_color(theme.muted_foreground),
        };
        runs_on.push(h_flex().gap_1().flex_none().text_color(crate::theme::ink(theme.muted_foreground).opacity(0.9)).child(logo).child(name));
    }
    h_flex()
        .gap_3()
        .text_xs()
        .min_w_0()
        .child(stat(IconName::Download, meta.downloads.clone(), cx))
        .when(!meta.updated.is_empty(), |r| {
            r.child(stat(IconName::RefreshCw, meta.updated.clone(), cx))
        })
        .children(runs_on)
        .when(!cats.is_empty(), |r| {
            r.child(
                h_flex()
                    .gap_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_color(muted)
                    .child(Icon::new(IconName::Tag).xsmall().flex_none())
                    .children(cats),
            )
        })
}

fn stats(m: &cf::Mod, full: bool, on_cat: Option<OnCategory>, cx: &App) -> Div {
    let updated = hopper::time::relative(&m.date_modified);
    let created = hopper::time::relative(&m.date_created);
    let cats: Vec<(u64, &str)> = m.categories.iter().take(3).map(|c| (c.id, c.name.as_str())).collect();
    let (muted, fg) = (cx.theme().muted_foreground, cx.theme().foreground);
    let n = cats.len();
    let names = cats.into_iter().enumerate().map(|(i, (id, name))| {
        let text = if i + 1 < n { format!("{name},") } else { name.to_string() };
        // The panel wraps the names. A card's one line ends in "…": each
        // name gives way far more than the one before, so the last goes
        // first and the first keeps its room longest.
        let fit = |d: Div| {
            if full {
                d.flex_none()
            } else {
                d.min_w_0().truncate().flex_shrink(1000f32.powi(i as i32))
            }
        };
        match &on_cat {
            Some(f) => {
                let f = f.clone();
                fit(div())
                    .id(ElementId::Name(format!("cat:{}:{id}", m.id).into()))
                    .clickable(cx)
                    .hover(move |s| s.text_color(fg).underline())
                    .child(text)
                    .on_click(move |_, window, cx| {
                        // Not a click on the card: it doesn't open.
                        cx.stop_propagation();
                        f(id, window, cx)
                    })
                    .into_any_element()
            }
            None => fit(div()).child(text).into_any_element(),
        }
    });
    let cats: Vec<AnyElement> = names.collect();
    let tip = |label: &str, v: String| if full { format!("{label} {v}") } else { v };
    h_flex()
        .gap_3()
        .text_xs()
        .min_w_0()
        .child(stat(
            IconName::Download,
            if full {
                format!("{} downloads", human_count(m.download_count))
            } else {
                human_count(m.download_count)
            },
            cx,
        ))
        .when(!updated.is_empty(), |r| {
            r.child(stat(IconName::RefreshCw, tip("Updated", updated.to_lowercase()), cx))
        })
        .when(full && !created.is_empty(), |r| {
            r.child(stat(IconName::Clock, tip("Created", created.to_lowercase()), cx))
        })
        // A pack's game version and loader, so a card says what it runs on
        // without opening it. CurseForge's search doesn't carry the loader's
        // own version (it's in the pack file), so the loader shows as its
        // logo and name.
        .when(hopper::browse::is_modpack(m, 0), |r| r.children(pack_runs_on(m, cx)))
        .when(!cats.is_empty(), |r| {
            r.child(
                h_flex()
                    .gap_1()
                    .min_w_0()
                    // The panel gives the categories a line of their own.
                    .when(full, |r| r.flex_wrap().w_full())
                    .when(!full, |r| r.overflow_hidden())
                    .text_color(muted)
                    .child(Icon::new(IconName::Tag).xsmall().flex_none())
                    .children(cats),
            )
        })
}

/// Game versions, loaders, environment and license as small tags. The
/// project id is behind the header's copy button. `None` when nothing is
/// known.
fn facts(m: &cf::Mod, target: Option<&Instance>, cx: &App) -> Option<Div> {
    let theme = cx.theme();
    let versions = m.game_versions();
    let loaders = m.loaders();
    // For an instance: the installed file's tags, else the newest file for
    // its version and loader. Authors tag each build separately.
    let addon = target.and_then(|i| i.addons.iter().find(|a| a.project_id == m.id && m.modrinth.is_none()));
    let installed = addon.map(|a| a.env.as_str()).filter(|e| !e.is_empty());
    let mut env = match (installed, target) {
        (Some(e), _) => Some(match e {
            "client" => "client",
            "server" => "server",
            _ => "both",
        }),
        (None, Some(i)) => {
            let loader = hopper::install::loader_of(i);
            m.side_for(&i.game_version,(loader != Loader::Any).then(|| loader.name()))
        }
        (None, None) => m.side(),
    };
    // CurseForge doesn't say: what Modrinth, else the jar, says about the installed mod.
    let mut from_modrinth = None;
    if env.is_none()
        && let Some(s) = addon.and_then(hopper::modsides::side_of)
    {
        env = Some(match s.side.as_str() {
            "client" => "client",
            "server" => "server",
            _ => "both",
        });
        from_modrinth = Some(SharedString::from(s.words()));
    }
    let side = match env {
        Some("client") => Some("Client"),
        Some("server") => Some("Server"),
        Some("both") => Some("Client & server"),
        _ => None,
    };
    let license = m.license_type.as_deref().filter(|l| !l.is_empty());
    if versions.is_empty() && loaders.is_empty() && side.is_none() && license.is_none() {
        return None;
    }
    const SHOW: usize = 5;
    let more = versions.len().saturating_sub(SHOW);
    let all: String = versions.join(", ");
    let tag = |t: String| widgets::chip(cx.theme().muted_foreground).xsmall().child(t);
    let group = |icon: IconName, tags: Vec<Tag>| {
        // Versions blue, loaders yellow, sides green; the rest muted.
        let color = match icon {
            IconName::Box => theme.info,
            IconName::Blocks => theme.warning,
            IconName::Monitor => theme.success,
            _ => theme.muted_foreground,
        };
        h_flex()
            .gap_1()
            .items_center()
            .flex_wrap()
            .child(Icon::new(icon).xsmall().text_color(color).flex_none())
            .children(tags)
    };
    // Versions get a line of their own; loaders, side and license share
    // the next. Wrapped lines sit 8px apart, like the stats above.
    let mut row = h_flex().gap_x_3().gap_y_2().flex_wrap().text_xs();
    if !versions.is_empty() {
        let mut tags: Vec<Tag> = versions.iter().take(SHOW).cloned().map(tag).collect();
        if more > 0 {
            tags.push(tag(format!("+{more}")));
        }
        row = row.child(group(IconName::Box, tags).w_full().id("fact-versions").tooltip(move |w, cx| {
            gpui_kit::component::tooltip::Tooltip::new(all.clone()).build(w, cx)
        }));
    }
    if !loaders.is_empty() {
        row = row.child(group(
            IconName::Blocks,
            // Each loader with its logo, as in the loader pickers.
            loaders
                .into_iter()
                .map(|l| {
                    let chip = widgets::chip(cx.theme().muted_foreground).xsmall();
                    match crate::brand::loader(&l) {
                        Some(widgets::PickIcon::Svg(path, color)) => chip.child(
                            h_flex()
                                .gap_1()
                                .child(Icon::new(IconName::Blocks).path(path).xsmall().text_color(color))
                                .child(l.to_string()),
                        ),
                        _ => chip.child(l.to_string()),
                    }
                })
                .collect(),
        ));
    }
    if let Some(s) = side {
        let g = group(IconName::Monitor, vec![tag(s.to_string())]).id("fact-side");
        row = row.child(match from_modrinth {
            Some(tip) => g.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)),
            None => g,
        });
    }
    if let Some(l) = license {
        row = row.child(
            group(IconName::Scale, Vec::new()).child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(l.to_string()),
            ),
        );
    }
    Some(row)
}

/// A project kind's icon and name, singular.
fn class_label(class: u32) -> (IconName, &'static str) {
    let icon = CLASSES
        .iter()
        .find(|(c, _, _)| *c == class)
        .map_or(IconName::Puzzle, |(_, i, _)| i.clone());
    let name = match class {
        cf::CLASS_MODPACKS => "Modpack",
        cf::CLASS_RESOURCE_PACKS => "Resource pack",
        cf::CLASS_SHADERS => "Shader",
        cf::CLASS_DATAPACKS => "Data pack",
        cf::CLASS_WORLDS => "World",
        _ => "Mod",
    };
    (icon, name)
}

/// The panel's install route, the one its own Browse page uses.
const SERVER_INSTALL: &str = "/browse/install";

/// A project or version as a server is told it: Modrinth's own id, since
/// Hopper's number for one is only known where it was looked up.
fn server_id(n: u64, modrinth: Option<&str>) -> String {
    modrinth.map_or_else(|| n.to_string(), str::to_string)
}

/// What [`SERVER_INSTALL`] is asked for content of `class` going into server
/// `id`; `dest` is a data pack's folder inside it (none: the panel's first).
fn server_install_body(id: &str, class: u32, dest: Option<String>) -> serde_json::Value {
    let (kind, dest) = match class {
        cf::CLASS_DATAPACKS => ("datapacks", dest.unwrap_or_default()),
        _ => ("mods", String::new()),
    };
    serde_json::json!({ "into": id, "type": kind, "dest": dest })
}

/// "A", "A and B", "A, B and C".
fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// "an instance", or with servers to pick from too.
fn target_noun(servers: bool) -> &'static str {
    if servers { "an instance or server" } else { "an instance" }
}

/// The filter column: 16rem by default, dragged between 13 and 26.
const FILTERS_PANEL: widgets::PanelSpec = widgets::PanelSpec::new("browse.filters", 16., 13., 26.);
/// The least room the results keep beside an open project, in rem: a card
/// (icon, title, two lines, Install) is cut short below it.
const RESULTS_MIN: f32 = 34.;
/// The least the results keep before the project panel floats over them
/// instead (`widgets::dock_overlay`): where the cards stack (`card_level`).
const RESULTS_READABLE: f32 = 24.;
/// An invisible element that records where its parent's bottom edge is
/// (window px) once laid out.
fn measure_bottom(cell: &Rc<Cell<f32>>) -> impl IntoElement + use<> {
    let cell = cell.clone();
    canvas(move |b, _, _| cell.set(f32::from(b.bottom())), |_, _, _, _| {}).absolute().inset_0()
}

/// The same for its parent's top edge.
fn measure_top(cell: &Rc<Cell<f32>>) -> impl IntoElement + use<> {
    let cell = cell.clone();
    canvas(move |b, _, _| cell.set(f32::from(b.top())), |_, _, _, _| {}).absolute().inset_0()
}

/// The results column's width before the page has drawn once, in rem.
const RESULTS_WIDE: f32 = 80.;

/// How far a result card gives way to the column it sits in (rem): 0 is
/// the full card; 1 turns "Make a server" into its icon and drops the
/// "From client pack" chip; 2 puts the actions in a row under the
/// description so the title keeps the width; 3 drops the picture too.
/// Measured on the running app: below `CARD_COMPACT` the title was cut to
/// "A…" at zoom 200.
fn card_level(room: f32) -> usize {
    const CARD_FULL: f32 = 55.;
    const CARD_COMPACT: f32 = 37.;
    const CARD_STACK: f32 = 24.;
    if room >= CARD_FULL {
        0
    } else if room >= CARD_COMPACT {
        1
    } else if room >= CARD_STACK {
        2
    } else {
        3
    }
}

/// How far the sort bar gives way to the column (rem), so the count beside
/// it ("123 results on CurseForge") keeps its room: 0 is the full bar; 1
/// drops the SORT caption; 2 shows only the chosen field's icon; 3 is one
/// button with a menu.
fn sort_level(room: f32) -> usize {
    const SORT_FULL: f32 = 42.;
    const SORT_NO_CAPTION: f32 = 38.;
    const SORT_ICONS: f32 = 33.;
    if room >= SORT_FULL {
        0
    } else if room >= SORT_NO_CAPTION {
        1
    } else if room >= SORT_ICONS {
        2
    } else {
        3
    }
}

/// Below this the count drops "on CurseForge": the site's color is on the
/// page already.
const COUNT_SHORT: f32 = 24.;

/// Why the newer `offered` isn't pressed on the player, when they locked it
/// out or ignore the mod's updates.
fn lock_line(a: &hopper::instances::Addon, offered: &cf::File) -> Option<String> {
    if a.locked {
        return Some("You ignore its updates".to_string());
    }
    a.locks_out(&offered.file_name).then(|| format!("{} is locked: you keep your version", crate::versions::version_label(offered)))
}

/// A filled button in the site's color: the theme's primary for
/// CurseForge, its green for Modrinth.
fn site_primary(b: Button, modrinth: bool, _cx: &App) -> Button {
    widgets::site_button(b, modrinth)
}

/// A split button's changelog half to go with [`site_primary`].
fn site_tint(modrinth: bool) -> widgets::Tint {
    if modrinth { widgets::Tint::Success } else { widgets::Tint::Primary }
}

use widgets::site_color;

fn placeholder(modrinth: bool) -> &'static str {
    if modrinth {
        "Search Modrinth"
    } else {
        "Search CurseForge"
    }
}

impl Render for BrowseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _t = crate::frame_log::span("browse.render");
        if !self.peek && !self.versions_asked {
            self.versions_asked = true;
            self.load_versions(cx);
        }
        // An open peek warms its full-size pictures; a closed one lets go
        // of what it hadn't fetched yet.
        if self.selected.is_some() {
            self.warm_viewer(window, cx);
        } else if !self.peek_images.is_empty() {
            self.drop_peek_images(cx);
        }
        self.restore_peek_scroll(window);
        if std::mem::take(&mut self.issues_reset) {
            self.issues_search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if self.peek {
            // Its logos are marked again as it lays out (played by the
            // page it's docked in, if that page has a logo layer).
            self.logos.clear(cx.entity_id());
            let target = self.target(cx);
            return self.panel(target.as_deref(), window, cx).unwrap_or_else(|| div().into_any_element());
        }
        self.note_place();
        self.prune_picks(cx);
        self.want_cold_lookup(cx);
        if std::mem::take(&mut self.source_ui) {
            let modrinth = self.modrinth;
            cx.defer_in(window, move |this, window, cx| {
                this.search
                    .update(cx, |s, cx| s.set_placeholder(placeholder(modrinth), window, cx))
            });
        }
        if let Some(q) = self.pending_query.take() {
            cx.defer_in(window, move |this, window, cx| {
                this.search.update(cx, |s, cx| s.set_value(q, window, cx))
            });
        }
        let view = cx.entity();
        let (filters, results, panel) = self
            .parts
            .get_or_insert_with(|| {
                // Each part's logos are marked again as it lays out.
                (
                    Part::manual(
                        &view,
                        |b, me, w, cx| {
                            b.logos.clear(me);
                            let t = b.target(cx);
                            b.filters(t.as_deref(), w, cx).into_any_element()
                        },
                        cx,
                    ),
                    Part::new(
                        &view,
                        |b, me, _, cx| {
                            b.logos.clear(me);
                            let t = b.target(cx);
                            b.results_body(t, cx).into_any_element()
                        },
                        cx,
                    ),
                    Part::new(
                        &view,
                        |b, me, w, cx| {
                            b.logos.clear(me);
                            let t = b.target(cx);
                            b.panel(t.as_deref(), w, cx).unwrap_or_else(|| div().into_any_element())
                        },
                        cx,
                    ),
                )
            })
            .clone();
        let list_scrollbar = self
            .list_scrollbar
            .get_or_insert_with(|| {
                let (list, results, last_scroll) =
                    (self.list.clone(), results.downgrade(), self.last_list_scroll.clone());
                cx.new(|_| ListScrollbar { list, results, last_scroll })
            })
            .clone();
        let target = self.target(cx);
        let filters_sig = self.filters_sig(target.as_deref(), cx);
        if self.last_filters_sig.replace(filters_sig).is_some_and(|prev| prev != filters_sig) {
            filters.update(cx, |_, cx| cx.notify());
        }
        let has_detail = self.selected.is_some() || self.author.is_some();
        // The layer plays the logos of the columns on screen.
        self.logos.show([results.entity_id()].into_iter().chain(has_detail.then(|| panel.entity_id())));
        // The cache style carries the column's width (a cached view sizes by it).
        let filters_w = self.filters_panel.layout(self.store.read(cx).settings(), window).width;
        // Beside an open project the results keep RESULTS_MIN (a card needs
        // more than a Library page does): the project gives way down to its
        // minimum, then the filters step aside till it closes, and the
        // Filters button brings them back over the list.
        let win = window.viewport_size().width / window.rem_size();
        // Too narrow even for a smallest-size project panel and results that
        // read as cards (a small window at high zoom): the panel floats over
        // the results' right edge and takes nothing from them.
        let overlay = has_detail && widgets::dock_overlay(win, 0., RESULTS_READABLE);
        let no_filters = has_detail && win - filters_w - if overlay { 0. } else { widgets::DOCK.min } < RESULTS_MIN;
        let open_w = filters_w;
        let filters_w = if no_filters { 0. } else { filters_w };
        // Stepped aside, they stay a button away (drawn over the results).
        if self.filters_hidden.replace(no_filters) != no_filters {
            cx.notify();
        }
        let over = no_filters && self.filters_open;
        let drawer_top = self.bar_bottom.get() - self.page_top.get();
        if !no_filters {
            self.filters_open = false;
        }
        if self.dock.cap_to(has_detail.then_some(if overlay { widgets::dock_float_cap(win) } else { win - filters_w - RESULTS_MIN })) {
            cx.notify();
        }
        // What the results column really gets: the cards and the sort bar
        // fit themselves to it (redrawn when one of them steps a level).
        let panel_w = if has_detail { self.panel_width(window, cx) } else { 0. };
        let room = win - filters_w - if overlay { 0. } else { panel_w };
        let steps = |r: f32| (card_level(r), sort_level(r), r < COUNT_SHORT);
        if steps(self.results_room.replace(room)) != steps(room) {
            cx.notify();
        }
        let filters = AnyView::from(filters).cached(StyleRefinement::default().w(rems(filters_w)).flex_none().h_full());
        let saved_info = self.bookmarked.then(|| {
            let list = self.bookmark_results();
            let need = list.iter().any(|m| !hopper::browse::is_modpack(m, self.class));
            (list.len(), need)
        });
        let (saved_len, some_need_target) = match saved_info {
            Some((n, need)) => (Some(n), need),
            None => (None, self.class != cf::CLASS_MODPACKS),
        };
        let show_scrollbar = self.bookmarked
            || matches!(
                results_void(self.results.len(), self.searched, self.loading, self.error.is_some(), &self.searched_text),
                ResultsVoid::Rows
            );
        let pick_bar = (!self.picks.is_empty()).then(|| self.pick_bar(cx));
        let results = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.search_row(cx))
            .child(self.results_header(target.as_deref(), saved_len, some_need_target, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(AnyView::from(results).cached(StyleRefinement::default().size_full()))
                    .when(show_scrollbar, |r| {
                        r.child(div().absolute().inset_0().child(list_scrollbar))
                    })
                    .children(pick_bar.map(|bar| crate::selection::floating("browse-picks", bar))),
            );
        // The panel too, so a redraw from above (a file flying into the
        // tasks button) doesn't rebuild the project and its description
        // every frame. Outside a peek it's open only with a project or an
        // author picked.
        let detail = has_detail.then(|| {
            let v = AnyView::from(panel).cached(StyleRefinement::default().w(rems(panel_w)).flex_none().h_full());
            if overlay { widgets::float_dock(v, panel_w, cx).into_any_element() } else { v.into_any_element() }
        });
        // The filters column: in the row, or (stepped aside and asked for)
        // as a drawer over the results.
        let (in_row, drawer) = match (no_filters, over) {
            (false, _) => (Some(filters), None),
            (true, true) => (None, Some(filters)),
            (true, false) => (None, None),
        };
        h_flex()
            .relative()
            .size_full()
            .items_stretch()
            .child(measure_top(&self.page_top))
            // The site's color fades in from the top across the whole page,
            // under the filters and the project panel too, which let it
            // show through.
            .when(!self.bookmarked, |r| {
                r.bg(linear_gradient(
                    180.,
                    linear_color_stop(site_color(self.modrinth).opacity(0.07), 0.),
                    linear_color_stop(site_color(self.modrinth).opacity(0.), 0.55),
                ))
            })
            .children(in_row)
            .child(results)
            .children(detail)
            // The logos are drawn in their own layer: it goes before the
            // drawer, or they paint over it.
            .children(self.logo_layer.clone())
            .when_some(self.card_menu.as_ref().map(|(at, m, _)| (*at, m.clone())), |r, (at, menu)| {
                r.child(
                    deferred(
                        anchored()
                            .position(at)
                            .snap_to_window_with_margin(px(8.))
                            .child(menu),
                    )
                    .with_priority(10),
                )
            })
            .when_some(drawer, |r, filters| {
                // A drawer on the results' left edge; the Filters button
                // closes it again (a click beside it would also catch the
                // pickers' menus, which sit outside it).
                r.child(
                    div()
                        .id("browse-filters-drawer")
                        .absolute()
                        // Under the search row, so the Filters button that
                        // closes the drawer isn't covered (it was, by up to
                        // 38 px at zoom 200).
                        .top(px((drawer_top).max(0.)))
                        .bottom_0()
                        .left_0()
                        .w(rems(open_w))
                        .occlude()
                        // Solid, or the results show through the filters.
                        .bg(cx.theme().background)
                        .border_r_1()
                        .border_color(cx.theme().border)
                        .shadow_lg()
                        .child(filters),
                )
            })
            .into_any_element()
    }
}

impl BrowseView {
    /// The project panel's width in rem: the dock's (live while its edge
    /// is dragged).
    pub fn panel_width(&self, window: &Window, cx: &App) -> f32 {
        self.dock.layout(self.store.read(cx).settings(), window).width
    }

    /// The most the dock may take beside the page it's in (see
    /// `SidePanel::cap_to`).
    pub fn cap_dock(&self, rem: Option<f32>) -> bool {
        self.dock.cap_to(rem)
    }

    /// The dock around a project panel's `body`, sliding in when `id`
    /// changes.
    fn frame(&mut self, id: ElementId, body: AnyElement, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let peek = self.peek;
        let sidebar = cx.theme().sidebar;
        // A peek closes on a click anywhere else (not in a dialog it opened),
        // on release and after the click's own handlers: a click on another
        // mod swaps the panel's project instead of closing it first.
        let in_dialog = widgets::press_is_modal;
        let arm = cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            if in_dialog(window, cx) {
                return;
            }
            if e.button == MouseButton::Left {
                this.blur_armed = Some(this.peeks);
            } else {
                this.dismiss_peek(cx);
            }
        });
        let blur = cx.listener(move |this, _: &MouseUpEvent, window, cx| {
            let Some(at) = this.blur_armed.take() else { return };
            if in_dialog(window, cx) {
                return;
            }
            cx.defer_in(window, move |this, window, cx| {
                // Checked again: the click may have opened the palette or a
                // dialog, which the page stays under.
                if this.peeks == at && !in_dialog(window, cx) {
                    this.dismiss_peek(cx);
                }
            });
        });
        widgets::dock(id, &self.dock, |b: &mut Self| &mut b.dock, &self.store, body, window, cx)
            // In Browse, the page's site color shows through.
            .when(!peek, |d| d.bg(sidebar.opacity(0.6)))
            .when(peek, |d| d.on_mouse_down_out(arm).on_mouse_up_out(MouseButton::Left, blur))
            .into_any_element()
    }

    /// The project panel down the right side, when one is open.
    fn panel(
        &mut self,
        target: Option<&Instance>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let width = self.panel_width(window, cx);
        if self.opening.is_some() {
            let body = v_flex().p_5().child(widgets::skeleton_rows(8, rems(2.5), cx)).into_any_element();
            return Some(self.frame("detail:opening".into(), body, window, cx));
        }
        if let Some(name) = self.author.as_ref().map(|a| a.name.clone()) {
            let body = self.author_panel(target, cx);
            return Some(self.frame(ElementId::Name(format!("author:{name}").into()), body, window, cx));
        }
        if let Some(m) = self.selected.clone() {
            // The install lookup is keyed by project, instance and its mod
            // count, so a change of instance or an install under the open
            // panel leaves it without one: ask again (once) rather than
            // lose the install row.
            self.want_plan(&m, cx);
            if let (0, Some(Load::Ready(d))) = (self.detail_tab, self.detail.get(&m.id)) {
                let (id, segments, images) = (m.id, d.segments.clone(), d.images.clone());
                if crate::img_log::on() {
                    let key = format!("peek:{id}");
                    crate::img_log::once("desc-ready", &key);
                    let store = self.store.read(cx);
                    let have = images.iter().filter(|k| store.image(k).is_some()).count();
                    if have > 0 {
                        crate::img_log::once("desc-first", &key);
                    }
                    if have == images.len() {
                        crate::img_log::once(&format!("desc-all({have})"), &key);
                    }
                }
                self.desc.update(cx, |v, _| v.show(id, segments, images));
            }
            let body = self.detail(&m, target, width, window, cx);
            return Some(self.frame(ElementId::Name(format!("detail:{}", m.id).into()), body, window, cx));
        }
        // A peek whose project didn't load says why.
        let e = self.error.clone().filter(|_| self.peek)?;
        let body = v_flex()
                .p_5()
                .gap_3()
                .child(div().text_sm().text_color(theme.danger).child(e.clone()))
                .child(
                    h_flex().gap_2().children(widgets::cf_key_fix("peek-cf-key", &e)).child(
                        Button::new("close-peek")
                            .small()
                            .outline()
                            .label("Close")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.error = None;
                                cx.notify();
                            })),
                    ),
                )
                .into_any_element();
        Some(self.frame("detail:error".into(), body, window, cx))
    }
}

/// What the results area shows.
#[derive(Debug, PartialEq)]
enum ResultsVoid {
    /// The list.
    Rows,
    /// A search is out and nothing is listed yet.
    Skeleton,
    /// The search came back with nothing: what to say (title, hint).
    NoResults(String, String),
}

/// Decides the results area. `searched` is false before the first search
/// has been asked for (it counts as loading); `failed` leaves the empty
/// list to the error line above it; `text` is what the search was for.
fn results_void(rows: usize, searched: bool, loading: bool, failed: bool, text: &str) -> ResultsVoid {
    if rows > 0 {
        return ResultsVoid::Rows;
    }
    if loading || !searched {
        return ResultsVoid::Skeleton;
    }
    if failed {
        return ResultsVoid::Rows;
    }
    let text = text.trim();
    if text.is_empty() {
        ResultsVoid::NoResults("No results".into(), "Try another category or version, or clear a filter.".into())
    } else {
        ResultsVoid::NoResults(format!("No results for \"{text}\""), "Try fewer words.".into())
    }
}

/// The result count with thousands separators; CurseForge stops counting at 10,000.
fn total_label(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n >= 10_000 { out + "+" } else { out }
}

#[cfg(test)]
mod server_install_tests {
    // Not `super::*`: that brings GPUI's own `test` attribute with it.
    use super::{cf, server_install_body};

    #[test]
    fn a_data_packs_folder_goes_to_the_server() {
        let b = server_install_body("s1", cf::CLASS_DATAPACKS, Some("config/paxi/datapacks".into()));
        assert_eq!((b["into"].as_str(), b["type"].as_str(), b["dest"].as_str()), (Some("s1"), Some("datapacks"), Some("config/paxi/datapacks")));
        let b = server_install_body("s1", cf::CLASS_MODS, Some("x".into()));
        assert_eq!((b["type"].as_str(), b["dest"].as_str()), (Some("mods"), Some("")));
    }
}

#[cfg(test)]
mod void_tests {
    use super::{results_void, ResultsVoid::*};

    #[test]
    fn rows_win_then_loading_then_empty() {
        assert_eq!(results_void(3, true, true, false, "x"), Rows);
        assert_eq!(results_void(0, true, true, false, "x"), Skeleton);
        // Before the first search is asked for, the page isn't empty yet.
        assert_eq!(results_void(0, false, false, false, ""), Skeleton);
        // The error line above says why; no second message.
        assert_eq!(results_void(0, true, false, true, "x"), Rows);
    }

    #[test]
    fn no_results_names_the_words() {
        assert_eq!(
            results_void(0, true, false, false, " sodiumm "),
            NoResults("No results for \"sodiumm\"".into(), "Try fewer words.".into())
        );
        assert!(matches!(results_void(0, true, false, false, "  "), NoResults(t, _) if t == "No results"));
    }
}

#[cfg(test)]
mod key_tests {
    use super::{reload_for_key, step_row};

    #[test]
    fn step_row_stays_in_the_list() {
        assert_eq!(step_row(None, 1, 0), None);
        assert_eq!(step_row(None, 1, 5), Some(0));
        assert_eq!(step_row(Some(0), 1, 5), Some(1));
        assert_eq!(step_row(Some(4), 1, 5), Some(4));
        assert_eq!(step_row(Some(2), 5, 5), Some(4));
        assert_eq!(step_row(Some(3), -5, 5), Some(0));
        assert_eq!(step_row(Some(1), isize::MAX, 5), Some(4));
    }

    /// Down at the last row asks for pages until a row it can pick turns
    /// up, even when whole pages repeat rows already listed.
    #[test]
    fn key_move_walks_through_pages_of_repeats() {
        // ids per page, as the server returns them (page 2 and 3 repeat).
        let pages: Vec<Vec<u32>> = vec![
            (0..4).collect(),
            (0..4).collect(),
            (2..6).collect(),
            (6..10).collect(),
        ];
        let total = 40u32;
        let (mut shown, mut fetched, mut asked) = (pages[0].clone(), pages[0].len(), 1);
        let want = shown.len(); // Down at the last row of page one
        loop {
            // The next page starts after what was fetched, not after
            // what is listed: the same page is never asked twice.
            let page = &pages[asked];
            asked += 1;
            fetched += page.len();
            let before = shown.len();
            let new: Vec<u32> = page.iter().copied().filter(|id| !shown.contains(id)).collect();
            shown.extend(new);
            if want < shown.len() {
                break;
            }
            assert_eq!(shown.len(), before);
            assert!(reload_for_key(page.len(), fetched, total));
        }
        assert_eq!(asked, 3);
        assert_eq!(shown, (0..6).collect::<Vec<_>>());
        assert_eq!(fetched, 12);
    }

    #[test]
    fn reload_for_key_stops_at_the_end() {
        assert!(reload_for_key(40, 40, 100));
        assert!(!reload_for_key(0, 40, 100));
        assert!(!reload_for_key(40, 100, 100));
        assert!(!reload_for_key(40, 10_000, 50_000));
    }
}

/// Watches a docked peek for what the page beside it draws from it
/// (whether it's open, which project), not for every redraw: a frame of its
/// scrolling or of a GIF in its description then leaves the page alone.
/// (Redrawing the Library's page on each made a 1,000-mod table cost
/// ~19 ms a frame while the peek scrolled.)
pub fn observe_peek<V: 'static>(
    peek: &Entity<BrowseView>,
    cx: &mut Context<V>,
    mut changed: impl FnMut(&mut V, &mut Context<V>) + 'static,
) -> Subscription {
    let mut last = peek.read(cx).shown_key();
    cx.observe(peek, move |this, p, cx| {
        let now = p.read(cx).shown_key();
        if now != last {
            last = now;
            changed(this, cx);
        }
    })
}

#[cfg(test)]
mod narrow_tests {
    use super::{card_level, sort_level};

    #[test]
    fn cards_and_sort_bar_only_give_way_as_the_column_narrows() {
        // Wider never asks for more folding than narrower.
        let rooms: Vec<f32> = (10..120).map(|r| r as f32).collect();
        for w in rooms.windows(2) {
            assert!(card_level(w[0]) >= card_level(w[1]));
            assert!(sort_level(w[0]) >= sort_level(w[1]));
        }
    }

    #[test]
    fn wide_column_is_untouched_and_the_narrowest_is_fully_folded() {
        assert_eq!((card_level(90.), sort_level(90.)), (0, 0));
        assert_eq!((card_level(12.), sort_level(12.)), (3, 3));
        // 1440 px at zoom 200 is 45 rem: a page with the filters beside it
        // is about 30, where the card stacks its actions.
        assert_eq!(card_level(30.), 2);
        assert_eq!(sort_level(30.), 3);
    }
}
