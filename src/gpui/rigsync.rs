//! A pack compared with its rig server: what differs, and pushing, pulling
//! or removing mods. Used by the Server sync page and an instance's Server tab.

use crate::widgets::Clickable as _;
use crate::drag_pick::{self, DragPick, PickDrag, PickState, Picks, Sweep};
use crate::store::{Msg, Store};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::server_flow::{self, PackOn, Standing};
use hopper::crashdetect::Crash as ServerCrash;
use hopper::instances::Instance;
use hopper::model::{DiffEntry, DiffStatus, ModInfo};
use hopper::panel::PanelAction;
use hopper::rigsync::{self, EnvFilter, Filters, Group, Ops, RowAct, SourceFilter, row_key};
use hopper::server::{ServerInfo, Status};
use hopper::serverpack::Annotation;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const ROW_H: f32 = 3.5;
/// How long after a sync the server's changes are taken as its echo: a
/// little over Hopper Server's five-second poll, so its next mods
/// fingerprint lands inside it.
const SYNC_ECHO: std::time::Duration = std::time::Duration::from_secs(7);
/// Coalesces rapid bursts of store updates (file watcher, mod updates, panel
/// events) into one server comparison instead of hammering Hopper Server.
const RESCAN_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);
/// The mod name's least width in rem: other cells give way first.
const NAME_MIN: f32 = 14.0;
/// The action cell: "Turn off", its changelog half, the ⋯ slot and the
/// gaps, with a little to spare.
const ACTION_W: f32 = 12.5;
/// The same with icon-only buttons (their words in the tooltip).
const ACTION_W_COMPACT: f32 = 7.5;
/// The tags column's least width for "Your mod" and "Client + server" both;
/// under it the side shows as an icon by the name instead of folding away.
const TAGS_SIDE: f32 = 13.5;

/// How the row's cells fit the list's width: the tags column's width
/// (none: the side shows as an icon by the name), the version cell's, and
/// the action cell's (compact: icon-only buttons).
#[derive(Clone, Copy)]
struct Fit {
    tags: Option<f32>,
    version: f32,
    compact: bool,
    action: f32,
}

impl Fit {
    /// From the list's width in rem. Only from widths known before layout,
    /// so it never flips back and forth. In order, as room runs out: the
    /// version cell narrows, the tags go, then the buttons lose their words.
    fn of(list: f32) -> Fit {
        // Row padding, tick, icon, a scrollbar, a margin, and the gaps
        // between six cells.
        let fixed = 1.5 + 1.5 + 2.0 + 1.0 + 1.0 + 0.75 * 5.0;
        let free = list - fixed;
        let version = if free - ACTION_W - 10.0 - 6.0 >= NAME_MIN { 10.0 } else { 7.0 };
        let tags = free - ACTION_W - version - NAME_MIN;
        let compact = free - ACTION_W - version < NAME_MIN;
        let action = if compact { ACTION_W_COMPACT } else { ACTION_W };
        Fit {
            tags: (tags >= 6.0).then_some(tags.min(16.0)),
            version: if compact { 6.0 } else { version },
            compact,
            action,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Mods,
    Configs,
    History,
    /// The server panel's console (only when a panel is set up).
    Console,
}

/// Which rows the list shows: the filter above it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Show {
    /// To add, updates and only on the server.
    Needs,
    Kept,
    InSync,
    All,
}

impl Show {
    const ALL: [Show; 4] = [Show::Needs, Show::Kept, Show::InSync, Show::All];

    fn label(self) -> &'static str {
        match self {
            Show::Needs => "Needs action",
            Show::Kept => "Kept off",
            Show::InSync => "In sync",
            Show::All => "All",
        }
    }

    fn has(self, g: Group) -> bool {
        match self {
            Show::Needs => matches!(g, Group::Add | Group::Update | Group::TurnOn | Group::TurnOff | Group::ServerOnly),
            Show::Kept => g == Group::KeptOff,
            // Proxy mods the server keeps on purpose: nothing to do, like in sync.
            Show::InSync => matches!(g, Group::InSync | Group::ServerSide),
            Show::All => true,
        }
    }
}

/// What the panel tells its page.
pub enum SyncEvent {
    /// The last start's crash was read again (the header's status dot).
    Crash,
    /// "See why" on the crash line: the server's Logs & crashes, on this
    /// report (its path under the server folder).
    SeeCrash(PathBuf, Option<String>),
}

impl EventEmitter<SyncEvent> for SyncPanel {}

/// The pairing row's levels for a narrow page (`widgets::Fit`): 1 "Server
/// pack", 2 its icon only and a narrower pack picker.
const HEAD_FIT_MAX: usize = 2;

/// The filter row's levels: 1 a narrower search, 2 the Sync button as its
/// icon and count, 3 the show choices as one menu, 4 the narrowest search,
/// 5 Side and Source as one Filters menu and a narrower show menu, 6 the
/// search and the show menu at their least (an instance's Server tab
/// beside its side column).
const BAR_FIT_MAX: usize = 6;

/// One ticked row of a push: its key, the word once it's done, its files.
#[derive(Clone)]
struct PushRow {
    key: String,
    /// "Uploading" while its jar goes, "Removing" and so on otherwise.
    busy: &'static str,
    done: &'static str,
    ops: Ops,
}

impl PushRow {
    /// The ticked rows as push rows (rows with nothing to do left out).
    fn of(picked: &[DiffEntry], inst: &Instance, srv: &ServerInfo) -> Vec<PushRow> {
        picked
            .iter()
            .filter_map(|d| {
                let ops = rigsync::apply_ops(std::slice::from_ref(d), inst, srv);
                let (busy, done) = push_words(Group::of(d));
                (!ops.is_empty()).then(|| PushRow { key: row_key(d), busy, done, ops })
            })
            .collect()
    }

    /// `rows` with only the files still in `kept` (a source the person
    /// chose not to bring along drops its files); rows left empty go.
    fn kept(rows: &[PushRow], kept: &Ops) -> Vec<PushRow> {
        let keys: HashSet<String> = kept.up.iter().chain(&kept.down).map(|o| format!("{o:?}")).collect();
        rows.iter()
            .cloned()
            .filter_map(|mut r| {
                r.ops.up.retain(|o| keys.contains(&format!("{o:?}")));
                r.ops.down.retain(|o| keys.contains(&format!("{o:?}")));
                (!r.ops.is_empty()).then_some(r)
            })
            .collect()
    }
}

/// A pushed row's words: (while it runs, once it's done).
fn push_words(g: Group) -> (&'static str, &'static str) {
    match g {
        Group::Add | Group::KeptOff => ("Uploading", "Added"),
        Group::Update => ("Uploading", "Updated"),
        Group::ServerOnly => ("Removing", "Removed"),
        Group::TurnOff => ("Turning off", "Turned off"),
        Group::TurnOn => ("Turning on", "Turned on"),
        _ => ("Syncing", "Done"),
    }
}

/// Where one row of a push is.
#[derive(Clone, PartialEq, Debug)]
enum RowRun {
    Waiting,
    /// Under way; how far (0..=1) when its size is known.
    Moving(Option<f32>),
    /// Hopper Server is downloading it itself.
    Downloading,
    Done,
    Failed(String),
}

impl From<hopper::rigsync::RowStep> for RowRun {
    fn from(step: hopper::rigsync::RowStep) -> Self {
        use hopper::rigsync::RowStep;
        match step {
            RowStep::Moving { server: true, .. } => RowRun::Downloading,
            RowStep::Moving { done, total, .. } => RowRun::Moving((total > 1).then(|| done as f32 / total as f32)),
            RowStep::Finished(Ok(())) => RowRun::Done,
            RowStep::Finished(Err(e)) => RowRun::Failed(e),
        }
    }
}

/// One row of a push under way.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct LiveRow {
    key: String,
    busy: &'static str,
    done: &'static str,
    run: RowRun,
}

impl LiveRow {
    fn waiting(key: String, (busy, done): (&'static str, &'static str)) -> Self {
        LiveRow { key, busy, done, run: RowRun::Waiting }
    }
}

/// The rows of a push under way, written by the push (or the "Sync to
/// server" task) as it goes and drawn by the tab's ticker.
pub(crate) type LiveRows = std::sync::Arc<std::sync::Mutex<Vec<LiveRow>>>;

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A push under way.
struct Push {
    live: LiveRows,
    /// The step under way, in the task's words ("Hopper Server is
    /// downloading mods · 1 of 7 files").
    line: std::sync::Arc<std::sync::Mutex<String>>,
    /// What was last drawn, whole percents, so the ticker only redraws when
    /// something moved on.
    drawn: Vec<LiveRow>,
    drawn_line: String,
    /// The "Sync to server" task this follows; `None` for the tab's own push.
    job: Option<u64>,
}

impl Push {
    fn new(rows: &[PushRow]) -> Self {
        let rows = rows.iter().map(|r| LiveRow::waiting(r.key.clone(), (r.busy, r.done))).collect();
        Self::follow(None, std::sync::Arc::new(std::sync::Mutex::new(rows)))
    }

    fn follow(job: Option<u64>, live: LiveRows) -> Self {
        let drawn = lock(&live).clone();
        Push { live, line: Default::default(), drawn, drawn_line: String::new(), job }
    }

    /// Whether something moved on since the last call.
    fn changed(&mut self) -> bool {
        let mut now = lock(&self.live).clone();
        for r in &mut now {
            if let RowRun::Moving(Some(p)) = &mut r.run {
                *p = (*p * 100.0).floor() / 100.0;
            }
        }
        let line = lock(&self.line).clone();
        let changed = now != self.drawn || line != self.drawn_line;
        (self.drawn, self.drawn_line) = (now, line);
        changed
    }

    /// Row `key`'s state, with its words: (state, busy word, done word).
    fn of(&self, key: &str) -> Option<(RowRun, &'static str, &'static str)> {
        let r = self.drawn.iter().find(|r| r.key == key)?;
        Some((r.run.clone(), r.busy, r.done))
    }

    /// (rows through, rows in all).
    fn count(&self) -> (usize, usize) {
        let through = self.drawn.iter().filter(|r| matches!(r.run, RowRun::Done | RowRun::Failed(_))).count();
        (through, self.drawn.len())
    }
}

pub struct SyncPanel {
    store: Entity<Store>,
    /// The side column's width (inside an instance), resizable.
    side_panel: widgets::SidePanel,
    /// The pairing row and the filter row fitted to the room the page has
    /// (levels in [`HEAD_FIT_MAX`] and [`BAR_FIT_MAX`]).
    head_fit: widgets::Fit,
    bar_fit: widgets::Fit,
    section: Section,
    configs: Entity<crate::configs::ConfigsPanel>,
    history: Entity<crate::configs::HistoryPanel>,
    /// Start / stop / restart through the server's panel, beside the header.
    control: Entity<crate::server_control::ServerControl>,
    /// Inside an instance, whose header already shows the pack.
    in_instance: bool,
    /// The Sync tab of a server's page, whose header already shows the
    /// server and its start / stop.
    in_server_page: bool,
    /// The one-line crash notice (an instance's Server tab).
    strip: Entity<crate::server_crash::CrashStrip>,
    server: Option<PathBuf>,
    diff: Option<Result<Vec<DiffEntry>, String>>,
    note: Option<Annotation>,
    /// Which server pack the server was built or last updated from.
    pack_marker: Option<hopper::server_pack_update::Marker>,
    /// The pack version its folder records, whoever wrote it.
    pack_on: Option<PackOn>,
    /// Its last pack update left the player's kept settings out.
    left_out: bool,
    crash: Option<ServerCrash>,
    /// Configs of the crash's mods that differ from the pack's.
    crash_configs: Vec<hopper::crashdetect::ConfigDiff>,
    /// Global datapacks and mod configs that differ from the pack, looked
    /// up after each comparison (they sit on the same slow share).
    drift: Option<hopper::configdiff::Drift>,
    drift_open: bool,
    _drift_task: Option<Task<()>>,
    /// The NeoForge version the server's run.bat starts, read with each
    /// comparison (run.bat may sit on a network share: not per frame).
    server_nf: Option<String>,
    /// NeoForge builds for the pack's Minecraft version, newest first, for
    /// the loader picker: (Minecraft version, builds).
    nf_versions: Option<(String, Result<Vec<String>, String>)>,
    nf_loading: bool,
    /// The filter's pick; None picks Needs action when something does,
    /// else All.
    show: Option<Show>,
    /// The server card asks before this Start or Restart.
    card_ask: Option<PanelAction>,
    filters: Filters,
    search: Entity<InputState>,
    selected: HashSet<String>,
    /// A drag across the tick boxes or row buttons, while the button is down.
    pick: PickState,
    /// The row a tick box was last pressed on, for Shift.
    pick_anchor: Option<usize>,
    /// The list, for Ctrl+A and Esc.
    list_focus: FocusHandle,
    /// The rows a button drag will act on when let go.
    swept: HashSet<String>,
    /// Groups showing their rows.
    open: HashSet<Group>,
    /// The rows deliberately kept off the server show in the list.
    show_kept: bool,
    /// The "Never sync" footer is open, listing the mods it leaves out.
    show_never: bool,
    /// The mods "Never sync" leaves out of this comparison, as the list
    /// drew them last (rebuilt with `items`).
    never: Vec<rigsync::HiddenMod>,
    /// The list as drawn, rebuilt each frame from the comparison.
    items: Vec<Item>,
    /// A bulk apply runs: every action waits for it.
    running: bool,
    /// A comparison runs.
    comparing: bool,
    /// The last crash and its configs are still being read. They come after
    /// the mod list (a Hopper Server reads them on its PC, which takes a
    /// second on a big pack), so the list isn't held up.
    checking_crash: bool,
    /// Which rescan the running reads belong to: an older one's answer is
    /// dropped.
    scan_gen: u64,
    /// Reads of the running rescan not done yet; the timing line is written
    /// when the last one is.
    scan_left: u8,
    _crash_task: Option<Task<()>>,
    /// Rows whose own action runs now, by row key: (word while busy, word
    /// when done).
    acting: HashMap<String, Push>,
    /// Rows whose action finished, with the word to show, until they go.
    acted: HashMap<String, &'static str>,
    /// Done rows fading out now: (since, keys).
    leaving: Option<(std::time::Instant, HashSet<String>)>,
    /// The ticked rows' push under way: each row's own state, written by
    /// the push as it goes and drawn by the ticker.
    push: Option<Push>,
    /// Rows whose push failed, with why, until they're tried again.
    failed: HashMap<String, String>,
    /// The server changed while a sync ran: compare once it's over.
    rescan_held: bool,
    /// Another store change arrived while a comparison was in flight: run one
    /// trailing comparison once it finishes instead of overlapping requests.
    rescan_pending: bool,
    _rescan_debounce: Option<Task<()>>,
    /// Until then, changes are the echo of the sync that just ended (its
    /// change events, the panel's next mods poll), already in the compare
    /// it ended with: comparing again for each read the panel once more
    /// per echo.
    echo_until: Option<std::time::Instant>,
    /// The paired pack's mod files as of the last store change (0: not seen
    /// yet), to tell a mod the player added from the sync's echo.
    seen_pack: u64,
    /// Explicit Hopper edits to this server's files as of the last store
    /// change (from another tab/view), so they are never swallowed as an echo.
    seen_files: u64,
    /// Hopper Server asked to slow down (429): the last list stays and it
    /// is compared again by itself at this time.
    slowed: Option<std::time::Instant>,
    _slow_task: Option<Task<()>>,
    /// A comparison that came in while rows were acting or done: shown once
    /// they've gone, so rows don't jump under the pointer.
    diff_next: Option<(Result<Vec<DiffEntry>, String>, Option<Annotation>)>,
    settle: widgets::Settle,
    _ticker: Option<Task<()>>,
    result: Option<Result<String, Vec<String>>>,
    /// After a sync: how the mods' sources went along (hopper::sources::carry::CarryReport), when some didn't.
    carry: Option<hopper::sources::carry::CarryReport>,
    /// The store's server revision this comparison is for.
    seen_rev: u64,
    scroll: UniformListScrollHandle,
    /// The work area's width in rem (set by the Library), for fitting the
    /// row's cells; None: the window's.
    pub room: Option<f32>,
    fit: Fit,
    /// The list shows one group: its header skips the count the filter
    /// already shows.
    one_group: bool,
    /// The Library's mod panel, opened by a mod's name or icon.
    peek: Option<Entity<crate::browse::BrowseView>>,
    _task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SyncPanel {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search mods"));
        let mut subs = vec![
            cx.observe(&store, |this, _, cx| {
                // The server or the pack's mods changed elsewhere: compare again.
                let rev = this.compare_key(cx);
                // The echo is the server's own change events. A mod the
                // player changes in the pack or on the server's Mods tab right
                // after a sync is no echo: it gets its comparison at once.
                let pack = this.pack_key(cx);
                let files = this.files_rev(cx);
                let pack_moved = this.seen_pack != 0 && pack != this.seen_pack;
                let files_moved = files != this.seen_files;
                this.seen_pack = pack;
                this.seen_files = files;
                let rev_changed = rev != this.seen_rev;
                if rev_changed {
                    this.seen_rev = rev;
                }
                let echo_active = this.echo_until.is_some_and(|t| std::time::Instant::now() < t);
                let (rescan_now, held, start_echo) = rigsync::rescan_on_store_change(
                    rev_changed,
                    pack_moved,
                    files_moved,
                    this.syncing(cx),
                    this.rescan_held,
                    echo_active,
                );
                this.rescan_held = held;
                if rescan_now {
                    this.rescan_soon(cx);
                    if start_echo {
                        this.echo_until = Some(std::time::Instant::now() + SYNC_ECHO);
                    }
                }
                this.check_restarted(cx);
                this.follow_job(cx);
                cx.notify();
            }),
            cx.subscribe_in(&search, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.filters.text = state.read(cx).value().trim().to_string();
                    cx.notify();
                }
            }),
        ];
        let seen_rev = 0;
        let history = cx.new(|cx| crate::configs::HistoryPanel::new(window, cx));
        let control =
            cx.new(|cx| crate::server_control::ServerControl::new(store.clone(), window, cx));
        let configs = cx.new(|cx| {
            let mut c = crate::configs::ConfigsPanel::new(store.clone(), window, cx);
            c.set_control(control.clone(), cx);
            c
        });
        // The Configs tab shows how many files need syncing.
        let strip = cx.new(|cx| crate::server_crash::CrashStrip::new(store.clone(), cx));
        subs.push(cx.observe(&strip, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe(&strip, |this, _, e: &crate::server_crash::StripEvent, cx| match e {
            crate::server_crash::StripEvent::SeeWhy(rel) => {
                if let Some(root) = this.server.clone() {
                    cx.emit(SyncEvent::SeeCrash(root, rel.clone()));
                }
            }
            crate::server_crash::StripEvent::Fixed => this.rescan(cx),
        }));
        subs.push(cx.subscribe(&configs, |_, _, _: &crate::configs::NeedsChanged, cx| cx.notify()));
        subs.push(cx.subscribe(&history, |this, _, _: &crate::configs::HistoryApplied, cx| {
            this.files_changed(cx);
            this.rescan(cx);
            this.echo_until = Some(std::time::Instant::now() + SYNC_ECHO);
        }));
        subs.push(cx.observe(&control, |this, _, cx| {
            this.check_restarted(cx);
            cx.notify()
        }));
        subs.push(cx.subscribe_in(&control, window, |this, _, e: &crate::server_control::ControlEvent, window, cx| {
            match e {
                crate::server_control::ControlEvent::Console => this.open_console(cx),
                crate::server_control::ControlEvent::Card(a) => this.card_pressed(*a, window, cx),
                _ => {}
            }
        }));
        Self {
            store,
            side_panel: widgets::SidePanel::new(widgets::PanelSpec::new("sync.side", 18., 15., 28.)),
            head_fit: Default::default(),
            bar_fit: Default::default(),
            // `--section configs|history` for scripted runs.
            section: match std::env::args()
                .skip_while(|a| a != "--section")
                .nth(1)
                .as_deref()
            {
                Some("configs") => Section::Configs,
                Some("history") => Section::History,
                _ => Section::Mods,
            },
            configs,
            history,
            control,
            in_instance: false,
            in_server_page: false,
            strip,
            server: None,
            diff: None,
            note: None,
            pack_marker: None,
            pack_on: None,
            left_out: false,
            crash: None,
                    crash_configs: Vec::new(),
            drift: None,
            drift_open: false,
            _drift_task: None,
            server_nf: None,
            nf_versions: None,
            nf_loading: false,
            show: None,
            card_ask: None,
            filters: Filters::default(),
            search,
            selected: HashSet::new(),
            pick: PickState::default(),
            pick_anchor: None,
            list_focus: cx.focus_handle(),
            swept: HashSet::new(),
            open: [Group::Add, Group::Update, Group::TurnOn, Group::TurnOff, Group::ServerOnly, Group::ServerSide, Group::KeptOff].into(),
            show_kept: false,
            show_never: false,
            never: Vec::new(),
            items: Vec::new(),
            running: false,
            comparing: false,
            checking_crash: false,
            scan_gen: 0,
            scan_left: 0,
            _crash_task: None,
            acting: HashMap::new(),
            acted: HashMap::new(),
            leaving: None,
            push: None,
            failed: HashMap::new(),
            rescan_held: false,
            rescan_pending: false,
            _rescan_debounce: None,
            echo_until: None,
            seen_pack: 0,
            seen_files: 0,
            slowed: None,
            _slow_task: None,
            diff_next: None,
            settle: Default::default(),
            _ticker: None,
            result: None,
            carry: None,
            seen_rev,
            scroll: UniformListScrollHandle::new(),
            room: None,
            fit: Fit::of(80.0),
            one_group: false,
            peek: None,
            _task: None,
            _subscriptions: subs,
        }
    }

    pub fn set_in_instance(&mut self, on: bool) {
        self.in_instance = on;
    }

    /// Shown as a server page's Sync tab.
    pub fn set_in_server_page(&mut self, on: bool) {
        self.in_server_page = on;
    }

    /// The instances to pair a server with: a picker that pairs on pick.
    fn pair_picker(&self, server: &Path, label: String, current: Option<&Path>, cx: &App) -> AnyElement {
        let store = self.store.read(cx);
        let roots: Vec<PathBuf> = store.instances().iter().map(|i| i.root.clone()).collect();
        let items: Vec<(String, bool)> = store
            .instances()
            .iter()
            .map(|i| (i.name.clone(), current == Some(i.root.as_path())))
            .collect();
        let (store, server) = (self.store.clone(), server.to_path_buf());
        // Paired: the last entry takes the server off its pack, as the
        // pack's own server menu does.
        let unpair = current.map(|_| label.clone());
        let rem = cx.theme().font_size;
        Button::new("sync-pair")
            .outline()
            .small()
            .w_full()
            .child(div().min_w_0().truncate().child(label))
            .dropdown_caret(true)
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                let mut menu = menu
                    .min_w(rems(13.).to_pixels(rem))
                    .max_h(rems(26.).to_pixels(rem))
                    .scrollable(true);
                for (ix, (l, checked)) in items.iter().enumerate() {
                    let (store, server, r) = (store.clone(), server.clone(), roots.get(ix).cloned());
                    menu = menu.item(PopupMenuItem::new(l.clone()).checked(*checked).on_click(move |_, _, cx| {
                        if let Some(r) = &r {
                            store.update(cx, |s, cx| s.set_pairing(&server, r, cx));
                        }
                    }));
                }
                if let Some(name) = &unpair {
                    let (store, server) = (store.clone(), server.clone());
                    menu = menu.separator().item(
                        PopupMenuItem::new(format!("Unpair {name}"))
                            .icon(IconName::Unlink)
                            .on_click(move |_, _, cx| store.update(cx, |s, cx| s.unpair(&server, cx))),
                    );
                }
                menu
            })
            .into_any_element()
    }

    pub fn set_peek(&mut self, peek: Entity<crate::browse::BrowseView>) {
        self.peek = Some(peek);
    }

    /// Opens (or closes, when it's the open one) a mod's page beside the list.
    fn open_peek(&mut self, project: u64, cx: &mut Context<Self>) {
        let Some(root) = self.pair_header(cx).map(|(_, i)| i.root) else {
            return;
        };
        if let Some(p) = &self.peek {
            p.update(cx, |p, cx| p.peek_project(root, Some(project), cx));
        }
    }

    pub fn server(&self) -> Option<&Path> {
        self.server.as_deref()
    }

    /// The start / stop control (the instance header's server state reads it).
    pub fn control(&self) -> &Entity<crate::server_control::ServerControl> {
        &self.control
    }

    /// Points the start / stop control at `root` without comparing, so the
    /// header's menu can act before the tab is opened.
    pub fn watch(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.control.update(cx, |c, cx| c.show(root, cx));
    }

    /// Reads the server's last crash again for its notice (instance picked).
    pub fn refresh_crash(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.strip.update(cx, |s, cx| s.refresh(root, cx));
    }

    /// One poll of the server's state now (instance picked, window focused).
    pub fn refresh_state(&mut self, cx: &mut Context<Self>) {
        self.control.update(cx, |c, cx| c.refresh(cx));
    }

    /// The last start's crash of `root`, once this panel has compared it
    /// (Some(None): no crash).
    pub fn crash_of(&self, root: &Path) -> Option<Option<&ServerCrash>> {
        (self.server.as_deref() == Some(root) && self.diff.is_some() && !self.checking_crash).then_some(self.crash.as_ref())
    }

    /// Why the server in `root` crashed, in one line: as sure as the card
    /// once that is read ([`crash_reason`] until then).
    pub fn crash_line(&self, root: &Path, c: &ServerCrash, cx: &App) -> String {
        self.strip.read(cx).card_line(root, c).unwrap_or_else(|| crash_reason(c))
    }

    /// The server's console, when a panel is set up.
    pub fn open_console(&mut self, cx: &mut Context<Self>) {
        let section = if self.control.read(cx).configured(cx) { Section::Console } else { Section::Mods };
        self.set_section(section, cx);
    }

    /// The tab went out of view: the console stops, and polls slow down to
    /// the header dot's rate.
    pub fn hidden(&mut self, cx: &mut Context<Self>) {
        self.control.update(cx, |c, cx| {
            c.set_console_open(false, cx);
            c.set_active(false, cx);
        });
    }

    /// Tells Configs which mods the server won't run (client-only, or kept
    /// off for another reason), so their config files count as not needed.
    fn share_client_mods(&self, cx: &mut Context<Self>) {
        let Some(Ok(diff)) = &self.diff else { return };
        let mods: HashSet<String> = diff
            .iter()
            .filter(|d| d.server.is_none())
            .filter_map(|d| d.client.as_ref().filter(|c| c.side == "client" || d.skip_reason.is_some()))
            .flat_map(|c| [hopper::configdiff::mod_key(&c.mod_id), hopper::configdiff::mod_key(&c.mod_name)])
            .filter(|k| k.len() >= 3)
            .collect();
        self.configs.update(cx, |c, cx| c.set_client_mods(mods, cx));
    }

    fn set_section(&mut self, section: Section, cx: &mut Context<Self>) {
        // The Mods tab leads back from the full list to the short answer.
        if section == Section::Mods && self.show == Some(Show::All) {
            self.show = None;
        }
        self.section = section;
        let open = section == Section::Console;
        self.control.update(cx, |c, cx| c.set_console_open(open, cx));
        cx.notify();
    }

    /// The filter as it applies now.
    fn shown(&self, cx: &App) -> Show {
        self.show.unwrap_or_else(|| {
            let needs = self.whole(cx).iter().any(|g| Show::Needs.has(*g));
            if needs { Show::Needs } else { Show::All }
        })
    }

    /// Every row's group, whatever the filters (blacklisted rows left out).
    fn whole(&self, cx: &App) -> Vec<Group> {
        let blacklist = &self.never_list(cx);
        let unfiltered = Filters::default();
        match &self.diff {
            Some(Ok(d)) => d.iter().filter(|d| unfiltered.passes(d, blacklist)).map(Group::of).collect(),
            _ => Vec::new(),
        }
    }

    /// Compares `root`'s server with its pack (again when it is the same, so
    /// coming back to the tab picks up mods changed meanwhile).
    pub fn show(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let r2 = root.clone();
        self.configs.update(cx, |c, cx| c.show(r2.clone(), cx));
        self.history.update(cx, |h, cx| h.show(r2.clone(), cx));
        self.control.update(cx, |c, cx| {
            c.show(r2, cx);
            c.set_active(true, cx);
        });
        // Back on the tab with the console open: it polls again.
        if self.section == Section::Console {
            self.control.update(cx, |c, cx| c.set_console_open(true, cx));
        }
        let moved = self.server.as_ref() != Some(&root);
        if moved {
            self.server = Some(root);
            self.filters = Filters {
                text: self.filters.text.clone(),
                ..Default::default()
            };
            self.result = None;
            self.carry = None;
            self.diff = None;
            // Another server's crash isn't this one's.
            self.crash = None;
            self.crash_configs.clear();
            self.failed.clear();
            self.echo_until = None;
            self.slowed = None;
            self._slow_task = None;
            self.rescan_pending = false;
            self._rescan_debounce = None;
            self.drift = None;
            self.configs.update(cx, |c, cx| c.set_relevant(None, cx));
            (self.pack_on, self.left_out) = (None, false);
            self.server_nf = None;
            self.show = None;
            self.card_ask = None;
            // The other server's task is its own; this one's shows.
            if self.push.as_ref().is_some_and(|p| p.job.is_some()) {
                self.push = None;
            }
        }
        self.follow_job(cx);
        // Same server mid-sync: the sync rescans when it ends.
        if moved || !self.running {
            self.seen_rev = self.compare_key(cx);
            self.seen_pack = self.pack_key(cx);
            self.seen_files = self.files_rev(cx);
            if !moved && self.comparing {
                self.rescan_pending = true;
            } else {
                self.rescan(cx);
            }
        }
    }

    fn files_rev(&self, cx: &App) -> u64 {
        let store = self.store.read(cx);
        self.server.as_ref().map_or(0, |r| store.server_files_rev(r))
    }

    /// What the comparison depends on in the store: the paired pack's mod
    /// files (tracked and loose), plus "Sync anyway" overrides.
    fn pack_key(&self, cx: &App) -> u64 {
        use std::hash::{Hash, Hasher};
        let store = self.store.read(cx);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let inst = self.server.as_ref().and_then(|r| store.server(r)).and_then(|s| store.paired(s));
        if let Some(inst) = inst {
            store.pack_files_rev(&inst.root).hash(&mut h);
            for a in &inst.addons {
                (&a.file_name, a.enabled, a.file_id).hash(&mut h);
            }
        }
        let mut anyway: Vec<u64> = store.settings().sync_anyway.iter().copied().collect();
        anyway.sort();
        anyway.hash(&mut h);
        // Never 0: that means "not seen yet".
        h.finish() | 1
    }

    fn compare_key(&self, cx: &App) -> u64 {
        use std::hash::{Hash, Hasher};
        let store = self.store.read(cx);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        store.server_rev().hash(&mut h);
        self.server.as_ref().map(|r| store.server_files_rev(r)).hash(&mut h);
        // Mods changed on the server's own page (Hopper Server sends a
        // fingerprint of its mods folder with each poll).
        self.server.as_ref().and_then(|r| store.panel_stats(r)).and_then(|p| p.mods_stamp).hash(&mut h);
        let inst = self
            .server
            .as_ref()
            .and_then(|r| store.server(r))
            .and_then(|s| store.paired(s));
        if let Some(inst) = inst {
            inst.root.hash(&mut h);
            store.pack_files_rev(&inst.root).hash(&mut h);
            for a in &inst.addons {
                (&a.file_name, a.enabled, a.file_id).hash(&mut h);
            }
        }
        let mut anyway: Vec<u64> = store.settings().sync_anyway.iter().copied().collect();
        anyway.sort();
        anyway.hash(&mut h);
        h.finish()
    }

    /// What's on the "Never sync" list for the server on show.
    fn never_list(&self, cx: &App) -> std::collections::HashSet<String> {
        let st = self.store.read(cx).settings();
        match &self.server {
            Some(s) => st.never_for(s),
            None => st.sync_blacklist.clone(),
        }
    }

    fn pair(&self, cx: &App) -> Option<(ServerInfo, Instance)> {
        let store = self.store.read(cx);
        let s = store.server(self.server.as_ref()?)?.clone();
        let inst = store.paired(&s)?.clone();
        Some((s, inst))
    }

    /// Where jars the sync replaces or removes end up: a Hopper Server keeps
    /// them in its own trash, on its PC.
    fn kept_in(&self) -> &'static str {
        if self.server.as_deref().is_some_and(hopper::hopperd::is_remote_root) {
            "Hopper Server's trash"
        } else {
            ".hopper-backups"
        }
    }

    /// The server and its pack's header (no mod list), for drawing.
    fn pair_header(&self, cx: &App) -> Option<(ServerInfo, Instance)> {
        let store = self.store.read(cx);
        let s = store.server(self.server.as_ref()?)?;
        let inst = store.paired(s)?.clone_header();
        Some((s.clone(), inst))
    }

    /// A sync of this server runs: this tab's push, or Sync to server's job.
    fn syncing(&self, cx: &App) -> bool {
        self.running
            || self
                .server
                .as_ref()
                .and_then(|r| self.store.read(cx).server_update_job(r))
                .is_some_and(|j| !j.done)
    }

    /// Hopper Server answered 429: the list stays as it was, says so with a
    /// countdown, and compares again by itself when the wait is over.
    fn slow_down(&mut self, scan: u64, secs: u64, cx: &mut Context<Self>) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        self.slowed = Some(until);
        self._slow_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let go = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.scan_gen == scan && std::time::Instant::now() >= until
                    })
                    .unwrap_or(false);
                if go {
                    this.update(cx, |this, cx| this.rescan(cx)).ok();
                    return;
                }
                if this.update(cx, |this, _| this.scan_gen != scan).unwrap_or(true) {
                    return;
                }
            }
        }));
        cx.notify();
    }

    /// The "asked to slow down" line, while waiting out the panel's pause.
    fn slow_note(&self, cx: &App) -> Option<AnyElement> {
        let until = self.slowed?;
        let n = until.saturating_duration_since(std::time::Instant::now()).as_secs().max(1);
        Some(
            h_flex()
                .gap_2()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::Clock).small().text_color(cx.theme().warning))
                .child(format!("Hopper Server asked to slow down. Trying again in {n} s."))
                .into_any_element(),
        )
    }

    /// Automatic rescan from a store change: respects 429 cooldown, coalesces
    /// while a scan is already running, and debounces bursts into one call.
    fn rescan_soon(&mut self, cx: &mut Context<Self>) {
        let slowed = self.slowed.is_some_and(|t| std::time::Instant::now() < t);
        match rigsync::plan_auto_rescan(self.comparing, slowed) {
            rigsync::AutoRescan::SkipSlowed => {}
            rigsync::AutoRescan::DeferPending => {
                self.rescan_pending = true;
            }
            rigsync::AutoRescan::Debounce => {
                self._rescan_debounce = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(RESCAN_DEBOUNCE).await;
                    this.update(cx, |this, cx| {
                        this._rescan_debounce = None;
                        let slowed = this.slowed.is_some_and(|t| std::time::Instant::now() < t);
                        match rigsync::plan_auto_rescan(this.comparing, slowed) {
                            rigsync::AutoRescan::SkipSlowed => {}
                            rigsync::AutoRescan::DeferPending => this.rescan_pending = true,
                            rigsync::AutoRescan::Debounce => this.rescan(cx),
                        }
                    })
                    .ok();
                }));
            }
        }
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.rescan_held = false;
        self.rescan_pending = false;
        self._rescan_debounce = None;
        let Some((server, inst)) = self.pair(cx) else {
            self.checking_crash = false;
            cx.notify();
            return;
        };
        self.comparing = true;
        self.checking_crash = true;
        self.scan_gen += 1;
        self.scan_left = 2;
        let scan = self.scan_gen;
        let anyway = self.store.read(cx).settings().sync_anyway.clone();
        // One timing line per comparison (see `synctiming`): from here, so it
        // covers the wait for a free thread too.
        hopper::synctiming::begin();
        // The last crash and its configs: read beside the comparison, but
        // shown when they're ready, not waited for. On a big pack they were
        // the slowest read by far (a second), and the whole list waited.
        let (crash_server, crash_inst) = (server.clone(), inst.clone());
        self._crash_task = Some(cx.spawn(async move |this, cx| {
            let root = crash_server.root.clone();
            let (crash, crash_configs) = cx.background_spawn(async move { read_crash(&crash_inst, &crash_server) }).await;
            this.update(cx, |this, cx| {
                if this.scan_gen != scan || this.server.as_ref() != Some(&root) {
                    return;
                }
                this.checking_crash = false;
                this.crash = crash;
                this.crash_configs = crash_configs;
                cx.emit(SyncEvent::Crash);
                this.scan_read_done();
                cx.notify();
            })
            .ok();
        }));
        self._task = Some(cx.spawn(async move |this, cx| {
            let root = server.root.clone();
            let (diff, server_nf, (marker, on, left_out)) = cx
                .background_spawn(async move {
                    // Three independent reads (the comparison, the server's
                    // NeoForge, the pack marker): each can wait on a disk or
                    // a Hopper Server, so they run together.
                    std::thread::scope(|s| {
                        let (inst, server, anyway) = (&inst, &server, &anyway);
                        use hopper::synctiming::time;
                        let nf = s.spawn(move || time("NeoForge read", "", 0, || hopper::server_update::server_neoforge(&server.root)));
                        let marker = s.spawn(move || {
                            time("pack marker read", "", 0, || {
                                let m = hopper::server_pack_update::recorded_on(server);
                                let on = match &m {
                                    Some(m) => Some(PackOn::of(m)),
                                    None => server_flow::pack_on(server).ok().flatten(),
                                };
                                let pack = inst.pack.as_ref().map_or(0, |p| p.file_id);
                                (m, on, hopper::server_pack_update::left_out(&inst.root, &server.root, pack))
                            })
                        });
                        let diff = rigsync::compare_full(inst, server, anyway);
                        (diff, nf.join().ok().flatten(), marker.join().unwrap_or_default())
                    })
                })
                .await;
            let slow = diff.as_ref().err().and_then(hopper::hopperd::Refused::slow_down);
            let diff = diff.map_err(|e| format!("{e:#}"));
            this.update(cx, |this, cx| {
                if this.scan_gen != scan || this.server.as_ref() != Some(&root) {
                    return;
                }
                // The list is ready: this is click-to-result for the person.
                hopper::synctiming::first_result();
                this.scan_read_done();
                this.comparing = false;
                // Busy, not down: keep the list and ask again when the panel
                // said to (the server list does the same).
                if let Some(secs) = slow {
                    this.rescan_pending = false;
                    this.slow_down(scan, secs, cx);
                    return;
                }
                this.slowed = None;
                this._slow_task = None;
                if let Ok((d, _)) = &diff {
                    this.check_drift(d, cx);
                }
                this.server_nf = server_nf;
                this.pack_marker = marker;
                (this.pack_on, this.left_out) = (on, left_out);
                this.want_nf_versions(cx);
                if this.holding() {
                    this.diff_next = Some(diff.map(|(d, n)| (d, Some(n))).map_or_else(|e| (Err(e), None), |(d, n)| (Ok(d), n)));
                    cx.notify();
                    return;
                }
                match diff {
                    Ok((d, note)) => {
                        this.store.update(cx, |s, _| {
                            for m in d.iter().filter_map(|e| e.client.as_ref().or(e.server.as_ref())) {
                                s.want_image(&m.icon);
                            }
                        });
                        // Nothing is picked for you; picks with work left
                        // survive a rescan.
                        rigsync::keep_picks(&mut this.selected, &d);
                        this.note = Some(note);
                        this.diff = Some(Ok(d));
                    }
                    Err(e) => this.diff = Some(Err(e)),
                }
                if std::mem::take(&mut this.rescan_pending) {
                    this.rescan_soon(cx);
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// One of the rescan's two reads is in; the timing line is written when
    /// both are.
    fn scan_read_done(&mut self) {
        self.scan_left = self.scan_left.saturating_sub(1);
        if self.scan_left == 0 {
            hopper::synctiming::finish_to_file();
        }
    }

    /// Looks for global datapacks and configs of the server's mods that
    /// differ from the pack, apart from the mod comparison so its list
    /// isn't held up.
    fn check_drift(&mut self, diff: &[DiffEntry], cx: &mut Context<Self>) {
        let Some((server, inst)) = self.pair_header(cx) else { return };
        let mods: Vec<(String, String)> = diff
            .iter()
            .filter_map(|e| e.server.as_ref())
            .filter(|m| m.side != "client" && !m.mod_id.is_empty())
            .map(|m| (m.mod_id.clone(), m.mod_name.clone()))
            .collect();
        let root = server.root.clone();
        self._drift_task = Some(cx.spawn(async move |this, cx| {
            let d = cx
                .background_spawn(async move { hopper::configdiff::drift(&inst.root, &server.root, &mods) })
                .await;
            this.update(cx, |this, cx| {
                if this.server.as_ref() == Some(&root) {
                    // The Configs count weighs the same files the warning does.
                    this.configs.update(cx, |c, cx| c.set_relevant(Some(d.clone()), cx));
                    this.drift = Some(d);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Up, by ping or by its panel (which also knows a server that is still
    /// starting and doesn't answer pings yet).
    /// Whether the Mods section shows the short answer instead of the list:
    /// nothing to do, and the list not asked for.
    fn matched(&self, cx: &App) -> bool {
        matches!(self.diff, Some(Ok(_)))
            && matches!(self.show, None | Some(Show::Needs))
            && self.selected.is_empty()
            && !self.whole(cx).iter().any(|g| Show::Needs.has(*g))
    }

    /// "Mods match", what still differs besides mods, and the last syncs.
    fn matched_view(&self, server: &ServerInfo, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let whole = self.whole(cx);
        let count = |s: Show| whole.iter().filter(|g| s.has(**g)).count();
        let (same, kept) = (count(Show::InSync), count(Show::Kept));
        let never = match &self.diff {
            Some(Ok(d)) => rigsync::hidden_mods(d, &self.never_list(cx)).len(),
            _ => 0,
        };
        let mut counts = vec![format!("{same} in sync")];
        if kept > 0 {
            counts.push(format!("{kept} kept off"));
        }
        if never > 0 {
            counts.push(format!("{never} never sync"));
        }
        let card = || v_flex().flex_none().gap_3().p_4().rounded(theme.radius_lg).border_1().border_color(theme.border);
        let line = |label: &'static str, note: String, cx: &App| {
            h_flex()
                .gap_3()
                .pt_3()
                .border_t_1()
                .border_color(theme.border)
                .child(div().flex_none().text_sm().font_semibold().child(label))
                .child(widgets::caption(note, cx).flex_1().min_w_0())
        };
        let review = |id: &'static str, folder: String, cx: &mut Context<Self>| {
            Button::new(id)
                .xsmall()
                .outline()
                .label("Review")
                .on_click(cx.listener(move |this, _, window, cx| this.review_drift(&folder, "", window, cx)))
        };
        let many = |n: usize, one: &str, more: &str| format!("{n} {}", if n == 1 { one } else { more });
        let drift = self.drift.as_ref();
        let data = drift.and_then(|d| Some((d.data.first()?.folder.clone(), d.data.len())));
        let mods = drift.and_then(|d| Some((d.mods.first()?.folder.clone(), d.mods.len())));
        let data = data.map(|(folder, n)| {
            line("Global datapacks and scripts", many(n, "folder differs", "folders differ"), cx).child(review("match-data", folder, cx))
        });
        let mods = mods.map(|(folder, n)| {
            line("Mod configs", many(n, "mod differs", "mods differ"), cx).child(review("match-configs", folder, cx))
        });
        let answer = card()
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_color(theme.success)
                            .font_semibold()
                            .child(Icon::new(IconName::CircleCheck))
                            .child("Mods match this pack"),
                    )
                    .child(div().flex_1())
                    .child(widgets::caption(counts.join(" · "), cx))
                    .child(
                        Button::new("match-rescan")
                            .small()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .tooltip("Compare again")
                            .disabled(self.running || self.comparing)
                            .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
                    )
                    .child(Button::new("match-all").small().outline().label("Show all mods").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.show = Some(Show::All);
                            this.open.extend([Group::InSync, Group::ServerSide]);
                            cx.notify();
                        },
                    ))),
            )
            .children(data)
            .children(mods);
        let (busy, errors) = {
            let (busy, errors) = self.history.read(cx).state();
            (busy, errors.to_vec())
        };
        let recent = hopper::history::recent(&server.root, 3);
        let history = (!recent.is_empty()).then(|| {
            card()
                .child(
                    h_flex()
                        .gap_3()
                        .child(div().text_sm().font_semibold().child("Recent changes"))
                        .when(busy, |r| r.child(Spinner::new().small()))
                        .child(div().flex_1())
                        .child(Button::new("match-history").xsmall().ghost().label("All history").on_click(
                            cx.listener(|this, _, _, cx| this.set_section(Section::History, cx)),
                        )),
                )
                .children(recent.into_iter().enumerate().map(|(i, r)| {
                    let undo = !r.undo.is_empty();
                    let again = !r.redo.is_empty();
                    let ids = if again { r.redo } else { r.undo };
                    h_flex()
                        .gap_3()
                        .pt_3()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_semibold()
                                .when(again, |d| d.line_through().text_color(theme.muted_foreground))
                                .child(r.what),
                        )
                        .child(widgets::caption(r.names, cx).flex_1().min_w_0().truncate())
                        .child(widgets::caption(hopper::time::relative(&r.time), cx).flex_none())
                        .child(
                            Button::new(("match-undo", i))
                                .xsmall()
                                .outline()
                                .label(if again { "Redo" } else { "Undo" })
                                .when(!undo && !again, |b| b.tooltip("No backup was kept"))
                                .disabled(busy || (!undo && !again))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ids = ids.clone();
                                    this.history.update(cx, |h, cx| h.apply(ids, !again, cx));
                                    cx.notify();
                                })),
                        )
                }))
        });
        div()
            .id("sync-matched")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .gap_3()
                    .child(answer)
                    .children(history)
                    .children(errors.into_iter().map(|e| div().text_sm().text_color(theme.danger).child(e)))
                    .children(self.slow_note(cx))
                    .children(self.carry_notice(server, cx)),
            )
            .into_any_element()
    }

    fn online(&self, cx: &App) -> bool {
        let Some(r) = self.server.as_ref() else { return false };
        server_online(self.store.read(cx), Some(self.control.read(cx)), r)
    }

    /// Compares `root`'s server with its pack for the hero's sync chip
    /// without opening the tab: the console, configs and history stay as
    /// they are. The tab's own `show` takes over when it opens.
    pub fn quiet(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.server.as_ref() == Some(&root) {
            return;
        }
        self.server = Some(root);
        self.diff = None;
        self.result = None;
        self.crash = None;
        self.crash_configs.clear();
        self.failed.clear();
        self.echo_until = None;
        self.slowed = None;
        self._slow_task = None;
        self.rescan_pending = false;
        self._rescan_debounce = None;
        self.drift = None;
        self.configs.update(cx, |c, cx| c.set_relevant(None, cx));
        (self.pack_on, self.left_out) = (None, false);
        self.server_nf = None;
        self.show = None;
        self.card_ask = None;
        if self.push.as_ref().is_some_and(|p| p.job.is_some()) {
            self.push = None;
        }
        self.follow_job(cx);
        self.seen_rev = self.compare_key(cx);
        self.seen_pack = self.pack_key(cx);
        self.seen_files = self.files_rev(cx);
        self.rescan(cx);
    }

    /// The paired server's crash notice (what stopped it, roll back, See
    /// why), for the instance page's notice dock and its red chip next to the
    /// run state pill. Empty when it didn't crash.
    pub fn crash_notices(&mut self, root: &std::path::Path, cx: &mut Context<Self>) -> Vec<crate::notice_slot::Notice> {
        let up = server_online(self.store.read(cx), Some(self.control.read(cx)), root);
        self.strip.update(cx, |st, cx| st.show(root.to_path_buf(), up, cx));
        self.strip.update(cx, |st, cx| st.notice(cx)).into_iter().collect()
    }

    /// The hero's sync chip for the pair: the instance's with its server
    /// (`on_server_page` false: named by the server) or the server's with
    /// its pack (named by the pack). `None` when there is no pair or no
    /// answer yet.
    pub fn chip(&self, on_server_page: bool, cx: &mut Context<Self>) -> Option<crate::sync_chip::Chip> {
        use crate::sync_chip::{Action, Chip, Section};
        use hopper::syncchip::{ServerState, Work};
        let (server, inst) = self.pair_header(cx)?;
        let other = if on_server_page { inst.name.clone() } else { server.name.clone() };
        let view = cx.entity();
        let working = self.syncing(cx);
        let (state, to_change) = match &self.diff {
            _ if working => (ServerState::Working(Work::Pushing), 0),
            None if self.comparing => (ServerState::Comparing, 0),
            None => return None,
            Some(Err(e)) => {
                let e = e.to_lowercase();
                let offline = ["unreachable", "connect", "offline", "timed out", "refused", "reach"].iter().any(|w| e.contains(w));
                (if offline { ServerState::Offline } else { ServerState::Failed }, 0)
            }
            Some(Ok(_)) => {
                let n = self.whole(cx).iter().filter(|g| Show::Needs.has(**g)).count();
                (if n == 0 { ServerState::InSync } else { ServerState::Differ { mods: n } }, n)
            }
        };
        // A push goes to the server: named by it on either page.
        let named = if matches!(state, ServerState::Working(_)) { server.name.clone() } else { other.clone() };
        let look = hopper::syncchip::server_look(&state, &named);
        let (title, line): (String, String) = match &state {
            ServerState::InSync => (format!("Same mods as {other}"), "Nothing to send or take.".into()),
            ServerState::Differ { mods } => (
                format!("{} differ from {other}", if *mods == 1 { "1 mod".to_string() } else { format!("{mods} mods") }),
                "Sync makes the server's mods match this instance.".into(),
            ),
            ServerState::Comparing => (format!("Comparing with {other}"), "Looking at both mod lists.".into()),
            ServerState::Working(_) => (format!("Sending to {named}"), "It takes a moment. Nothing else to do.".into()),
            ServerState::Offline => (format!("{other} is offline"), "Can't reach it. Hopper tries again by itself.".into()),
            // Only the pre-join check says this (`join_help::into_chip`).
            ServerState::WontJoin => (format!("{other} turns this pack away"), String::new()),
            ServerState::Failed => (
                "Couldn't compare".to_string(),
                match &self.diff {
                    Some(Err(e)) => e.clone(),
                    _ => String::new(),
                },
            ),
        };
        let mut actions: Vec<Action> = Vec::new();
        if to_change > 0 {
            let v = view.clone();
            actions.push(Action {
                label: "Sync to server".into(),
                icon: Some(IconName::ServerCog),
                primary: true,
                disabled: self.running,
                run: std::rc::Rc::new(move |w, cx| v.update(cx, |p, cx| p.confirm_update(w, cx))),
            });
        }
        if !working {
            let v = view.clone();
            actions.push(Action {
                label: "Check again".into(),
                icon: Some(IconName::RefreshCw),
                primary: actions.is_empty(),
                disabled: self.comparing,
                run: std::rc::Rc::new(move |_, cx| v.update(cx, |p, cx| p.rescan(cx))),
            });
        }
        Some(Chip { id: "server".into(), look, progress: None, sections: vec![Section { title: title.into(), line: line.into(), progress: None, body: None, actions }], auto_open: Vec::new(), width: None, on_click: None })
    }

    /// Whether the running server still has to restart to load changes, and
    /// whether Hopper can restart it. Hopper Server (and a server hosted on
    /// this PC) knows that itself, so it holds across restarts of Hopper;
    /// else a sync this run made while it ran counts.
    fn restart_due(&self, cx: &App) -> Option<bool> {
        let r = self.server.as_ref()?;
        // Not mid-sync: restarting then would load half the changes.
        if !self.online(cx) || self.syncing(cx) || !self.acting.is_empty() {
            return None;
        }
        let control = self.control.read(cx);
        if matches!(
            control.busy(),
            Some(hopper::panel::PanelAction::Restart | hopper::panel::PanelAction::Stop | hopper::panel::PanelAction::Kill)
        ) {
            return None;
        }
        let store = self.store.read(cx);
        let changed = control.stats_of(r).or_else(|| store.panel_stats(r)).and_then(|s| s.changed) == Some(true);
        (changed || store.live_sync(r).is_some()).then(|| control.configured(cx) && control.ready())
    }

    fn restart_text(can: bool) -> &'static str {
        if can {
            "Restart the server to apply the changes."
        } else {
            "Restart the server in its panel to apply the changes."
        }
    }

    /// The server page's Restart chip, in the words of [`Self::restart_bar`].
    pub fn restart_chip(&self, cx: &mut Context<Self>) -> Option<crate::sync_chip::Chip> {
        use crate::sync_chip::{Action, Chip, Section};
        let can = self.restart_due(cx)?;
        let busy = self.control.read(cx).busy().is_some();
        let mut actions = Vec::new();
        if can {
            let control = self.control.clone();
            actions.push(Action {
                label: "Restart".into(),
                icon: Some(IconName::RotateCcw),
                primary: true,
                disabled: busy,
                run: std::rc::Rc::new(move |window, cx| {
                    control.update(cx, |c, cx| c.request(hopper::panel::PanelAction::Restart, window, cx))
                }),
            });
        }
        Some(Chip {
            id: "restart".into(),
            look: hopper::syncchip::restart_look(true, "server"),
            progress: None,
            sections: vec![Section { title: "Changed while the server runs".into(), line: Self::restart_text(can).into(), progress: None, body: None, actions }],
            auto_open: Vec::new(),
            width: None,
            on_click: None,
        })
    }

    /// Syncing while the server runs is allowed (the default; settings
    /// keep the player's choice).

    /// A sync just finished: if the server runs, it needs a restart.
    fn mark_live_sync(&self, cx: &mut Context<Self>) {
        if let Some(r) = self.server.clone()
            && self.online(cx)
        {
            note_live_sync(&self.store, Some(&self.control), &r, cx);
        }
    }

    /// The server stopped or restarted since a sync while it ran: what was
    /// synced has loaded.
    fn check_restarted(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.server.clone() else { return };
        let store = self.store.read(cx);
        let Some((was, noted)) = store.live_sync(&r) else { return };
        let control = self.control.read(cx);
        let restarted = match control.stats_of(&r).or_else(|| store.panel_stats(&r)).and_then(|s| s.uptime) {
            // Up for less time than since the sync (the slack covers a
            // reading taken a while ago).
            Some(up) => up + 30 < noted.elapsed().as_secs(),
            // Else the panel says when it started.
            None => {
                let now = server_started(store, Some(control), &r);
                !was.is_empty() && !now.is_empty() && now != was
            }
        };
        if restarted || !self.online(cx) {
            self.store.update(cx, |s, cx| {
                s.clear_live_sync(&r);
                cx.notify();
            });
        }
    }

    /// The reminder over the tab that stays until the server restarts or
    /// stops, with the button for it.
    fn restart_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let can = self.restart_due(cx)?;
        let busy = self.control.read(cx).busy().is_some();
        let control = self.control.clone();
        Some(
            widgets::notice_bar(cx.theme().warning, IconName::RotateCcw, cx)
                .id("sync-restart-bar")
                .flex_none()
                .items_center()
                .flex_wrap()
                .child(widgets::notice_text(Self::restart_text(can)))
                .when(can, |r| {
                    r.child(
                        Button::new("sync-restart")
                            .small()
                            .primary()
                            .icon(IconName::RotateCcw)
                            .label("Restart")
                            .disabled(busy)
                            .on_click(move |_, window, cx| {
                                control.update(cx, |c, cx| c.request(hopper::panel::PanelAction::Restart, window, cx))
                            }),
                    )
                })
                .into_any_element(),
        )
    }

    /// Before a sync copies mods from GitHub and other links: with Mod
    /// sources off, or a source not trusted yet, asks first
    /// ([`crate::incoming_sources::gate`]) and runs `go` with what's left
    /// afterwards. Returns the ops when there's nothing to ask.
    fn ask_sources(&self, ops: Ops, cx: &mut Context<Self>, go: impl Fn(&mut Self, Ops, &mut Context<Self>) + 'static) -> Option<Ops> {
        let Some((server, inst)) = self.pair(cx) else { return Some(ops) };
        let pins = ops.source_pins(&server.root, &inst.root);
        let on = self.store.read(cx).settings().allow_sources;
        if pins.is_empty() || (on && hopper::sources::carry::new_sources(&pins).is_empty()) {
            return Some(ops);
        }
        let (store, view) = (self.store.clone(), cx.entity());
        let handle = cx.active_window()?;
        let go = std::rc::Rc::new(go);
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    crate::incoming_sources::gate(store, pins, window, cx, move |skip, _, cx| {
                        let ops = ops.clone().without(&skip);
                        let go = go.clone();
                        view.update(cx, |this, cx| go(this, ops, cx));
                    });
                })
                .ok();
        });
        None
    }

    /// Pushes the ticked rows (Push N to server), one after another, each
    /// row showing its own state; the lists compare again once at the end.
    fn run_rows(&mut self, rows: Vec<PushRow>, cx: &mut Context<Self>) {
        let all = Ops { up: rows.iter().flat_map(|r| r.ops.up.clone()).collect(), down: rows.iter().flat_map(|r| r.ops.down.clone()).collect() };
        let keep = rows.clone();
        if let Some(all) = self.ask_sources(all, cx, move |this, kept, cx| this.run_rows_now(PushRow::kept(&keep, &kept), cx)) {
            self.run_rows_now(PushRow::kept(&rows, &all), cx);
        }
    }

    fn run_rows_now(&mut self, rows: Vec<PushRow>, cx: &mut Context<Self>) {
        let Some((server, inst)) = self.pair(cx) else { return };
        if rows.is_empty() || self.running {
            return;
        }
        for r in &rows {
            self.failed.remove(&r.key);
        }
        let push = Push::new(&rows);
        let (shared, line) = (push.live.clone(), push.line.clone());
        self.push = Some(push);
        self.running = true;
        self.result = None;
        self.carry = None;
        self.ensure_ticker(cx);
        let ops: Vec<Ops> = rows.iter().map(|r| r.ops.clone()).collect();
        self._task = Some(cx.spawn(async move |this, cx| {
            let (results, carry) = cx
                .background_spawn(async move {
                    rigsync::run_rows(ops, &server, &inst, &|i, step| {
                        lock(&shared)[i].run = RowRun::from(step);
                    }, &|l| *lock(&line) = l)
                })
                .await;
            this.update(cx, |this, cx| {
                this.running = false;
                // Done rows show their check, then fade out with the other
                // done rows; failed ones keep their reason and Try again.
                if let Some(p) = this.push.take() {
                    this.settle_rows(&p, None);
                }
                this.result = Some(rigsync::summary(&results));
                if matches!(this.result, Some(Ok(_))) {
                    this.mark_live_sync(cx);
                }
                this.carry = carry.note().is_some().then_some(carry);
                this.files_changed(cx);
                this.rescan(cx);
                this.echo_until = Some(std::time::Instant::now() + SYNC_ECHO);
            })
            .ok();
        }));
        cx.notify();
    }

    /// A push ended: done rows show their check, then fade out with the
    /// other done rows; failed ones keep their reason and Try again. Rows it
    /// never finished failed with `why`, else count as done.
    fn settle_rows(&mut self, p: &Push, why: Option<&str>) {
        for row in lock(&p.live).iter() {
            match (&row.run, why) {
                (RowRun::Failed(e), _) => {
                    self.failed.insert(row.key.clone(), e.clone());
                }
                (RowRun::Done, _) | (_, None) => {
                    self.acted.insert(row.key.clone(), row.done);
                }
                (_, Some(why)) => {
                    self.failed.insert(row.key.clone(), why.to_string());
                }
            }
        }
    }

    /// Picks up a "Sync to server" task running for this server, wherever it
    /// was started, so the rows, the footer and the Sync button show it.
    fn follow_job(&mut self, cx: &mut Context<Self>) {
        if self.running || self.push.is_some() {
            return;
        }
        let Some(root) = self.server.clone() else { return };
        let store = self.store.read(cx);
        let Some((id, rows)) = store.server_update_rows(&root) else { return };
        if store.job_state(id).is_none_or(|j| j.done) {
            return;
        }
        self.failed.clear();
        self.result = None;
        self.carry = None;
        self.push = Some(Push::follow(Some(id), rows));
        self.ensure_ticker(cx);
        cx.notify();
    }

    /// Draws the followed task's step, and settles the rows once it ends.
    fn follow_tick(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.push.as_ref().and_then(|p| p.job) else { return };
        let job = self.store.read(cx).job_state(id);
        if let Some(j) = job.as_ref().filter(|j| !j.done) {
            if let Some(p) = &self.push {
                *lock(&p.line) = j.detail.clone();
            }
            return;
        }
        let Some(p) = self.push.take() else { return };
        let error = job.as_ref().and_then(|j| j.error.clone()).map(hopper::plain_error::plain);
        self.settle_rows(&p, error.as_deref());
        self.result = job.map(|j| match error {
            Some(e) => Err(vec![e]),
            None if !j.notes.is_empty() => Err(j.notes),
            None => Ok(j.detail),
        });
        self.files_changed(cx);
        self.rescan(cx);
        self.echo_until = Some(std::time::Instant::now() + SYNC_ECHO);
        cx.notify();
    }

    /// The line under a sync's result when some mods' sources stayed behind,
    /// with a button to the panel's Mod sources page when that setting is why.
    fn carry_notice(&self, server: &ServerInfo, cx: &mut Context<Self>) -> Option<AnyElement> {
        let report = self.carry.as_ref()?;
        let note = report.note()?;
        let url = report.needs_panel_setting().then(|| hopper::hopperd::mod_sources_url(&server.root)).flatten();
        let warning = cx.theme().warning;
        Some(
            widgets::notice_bar(warning, IconName::TriangleAlert, cx)
                .id("sync-carry-note")
                .flex_wrap()
                .child(widgets::notice_text(note))
                .children(url.map(|u| {
                    Button::new("sync-carry-open")
                        .small()
                        .outline()
                        .icon(IconName::ExternalLink)
                        .label("Turn it on in the panel")
                        .on_click(move |_, _, cx| cx.open_url(&u))
                }))
                .into_any_element(),
        )
    }

    /// This tab changed the server's files: the pack's pre-join banner and any
    /// other sync panel compare again now. This tab rescans by itself, so its
    /// own keys advance past the bump.
    fn files_changed(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.server.clone() else { return };
        self.store.update(cx, |s, cx| {
            s.server_files_changed(&root);
            cx.notify();
        });
        self.seen_files = self.files_rev(cx);
        self.seen_rev = self.compare_key(cx);
    }

    /// Rows are acting, pushing, done, or leaving: a new comparison waits.
    fn holding(&self) -> bool {
        !self.acting.is_empty() || !self.acted.is_empty() || self.leaving.is_some() || self.push.is_some()
    }

    /// One row's action: runs beside other rows' (no waiting on them), then
    /// marks the row done and compares again. The new comparison shows once
    /// the user stops clicking.
    fn act_row(&mut self, key: String, words: (&'static str, &'static str), ops: Ops, cx: &mut Context<Self>) {
        let k = key.clone();
        if let Some(ops) = self.ask_sources(ops, cx, move |this, ops, cx| this.act_row_now(k.clone(), words, ops, cx)) {
            self.act_row_now(key, words, ops, cx);
        }
    }

    fn act_row_now(&mut self, key: String, words: (&'static str, &'static str), ops: Ops, cx: &mut Context<Self>) {
        let Some((server, inst)) = self.pair(cx) else { return };
        if ops.is_empty() || self.acting.contains_key(&key) {
            return;
        }
        self.settle.clicked();
        self.failed.remove(&key);
        let push = Push::new(&[PushRow { key: key.clone(), busy: words.0, done: words.1, ops: ops.clone() }]);
        let shared = push.live.clone();
        self.acting.insert(key.clone(), push);
        self.result = None;
        self.carry = None;
        self.ensure_ticker(cx);
        cx.spawn(async move |this, cx| {
            // History is read, changed and written: one action at a time.
            static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let (results, carry) = cx
                .background_spawn(async move {
                    let _g = lock(&ONE);
                    rigsync::run_rows(vec![ops], &server, &inst, &|_, step| lock(&shared)[0].run = RowRun::from(step), &|_| {})
                })
                .await;
            this.update(cx, |this, cx| {
                this.acting.remove(&key);
                if carry.note().is_some() {
                    this.carry = Some(carry);
                }
                match rigsync::summary(&results) {
                    Ok(_) => {
                        this.acted.insert(key, words.1);
                        this.mark_live_sync(cx);
                    }
                    Err(e) => this.result = Some(Err(e)),
                }
                this.files_changed(cx);
                this.rescan(cx);
                this.echo_until = Some(std::time::Instant::now() + SYNC_ECHO);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                if !this.update(cx, |this, cx| this.tick(cx)).unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Lets done rows go once the user is done clicking: they fade, then the
    /// comparison that waited is shown.
    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        // The push's rows moved on: draw them (only when something changed).
        self.follow_tick(cx);
        let mut moved = self.push.as_mut().is_some_and(Push::changed);
        for p in self.acting.values_mut() {
            moved |= p.changed();
        }
        if moved {
            cx.notify();
        }
        if let Some((since, _)) = &self.leaving {
            if since.elapsed() >= widgets::FADE && !self.comparing {
                self.leaving = None;
                self.acted.clear();
                if let Some((diff, note)) = self.diff_next.take() {
                    if let Ok(d) = &diff {
                        rigsync::keep_picks(&mut self.selected, d);
                    }
                    if note.is_some() {
                        self.note = note;
                    }
                    self.diff = Some(diff);
                }
                cx.notify();
            }
        } else if !self.acted.is_empty() && self.acting.is_empty() && self.settle.settled() {
            self.leaving = Some((std::time::Instant::now(), self.acted.keys().cloned().collect()));
            cx.notify();
        } else if self.acted.is_empty() && self.acting.is_empty() && !self.comparing {
            // Nothing to wait for: a comparison that came in shows now.
            if let Some((diff, note)) = self.diff_next.take() {
                if let Ok(d) = &diff {
                    rigsync::keep_picks(&mut self.selected, d);
                }
                if note.is_some() {
                    self.note = note;
                }
                self.diff = Some(diff);
                cx.notify();
            }
        }
        let more = self.holding() || self.diff_next.is_some() || self.comparing;
        if !more {
            self._ticker = None;
        }
        more
    }

    /// Picked rows the filters show: a pick the filters hide does nothing.
    fn selected_rows(&self, cx: &App) -> Vec<DiffEntry> {
        self.visible(cx)
            .into_iter()
            .filter(|e| self.selected.contains(&row_key(e)))
            .cloned()
            .collect()
    }

    fn confirm_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((server, inst)) = self.pair(cx) else {
            return;
        };
        confirm_update_server(&self.store, server, inst, window, cx);
    }

    /// "Never sync" asks first: the picked mods go on the list that leaves
    /// them out of syncing with this server (or every one, if ticked), until
    /// they're allowed again (the footer under the list, or the mod's card).
    fn confirm_hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.selected_rows(cx).iter().filter_map(rigsync::blacklist_key).collect();
        if keys.is_empty() {
            return;
        }
        let Some(server) = self.pair(cx).map(|(s, _)| s) else { return };
        let n = keys.len();
        let view = cx.entity();
        // Ticked: on every server, not only this one.
        let everywhere = Rc::new(Cell::new(false));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, keys, all, root) = (view.clone(), keys.clone(), everywhere.clone(), server.root.clone());
            let ticked = everywhere.clone();
            alert
                .title(format!("Never sync {n} mod{}?", if n == 1 { "" } else { "s" }))
                .description(
                    v_flex()
                        .gap_3()
                        .child(format!(
                            "{} left out of syncing with {} and out of the counts. Nothing is deleted or changed on the server. \
                             You can allow {} again from the \"Never sync\" line under the list, or from a mod's card.",
                            if n == 1 { "It is" } else { "They are" },
                            server.name,
                            if n == 1 { "it" } else { "them" },
                        ))
                        .child(Checkbox::new("never-everywhere").label("Also on every other server").checked(ticked.get()).on_change(
                            move |v: &bool, window, _| {
                                ticked.set(*v);
                                window.refresh();
                            },
                        )),
                )
                .confirm()
                .ok_text("Never sync")
                .on_ok(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.selected.clear();
                        let server = (!all.get()).then_some(root.as_path());
                        this.store.update(cx, |s, cx| {
                            s.update_settings(|st| st.add_never(server, keys.clone()), cx)
                        });
                    });
                    true
                })
        });
    }

    /// A sync that removes jars from the server says so first.
    fn confirm_sync(&mut self, rows: Vec<PushRow>, n_push: usize, n_remove: usize, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let undo = if self.kept_in() == ".hopper-backups" {
            "Removed and replaced jars can be put back from History."
        } else {
            "Removed jars go to Hopper Server's trash, where you can restore them."
        };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, rows) = (view.clone(), rows.clone());
            let mods = |n: usize| if n == 1 { "mod" } else { "mods" };
            let (title, ok) = if n_push == 0 {
                (format!("Remove {n_remove} {} from the server?", mods(n_remove)), "Remove from server")
            } else {
                let n = n_push + n_remove;
                (format!("Sync {n} {} to the server?", mods(n)), "Sync")
            };
            alert
                .title(title)
                .description(if n_push == 0 {
                    undo.to_string()
                } else {
                    format!("{n_push} will be copied to the server and {n_remove} removed from it. {undo}")
                })
                .confirm()
                .ok_text(ok)
                .on_ok(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.selected.clear();
                        this.run_rows(rows.clone(), cx)
                    });
                    true
                })
        });
    }

    /// The pick key of list line `ix`: a row whose group can be picked.
    fn line_key(&self, ix: usize) -> Option<String> {
        let Some(Ok(diff)) = &self.diff else { return None };
        match self.items.get(ix)? {
            Item::Row(i) => diff.get(*i).filter(|d| Group::of(d).pickable()).map(row_key),
            _ => None,
        }
    }

    /// List line `ix`'s row button, when it can run now: the row's key, the
    /// button's words, what it does, its group and the row.
    fn line_act(&self, ix: usize) -> Option<(String, (&'static str, &'static str), RowAct, Group, DiffEntry)> {
        let Some(Ok(diff)) = &self.diff else { return None };
        let Item::Row(i) = self.items.get(ix)? else { return None };
        let d = diff.get(*i)?;
        let g = Group::of(d);
        let (words, act) = match g {
            Group::Add => (("Adding", "Added"), RowAct::Push),
            Group::Update if d.status == DiffStatus::ServerNewer => (("Replacing", "Replaced"), RowAct::Push),
            Group::Update => (("Updating", "Updated"), RowAct::Push),
            Group::TurnOn => (("Turning on", "Turned on"), RowAct::Push),
            Group::TurnOff => (("Turning off", "Turned off"), RowAct::Remove),
            Group::ServerOnly => (("Removing", "Removed"), RowAct::Remove),
            Group::KeptOff if d.client.as_ref().is_some_and(|c| c.off) => return None,
            Group::KeptOff => (("Sending", "Sent"), RowAct::Push),
            _ => return None,
        };
        let key = row_key(d);
        let blocked = self.running;
        if blocked || self.acted.contains_key(&key) || self.acting.contains_key(&key) {
            return None;
        }
        Some((key, words, act, g, d.clone()))
    }

    /// The rows a button drag crosses that have the first row's kind of
    /// button (Add, Update, Remove…).
    fn swept_acts(&self, p: &DragPick) -> Vec<(String, (&'static str, &'static str), RowAct, DiffEntry)> {
        let Some((.., g0, _)) = self.line_act(p.start) else { return Vec::new() };
        p.rows()
            .filter_map(|ix| self.line_act(ix))
            .filter(|(.., g, _)| *g == g0)
            .map(|(k, w, a, _, d)| (k, w, a, d))
            .collect()
    }

    /// A row button pressed: a drag across rows may follow.
    fn sweep_down(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(ix) = (0..self.items.len()).find(|&i| {
            matches!(self.items.get(i), Some(Item::Row(r)) if matches!(&self.diff, Some(Ok(d)) if d.get(*r).is_some_and(|d| row_key(d) == key)))
        }) else {
            return;
        };
        if self.line_act(ix).is_none() {
            return;
        }
        self.swept.clear();
        drag_pick::start(self, DragPick::sweep(ix, Sweep::Action, true), cx);
    }

    /// A tick box pressed: Shift ticks the rows from the last pressed box,
    /// else a drag starts (ticking, or unticking from a ticked box).
    fn pick_down(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) {
        let Some(ix) = (0..self.items.len()).find(|&i| self.line_key(i).as_deref() == Some(key)) else {
            return;
        };
        match self.pick_anchor.filter(|_| shift) {
            Some(a) => {
                for i in a.min(ix)..=a.max(ix) {
                    if let Some(k) = self.line_key(i) {
                        self.selected.insert(k);
                    }
                }
                self.pick.drag = None;
            }
            None => {
                let p = DragPick::new(ix, !self.selected.contains(key), self.selected.clone());
                self.selected = p.apply(|i| self.line_key(i));
                drag_pick::start(self, p, cx);
            }
        }
        self.pick_anchor = Some(ix);
        cx.notify();
    }

    /// A click on a row: ticks or unticks it (with or without Ctrl, as the
    /// tick box does); Shift ticks the rows from the last one clicked, and
    /// with Ctrl adds them to the ticks, like a file explorer.
    fn row_click(&mut self, key: &str, m: Modifiers) {
        let Some(ix) = (0..self.items.len()).find(|&i| self.line_key(i).as_deref() == Some(key)) else {
            return;
        };
        match self.pick_anchor.filter(|_| m.shift) {
            Some(a) => {
                if !(m.control || m.platform) {
                    self.selected.clear();
                }
                for i in a.min(ix)..=a.max(ix) {
                    if let Some(k) = self.line_key(i) {
                        self.selected.insert(k);
                    }
                }
            }
            None => {
                if !self.selected.remove(key) {
                    self.selected.insert(key.to_string());
                }
                self.pick_anchor = Some(ix);
            }
        }
    }

    /// Ctrl+A: every row the filters show that can be ticked.
    fn pick_all(&mut self, cx: &mut Context<Self>) {
        self.selected = (0..self.items.len()).filter_map(|i| self.line_key(i)).collect();
        cx.notify();
    }

    /// Lists the NeoForge builds for the pack's Minecraft version, once,
    /// when the server runs NeoForge.
    fn want_nf_versions(&mut self, cx: &mut Context<Self>) {
        if self.nf_loading || self.server_nf.is_none() {
            return;
        }
        let Some((_, inst)) = self.pair_header(cx) else { return };
        if self.nf_versions.as_ref().is_some_and(|(mc, _)| *mc == inst.game_version) {
            return;
        }
        self.nf_loading = true;
        let mc = inst.game_version.clone();
        cx.spawn(async move |this, cx| {
            let mc2 = mc.clone();
            let list = cx
                .background_spawn(async move {
                    hopper::cf::loader_versions(&mc2)
                        .map(|v| {
                            v.into_iter()
                                .filter_map(|l| l.name.strip_prefix("neoforge-").map(str::to_string))
                                .collect::<Vec<_>>()
                        })
                        .map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                this.nf_loading = false;
                this.nf_versions = Some((mc, list));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks, then installs NeoForge `want` on the server (mods untouched).
    fn set_loader(&mut self, want: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((server, _)) = self.pair_header(cx) else { return };
        let have = self.server_nf.clone().unwrap_or_default();
        if have == want {
            return;
        }
        let store = self.store.clone();
        let name = server.name.clone();
        let older = hopper::scan::compare_versions(&want, &have) == std::cmp::Ordering::Less;
        let place = server.place(&self.store.read(cx).settings().hopper_panels);
        let older = if older { " (an older build than the server has now)" } else { "" };
        let body = if server.remote.is_some() {
            format!(
                "Hopper Server installs NeoForge {want} in {place}{older}. Mods aren't touched, and no backup is made: Undo on the server's Version page in Hopper Server puts the old start files back."
            )
        } else {
            format!(
                "Installs NeoForge {want} in {place} and points run.bat at it{older}. Mods aren't touched. Undo it from History."
            )
        };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (store, server, want) = (store.clone(), server.clone(), want.clone());
            alert
                .title(format!("Switch {name} to NeoForge {want}?"))
                .description(body.clone())
                .confirm()
                .ok_text("Switch loader")
                .on_ok(move |_, _, cx| {
                    let s = store.read(cx);
                    let host = s.settings().server_host.clone();
                    let java = hopper::launch::installer_java(Path::new(&s.settings().launcher_dir));
                    let panel = hopper::panel::for_server(s.settings(), &server);
                    let (server, want) = (server.clone(), want.clone());
                    s.spawn_job(format!("NeoForge {want} on {}", server.name), move |job| {
                        let r = hopper::server_update::set_server_neoforge(
                            &server, &want, &host, &java, panel.as_deref(), job,
                        )?;
                        job.detail(r);
                        Ok(Msg::ServersChanged)
                    });
                    true
                })
        });
    }

    /// The loader picker's menu: the pack's build, the newest, the one on the
    /// server now, then every build for the pack's Minecraft version.
    fn loader_menu(view: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let this = view.read(cx);
        let Some((_, inst)) = this.pair_header(cx) else { return menu };
        let pack = inst.loader.strip_prefix("neoforge-").map(str::to_string);
        let have = this.server_nf.clone();
        let list = this.nf_versions.as_ref().map(|(_, l)| l.clone());
        let pick = |v: String, label: String| {
            let view = view.clone();
            let current = have.as_deref() == Some(v.as_str());
            PopupMenuItem::new(label)
                .checked(current)
                .disabled(current)
                .on_click(move |_, window, cx| {
                    let v = v.clone();
                    view.update(cx, |this, cx| this.set_loader(v, window, cx))
                })
        };
        let mut menu = menu.scrollable(true).max_h(px(440.)).label("Suggested");
        if let Some(p) = &pack {
            menu = menu.item(pick(p.clone(), format!("{p}  ·  the pack's")));
        }
        let latest = list.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| l.first().cloned());
        if let Some(l) = latest.clone().filter(|l| Some(l) != pack.as_ref()) {
            menu = menu.item(pick(l.clone(), format!("{l}  ·  newest")));
        }
        if let Some(h) = have.clone().filter(|h| Some(h) != pack.as_ref() && Some(h) != latest.as_ref()) {
            menu = menu.item(pick(h.clone(), format!("{h}  ·  on the server now")));
        }
        menu = menu.separator().label(format!("All for Minecraft {}", inst.game_version));
        match list {
            None => menu.item(PopupMenuItem::new("Loading versions…").disabled(true)),
            Some(Err(e)) => menu.item(PopupMenuItem::new(e).disabled(true)),
            Some(Ok(l)) => l.into_iter().take(80).fold(menu, |m, v| m.item(pick(v.clone(), v))),
        }
    }

    /// The server's latest TPS while it runs, when its panel reads it, and
    /// how many players are on (while it runs and the panel knows its limit).
    fn live_figures(&self, root: &Path, cx: &App) -> (Option<hopper::panel::Tps>, Option<(u32, u32)>) {
        let Some(stats) = self.control.read(cx).stats_of(root).cloned().or_else(|| self.store.read(cx).panel_stats(root).cloned()) else {
            return (None, None);
        };
        (stats.tps.filter(|_| stats.running && !stats.starting), stats.players_shown())
    }

    /// The server's state dot and word: the panel's state, else a ping,
    /// and red when its last start crashed.
    fn state(&self, cx: &App) -> (Hsla, &'static str) {
        let Some(root) = self.server.as_deref() else {
            return (cx.theme().muted_foreground, "");
        };
        let ctl = self.control.read(cx);
        let store = self.store.read(cx);
        let stats = ctl.stats_of(root).or_else(|| store.panel_stats(root));
        let pinged = store.status(root).map(|s| matches!(s, Status::Online { .. }));
        crate::server_control::state_of(stats, pinged, self.crash.is_some(), ctl.busy(), cx)
    }

    /// Start or Restart on the server's card: done at once, unless there is
    /// something to say first (mods that differ, players who are on).
    fn card_pressed(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        let ask = match action {
            PanelAction::Start => self.whole(cx).iter().any(|g| Show::Needs.has(*g)),
            _ => self.control.read(cx).question(action, cx).is_some(),
        };
        if ask {
            self.card_ask = Some(action);
            cx.notify();
        } else {
            self.control.update(cx, |c, cx| c.go(action, window, cx));
        }
    }

    /// What the card shows in place of its buttons while it asks. None once
    /// the question no longer applies (the server started, the mods match).
    fn card_question(&self, online: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let action = self.card_ask?;
        let whole = self.whole(cx);
        let count = whole.iter().filter(|g| Show::Needs.has(**g)).count();
        let remove = whole.iter().filter(|g| **g == Group::ServerOnly).count();
        let starting = action == PanelAction::Start;
        if (starting && (online || count == 0)) || (!starting && !online) {
            return None;
        }
        let text = if starting {
            format!("{} from this pack", if count == 1 { "1 mod differs".to_string() } else { format!("{count} mods differ") })
        } else {
            self.control.read(cx).question(action, cx)?
        };
        let behind = self
            .pair_header(cx)
            .is_some_and(|(_, inst)| server_flow::standing(inst.pack.as_ref(), self.pack_on.as_ref()) == Standing::Behind);
        let theme = cx.theme();
        let cancel = Button::new("card-cancel").small().ghost().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
            this.card_ask = None;
            cx.notify();
        }));
        let go = move |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            Button::new(id).small().outline().label(label).on_click(cx.listener(move |this, _, window, cx| {
                this.card_ask = None;
                this.control.update(cx, |c, cx| c.go(action, window, cx));
                cx.notify();
            }))
        };
        let body = v_flex()
            .gap_2()
            .child(div().text_sm().font_semibold().text_color(theme.warning).child(text))
            .when(starting && remove > 0 && !behind, |v| {
                let n = if remove == 1 { "1 mod".to_string() } else { format!("{remove} mods") };
                // Wraps: a caption would cut this off in the narrow card.
                let line = format!("Syncing also removes {n} only the server has.");
                v.child(div().text_xs().text_color(theme.muted_foreground).child(line))
            });
        let body = if starting {
            body.child(
                Button::new("card-sync-start")
                    .small()
                    .primary()
                    .w_full()
                    // An older server needs the whole update, which has its own screen.
                    .label(if behind { "Update the server first…" } else { "Sync, then start" })
                    .disabled(self.running)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.card_ask = None;
                        match this.pair(cx) {
                            Some((server, inst)) if !behind => start_update(&this.store, server, inst, true, cx),
                            _ => this.confirm_update(window, cx),
                        }
                        cx.notify();
                    })),
            )
            .child(h_flex().gap_2().child(go("card-start", "Start as is", cx)).child(div().flex_1()).child(cancel))
        } else {
            body.child(h_flex().gap_2().child(go("card-restart", "Restart now", cx)).child(div().flex_1()).child(cancel))
        };
        Some(body.into_any_element())
    }

    /// The Server tab's left column: the server with its state and
    /// controls, the loader, and the pack's server pack.
    fn sidebar(&self, server: &ServerInfo, inst: &Instance, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let controls = self
            .control
            .read(cx)
            .configured(cx)
            .then(|| self.control.update(cx, |c, cx| c.controls_compact(cx)));
        let online = self.online(cx);
        let (_, word) = self.state(cx);
        let (pill_color, pill) = {
            let ctl = self.control.read(cx);
            let stats = ctl.stats_of(&server.root).or_else(|| self.store.read(cx).panel_stats(&server.root));
            crate::server_control::pill_of(word, stats, ctl.busy(), ctl.configured(cx) && ctl.is_unreachable(), cx)
        };
        // A panel that can't be asked says nothing about players or TPS.
        let unreachable = pill == "Unreachable";
        let busy = self.control.read(cx).busy().is_some();
        let view = cx.entity();
        let theme = cx.theme().clone();
        let card = || {
            v_flex()
                .gap_2()
                .p_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.5))
        };

        let question = (!busy).then(|| self.card_question(online, cx)).flatten();
        // The server: its name and state, why its last start crashed, and
        // its controls.
        let reason = self.crash.as_ref().filter(|_| !online).map(|c| self.crash_line(&server.root, c, cx));
        let ping = self.store.read(cx).status(&server.root).and_then(|s| s.ms());
        let (tps, players) = self.live_figures(&server.root, cx);
        // While it runs: players, TPS and ping as three equal tiles, each
        // only when known (a panel may report no players or TPS). Ping shows
        // "—" beside others until the first answer.
        let vitals = (word == "running" && !unreachable && (ping.is_some() || tps.is_some() || players.is_some())).then(|| {
            // Narrower than the default column the three tiles can't hold
            // "100/100" or "123 ms": the figures stack as lines instead.
            let stacked = self.side_panel.layout(self.store.read(cx).settings(), window).width < 17.0;
            let mut figs: Vec<(&'static str, String, Option<gpui::Hsla>, SharedString)> = Vec::new();
            if let Some((on, max)) = players {
                figs.push(("Players", format!("{on}/{max}"), None, "Players online".into()));
            }
            if let Some(t) = tps {
                figs.push(("TPS", t.text(), Some(widgets::tps_color(&t, cx)), widgets::tps_tip(&t)));
            }
            figs.push((
                "Ping",
                ping.map_or_else(|| "—".to_string(), hopper::server::ping_text),
                None,
                "How long the server takes to answer".into(),
            ));
            if stacked {
                widgets::vital_lines(figs, cx).into_any_element()
            } else {
                h_flex()
                    .w_full()
                    .gap_2()
                    .children(figs.into_iter().map(|(label, value, color, tip)| {
                        widgets::vital_tile(format!("vital-{label}"), label, value, color, tip, cx)
                    }))
                    .into_any_element()
            }
        });
        // Down and under Hopper's control: say what Start brings back.
        let down_note = (pill == "Stopped" && controls.is_some() && self.control.read(cx).stats_of(&server.root).is_some())
            // Wraps instead of clipping: at the narrowest column it takes two lines.
            .then(|| div().text_xs().text_color(theme.muted_foreground).child("Start it to see players, TPS and ping."));
        let server_card = card()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(widgets::status_dot(pill_color))
                    // The name gives way first; the state pill keeps its words.
                    .child(div().flex_1().min_w_0().font_semibold().truncate().child(server.name.clone()))
                    // The last crash is still being read (it comes after the
                    // list), or an action is under way: said in place, beside
                    // the pill, so nothing moves.
                    // An hourglass, not a spinner: an animation redraws the
                    // whole Servers page every frame while it shows.
                    .when(self.checking_crash || busy, |r| r.child(Icon::new(IconName::Hourglass).xsmall().text_color(cx.theme().muted_foreground)))
                    .when(!pill.is_empty(), |r| r.child(widgets::chip(pill_color).child(pill))),
            )
            .children(vitals)
            .children(down_note)
            .when_some(reason, |c, r| c.child(div().text_xs().text_color(theme.danger).child(r)))
            .map(|c| match question {
                Some(q) => c.child(q),
                None => c.children(controls),
            });

        // The loader: a fix when it differs from the pack, else a quiet line.
        let pack_nf = inst.loader.strip_prefix("neoforge-").map(str::to_string);
        let blocked = online || self.running;
        let why_blocked = if online { "Stop the server first" } else { "Wait for the sync to finish" };
        let picker = |b: Button| {
            let view = view.clone();
            b.disabled(blocked)
                .when(blocked, |b| b.tooltip(why_blocked))
                .dropdown_menu(move |menu, _, cx| Self::loader_menu(&view, menu, cx))
                .into_any_element()
        };
        let loader = match (&pack_nf, &self.server_nf) {
            (Some(p), Some(sv)) if p != sv => {
                let p2 = p.clone();
                let kv = |k: &'static str, v: String, c: Hsla| {
                    h_flex()
                        .text_xs()
                        .child(div().flex_1().text_color(theme.muted_foreground).child(k))
                        .child(div().text_color(c).child(v))
                };
                Some(
                    card()
                        .border_color(theme.warning.opacity(0.45))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .font_semibold()
                                .text_color(theme.warning)
                                .child(Icon::new(IconName::TriangleAlert).xsmall())
                                .child("LOADER DIFFERS"),
                        )
                        .child(kv("Server", format!("NeoForge {sv}"), theme.foreground))
                        .child(kv("Pack", format!("NeoForge {p}"), theme.primary))
                        .child(
                            h_flex()
                                .w_full()
                                .child(
                                    widgets::split_lead(
                                        Button::new("nf-match")
                                            .outline()
                                            .small()
                                            .flex_1()
                                            .icon(IconName::RefreshCw)
                                            .label(format!("Match pack · {p}"))
                                            .disabled(blocked)
                                            .tooltip(if blocked {
                                                why_blocked.to_string()
                                            } else {
                                                format!("Install NeoForge {p} on the server. Mods aren't touched.")
                                            })
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                this.set_loader(p2.clone(), w, cx)
                                            })),
                                    ),
                                )
                                .child(picker(
                                    Button::new("nf-pick")
                                        .outline()
                                        .small()
                                        .icon(IconName::ChevronDown)
                                        .rounded_tl(px(0.))
                                        .rounded_bl(px(0.))
                                        .border_l_0(),

                                )),
                        )
                        .into_any_element(),
                )
            }
            (_, Some(sv)) => Some(
                card()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(Icon::new(IconName::CircleCheck).small().text_color(theme.success))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().child(format!("NeoForge {sv}")))
                                    .child(
                                        widgets::caption(
                                            if pack_nf.is_some() { "Same as the pack" } else { "On the server" },
                                            cx,
                                        )
                                        .text_xs(),
                                    ),
                            )
                            .child(picker(
                                Button::new("nf-change").ghost().xsmall().label("Change").icon(IconName::ChevronDown),
                            )),
                    )
                    .into_any_element(),
            ),
            _ => None,
        };

        // The pack author's server pack: what it lists, and taking its mods
        // and configs.
        let cf_pack = inst
            .pack
            .as_ref()
            .is_some_and(|p| p.project_id != 0 && !hopper::modrinth::is_mr(p.project_id));
        let pack_line = match self.note.as_ref().map(|a| (a.server_pack_jars, &a.note)) {
            Some((Some(n), _)) => Some(format!("Lists {}", hopper::words::count(n, "mod"))),
            Some((None, Some(note))) => Some(note.clone()),
            _ => None,
        };
        // The server pack the server came from: its version, and whether
        // the pack has moved on since.
        let marker = self.pack_marker.clone().filter(|m| !m.server_pack.is_empty());
        let standing = server_flow::standing(inst.pack.as_ref(), self.pack_on.as_ref());
        let behind = standing == Standing::Behind;
        let pack_version = inst.pack.as_ref().map(|p| p.version.clone()).unwrap_or_default();
        let version_line = marker.as_ref().map(|m| {
            let label = hopper::instance_ops::pack_version_label(&m.server_pack);
            let label = if label.is_empty() { m.server_pack.clone() } else { label };
            let (server, inst) = (server.clone(), inst.clone());
            let fg = theme.foreground;
            v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .id("server-pack-version")
                        .gap_1p5()
                        .text_sm()
                        .clickable(cx)
                        .hover(move |s| s.text_color(fg))
                        .child(Icon::new(IconName::Tag).xsmall().text_color(theme.muted_foreground))
                        .child(div().font_semibold().child(label))
                        .child(widgets::caption(m.server_pack.clone(), cx).text_xs().truncate())
                        .tooltip(|w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Server pack versions: pick one and see what changes").build(w, cx)
                        })
                        .on_click(cx.listener(move |this, _, w, cx| {
                            crate::pack_update::open_server(this.store.clone(), server.clone(), inst.clone(), w, cx)
                        })),
                )
                .child(match standing {
                    Standing::Behind => widgets::caption(format!("The pack is on {pack_version}: the server is behind."), cx)
                        .text_xs()
                        .text_color(theme.warning),
                    Standing::Ahead => widgets::caption(format!("The pack is on {pack_version}: the server is newer."), cx).text_xs(),
                    Standing::Same => widgets::caption("The same version as the pack.", cx).text_xs(),
                    Standing::Unknown => widgets::caption("Another pack than this one.", cx).text_xs(),
                })
        });
        // The update dialog closes on Update; the button follows the update.
        let pack_job = self.store.read(cx).pack_job(&server.root);
        let pack_btn = cf_pack.then(|| {
            if let Some((doing, j)) = &pack_job {
                let line = crate::library::pack_job_line(doing, j);
                let b = Button::new("server-pack-update").small().w_full().icon(IconName::Package).label(line.clone());
                return widgets::busy_button(b, j.progress, cx).tooltip(format!("{line}. Tasks has the details"));
            }
            let (server, inst) = (server.clone(), inst.clone());
            Button::new("server-pack-update")
                .map(|b| if behind { b.primary() } else { b.outline() })
                .small()
                .w_full()
                .icon(IconName::Package)
                .label(if behind && !pack_version.is_empty() {
                    format!("Update to {pack_version}")
                } else {
                    "Update from server pack".to_string()
                })
                .tooltip("Uses the pack author's official server pack: its mods and config files. Shows what changes first, like a pack update.")
                .disabled(online || self.running)
                .on_click(cx.listener(move |this, _, w, cx| {
                    let open = if behind { crate::pack_update::open_behind } else { crate::pack_update::open_server };
                    open(this.store.clone(), server.clone(), inst.clone(), w, cx)
                }))
        });
        let pack_card = (pack_line.is_some() || pack_btn.is_some()).then(|| {
            card()
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .font_semibold()
                        .child(Icon::new(IconName::Package).small().text_color(theme.muted_foreground))
                        .child("Server pack"),
                )
                .children(version_line)
                // No record yet: Hopper writes one when it builds or updates
                // the server from a server pack.
                .when(marker.is_none() && cf_pack, |c| {
                    c.child(widgets::caption("Version not known yet: shown once it's updated from a server pack here.", cx).text_xs())
                })
                .when_some(pack_line, |c, t| c.child(widgets::caption(t, cx).text_xs()))
                .children(pack_btn)
        });

        let border = theme.border;
        let content = v_flex()
            .id("sync-side")
            .size_full()
            .gap_3()
            .p_4()
            .overflow_y_scroll()
            .child(server_card)
            .children(loader)
            .children(pack_card);
        widgets::side_panel("sync-side-resize", &self.side_panel, |p| &mut p.side_panel, &self.store, content, window, cx)
            .border_r_1()
            .border_color(border)
            .into_any_element()
    }

    // ---- rendering -----------------------------------------------------

    fn header(
        &self,
        server: &ServerInfo,
        inst: &Instance,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // Quick start / stop when a panel is set up; Servers sets one up.
        let in_server_page = self.in_server_page;
        let lv = self.head_fit.level();
        let controls = (!in_server_page && self.control.read(cx).configured(cx))
            .then(|| self.control.update(cx, |c, cx| c.controls(cx)));
        // The server's page has start / stop above: the pack is what to pick.
        let repair = in_server_page.then(|| {
            div()
                .w(rems(if lv >= 2 { 10. } else { 14. }))
                .child(self.pair_picker(&server.root, inst.name.clone(), Some(&inst.root), cx))
        });
        let in_instance = self.in_instance;
        let store = self.store.read(cx);
        let theme = cx.theme();
        let icon = inst
            .icon
            .as_deref()
            .and_then(|u| store.image(u))
            .map(Path::to_path_buf);
        let online = self.online(cx);
        let pack_nf = inst.loader.strip_prefix("neoforge-").map(str::to_string);
        let nf_mismatch = match (&pack_nf, &self.server_nf) {
            (Some(p), Some(sv)) if p != sv => Some(format!("Server NeoForge {sv}, pack {p}")),
            _ => None,
        };
        // The pairing's facts as chips on the title row (loader, server
        // pack), not lines of their own: the list keeps the room.
        let mut chips: Vec<AnyElement> = Vec::new();
        match (&nf_mismatch, &pack_nf, &self.server_nf) {
            (Some(t), _, _) => chips.push(
                widgets::chip(theme.warning)
                    .child(h_flex().gap_1().child(Icon::new(IconName::TriangleAlert).xsmall()).child(t.clone()))
                    .into_any_element(),
            ),
            (None, Some(p), Some(_)) => chips.push(
                widgets::chip(theme.success)
                    .child(h_flex().gap_1().child(Icon::new(IconName::CircleCheck).xsmall()).child(format!("NeoForge {p} on both")))
                    .into_any_element(),
            ),
            _ => {}
        }
        match self.note.as_ref().map(|a| (a.server_pack_jars, &a.note, a.flagged)) {
            Some((Some(n), _, _)) => chips.push(
                widgets::chip(theme.muted_foreground)
                    .child(format!("Server pack lists {}", hopper::words::count(n, "mod")))
                    .into_any_element(),
            ),
            Some((None, Some(note), f)) => {
                chips.push(widgets::caption(format!("{note} {} flagged.", hopper::words::count(f, "mod")), cx).truncate().into_any_element())
            }
            _ => {}
        }
        let title = h_flex()
            .flex_none()
            .max_w(rems(30.))
            .min_w_0()
            .gap_2()
            .text_lg()
            .font_semibold()
            .when(in_server_page, |r| {
                r.child(div().text_sm().font_normal().text_color(theme.muted_foreground).child("Paired with"))
                    .children(repair)
            })
            .when(!in_instance && !in_server_page, |r| {
                r.child(div().truncate().child(inst.name.clone())).child(
                    Icon::new(IconName::ArrowRight)
                        .small()
                        .text_color(theme.muted_foreground),
                )
            })
            .when(in_instance, |r| {
                r.child(Icon::new(IconName::Server).text_color(theme.muted_foreground))
            })
            .when(!in_server_page, |r| r.child(div().truncate().child(server.name.clone())));
        let key = widgets::fit_key([inst.name.as_str(), server.name.as_str(), &chips.len().to_string()]);
        let row = h_flex()
                    .w_full()
                    .gap_3()
                    .when(!in_instance, |r| r.child(widgets::thumb(icon.as_deref(), rems(if in_server_page { 2. } else { 2.5 }), cx)))
                    .child(title)
                    // No width of its own: the chips take what's left and
                    // ellipsize, so they never make the row step down.
                    .child(h_flex().w_0().flex_1().min_w_0().gap_1p5().overflow_hidden().children(chips))
                    .children(controls)
                    .when(
                        inst.pack
                            .as_ref()
                            .is_some_and(|p| p.project_id != 0 && !hopper::modrinth::is_mr(p.project_id)),
                        |r| {
                            let (server, inst) = (server.clone(), inst.clone());
                            r.child(
                                Button::new("server-pack-update")
                                    .outline()
                                    .small()
                                    .icon(IconName::Package)
                                    .map(|b| match lv {
                                        0 => b.label("Update from server pack"),
                                        1 => b.label("Server pack"),
                                        _ => b,
                                    })
                                    .tooltip("Uses the pack author's official server pack: its mods and config files. Shows what changes first, like a pack update.")
                                    .disabled(online || self.running)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        crate::pack_update::open_server(
                                            this.store.clone(),
                                            server.clone(),
                                            inst.clone(),
                                            w,
                                            cx,
                                        )
                                    })),
                            )
                        },
                    )
                    // Sync is the filter row's button, as on the instance's Server tab.
                    .child(
                        Button::new("rescan")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .tooltip("Compare again")
                            .disabled(self.running || self.comparing)
                            .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
                    );
        v_flex()
            .gap_2()
            .child(self.head_fit.wrap("sync-head-fit", row, HEAD_FIT_MAX, key, cx.entity_id()))
    }

    /// Opens the Configs section on the files a drift group lists.
    fn review_drift(&mut self, folder: &str, filter: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.section = Section::Configs;
        self.configs.update(cx, |c, cx| c.focus(folder, filter, window, cx));
        cx.notify();
    }

    /// The server didn't follow the pack's last update, or took it without
    /// the player's own changes: what is missing, and the way to it.
    fn version_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (server, inst) = self.pair(cx)?;
        let name = server.name.clone();
        let standing = server_flow::standing(inst.pack.as_ref(), self.pack_on.as_ref());
        if self.store.read(cx).pack_job(&server.root).is_some() || hopper::remotefs::mirror_of(&server.root).is_some() {
            return None;
        }
        let (title, body, label) = match standing {
            Standing::Behind => {
                let pack = inst.pack.as_ref().map(server_flow::pack_label).unwrap_or_default();
                let on = self.pack_on.as_ref().map(|o| o.label.clone()).filter(|l| !l.is_empty());
                let sent = match &self.diff {
                    Some(Ok(_)) if self.whole(cx).iter().any(|g| Show::Needs.has(*g)) => " Nothing was sent yet.",
                    Some(Ok(_)) => " Its mods are on the server, the rest isn't.",
                    _ => "",
                };
                let body = format!("Your pack moved to {pack}.{sent}");
                (on.map_or(format!("{name} is on an older version"), |v| format!("{name} is still on {v}")), body, "Review server update")
            }
            Standing::Same if self.left_out => {
                (format!("{name} doesn't have all your changes"), "Its last update left some of your settings or mods out.".to_string(), "Sync my changes")
            }
            _ => return None,
        };
        let behind = standing == Standing::Behind;
        let warning = cx.theme().warning;
        Some(
            widgets::notice_bar(warning, IconName::Package, cx)
                .flex_wrap()
                .child(widgets::notice_text(
                    v_flex().child(div().font_semibold().child(title)).child(widgets::fine_print(body, cx)),
                ))
                .child(
                    Button::new("version-notice-go").small().outline().flex_none().label(label).on_click(cx.listener(move |this, _, window, cx| {
                        let open = if behind { crate::pack_update::open_behind } else { crate::pack_update::open_left };
                        open(this.store.clone(), server.clone(), inst.clone(), window, cx)
                    })),
                )
                .into_any_element(),
        )
    }

    /// The drift notice's key: closing it hides it until something else changes.
    fn drift_key(&self, d: &hopper::configdiff::Drift) -> String {
        let place = self.server.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        hopper::settings::notice_key(&place, "drift", &format!("{:016x}", d.signature()))
    }

    /// "Also differs" folded to a chip beside the section tabs; clicking it
    /// opens the full notice under them (see [`Self::drift_banner`]).
    fn drift_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.drift.as_ref().filter(|d| !d.is_empty())?;
        if self.section != Section::Mods || self.drift_open || self.store.read(cx).notice_hidden(&self.drift_key(d)) {
            return None;
        }
        let warn = cx.theme().warning;
        Some(
            widgets::clickable(
                h_flex()
                    .id("drift-chip")
                    .flex_none()
                    .gap_1p5()
                    .px_2()
                    .map(widgets::chip_pad)
                    .rounded(crate::theme::radius_sm())
                    .bg(warn.opacity(widgets::alpha::TINT))
                    .text_xs()
                    .font_semibold()
                    .text_color(crate::theme::chip_ink(warn))
                    .child(Icon::new(IconName::TriangleAlert).xsmall())
                    .child(format!("Also differs: {}", d.summary()))
                    .child(Icon::new(IconName::ChevronRight).xsmall()),
                cx,
            )
            .hover(move |s| s.bg(warn.opacity(widgets::alpha::TINT * 2.)))
            .tooltip(|w, cx| {
                gpui_kit::component::tooltip::Tooltip::new(
                    "Pack and server updates don't always bring these along. Click to see what differs.",
                )
                .build(w, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.drift_open = true;
                cx.notify();
            }))
            .into_any_element(),
        )
    }

    /// Pack and server updates often leave global datapacks and the configs
    /// of new mods behind: which differ from the pack, each a click from
    /// its files in Configs.
    fn drift_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use hopper::configdiff::{DriftGroup, FileStatus};
        let d = self.drift.as_ref().filter(|d| !d.is_empty())?;
        // Closed, it's the chip beside the section tabs.
        if self.section != Section::Mods || !self.drift_open {
            return None;
        }
        let key = self.drift_key(d);
        let theme = cx.theme().clone();
        let counts = |g: &DriftGroup| {
            let mut v = Vec::new();
            for (s, w) in [
                (FileStatus::OnlyClient, "missing on the server"),
                (FileStatus::Modified, "changed"),
                (FileStatus::OnlyServer, "only on the server"),
            ] {
                let n = g.count(s);
                if n > 0 {
                    v.push(format!("{n} {w}"));
                }
            }
            v.join(" · ")
        };
        let row = |ix: usize, g: &DriftGroup, data: bool, cx: &mut Context<Self>| {
            let (folder, filter) = (g.folder.clone(), g.filter.clone());
            h_flex()
                .gap_3()
                .child(
                    Icon::new(if data { IconName::Package } else { IconName::Settings })
                        .xsmall()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().text_sm().font_semibold().truncate().max_w(rems(22.)).child(g.label.clone()))
                .child(widgets::caption(counts(g), cx).flex_1().min_w_0())
                .child(
                    Button::new(ElementId::Name(format!("drift-review:{ix}").into()))
                        .xsmall()
                        .outline()
                        .label("Review")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.review_drift(&folder, &filter, window, cx)
                        })),
                )
        };
        const SHOWN: usize = 8;
        let groups: Vec<(&DriftGroup, bool)> = d
            .data
            .iter()
            .map(|g| (g, true))
            .chain(d.mods.iter().map(|g| (g, false)))
            .collect();
        let more = groups.len().saturating_sub(SHOWN);
        let rows: Vec<AnyElement> = if self.drift_open {
            groups
                .iter()
                .take(SHOWN)
                .enumerate()
                .map(|(i, (g, data))| row(i, g, *data, cx).into_any_element())
                .collect()
        } else {
            Vec::new()
        };
        let open = self.drift_open;
        // The first group's folder, unfiltered: the rest are a tab away.
        let first = groups.first().map(|(g, _)| g.folder.clone());
        // One line (a tint like the mock's), its groups below when opened.
        let body = v_flex()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.warning.opacity(0.45))
                .bg(theme.warning.opacity(0.05))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .id("drift-toggle")
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .clickable(cx)
                                .text_color(theme.warning)
                                .font_semibold()
                                .child(
                                    Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                                        .small(),
                                )
                                .child(Icon::new(IconName::TriangleAlert).small())
                                .child(
                                    div()
                                        .truncate()
                                        .child(format!("Also differs: {}", d.summary())),
                                )
                                // The why, which used to be a paragraph.
                                .tooltip(|w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(
                                        "Pack and server updates don't always bring these along. Check global datapacks \
                                         and server scripts after every update, and the configs of mods new to the pack.",
                                    )
                                    .build(w, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.drift_open = !this.drift_open;
                                    cx.notify();
                                })),
                        )
                        .when_some(first, |r, folder| {
                            r.child(
                                Button::new("drift-review-all")
                                    .xsmall()
                                    .outline()
                                    .label("Review in Configs")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.review_drift(&folder, "", window, cx)
                                    })),
                            )
                        }),
                )
                .children(rows)
                .when(open && more > 0, |r| {
                    r.child(widgets::caption(format!("And {more} more in Configs."), cx))
                });
        widgets::closable_notice(body, key, widgets::Closed::Gone, "", theme.warning, &self.store, cx)
    }

    fn group_color(g: Group, cx: &App) -> Hsla {
        let theme = cx.theme();
        match g {
            Group::Add => theme.primary,
            Group::Update => theme.info,
            Group::TurnOn => theme.primary,
            Group::TurnOff => theme.warning,
            Group::ServerOnly => theme.danger,
            Group::ServerSide => theme.muted_foreground,
            Group::KeptOff => theme.warning,
            Group::InSync => theme.success,
        }
    }

    /// Search; the counts as one filter (Needs action · Kept off · In sync
    /// · All); side and source as two small menus; and, in an instance, the
    /// one filled button: Sync N to server.
    fn toolbar(&self, rem: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const ENVS: [(EnvFilter, &str); 4] = [
            (EnvFilter::Any, "Any side"),
            (EnvFilter::Client, "Client only"),
            (EnvFilter::Both, "Client + server"),
            (EnvFilter::Server, "Server only"),
        ];
        const SOURCES: [(SourceFilter, &str); 2] =
            [(SourceFilter::Any, "Pack + your mods"), (SourceFilter::Added, "Your mods")];
        let env_ix = ENVS.iter().position(|(e, _)| *e == self.filters.env).unwrap_or(0);
        let src_ix = SOURCES
            .iter()
            .position(|(s, _)| *s == self.filters.source)
            .unwrap_or(0);
        let n_sel = self.selected_rows(cx).len();
        // How far the row has given way to a narrow page (BAR_FIT_MAX).
        let lv = self.bar_fit.level();
        // Counts go by the search and the side and source menus.
        let groups: Vec<Group> = self.counted(cx).into_iter().map(Group::of).collect();
        let shown = self.shown(cx);
        // Empty choices hide, except the one picked.
        let choices: Vec<(Show, usize)> = Show::ALL
            .into_iter()
            .map(|s| (s, groups.iter().filter(|g| s.has(**g)).count()))
            .filter(|(s, n)| *n > 0 || *s == shown)
            .collect();
        let show_ix = choices.iter().position(|(s, _)| *s == shown).unwrap_or(0);
        let picks: Vec<Show> = choices.iter().map(|(s, _)| *s).collect();
        let view = cx.entity();
        let (v1, v2) = (view.clone(), view.clone());
        let pick_env: std::rc::Rc<dyn Fn(usize, &mut Window, &mut App)> = std::rc::Rc::new(move |ix, _, cx| {
            v1.update(cx, |this, cx| {
                this.filters.env = ENVS[ix].0;
                cx.notify();
            })
        });
        let pick_src: std::rc::Rc<dyn Fn(usize, &mut Window, &mut App)> = std::rc::Rc::new(move |ix, _, cx| {
            v2.update(cx, |this, cx| {
                this.filters.source = SOURCES[ix].0;
                cx.notify();
            })
        });
        let envs: Vec<&'static str> = ENVS.iter().map(|(_, l)| *l).collect();
        let srcs: Vec<&'static str> = SOURCES.iter().map(|(_, l)| *l).collect();
        let filters = if lv >= 5 {
            widgets::filters_menu("sync-filters", vec![
                widgets::FilterGroup { name: "Side", options: envs, picked: env_ix, on_pick: pick_env },
                widgets::FilterGroup { name: "Source", options: srcs, picked: src_ix, on_pick: pick_src },
            ])
            .into_any_element()
        } else {
            h_flex()
                .gap_2()
                .child(widgets::filter_menu("sync-env", "Side", envs, env_ix, pick_env))
                .child(widgets::filter_menu("sync-source", "Source", srcs, src_ix, pick_src))
                .into_any_element()
        };
        // What Sync changes: the whole comparison, whatever the filters.
        let whole = self.whole(cx);
        let to_change = whole.iter().filter(|g| Show::Needs.has(**g)).count();
        let to_remove = whole.iter().filter(|g| **g == Group::ServerOnly).count();
        let to_off = whole.iter().filter(|g| **g == Group::TurnOff).count();
        let to_on = whole.iter().filter(|g| **g == Group::TurnOn).count();
        // Installing the pack's NeoForge is part of it too: say "Sync" then.
        let nf_differs = self.pair_header(cx).is_some_and(|(_, inst)| {
            matches!((inst.loader.strip_prefix("neoforge-"), &self.server_nf), (Some(p), Some(sv)) if p != sv)
        });
        // Mods can go while it runs (they load on its restart); a NeoForge
        // install can't: the running server holds its files.
        let held = self.online(cx) && nf_differs;
        let sync = Some(()).map(|_| {
            let label = match rigsync::sync_label(to_change - to_remove, to_remove) {
                Some(_) if !nf_differs && to_off == to_change => format!("Turn off {to_off} on server"),
                Some(_) if !nf_differs && to_on == to_change => format!("Turn on {to_on} on server"),
                Some(l) if !nf_differs => l,
                _ if to_change > 0 => format!("Sync {to_change} {}", if to_change == 1 { "mod" } else { "mods" }),
                _ => "Sync mods".to_string(),
            };
            let syncing = self.syncing(cx);
            let count = self.push.as_ref().map(Push::count).filter(|(_, n)| *n > 0);
            let button = Button::new("update-server")
                .small()
                .icon(IconName::ServerCog);
            if syncing {
                let how = count.map(|(through, n)| format!("{through}/{n}"));
                let label = match (&how, lv >= 2) {
                    (Some(how), true) => how.clone(),
                    (Some(how), false) => format!("Syncing {how}"),
                    (None, true) => "…".to_string(),
                    (None, false) => "Syncing…".to_string(),
                };
                let p = count.map(|(through, n)| through as f32 / n as f32);
                return widgets::busy_button(button.label(label).tooltip("Sending to the server"), p, cx);
            }
            button
                // Narrow: the icon and how many; the tooltip still says what.
                .label(if lv >= 2 { if to_change > 0 { to_change.to_string() } else { String::new() } } else { label })
                // Picked rows have their own filled button below.
                .map(|b| if to_change > 0 && n_sel == 0 { b.primary() } else { b.outline() })
                .tooltip(if held {
                    SharedString::from("Stop the server first: it needs the pack's NeoForge, which can't be installed while it runs.")
                } else {
                    SharedString::from(format!("Makes the server's mods match this instance (leaving client-only ones out), and installs the pack's NeoForge on it if needed. Asks first; replaced files go to {}.", self.kept_in()))
                })
                // A row on its way would be sent twice.
                .disabled(held || !self.acting.is_empty())
                .on_click(cx.listener(|this, _, w, cx| this.confirm_update(w, cx)))
        });
        let key = widgets::fit_key([format!("{:?} {n_sel} {to_change}", picks.iter().map(|s| s.label()).collect::<Vec<_>>()).as_str()]);
        let show_menu = (lv >= 3).then(|| {
            let (view, picks) = (view.clone(), picks.clone());
            div()
                .flex_none()
                .w(rems(match lv {
                    ..=4 => 10.,
                    5 => 8.,
                    _ => 7.,
                }))
                .child(widgets::picker(
                    "sync-show-menu",
                    choices.get(show_ix).map(|(s, n)| format!("{} {n}", s.label())).unwrap_or_default(),
                    choices.iter().enumerate().map(|(i, (s, n))| (format!("{} {n}", s.label()), i == show_ix)).collect(),
                    rem,
                    std::rc::Rc::new(move |ix, _, cx| {
                        let Some(s) = picks.get(ix).copied() else { return };
                        view.update(cx, |this, cx| {
                            this.show = Some(s);
                            if s != Show::All {
                                this.open.extend(Group::ALL.into_iter().filter(|g| s.has(*g)));
                            }
                            this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                            cx.notify();
                        })
                    }),
                ))
        });
        let row = h_flex()
            .w_full()
            .gap_2()
            .child(
                div().flex_none().w(rems(match lv {
                    0 => 12.,
                    1..=3 => 9.,
                    4 | 5 => 6.5,
                    _ => 4.5,
                })).child(
                    widgets::search_input(&self.search)
                        .small()
                        .prefix(Icon::new(IconName::Search).small())
                        .cleanable(true),
                ),
            )
            .children(show_menu)
            .when(lv < 3, |r| r.child(
                widgets::Segmented::new("sync-show")
                    .selected_index(show_ix)
                    .children(choices.iter().map(|(s, n)| widgets::SegItem::new().label(format!("{} {n}", s.label()))))
                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(s) = picks.get(*ix) {
                            this.show = Some(*s);
                            // A pick shows its rows, not folded headers.
                            if *s != Show::All {
                                this.open.extend(Group::ALL.into_iter().filter(|g| s.has(*g)));
                            }
                            this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                        }
                        cx.notify();
                    })),
            ))
            .child(filters)
            .child(div().flex_1())
            .when(n_sel > 0, |r| {
                r.child(
                    Button::new("sel-clear")
                        .xsmall()
                        .ghost()
                        .label("Clear selection")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.selected.clear();
                            cx.notify();
                        })),
                )
            })
            // Beside the instance's Server tab the page has no header row to
            // hold it (a pairing page's header has its own): the comparison's
            // own refresh sits next to the button that applies it.
            .when(self.in_instance, |r| {
                r.child(
                    Button::new("rescan")
                        .ghost()
                        .small()
                        .icon(IconName::RefreshCw)
                        .tooltip("Compare again")
                        .loading(self.comparing)
                        .disabled(self.running || self.comparing)
                        .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
                )
            })
            .children(sync);
        // One line at any width: the row gives way step by step (see
        // BAR_FIT_MAX) instead of wrapping under itself.
        self.bar_fit.wrap("sync-bar-fit", row, BAR_FIT_MAX, key, cx.entity_id())
    }

    /// "Server → Pack" over the version column, lined up with the rows.
    fn column_header(&self, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        h_flex()
            .w_full()
            .px_3()
            .gap_3()
            .pb_1()
            .text_xs()
            .font_semibold()
            .text_color(theme.muted_foreground)
            .border_b_1()
            .border_color(theme.border.opacity(0.4))
            .child(div().w_6().flex_none())
            .child(div().w(rems(2.)).flex_none())
            .child(div().flex_1().min_w(rems(NAME_MIN)).child("Mod"))
            .when_some(self.fit.tags, |r, w| r.child(div().w(rems(w)).flex_none()))
            .child(div().w(rems(self.fit.version)).flex_none().truncate().child("Server → Pack"))
            .child(div().w(rems(self.fit.action)).flex_none())
    }

    /// What Apply will do, and the buttons for the picked rows.
    fn footer(&self, server: &ServerInfo, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picked = self.selected_rows(cx);
        let Some((srv, inst)) = self.pair_header(cx) else {
            return div().into_any_element();
        };
        let ops = rigsync::apply_ops(&picked, &inst, &srv);
        let count = |g: Group, s: Option<DiffStatus>| {
            picked
                .iter()
                .filter(|d| Group::of(d) == g && s.is_none_or(|s| d.status == s))
                .count()
        };
        let blocked = self.syncing(cx);
        let n_sel = picked.len();
        let n_remove = count(Group::ServerOnly, None);
        let (n_add, n_update) = (count(Group::Add, None) + count(Group::KeptOff, None), count(Group::Update, None));
        // Turning a jar off or on counts with the changes, not the removals.
        let n_off = count(Group::TurnOff, None) + count(Group::TurnOn, None);
        let n_push = n_add + n_update + n_off;
        let parts = action_line(picked.iter());
        let todo = action_line(self.visible(cx).into_iter());
        let theme = cx.theme();
        let pushing = self.push.as_ref().map(Push::count);
        let text = if let Some((through, n)) = pushing {
            let line = self.push.as_ref().map(|p| p.drawn_line.clone()).unwrap_or_default();
            match (line.is_empty(), n) {
                (true, 0) => "Comparing with the server…".to_string(),
                (true, _) => format!("{through} of {n} mods done"),
                (false, 0) => line,
                (false, _) => format!("{line} · {through} of {n} mods done"),
            }
        } else if !parts.is_empty() {
            format!("{parts} on {}", server.name)
        } else if !todo.is_empty() {
            format!("{todo} · tick mods to choose")
        } else {
            "Nothing to sync.".to_string()
        };
        h_flex()
            .gap_3()
            .px_4()
            .py_2p5()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(Icon::new(IconName::ListChecks).small().text_color(theme.muted_foreground))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .text_color(if parts.is_empty() && pushing.is_none() {
                        theme.muted_foreground
                    } else {
                        theme.foreground
                    })
                    .child(text),
            )
            // The rows say how each goes; the bar how many are through.
            .when_some(pushing.filter(|(_, n)| *n > 0), |r, (through, n)| {
                r.child(
                    div().w(rems(6.)).flex_none().child(
                        gpui_kit::component::progress::Progress::new("push-bar").xsmall().value(through as f32 * 100. / n as f32),
                    ),
                )
            })
            .when(self.running && pushing.is_none(), |r| r.child(Icon::new(IconName::Hourglass).small().text_color(cx.theme().muted_foreground)))
            .child(
                Button::new("blacklist")
                    .small()
                    .outline()
                    .label(if n_sel > 0 { format!("Never sync ({n_sel})") } else { "Never sync".to_string() })
                    .tooltip("Leave the selected mods out of syncing with every server and friend. Allow them again from the \"Never sync\" line under the list.")
                    .disabled(n_sel == 0)
                    .on_click(cx.listener(|this, _, w, cx| this.confirm_hide(w, cx))),
            )
            .child(
                Button::new("apply")
                    .small()
                    // Filled only with rows ticked: else the filter row's Sync is the one.
                    .map(|b| if n_sel > 0 { b.primary() } else { b.outline() })
                    .icon(if n_push == 0 && n_remove > 0 { IconName::Trash } else { IconName::Upload })
                    .label(if n_off > 0 && n_off == n_push && n_remove == 0 {
                        format!("Turn off {n_off} on server")
                    } else {
                        rigsync::sync_label(n_push, n_remove).unwrap_or_else(|| "Sync mods".to_string())
                    })
                    .tooltip(rigsync::sync_help(n_add, n_update, n_remove, self.kept_in()))
                    .disabled(ops.is_empty() || blocked)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let rows = PushRow::of(&picked, &inst, &srv);
                        // Removing asks first; adding and updating are backed up.
                        if n_remove > 0 {
                            this.confirm_sync(rows, n_push, n_remove, w, cx);
                        } else {
                            this.selected.clear();
                            this.run_rows(rows, cx)
                        }
                    })),
            )
            .into_any_element()
    }

    /// The rows the filters let through.
    fn visible(&self, cx: &App) -> Vec<&DiffEntry> {
        let show = self.shown(cx);
        self.counted(cx)
            .into_iter()
            .filter(|d| show.has(Group::of(d)))
            .collect()
    }

    /// The rows the search, side and source filters let through, whatever
    /// the Needs action / Kept off / … pick: what its counts count.
    fn counted(&self, cx: &App) -> Vec<&DiffEntry> {
        let Some(Ok(diff)) = &self.diff else {
            return Vec::new();
        };
        let blacklist = &self.never_list(cx);
        diff.iter()
            .filter(|d| self.filters.passes(d, blacklist))
            .collect()
    }

    /// The list: each group's header, then its rows when it's open.
    fn build_items(&mut self, cx: &App) {
        if !matches!(self.diff, Some(Ok(_))) {
            self.items.clear();
            self.never.clear();
            return;
        }
        let show = self.shown(cx);
        let Some(Ok(diff)) = &self.diff else { return };
        let blacklist = &self.never_list(cx);
        let mut by_group: Vec<(Group, Vec<usize>)> = Group::ALL.map(|g| (g, Vec::new())).into();
        for (i, d) in diff.iter().enumerate() {
            if self.filters.passes(d, blacklist) && show.has(Group::of(d)) {
                let g = Group::of(d);
                if let Some((_, v)) = by_group.iter_mut().find(|(x, _)| *x == g) {
                    v.push(i);
                }
            }
        }
        let mut items = Vec::new();
        let mut kept = 0;
        self.one_group = by_group.iter().filter(|(_, r)| !r.is_empty()).count() == 1;
        for (g, rows) in by_group {
            if rows.is_empty() {
                continue;
            }
            // Kept-off rows sit behind one footer row until asked for.
            if g == Group::KeptOff && !self.show_kept && show != Show::Kept {
                kept = rows.len();
                continue;
            }
            if g == Group::KeptOff {
                kept = rows.len();
            }
            items.push(Item::Header(g, rows.len()));
            if self.open.contains(&g) {
                items.extend(rows.into_iter().map(Item::Row));
            }
        }
        if kept > 0 && show == Show::All {
            items.push(Item::Kept(kept));
        }
        // Mods on the Never sync list are in no count and no group above, so
        // the list says they exist (whatever the filters pick) and why.
        let never = if blacklist.is_empty() { Vec::new() } else { rigsync::hidden_mods(diff, blacklist) };
        if !never.is_empty() {
            items.push(Item::Never(never.len()));
            if self.show_never {
                items.extend((0..never.len()).map(Item::NeverRow));
                items.push(Item::NeverAll);
            }
        }
        self.never = never;
        self.items = items;
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(Ok(diff)) = &self.diff else {
            return Vec::new();
        };
        let items: Vec<Item> = self.items[range.start.min(self.items.len())..range.end.min(self.items.len())].to_vec();
        let rows: Vec<(Item, Option<DiffEntry>)> = items
            .iter()
            .map(|i| match i {
                Item::Row(ix) => (*i, diff.get(*ix).cloned()),
                _ => (*i, None),
            })
            .collect();
        // Badges come from the pack's addons: read them all before drawing.
        let tags: Vec<Option<RowTags>> = {
            let store = self.store.read(cx);
            let inst = self
                .server
                .as_ref()
                .and_then(|r| store.server(r))
                .and_then(|s| store.paired(s));
            let now = hopper::time::parse_iso(&hopper::time::now_iso()).unwrap_or(0);
            rows.iter()
                .map(|(_, d)| {
                    let d = d.as_ref()?;
                    let m = d.client.as_ref().or(d.server.as_ref())?;
                    let mut t = RowTags::of(m, inst, now);
                    if d.client.is_none() {
                        (t.new, t.added) = (false, false);
                    }
                    // Proxy mods stay on the server whatever their jar says:
                    // no "Client only" badge next to "Server only".
                    if hopper::diff::known_server_only(m) {
                        t.side = Some(hopper::modsides::Side { side: "server".into(), from: hopper::modsides::From::CurseForge });
                    }
                    Some(t)
                })
                .collect()
        };
        rows.into_iter()
            .zip(tags)
            .map(|((item, d), tags)| match (item, d) {
                (Item::Header(g, n), _) => self.group_header(g, n, cx),
                (Item::Kept(n), _) => self.kept_row(n, cx),
                (Item::Never(n), _) => self.never_row(n, cx),
                (Item::NeverRow(i), _) => self.never_mod_row(i, cx),
                (Item::NeverAll, _) => self.never_all_row(cx),
                (Item::Row(_), Some(d)) => {
                    let key = row_key(&d);
                    let el = self.row(&d, tags.unwrap_or_default(), cx);
                    if self.leaving.as_ref().is_some_and(|(_, k)| k.contains(&key)) {
                        widgets::fade_out(ElementId::Name(format!("sync-leave:{key}").into()), el)
                    } else {
                        el
                    }
                }
                _ => div().into_any_element(),
            })
            .collect()
    }

    fn group_header(&self, g: Group, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let open = self.open.contains(&g);
        let keys: Vec<String> = if g.pickable() {
            self.visible(cx)
                .into_iter()
                .filter(|d| Group::of(d) == g)
                .map(row_key)
                .collect()
        } else {
            Vec::new()
        };
        let all = !keys.is_empty() && keys.iter().all(|k| self.selected.contains(k));
        let color = Self::group_color(g, cx);
        let theme = cx.theme();
        h_flex()
            .id(ElementId::Name(format!("group-{g:?}").into()))
            .clickable(cx)
            .h(rems(ROW_H))
            .w_full()
            .items_end()
            .pb_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .bg(theme.secondary)
                    .hover(|s| widgets::row_hover(s, cx))
                    .child(
                        Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(div().size_2().rounded_full().bg(color))
                    .child(div().text_sm().font_semibold().child(g.title()))
                    .when(!self.one_group, |r| {
                        r.child(div().text_sm().text_color(theme.muted_foreground).child(n.to_string()))
                    })
                    .child(
                        widgets::caption(format!("· {}", g.hint()), cx)
                            .text_xs()
                            .flex_1()
                            .min_w_0(),
                    )
                    .when(!keys.is_empty(), |r| {
                        r.child(
                            div()
                                .id(ElementId::Name(format!("all-{g:?}").into()))
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(
                                    Checkbox::new(ElementId::Name(format!("pick-all-{g:?}").into()))
                                        .label("Select all")
                                        .checked(all)
                                        .on_change(cx.listener(move |this, v: &bool, _, cx| {
                                            for k in &keys {
                                                if *v {
                                                    this.selected.insert(k.clone());
                                                } else {
                                                    this.selected.remove(k);
                                                }
                                            }
                                            cx.notify();
                                        })),
                                ),
                        )
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.open.remove(&g) {
                    this.open.insert(g);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// "N mods intentionally not synced": client-only or left out by the
    /// pack's author, folded away until asked for.
    fn kept_row(&self, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let shown = self.show_kept;
        h_flex()
            .id("kept-footer")
            .clickable(cx)
            .h(rems(ROW_H))
            .w_full()
            .items_end()
            .pb_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .hover(|s| widgets::row_hover(s, cx))
                    .child(Icon::new(IconName::EyeOff).small().text_color(theme.muted_foreground))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{n} mod{} intentionally not synced (client-only, turned off in the pack, or left out by it)",
                                if n == 1 { "" } else { "s" }
                            )),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(crate::theme::ink(theme.primary))
                            .child(if shown { "Hide" } else { "Show" }),
                    ),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_kept = !this.show_kept;
                cx.notify();
            }))
            .into_any_element()
    }

    /// "Never sync (N)": the mods on that list this comparison has, folded
    /// away until asked for. They're in no count and no group, so this line
    /// is the only place that says they're there.
    fn never_row(&self, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let shown = self.show_never;
        h_flex()
            .id("never-footer")
            .clickable(cx)
            .h(rems(ROW_H))
            .w_full()
            .items_end()
            .pb_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .hover(|s| widgets::row_hover(s, cx))
                    .child(Icon::new(IconName::EyeOff).small().text_color(theme.muted_foreground))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "Never sync ({n}): left out of the counts and of syncing with this server"
                            )),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(crate::theme::ink(theme.primary))
                            .child(if shown { "Hide" } else { "Show" }),
                    ),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_never = !this.show_never;
                cx.notify();
            }))
            .into_any_element()
    }

    /// One mod of the open Never sync footer: icon and name (opens the mod),
    /// how the two sides stand, and Allow syncing.
    fn never_mod_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(h) = self.never.get(i).cloned() else { return div().into_any_element() };
        let icon = self.store.read(cx).image(&h.icon).map(Path::to_path_buf);
        let view = cx.entity();
        let keys = h.keys.clone();
        // An entry for every server says so: allowing it there frees it everywhere.
        let everywhere = h.keys.iter().any(|k| self.store.read(cx).settings().sync_blacklist.contains(k));
        let state = if everywhere { format!("{} · left out on every server", h.state) } else { h.state.clone() };
        let theme = cx.theme();
        h_flex()
            .id(ElementId::Name(format!("never-row:{}", h.file_name).into()))
            .w_full()
            .h(rems(ROW_H))
            .px_3()
            .gap_3()
            .border_b_1()
            .border_color(theme.border.opacity(0.4))
            .hover(|s| widgets::row_hover(s, cx))
            // The tick box column's width, so names line up with the rows above.
            .child(div().w_6().flex_none())
            .child(
                v_flex()
                    .flex_1()
                    .min_w(rems(NAME_MIN))
                    .child(
                        widgets::mod_link(
                            ElementId::Name(format!("never-name:{}", h.file_name).into()),
                            h.name.clone(),
                            icon.as_deref(),
                            h.project_id,
                            move |pid, _, cx| view.update(cx, |this, cx| this.open_peek(pid, cx)),
                            cx,
                        )
                        .text_sm()
                        .font_medium()
                        // The small icon sits inside the other rows' 2rem thumb column,
                        // so the name lines up with theirs (measured on screen).
                        .ml(rems(0.75)),
                    )
                    // The state line starts under the name, as in the rows above.
                    .child(widgets::caption(state, cx).text_xs().truncate().ml(rems(2.65))),
            )
            .child(
                Button::new(ElementId::Name(format!("never-allow:{}", h.file_name).into()))
                    .small()
                    .outline()
                    .icon(IconName::Eye)
                    .label("Allow syncing")
                    .tooltip("Take this mod off the Never sync list, so it shows in the comparison and syncs again")
                    .on_click(cx.listener(move |this, _, _, cx| this.allow_syncing(keys.clone(), cx))),
            )
            .into_any_element()
    }

    /// The line closing the open Never sync footer: who the list applies to.
    fn never_all_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let keys: Vec<String> = self.never.iter().flat_map(|h| h.keys.iter().cloned()).collect();
        let n = self.never.len();
        h_flex()
            .w_full()
            .h(rems(ROW_H))
            .px_3()
            .gap_3()
            .items_center()
            .child(div().w_6().flex_none())
            .child(div().flex_1().min_w_0().child(widgets::caption(
                "Syncing with this server leaves these mods alone.",
                cx,
            ).text_xs()))
            .child(
                Button::new("never-allow-all")
                    .small()
                    .ghost()
                    .label(format!("Allow all ({n})"))
                    .tooltip("Take these mods off the Never sync list")
                    .on_click(cx.listener(move |this, _, _, cx| this.allow_syncing(keys.clone(), cx))),
            )
            .into_any_element()
    }

    /// Takes mods off the Never sync list (every entry that hid them).
    fn allow_syncing(&mut self, keys: Vec<String>, cx: &mut Context<Self>) {
        let Some(server) = self.server.clone() else { return };
        self.store.update(cx, |s, cx| s.update_settings(|st| st.allow_never(&server, &keys), cx));
        cx.notify();
    }

    fn row(&self, d: &DiffEntry, tags: RowTags, cx: &mut Context<Self>) -> AnyElement {
        let g = Group::of(d);
        let key = row_key(d);
        let id = |p: &str| ElementId::Name(format!("{p}:{key}").into());
        let Some(m) = d.client.as_ref().or(d.server.as_ref()).cloned() else {
            return div().into_any_element();
        };
        let picked = g.pickable() && self.selected.contains(&key);
        let blocked = self.running || self.push.is_some();
        let anyway = self.store.read(cx).settings().sync_anyway.clone();
        let pair = self.pair_header(cx);
        let kept = self.kept_in();
        let remove_tip = if kept == ".hopper-backups" {
            "Removes the jar (undo from History)"
        } else {
            "Moves the jar to Hopper Server's trash"
        };
        let icon = self.store.read(cx).image(&m.icon).map(Path::to_path_buf);
        let pid = d
            .client
            .as_ref()
            .map(|c| c.project_id)
            .filter(|p| *p != 0)
            .unwrap_or(m.project_id);
        // A pack's own jar has no project to act on, but opens as the mod it shows as.
        let page = if pid != 0 { pid } else { m.shown_project() };
        let linked = page != 0 && self.peek.is_some();
        // The line under the name: why it's kept off, else the file.
        let why = match g {
            Group::KeptOff => d
                .skip_reason
                .clone()
                .or_else(|| d.client.as_ref().and_then(|c| c.wont_sync.clone())),
            Group::ServerOnly if d.status == DiffStatus::ServerStale => {
                Some("An older copy left behind; the pack has this mod under a newer file".into())
            }
            Group::ServerSide => Some("Only the server needs this: it lets players join through a proxy".into()),
            Group::TurnOff => Some("Turned off in this pack; the server still loads it".into()),
            Group::TurnOn => Some("On in this pack; turned off on the server".into()),
            Group::Update if d.status == DiffStatus::ServerNewer => {
                Some("The server has a newer version than the pack".into())
            }
            Group::Update if rigsync::turns_on(d) => Some("On in this pack; the server's copy is turned off".into()),
            _ => None,
        };
        // Each side's version, under "Server → Pack" ("–": not there).
        let game = pair.as_ref().map(|(_, i)| i.game_version.as_str()).unwrap_or_default();
        let versions = |f: &dyn Fn(&str) -> String| match (g, &d.client, &d.server) {
            (Group::Update, Some(c), Some(s)) => format!("{} → {}", f(&s.version), f(&c.version)),
            (Group::Add, Some(c), _) => format!("– → {}", f(&c.version)),
            (Group::ServerOnly, _, Some(s)) => format!("{} → –", f(&s.version)),
            (Group::TurnOff, _, Some(s)) => format!("{} → off", f(&s.version)),
            (Group::TurnOn, Some(c), _) => format!("off → {}", f(&c.version)),
            _ => f(&m.version),
        };
        let version = versions(&|v| rigsync::short_version(v, game));
        let full_version = SharedString::from(versions(&|v| v.to_string()));
        // One action per row, named for what it does to the server.
        let compact = self.fit.compact;
        // A drag across row buttons: the ones letting go will press.
        let lit = self.pick.sweeping() == Some(Sweep::Action) && self.swept.contains(&key);
        let act = |key_id: &'static str,
                   label: &'static str,
                   icon: IconName,
                   words: (&'static str, &'static str),
                   a: RowAct,
                   danger: bool| {
            let (d2, pair2, key2) = (d.clone(), pair.clone(), key.clone());
            Button::new(id(key_id))
                .small()
                .when(!lit, |b| b.outline())
                .when(lit && !danger, |b| b.primary())
                .icon(icon)
                // Tight: the icon alone, its words in the tooltip.
                .map(|b| if compact { b.tooltip(label) } else { b.label(label) })
                .when(danger, |b| b.with_variant(ButtonVariant::Danger))
                .disabled(blocked)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if drag_pick::click_swallowed(this) {
                        return;
                    }
                    if let Some((s, i)) = &pair2 {
                        this.act_row(key2.clone(), words, rigsync::chip_ops(a, &d2, i, s), cx);
                    }
                }))
        };
        // The rarer direction, server to pack, sits in the row's ⋯.
        let pull: Option<(String, (&'static str, &'static str))> = match g {
            Group::Update if d.client.is_some() && d.server.is_some() => Some((
                format!(
                    "Use server's version ({})",
                    d.server.as_ref().map(|m| m.version.clone()).unwrap_or_default()
                ),
                ("Pulling", "Pulled"),
            )),
            Group::ServerOnly if d.status == DiffStatus::OnlyServer => {
                Some(("Copy to pack".to_string(), ("Copying", "Copied")))
            }
            _ => None,
        };
        let more = pull.map(|(label, words)| {
            let (d2, pair2, key2, view) = (d.clone(), pair.clone(), key.clone(), cx.entity());
            let running = self.running;
            div()
                .id(id("row-more-wrap"))
                // The row's click picks it; this button doesn't.
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    Button::new(id("row-more"))
                        .small()
                        .ghost()
                        .icon(IconName::Ellipsis)
                        .tooltip("More")
                        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                            let (d2, pair2, key2, view, label) =
                                (d2.clone(), pair2.clone(), key2.clone(), view.clone(), label.clone());
                            menu.item(
                                PopupMenuItem::new(label)
                                    .icon(IconName::Download)
                                    .disabled(running)
                                    .on_click(move |_, _, cx| {
                                        if let Some((s, i)) = &pair2 {
                                            let ops = rigsync::chip_ops(RowAct::Pull, &d2, i, s);
                                            view.update(cx, |this, cx| this.act_row(key2.clone(), words, ops, cx));
                                        }
                                    }),
                            )
                        }),
                )
        });
        // Pressed and dragged across rows: the same button on each.
        let sweep = |el: AnyElement, cx: &Context<Self>| -> AnyElement {
            let k = key.clone();
            drag_pick::handle(div().id(id("act-sweep")).flex_none(), cx, move |this, _, cx| this.sweep_down(&k, cx))
                .child(el)
                .into_any_element()
        };
        let theme = cx.theme().clone();
        let action: AnyElement = match g {
            Group::Add => sweep(
                act("Add", "Add", IconName::Plus, ("Adding", "Added"), RowAct::Push, false).into_any_element(),
                cx,
            ),
            Group::Update => {
                let lead = if d.status == DiffStatus::ServerNewer {
                    act("Replace", "Replace", IconName::ArrowUp, ("Replacing", "Replaced"), RowAct::Push, false)
                        .when(!compact, |b| b.tooltip("The server has a newer version: this puts the pack's on it"))
                } else {
                    act("Update", "Update", IconName::ArrowUp, ("Updating", "Updated"), RowAct::Push, false)
                        .when(!compact, |b| {
                            b.tooltip(format!("Puts the pack's version on the server (the old jar goes to {})", kept))
                        })
                };
                match pair.as_ref().filter(|_| pid != 0 && d.client.is_some()) {
                    Some((_, inst)) => {
                        let (store, root) = (self.store.clone(), inst.root.clone());
                        widgets::split(
                            sweep(widgets::split_lead(lead).into_any_element(), cx),
                            id("changes"),
                            widgets::Tint::Outline,
                            gpui_kit::component::Size::Small,
                            "What changed",
                            move |_, window, cx| {
                                cx.stop_propagation();
                                crate::versions::open(store.clone(), root.clone(), pid, false, None, window, cx)
                            },
                            cx,
                        )
                        .into_any_element()
                    }
                    None => sweep(lead.into_any_element(), cx),
                }
            }
            Group::ServerOnly => sweep(
                act(
                    "Remove",
                    "Remove",
                    IconName::Trash,
                    ("Removing", "Removed"),
                    RowAct::Remove,
                    true,
                )
                .when(!compact, |b| b.tooltip(remove_tip))
                .into_any_element(),
                cx,
            ),
            Group::TurnOff => sweep(
                act("TurnOff", "Turn off", IconName::Ban, ("Turning off", "Turned off"), RowAct::Remove, false)
                    .when(!compact, |b| b.tooltip("Turns the server's copy off too; the jar stays in its mods folder"))
                    .into_any_element(),
                cx,
            ),
            Group::TurnOn => sweep(
                act("TurnOn", "Turn on", IconName::CircleCheck, ("Turning on", "Turned on"), RowAct::Push, false)
                    .when(!compact, |b| b.tooltip("Turns the server's copy on, as it is in this pack; nothing is copied"))
                    .into_any_element(),
                cx,
            ),
            // Turned off in the pack: nothing to send.
            Group::KeptOff if d.client.as_ref().is_some_and(|c| c.off) => div().into_any_element(),
            Group::KeptOff => h_flex()
                .gap_3()
                .child(sweep(
                    act("Send once", "Send once", IconName::Upload, ("Sending", "Sent"), RowAct::Push, false)
                        .when(!compact, |b| {
                            b.tooltip("Copy it to the server this time; the next comparison still keeps it off")
                        })
                        .into_any_element(),
                    cx,
                ))
                .when(pid != 0, |r| {
                    r.child(
                        Checkbox::new(id("always"))
                            .label("Always")
                            .checked(anyway.contains(&pid))
                            .tooltip("Always send this mod to the server")
                            .on_change(cx.listener(move |this, v: &bool, _, cx| {
                                let on = *v;
                                this.store.update(cx, |s, cx| {
                                    s.update_settings(
                                        |st| {
                                            if on {
                                                st.sync_anyway.insert(pid);
                                            } else {
                                                st.sync_anyway.remove(&pid);
                                            }
                                        },
                                        cx,
                                    )
                                });
                                this.rescan(cx);
                            })),
                    )
                })
                .into_any_element(),
            Group::ServerSide => widgets::caption("Server only", cx).text_xs().into_any_element(),
            Group::InSync => widgets::caption(
                if d.client.as_ref().zip(d.server.as_ref()).is_some_and(|(c, s)| {
                    c.file_name.eq_ignore_ascii_case(&s.file_name)
                }) {
                    "Same file"
                } else {
                    "Same version"
                },
                cx,
            )
            .text_xs()
            .into_any_element(),
        };
        // A failed push's row: its reason on the mark, and Try again.
        let failed_cell = |why: &str, busy: &'static str, done: &'static str, cx: &mut Context<Self>| -> AnyElement {
            let (d2, pair2, key2, why2) = (d.clone(), pair.clone(), key.clone(), SharedString::from(why.to_string()));
            let danger = cx.theme().danger;
            h_flex()
                .flex_none()
                .gap_2()
                .child(
                    h_flex()
                        .id(id("push-failed"))
                        .gap_1()
                        .text_sm()
                        // Red on the icon only: red text measured 3.8:1 on
                        // the dark theme.
                        .child(Icon::new(IconName::TriangleAlert).small().text_color(danger))
                        .when(!compact, |r| r.child("Failed"))
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(why2.clone()).build(w, cx)),
                )
                .child(
                    Button::new(id("push-retry"))
                        .small()
                        .outline()
                        .icon(IconName::RotateCcw)
                        .map(|b| if compact { b.tooltip("Try again") } else { b.label("Try again") })
                        .disabled(blocked)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some((s, i)) = &pair2 {
                                let ops = rigsync::apply_ops(std::slice::from_ref(&d2), i, s);
                                this.act_row(key2.clone(), (busy, done), ops, cx);
                            }
                        })),
                )
                .into_any_element()
        };
        let pushing = self.push.as_ref().and_then(|p| p.of(&key)).or_else(|| self.acting.get(&key).and_then(|p| p.of(&key)));
        let action: AnyElement = if let Some((state, busy, done)) = pushing {
            match state {
                // A plain muted mark, not a disabled button: a disabled
                // button's text measured 2.6:1 on the dark theme.
                RowRun::Waiting => h_flex()
                    .id(id("push-wait"))
                    .flex_none()
                    .h_6()
                    .px_2()
                    .gap_1()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(Icon::new(IconName::Clock).small())
                    .when(!compact, |r| r.child("Waiting"))
                    .when(compact, |r| r.tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Waiting").build(w, cx)))
                    .into_any_element(),
                RowRun::Moving(p) => {
                    let pct = p.map(|p| format!("{}%", (p.clamp(0.0, 1.0) * 100.0).floor() as u32));
                    let label = match (&pct, compact) {
                        (Some(pct), true) => pct.clone(),
                        (Some(pct), false) => format!("{busy} {pct}"),
                        (None, _) => format!("{busy}…"),
                    };
                    widgets::busy_button(Button::new(id("push-busy")).small().outline().label(label), p, cx).into_any_element()
                }
                RowRun::Downloading => {
                    let b = Button::new(id("push-fetch")).small().outline().tooltip("Hopper Server is downloading it");
                    let b = if compact { b.label("…") } else { b.label("Downloading…") };
                    widgets::busy_button(b, None, cx).into_any_element()
                }
                RowRun::Done => widgets::done_mark(id("done"), done, false, cx).into_any_element(),
                RowRun::Failed(why) => failed_cell(&why, busy, done, cx),
            }
        } else if let Some(w) = self.acted.get(&key) {
            widgets::done_mark(id("done"), *w, false, cx).into_any_element()
        } else if let Some(why) = self.failed.get(&key).cloned() {
            let (busy, done) = push_words(g);
            failed_cell(&why, busy, done, cx)
        } else {
            action
        };
        let link = |el: Stateful<Div>, cx: &mut Context<Self>| {
            el.when(linked, |d| {
                d.clickable(cx).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_peek(page, cx);
                }))
            })
        };
        let primary = theme.primary;
        let thumb = link(
            div()
                .id(id("thumb"))
                .flex_none()
                .when(linked, |d| d.hover(|s| s.opacity(0.8)))
                .child(widgets::thumb(icon.as_deref(), rems(2.), cx)),
            cx,
        );
        let name = link(
            div()
                .id(id("name"))
                .min_w_0()
                .text_sm()
                .font_medium()
                .truncate()
                .when(linked, |d| {
                    d.hover(move |s| s.text_color(crate::theme::ink(primary))).tooltip(|w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Details").build(w, cx)
                    })
                })
                .child(m.mod_name.clone()),
            cx,
        );
        let sub = why.clone().unwrap_or_else(|| m.file_name.clone());
        let fit = self.fit;
        let side_chip = fit.tags.is_some_and(|w| w >= TAGS_SIDE);
        // (icon and words, whether the mod says its side); unknown is a dimmed question mark.
        let side_icon = (!side_chip).then(|| {
            let side = crate::side_card::side_of(tags.side.as_ref());
            let known = side.is_some();
            (side.unwrap_or((crate::side_card::SIDE_UNKNOWN.0, crate::side_card::SIDE_UNKNOWN.1.to_string())), known)
        });
        let k2 = key.clone();
        let pickable = g.pickable();
        h_flex()
            .id(id("sync-row"))
            .w_full()
            .h(rems(ROW_H))
            .px_3()
            .gap_3()
            .border_b_1()
            .border_color(theme.border.opacity(0.4))
            .when(picked, |r| widgets::row_selected(r, cx))
            .when(!picked, |r| r.hover(|s| widgets::row_hover(s, cx)))
            .when(pickable, |r| {
                r.clickable(cx).on_click(
cx.listener(move |this, e: &ClickEvent, window, cx| {
                    // A drag let go on this row isn't a click on it.
                    if drag_pick::spreading(this) {
                        return;
                    }
                    window.focus(&this.list_focus, cx);
                    this.row_click(&k2, e.modifiers());
                    cx.notify();
                }))
            })
            .child(div().w_6().h_full().flex_none().when(pickable, |c| {
                let key = key.clone();
                c.child(
                    drag_pick::handle(
                        div().id(id("pick-cell")).size_full().flex().items_center().clickable(cx),
                        cx,
                        move |this, e, cx| this.pick_down(&key, e.modifiers.shift, cx),
                    )
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(Checkbox::new(id("pick")).checked(picked)),
                )
            }))
            .child(thumb)
            .child(
                v_flex()
                    .flex_1()
                    .min_w(rems(NAME_MIN))
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1p5()
                            .child(name)
                            // No room for a side chip: its icon by the name.
                            .when_some(side_icon, |r, ((icon, what), known)| {
                                r.child(
                                    div()
                                        .id(id("side-icon"))
                                        .flex_none()
                                        .text_color(if known { theme.muted_foreground } else { theme.muted_foreground.opacity(0.75) })
                                        .child(Icon::new(icon).xsmall())
                                        .tooltip(move |w, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(what.clone()).build(w, cx)
                                        }),
                                )
                            }),
                    )
                    .child(
                        widgets::caption(sub, cx)
                            .text_xs()
                            .truncate()
                            .when(why.is_none(), |c| c.opacity(0.75)),
                    ),
            )
            .when_some(fit.tags, |r, w| r.child(
                div().w(rems(w)).flex_none().min_w_0().child(widgets::mod_tags(
                    widgets::ModTags {
                        key: &m.file_name,
                        // As on the Mods tab: "Your mod" already says it's new.
                        new: tags.new && !tags.added,
                        added: tags.added,
                        // The line under the name already says client-only.
                        env: if !side_chip || why.as_deref().is_some_and(|w| w.to_lowercase().contains("client-only")) {
                            ""
                        } else {
                            tags.side.as_ref().map_or("", |s| s.side.as_str())
                        },
                        env_from: tags.side.as_ref().map(|s| s.from),
                        modrinth: tags.modrinth,
                        source: tags.source,
                        room: Some(w),
                        ..Default::default()
                    },
                    cx,
                )),
            ))
            .child(
                div()
                    .id(id("version"))
                    .w(rems(fit.version))
                    .flex_none()
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(full_version.clone()).build(w, cx))
                    .child(widgets::caption(version, cx).text_xs().truncate()),
            )
            .child(
                h_flex()
                    .w(rems(fit.action))
                    .flex_none()
                    .gap_1()
                    .justify_end()
                    .child(action)
                    .child(div().w_8().flex_none().children(more)),
            )
            .into_any_element()
    }
}

/// One line of the changeset list.
#[derive(Clone, Copy)]
enum Item {
    /// A group's header and how many rows it has.
    Header(Group, usize),
    /// An index into the comparison.
    Row(usize),
    /// The footer for rows kept off on purpose: how many, and Show / Hide.
    Kept(usize),
    /// The footer for mods on the Never sync list: how many, and Show / Hide.
    Never(usize),
    /// One of those mods (an index into `SyncPanel::never`) while it's open.
    NeverRow(usize),
    /// The line closing the open footer: who the list applies to, Allow all.
    NeverAll,
}

/// What one side of a row shows as badges, read from the pack's addon.
#[derive(Clone, Default)]
struct RowTags {
    side: Option<hopper::modsides::Side>,
    new: bool,
    added: bool,
    modrinth: bool,
    /// "GitHub", "Maven"...: the chip the Mods tab gives a linked mod.
    source: Option<&'static str>,
}

impl RowTags {
    fn of(m: &ModInfo, inst: Option<&Instance>, now: i64) -> Self {
        let a = inst.and_then(|i| i.addon_by_file(&m.file_name));
        RowTags {
            // The jar's own word first, then the site's tags.
            // (Then Modrinth's, when CurseForge doesn't tag it.)
            side: hopper::modsides::resolve(&m.side, None).or_else(|| a.and_then(hopper::modsides::side_of)),
            new: a
                .and_then(|a| hopper::time::parse_iso(&a.date_added))
                .is_some_and(|t| now - t < 3 * 86_400),
            added: inst.is_some_and(|i| i.pack.is_some()) && a.is_some_and(|a| !a.from_pack),
            // The pack's record, else what came with the row (a server-only mod).
            modrinth: hopper::instances::modrinth_tag(
                inst.and_then(|i| i.pack.as_ref()),
                a.map_or(&m.mr_project, |a| &a.mr_project),
                a.map_or(m.from_pack, |a| a.from_pack),
            ),
            source: a.map_or(m.source.as_ref(), |a| a.source.as_ref()).map(|s| s.kind.label()),
        }
    }
}

impl Picks for SyncPanel {
    fn picks(&mut self) -> &mut PickState {
        &mut self.pick
    }

    fn pick_list(&self) -> (UniformListScrollHandle, usize) {
        (self.scroll.clone(), self.items.len())
    }

    fn pick_changed(&mut self, p: &DragPick, _: &mut Context<Self>) -> SharedString {
        match p.kind {
            Sweep::Tick => {
                self.selected = p.apply(|i| self.line_key(i));
                p.tick_label()
            }
            Sweep::Switch | Sweep::Action => {
                let acts = self.swept_acts(p);
                self.swept = acts.iter().map(|(k, ..)| k.clone()).collect();
                let verb = self.line_act(p.start).map_or("Doing", |(_, w, ..)| w.0);
                DragPick::count_label(verb, "Nothing to do", self.swept.len())
            }
        }
    }

    fn pick_commit(&mut self, p: DragPick, _: &mut Window, cx: &mut Context<Self>) {
        self.swept.clear();
        if p.kind == Sweep::Tick {
            return;
        }
        let Some((s, i)) = self.pair_header(cx) else { return };
        for (key, words, act, d) in self.swept_acts(&p) {
            self.act_row(key, words, rigsync::chip_ops(act, &d, &i, &s), cx);
        }
        cx.notify();
    }
}

impl Render for SyncPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _t = crate::frame_log::span("sync.render");
        let Some(root) = self.server.clone() else {
            // No servers at all is a different page from "none picked".
            let none = self.store.read(cx).servers().is_empty();
            let store = self.store.clone();
            return widgets::empty_centered("sync-no-server-empty", if none {
                    widgets::empty_state(
                        IconName::Server,
                        "No servers yet",
                        Some("Host one on this PC, then compare it with its pack here.".into()),
                        cx,
                    )
                    .child(
                        Button::new("sync-host")
                            .small()
                            .primary()
                            .icon(IconName::Plus)
                            .label("Host a server")
                            .on_click(move |_, window, cx| {
                                crate::host_dialog::open(store.clone(), None, window, cx)
                            }),
                    )
                } else {
                    widgets::empty_state(
                        IconName::ArrowLeftRight,
                        "Pick a server",
                        Some("Choose one on the left to compare it with its pack.".into()),
                        cx,
                    )
                })
                .into_any_element();
        };
        let Some((server, inst)) = self.pair_header(cx) else {
            let store = self.store.read(cx);
            let server = store.server(&root);
            let name = server.map(|s| s.name.clone()).unwrap_or_default();
            // A pack whose name looks like the server's: offered, never paired by itself.
            let suggestion = server
                .and_then(|s| rigsync::suggested(&store.settings().pairings, s, store.instances()))
                .map(|i| (i.root.clone(), i.name.clone()));
            let label = if suggestion.is_some() { "Pick another pack…" } else { "Pair a pack…" };
            let pick = self.pair_picker(&root, label.into(), None, cx);
            return widgets::empty_centered(
                "sync-no-pack-empty",
                widgets::empty_state(
                    IconName::Link,
                    format!("{name} has no paired pack"),
                    Some(match &suggestion {
                        Some((_, pack)) => format!("Looks like it runs \u{201c}{pack}\u{201d}. Pair them?").into(),
                        None => "Pick the instance this server runs, to compare and sync their mods.".into(),
                    }),
                    cx,
                )
                .children(suggestion.map(|(inst, _)| {
                    let (store, server) = (self.store.clone(), root.clone());
                    Button::new("sync-pair-suggested")
                        .small()
                        .primary()
                        .icon(IconName::Link)
                        .label("Pair this pack")
                        .on_click(move |_, _, cx| store.update(cx, |s, cx| s.set_pairing(&server, &inst, cx)))
                }))
                .child(div().w_64().child(pick)),
            )
            .into_any_element();
        };
        self.share_client_mods(cx);
        let side = self.in_instance;
        let header = (!side).then(|| self.header(&server, &inst, cx));
        let sidebar = side.then(|| self.sidebar(&server, &inst, window, cx));
        // The short answer lists what differs itself.
        let matched = self.section == Section::Mods && self.matched(cx);
        let drift = self.drift_banner(cx).filter(|_| !matched);
        let version = self.version_notice(cx);
        let restart = self.restart_bar(cx);
        let drift_chip = self.drift_chip(cx).filter(|_| !matched);
        // The console is a section where the panel is set up (in an
        // instance; the Servers page has its own).
        let console = side && self.control.read(cx).configured(cx);
        if self.section == Section::Console && !console {
            self.section = Section::Mods;
        }
        let section_ix = match self.section {
            Section::Mods => 0,
            Section::Configs => 1,
            Section::History => 2,
            Section::Console => 3,
        };
        // What each section has left to sync, like the instance tabs' counts.
        let count = |n: usize, cx: &App| {
            (n > 0).then(|| div().text_xs().text_color(cx.theme().muted_foreground).child(n.to_string()))
        };
        let mods_n = count(self.whole(cx).iter().filter(|g| Show::Needs.has(**g)).count(), cx);
        let cfg_n = count(self.configs.read(cx).needs_count().unwrap_or(0), cx);
        let sections = TabBar::new("sync-section")
            .underline()
            .selected_index(section_ix)
            .child(
                Tab::new()
                    .prefix(Icon::new(IconName::Puzzle).small())
                    .label("Mods")
                    .when_some(mods_n, |t, n| t.suffix(n)),
            )
            .child(
                Tab::new()
                    .prefix(Icon::new(IconName::Settings).small())
                    .label("Configs")
                    .when_some(cfg_n, |t, n| t.suffix(n)),
            )
            .child(Tab::new().prefix(Icon::new(IconName::Clock).small()).label("History"))
            .when(console, |t| {
                t.child(Tab::new().prefix(Icon::new(IconName::SquareTerminal).small()).label("Console"))
            })
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                let s = [Section::Mods, Section::Configs, Section::History, Section::Console][(*ix).min(3)];
                this.set_section(s, cx);
            }));
        // The section tabs with "Also differs" folded to a chip at their end.
        let sections = h_flex()
            .gap_3()
            .items_center()
            .child(div().flex_1().min_w_0().child(sections))
            .children(drift_chip);
        // The list's width: the work area less the side column and padding.
        let room = self.room.unwrap_or_else(|| window.viewport_size().width / window.rem_size());
        let side_w = if side {
            self.side_panel.layout(self.store.read(cx).settings(), window).width
        } else {
            0.0
        };
        self.fit = Fit::of(room - side_w - if side { 2.5 } else { 3.0 });
        self.build_items(cx);
        let body: AnyElement = match (self.section, &self.diff) {
            (Section::Configs, _) => self.configs.clone().into_any_element(),
            (Section::History, _) => self.history.clone().into_any_element(),
            (Section::Console, _) => self.control.update(cx, |c, cx| c.console_view(window, cx)),
            (Section::Mods, _) if matched => self.matched_view(&server, cx),
            (Section::Mods, d) => match d {
            None if let Some(note) = self.slow_note(cx) => note,
            None => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Scanning mod folders", cx))
                .into_any_element(),
            Some(Err(_)) if let Some(note) = self.slow_note(cx) => note,
            // The server's folder couldn't be read (often its share is offline).
            Some(Err(e)) => widgets::empty_state(
                IconName::TriangleAlert,
                format!("Can't reach {}", server.name),
                Some(e.clone().into()),
                cx,
            )
            .child(
                Button::new("sync-retry")
                    .small()
                    .outline()
                    .icon(IconName::RefreshCw)
                    .label("Retry")
                    .loading(self.comparing)
                    .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
            )
            .into_any_element(),
            Some(Ok(_)) => {
                let count = self.items.len();
                let toolbar = self.toolbar(window.rem_size(), cx);
                let columns = self.column_header(cx);
                // Beside the sidebar, the apply bar shows once something is
                // picked, or while a sync runs (its overall progress).
                let footer = (!side || self.push.is_some() || !self.selected_rows(cx).is_empty()).then(|| self.footer(&server, cx));
                let slow = self.slow_note(cx);
                let theme = cx.theme();
                let result: Option<AnyElement> = self.result.as_ref().map(|r| match r {
                    Ok(line) => h_flex()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.success)
                        .child(Icon::new(IconName::CircleCheck).small())
                        .child(line.clone())
                        .into_any_element(),
                    Err(failed) => v_flex()
                        .text_sm()
                        .text_color(theme.danger)
                        .children(failed.iter().cloned())
                        .into_any_element(),
                });
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    // Its own height: the fitted row clips what spills, so a
                    // column squeezed by a long list would cut its controls.
                    .child(div().flex_none().child(toolbar))
                    // The list as tall as its rows (shrinking to fit), so the
                    // apply bar and the result sit right under it, not at the
                    // window's bottom past empty space.
                    .child(v_flex().flex_shrink(1.).min_h_0().child(columns).child(
                        div()
                            .id("sync-rows-area")
                            .on_drag_move::<PickDrag>(cx.listener(|this, e: &DragMoveEvent<PickDrag>, window, cx| {
                                let row_h = rems(ROW_H).to_pixels(window.rem_size());
                                drag_pick::moved(this, e.event.position.y, row_h, window, cx)
                            }))
                            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, w, cx| drag_pick::released(this, w, cx)))
                            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, w, cx| drag_pick::released(this, w, cx)))
                            .on_hover(cx.listener(|this, h: &bool, _, _| this.settle.pointer_in = *h))
                            // Ctrl+A ticks every row shown, Esc lets go
                            // (the instance Mods table's keys).
                            .track_focus(&self.list_focus)
                            .key_context("AddonsTable")
                            .on_action(cx.listener(|this, _: &crate::addons::RowPickAll, _, cx| this.pick_all(cx)))
                            .on_action(cx.listener(|this, _: &crate::addons::RowPickNone, _, cx| {
                                if this.selected.is_empty() {
                                    cx.propagate();
                                    return;
                                }
                                this.selected.clear();
                                cx.notify();
                            }))
                            .h(rems(ROW_H * count as f32 + 0.25))
                            .flex_shrink(1.)
                            .min_h_0()
                            .relative()
                            .child(
                                uniform_list(
                                    "sync-rows",
                                    count,
                                    cx.processor(|this, range: Range<usize>, _, cx| {
                                        this.render_rows(range, cx)
                                    }),
                                )
                                .track_scroll(&self.scroll)
                                .size_full(),
                            )
                            .vertical_scrollbar(&self.scroll),
                    ))
                    .children(footer)
                    .children(slow)
                    .children(result)
                    .children(self.carry_notice(&server, cx))
                    .into_any_element()
            }
            },
        };
        if let Some(sidebar) = sidebar {
            return h_flex()
                .size_full()
                .items_stretch()
                .child(sidebar)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px_5()
                        .pt_2()
                        .pb_4()
                        .gap_3()
                        .child(sections)
                        .children(restart)
                        .children(version)
                        .children(drift)
                        .child(v_flex().flex_1().min_h_0().child(body)),
                )
                .into_any_element();
        }
        let pad = !self.in_server_page;
        v_flex()
            .size_full()
            .when(pad, |c| c.px_6().py_5())
            .gap_3()
            .children(header)
            .child(sections)
            .children(restart)
            .children(version)
            .children(drift)
            .child(v_flex().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

/// Whether the server at `root` is up: its panel's state when the panel
/// controls know it (the freshest, and it counts a server still starting),
/// else the ping or the panel's polled stats. The status card and the
/// Configs section both ask this, so they agree.
/// When the server started, as its panel says (the page's control's poll,
/// else the store's); empty when unknown.
pub(crate) fn server_started(
    store: &Store,
    control: Option<&crate::server_control::ServerControl>,
    root: &Path,
) -> String {
    control
        .and_then(|c| c.started())
        .map(str::to_string)
        .or_else(|| store.panel_stats(root).map(|p| p.started.clone()))
        .unwrap_or_default()
}

/// Remembers that `root` got synced while it ran, so its pages offer a
/// restart until it stops or restarts.
pub(crate) fn note_live_sync(
    store: &Entity<Store>,
    control: Option<&Entity<crate::server_control::ServerControl>>,
    root: &Path,
    cx: &mut App,
) {
    let started = server_started(store.read(cx), control.map(|c| c.read(cx)), root);
    store.update(cx, |s, cx| {
        s.note_live_sync(root, started);
        cx.notify();
    });
}

pub(crate) fn server_online(
    store: &Store,
    control: Option<&crate::server_control::ServerControl>,
    root: &Path,
) -> bool {
    if let Some(up) = control.and_then(|c| c.running()) {
        return up;
    }
    store.status(root).is_some_and(|s| matches!(s, Status::Online { .. }))
        || store.panel_stats(root).is_some_and(|p| p.running || p.starting)
}

/// The pack's copy of a server jar named on the crash card, for its name,
/// icon and page: the same file, else the same name stem. A stem can match
/// another mod (cc-tweaked, CC Tweaked Compat), so on a local server the
/// copy must also carry the jar's own name; else the jar's name alone.
pub(crate) fn crash_addon<'a>(addons: &'a [hopper::instances::Addon], file: &str, local: Option<&Path>) -> (String, Option<&'a hopper::instances::Addon>) {
    let bare = file.trim_end_matches(".disabled");
    if let Some(a) = addons.iter().find(|a| a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(bare)) {
        let name = if a.name.is_empty() { bare.trim_end_matches(".jar").to_string() } else { a.name.clone() };
        return (name, Some(a));
    }
    let stem = hopper::serverpack::jar_stem(bare);
    let same: Vec<&hopper::instances::Addon> =
        addons.iter().filter(|a| !stem.is_empty() && hopper::serverpack::jar_stem(&a.file_name) == stem).collect();
    match local {
        Some(dir) => {
            let own = hopper::crashdetect::jar_name(dir, file);
            let a = same.into_iter().find(|a| a.name.eq_ignore_ascii_case(&own));
            (own, a)
        }
        None => match same.as_slice() {
            [a] if !a.name.is_empty() => (a.name.clone(), Some(*a)),
            _ => (bare.trim_end_matches(".jar").to_string(), None),
        },
    }
}

/// One line for why the last start crashed, naming every mod Hopper is
/// sure of ("Mystical Agriculture Plus doesn't match LogisticsNetworks",
/// "A, B and C failed to load", "fancymenu is client-only"), else the likely
/// ones, else the crash's headline (`crashdetect::verdict`, as Hopper
/// Server's crash list says it).
/// The server's last crash and, for the mods it names, the configs that
/// differ from the pack's (read on the server, through Hopper Server when
/// it has one: one request for the files' hashes, then the text of only the
/// files that differ). Each part is timed for `sync-timing.log`.
fn read_crash(inst: &Instance, server: &ServerInfo) -> (Option<ServerCrash>, Vec<hopper::crashdetect::ConfigDiff>) {
    let crash = hopper::synctiming::time("crash read", "", 0, || hopper::crashscan::last_crash_fresh(&server.root));
    let Some(c) = crash.as_ref() else { return (crash, Vec::new()) };
    let at = std::time::Instant::now();
    let reads = std::cell::Cell::new(0u64);
    let panel = hopper::hopperd::locate(&server.root).and_then(Result::ok);
    let configs = hopper::crashdetect::config_differs_with(
        &inst.root,
        c,
        |rels| match &panel {
            Some((client, id, _)) => client.hashes(id, rels).unwrap_or_default(),
            None => Default::default(),
        },
        |rels| {
            reads.set(reads.get() + rels.len() as u64);
            match &panel {
                Some((client, id, _)) => client.read_texts(id, rels),
                None => rels.iter().filter_map(|r| std::fs::read_to_string(server.root.join(r)).ok().map(|t| (r.clone(), t))).collect(),
            }
        },
    );
    hopper::synctiming::add("config diff", "files read", at.elapsed(), reads.get(), false);
    (crash, configs)
}

pub(crate) fn crash_reason(c: &ServerCrash) -> String {
    let name = |s: &hopper::crashdetect::Suspect| {
        let file = s.file_name.trim_end_matches(".disabled").trim_end_matches(".jar");
        let p = std::path::Path::new(&c.source);
        // A local server's jar names itself; a remote one's by its mod id.
        match p.parent().and_then(|d| d.parent()).map(|r| r.join("mods")).filter(|d| d.is_dir()) {
            Some(dir) => hopper::crashdetect::jar_name(&dir, &s.file_name),
            None if !s.mod_id.is_empty() => s.mod_id.clone(),
            None => file.to_string(),
        }
    };
    hopper::crashdetect::verdict(c, &name)
}

/// "1 to push · 1 to update · 1 to remove" for the rows given.
fn action_line<'a>(rows: impl Iterator<Item = &'a DiffEntry>) -> String {
    let (mut push, mut update, mut on, mut off, mut remove) = (0, 0, 0, 0, 0);
    for d in rows {
        match Group::of(d) {
            Group::Add => push += 1,
            Group::Update => update += 1,
            Group::TurnOn => on += 1,
            Group::TurnOff => off += 1,
            Group::ServerOnly => remove += 1,
            _ => {}
        }
    }
    [("to push", push), ("to update", update), ("to turn on", on), ("to turn off", off), ("to remove", remove)]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(w, n)| format!("{n} {w}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Servers whose pack version is being read for "Sync to server": a second
/// click waits for the first one's dialog.
static READING: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// "Sync to server": a server still on an older version of the pack gets
/// the update screen, as its quests, scripts and settings have to move too;
/// one on the same version gets the mods. Also offered where joining failed
/// or is about to.
pub fn confirm_update_server(store: &Entity<Store>, server: ServerInfo, inst: Instance, window: &mut Window, cx: &mut App) {
    // Over SFTP or FTP only mods and configs can be sent.
    if hopper::remotefs::mirror_of(&server.root).is_some() || inst.root == server.root {
        return confirm_sync_mods(store, server, inst, None, window, cx);
    }
    {
        let mut reading = READING.lock().unwrap_or_else(|e| e.into_inner());
        if reading.contains(&server.root) {
            return;
        }
        reading.push(server.root.clone());
    }
    let store = store.clone();
    window
        .spawn(cx, async move |cx| {
            let sv = server.clone();
            let on = cx.background_spawn(async move { server_flow::pack_on(&sv) }).await;
            READING.lock().unwrap_or_else(|e| e.into_inner()).retain(|r| *r != server.root);
            cx.update(|window, cx| match on {
                Err(e) => window.push_notification(
                    gpui_kit::component::notification::Notification::error(format!("{} couldn't be read: {e:#}", server.name)),
                    cx,
                ),
                Ok(on) => match server_flow::standing(inst.pack.as_ref(), on.as_ref()) {
                    Standing::Behind => crate::pack_update::open_behind(store, server, inst, window, cx),
                    s => confirm_sync_mods(&store, server, inst, Some(s), window, cx),
                },
            })
            .ok();
        })
        .detach();
}

/// Asks, then sends the mods: its NeoForge when it differs, then the mods.
fn confirm_sync_mods(store: &Entity<Store>, server: ServerInfo, inst: Instance, standing: Option<Standing>, window: &mut Window, cx: &mut App) {
    let server_nf = hopper::server_update::server_neoforge(&server.root);
    let pack_nf = inst.loader.strip_prefix("neoforge-").map(str::to_string);
    let remote = server.remote.is_some();
    let what = match (&pack_nf, &server_nf) {
        (Some(p), Some(sv)) if p != sv && remote => {
            format!("have Hopper Server install NeoForge {p} (it backs the server up first), then sync mods")
        }
        (Some(p), Some(sv)) if p != sv => {
            format!("install NeoForge {p}, point run.bat at it, and sync mods")
        }
        _ => "sync mods".to_string(),
    };
    let store = store.clone();
    let name = server.name.clone();
    let body = format!(
        "This will {what} in {}: mods are turned on or off there to match this pack, and mods only the server has are removed. Replaced and removed files go to {}.",
        server.place(&store.read(cx).settings().hopper_panels),
        if hopper::hopperd::is_remote_root(&server.root) { "Hopper Server's trash" } else { ".hopper-backups" },
    );
    let cf_pack = inst.pack.as_ref().is_some_and(|p| p.project_id != 0 && !hopper::modrinth::is_mr(p.project_id));
    let more = match standing {
        Some(Standing::Ahead) => {
            let pack = inst.pack.as_ref().map(server_flow::pack_label).unwrap_or_default();
            format!("\n\n{name} is on a newer version of the pack than you ({pack}), and its quests and settings stay on it. Update your own pack to match it instead.")
        }
        Some(Standing::Unknown) if cf_pack => {
            format!("\n\nHopper doesn't know which version of the pack {name} is on. If your pack was updated since, use Update from server pack, which brings the quests, scripts and settings too.")
        }
        _ => String::new(),
    };
    let body = format!("{body}{more}");
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (store, server, inst) = (store.clone(), server.clone(), inst.clone());
        alert
            .title(format!("Sync {name} to this pack?"))
            .description(body.clone())
            .confirm()
            .ok_text("Sync to server")
            .on_ok(move |_, _, cx| {
                start_update(&store, server.clone(), inst.clone(), false, cx);
                true
            })
    });
}

/// Brings one server in step with the pack, as a job the pack's banner
/// follows (progress, then the result).
/// `then_start`: start the server once every mod has gone across.
pub(crate) fn start_update(store: &Entity<Store>, server: ServerInfo, inst: Instance, then_start: bool, cx: &mut App) {
    let server_root = server.root.clone();
    // Start goes through the panel that runs it, Hopper's own included.
    let starter = then_start.then(|| crate::mcp_servers::panel_for(store.read(cx), &server)).flatten();
    let s = store.read(cx);
    let host = s.settings().server_host.clone();
    let anyway = s.settings().sync_anyway.clone();
    let hidden = s.settings().never_for(&server.root);
    let java = hopper::launch::installer_java(Path::new(&s.settings().launcher_dir));
    let panel = hopper::panel::for_server(s.settings(), &server);
    // Running: its pages offer a restart once this is done.
    let live = server_online(s, None, &server.root).then(|| server_started(s, None, &server.root));
    let rows = LiveRows::default();
    let shown = rows.clone();
    let id = s.spawn_job_id(format!("Updating {}", server.name), move |job| {
        let r = hopper::server_update::update_server_watched(&server, &inst, &host, &anyway, &hidden, &java, panel.as_deref(), job, &|e| {
            use hopper::server_update::SyncRow;
            let mut rows = lock(&shown);
            match e {
                SyncRow::Plan(diff) => *rows = diff.iter().map(|d| LiveRow::waiting(row_key(d), push_words(Group::of(d)))).collect(),
                SyncRow::Step(d, step) => {
                    let key = row_key(d);
                    if let Some(r) = rows.iter_mut().find(|r| r.key == key) {
                        r.run = RowRun::from(step);
                    }
                }
            }
        })?;
        job.detail(r.summary());
        for f in &r.failed {
            job.note(f.clone());
        }
        if then_start {
            anyhow::ensure!(r.failed.is_empty(), "{} wasn't started: some mods didn't sync.", server.name);
            let p = starter.ok_or_else(|| anyhow::anyhow!("Synced, but Hopper can't reach {} to start it.", server.name))?;
            let id = crate::mcp_servers::panel_id(&*p, &server).map_err(anyhow::Error::msg)?;
            p.act(&id, PanelAction::Start)?;
            job.detail(format!("{} Starting it now.", r.summary()));
        }
        Ok(match live {
            Some(started) if r.copied + r.removed + r.turned_off > 0 => Msg::SyncedLive(server.root.clone(), started),
            _ => Msg::ServersChanged,
        })
    });
    store.update(cx, |s, cx| {
        s.track_server_update(&server_root, id, rows);
        cx.notify();
    });
}

/// Asks to bring every server paired with the pack in step with it, each
/// on its own (its own comparison and its own update job). Servers already
/// in step are left alone, and ones on an older version of the pack wait
/// for their own update.
pub fn confirm_sync_all(store: &Entity<Store>, inst_root: &Path, window: &mut Window, cx: &mut App) {
    let s = store.read(cx);
    let Some(inst) = s.instance(inst_root).cloned() else { return };
    let servers: Vec<ServerInfo> = s.servers_of(inst_root).into_iter().cloned().collect();
    let store = store.clone();
    window
        .spawn(cx, async move |cx| {
            let (all, pack) = (servers.clone(), inst.pack.clone());
            let behind = cx
                .background_spawn(async move {
                    // Side by side: each can wait on another PC.
                    std::thread::scope(|s| {
                        let reads: Vec<_> = all
                            .iter()
                            .map(|sv| {
                                let pack = pack.as_ref();
                                s.spawn(move || {
                                    let on = server_flow::pack_on(sv).ok().flatten();
                                    let behind = hopper::remotefs::mirror_of(&sv.root).is_none() && server_flow::standing(pack, on.as_ref()) == Standing::Behind;
                                    behind.then(|| sv.root.clone())
                                })
                            })
                            .collect();
                        reads.into_iter().filter_map(|r| r.join().ok().flatten()).collect::<Vec<_>>()
                    })
                })
                .await;
            cx.update(|window, cx| ask_sync_all(&store, inst, servers, &behind, window, cx)).ok();
        })
        .detach();
}

fn ask_sync_all(
    store: &Entity<Store>,
    inst: Instance,
    servers: Vec<ServerInfo>,
    behind: &[std::path::PathBuf],
    window: &mut Window,
    cx: &mut App,
) {
    let inst_root = inst.root.as_path();
    let s = store.read(cx);
    let (old, servers): (Vec<ServerInfo>, Vec<ServerInfo>) = servers.into_iter().partition(|sv| behind.contains(&sv.root));
    if servers.is_empty() {
        // Nothing to send mods to: the first one's update instead.
        if let Some(sv) = old.into_iter().next() {
            crate::pack_update::open_behind(store.clone(), sv, inst, window, cx);
        }
        return;
    }
    // Each server's own comparison: in step, what differs, or not known yet
    // (that one is synced too, to be sure).
    let rows: Vec<(ServerInfo, Option<String>)> = servers
        .into_iter()
        .map(|sv| {
            let state = match s.differences(inst_root, &sv.root) {
                Some(0) => None,
                Some(_) => Some(s.pre_join_with(inst_root, &sv.root).map_or(String::new(), |p| p.check.summary())),
                None => Some("not compared yet".to_string()),
            };
            (sv, state)
        })
        .collect();
    let mut todo: Vec<ServerInfo> = rows.iter().filter(|r| r.1.is_some()).map(|r| r.0.clone()).collect();
    if todo.is_empty() {
        todo = rows.iter().map(|r| r.0.clone()).collect();
    }
    let lines: Vec<String> = rows
        .iter()
        .map(|(sv, st)| match st {
            None if todo.len() < rows.len() => format!("{}: same as the pack, left alone", sv.name),
            None => format!("{}: same as the pack", sv.name),
            Some(t) => format!("{}: {t}", sv.name),
        })
        .chain(old.iter().map(|sv| format!("{}: still on an older version of the pack, left alone. Review its update in Server sync", sv.name)))
        .collect();
    let body = format!(
        "Each server gets this pack's mods: mods turned off here are turned off there too, and mods only a server has are removed. Replaced and removed files go to each server's backups.

{}",
        lines.join("
")
    );
    let n = todo.len();
    let ok = if n == 1 { format!("Sync {}", todo[0].name) } else { format!("Sync {n} servers") };
    let store = store.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (store, todo, inst) = (store.clone(), todo.clone(), inst.clone());
        alert
            .title("Sync every paired server to this pack?")
            .description(body.clone())
            .confirm()
            .ok_text(ok.clone())
            .on_ok(move |_, _, cx| {
                for sv in &todo {
                    start_update(&store, sv.clone(), inst.clone(), false, cx);
                }
                true
            })
    });
}

