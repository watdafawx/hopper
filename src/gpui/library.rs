//! The Library page: instances on the leading side, the picked instance's
//! header and tabs in the work area.

use crate::widgets::Clickable as _;
use crate::addons::{AddonsEvent, AddonsView};
use crate::content::{ContentEvent, ScreenshotsView, WorldsView};
use crate::inst_settings::InstanceSettings;
use crate::logs::LogsView;
use crate::notice_slot::{self, Notice, Tier};
use crate::part::Part;
use crate::rigsync::SyncPanel;
use crate::store::{self, Msg, Store};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::instances::Instance;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long the tab underline and the hero's height take to move.
const MOTION: Duration = Duration::from_millis(300);

/// How many figures fit the hero beside the title, by the detail area's
/// width in rem (the servers page uses the same).
pub(crate) fn hero_room(w: f32) -> usize {
    match w {
        w if w >= 80.0 => 3,
        w if w >= 64.0 => 2,
        _ => 0,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstTab {
    Overview,
    Mods,
    ResourcePacks,
    Shaders,
    Datapacks,
    Worlds,
    Configs,
    Screenshots,
    Server,
    Settings,
    Logs,
    Performance,
}

impl InstTab {
    pub(crate) const ALL: [InstTab; 12] = [
        InstTab::Overview,
        InstTab::Mods,
        InstTab::ResourcePacks,
        InstTab::Shaders,
        InstTab::Datapacks,
        InstTab::Worlds,
        InstTab::Configs,
        InstTab::Screenshots,
        InstTab::Server,
        InstTab::Settings,
        InstTab::Logs,
        InstTab::Performance,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            InstTab::Overview => "Overview",
            InstTab::Mods => "Mods",
            InstTab::ResourcePacks => "Resource packs",
            InstTab::Shaders => "Shaders",
            InstTab::Datapacks => "Data packs",
            InstTab::Worlds => "Worlds",
            InstTab::Configs => "Configs",
            InstTab::Screenshots => "Screenshots",
            InstTab::Server => "Server",
            InstTab::Settings => "Settings",
            InstTab::Logs => "Logs & crashes",
            InstTab::Performance => "Performance",
        }
    }

    /// Its key in settings.
    pub(crate) fn key(self) -> String {
        self.label().to_lowercase()
    }

    pub(crate) fn from_key(key: &str) -> Option<InstTab> {
        Self::ALL.into_iter().find(|t| t.key() == key)
    }

    fn icon(self) -> IconName {
        match self {
            InstTab::Overview => IconName::LayoutDashboard,
            InstTab::Mods => IconName::Puzzle,
            InstTab::ResourcePacks => IconName::Paintbrush,
            InstTab::Shaders => IconName::Sun,
            InstTab::Datapacks => IconName::Database,
            InstTab::Worlds => IconName::Globe,
            InstTab::Configs => IconName::FileCog,
            InstTab::Screenshots => IconName::Image,
            InstTab::Server => IconName::HardDrive,
            InstTab::Settings => IconName::SlidersHorizontal,
            InstTab::Logs => IconName::Stethoscope,
            InstTab::Performance => IconName::Activity,
        }
    }

    /// Resource packs, shaders and data packs: one "Packs" tab in the bar,
    /// with sub-tabs.
    pub(crate) fn is_pack(self) -> bool {
        matches!(self, InstTab::ResourcePacks | InstTab::Shaders | InstTab::Datapacks)
    }

    /// The addon class a tab lists, for the tabs that list addons.
    fn class(self) -> Option<u32> {
        match self {
            InstTab::Mods => Some(cf::CLASS_MODS),
            InstTab::ResourcePacks => Some(cf::CLASS_RESOURCE_PACKS),
            InstTab::Shaders => Some(cf::CLASS_SHADERS),
            InstTab::Datapacks => Some(cf::CLASS_DATAPACKS),
            _ => None,
        }
    }
}

/// The bar's tabs, left to right; `ResourcePacks` stands for "Packs".
const BAR: [InstTab; 8] = [
    InstTab::Overview,
    InstTab::Mods,
    InstTab::ResourcePacks,
    InstTab::Worlds,
    InstTab::Configs,
    InstTab::Screenshots,
    InstTab::Logs,
    InstTab::Performance,
];
// Settings and Server aren't bar tabs: the header's Settings and server
// buttons open them. "On this network" is a page of the Friends panel.

/// Where the header's server menu goes on the Server tab.
#[derive(Clone, Copy)]
enum ServerPlace {
    Page,
    Sync,
    Console,
}
/// The sub-tabs of "Packs".
const PACKS: [InstTab; 3] = [InstTab::ResourcePacks, InstTab::Shaders, InstTab::Datapacks];

/// The tabs of `hopper::update_list::KINDS`, in the same order.
const KIND_TABS: [InstTab; 4] = [InstTab::Mods, InstTab::ResourcePacks, InstTab::Shaders, InstTab::Datapacks];

/// An instance's pending updates by kind, as its content tabs count them.
fn update_counts(store: &Store, inst: &Instance) -> [usize; 4] {
    store
        .updates(&inst.root)
        .and_then(|u| u.ready())
        .map_or([0; 4], |u| hopper::update_list::counts(&inst.addons, u))
}

/// "5 mod updates" when they're all mods, else "9 updates".
fn updates_label(c: &[usize; 4]) -> String {
    let n: usize = c.iter().sum();
    let s = if n == 1 { "" } else { "s" };
    if n == c[0] { format!("{n} mod update{s}") } else { format!("{n} update{s}") }
}

/// "5 mods · 2 resource packs · 2 shaders": the kinds that have updates.
fn updates_breakdown(c: &[usize; 4]) -> String {
    const NAMES: [(&str, &str); 4] =
        [("mod", "mods"), ("resource pack", "resource packs"), ("shader", "shaders"), ("data pack", "data packs")];
    c.iter()
        .zip(NAMES)
        .filter(|(n, _)| **n > 0)
        .map(|(n, (one, many))| format!("{n} {}", if *n == 1 { one } else { many }))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Several kinds have updates.
fn updates_mixed(c: &[usize; 4]) -> bool {
    c.iter().filter(|n| **n > 0).count() > 1
}

/// The tab an update count opens: Mods when it has any, else the first
/// kind that does.
fn updates_tab(c: &[usize; 4]) -> Option<InstTab> {
    c.iter().position(|n| *n > 0).map(|i| KIND_TABS[i])
}

/// A tab's view, cached: it re-renders when it changes, not on every frame
/// of the header's and underline's motion.
pub(crate) fn cached(view: impl Into<AnyView>) -> AnyElement {
    view.into()
        .cached(StyleRefinement::default().size_full())
        .into_any_element()
}

fn id(prefix: &str, path: &Path) -> ElementId {
    ElementId::Name(format!("{prefix}:{}", path.display()).into())
}

/// What the Library asks the rest of the app to do.
pub enum LibraryEvent {
    /// Find content of a class for an instance; data packs go to `dest`
    /// (relative to the instance).
    Browse {
        root: PathBuf,
        class: u32,
        dest: Option<String>,
    },
    /// Find a modpack to install.
    BrowsePacks,
    /// One of the two ways to start, from the empty Library.
    First(crate::first_choices::FirstChoice),
    /// Open the setup, to bring in another launcher's games.
    BringIn,
    /// Search Browse for mods by name or id.
    Find { root: PathBuf, text: String },
    /// Show a project's page in Browse, installing into `root`.
    OpenProject { root: PathBuf, project: u64 },
    /// Compare a server with its pack (its Sync tab on the Servers page).
    Compare(PathBuf),
    /// A server's Logs & crashes (Servers page), on one crash report.
    ServerLogs(PathBuf, Option<String>),
}

impl EventEmitter<LibraryEvent> for LibraryView {}

/// Dragging the instance list's edge.
struct SidebarResize;

/// What a drag shows under the pointer: nothing.
struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Instance list widths in rem: narrowest open width, widest, and the
/// width below which letting go collapses it to the rail.
const SIDEBAR_MIN: f32 = 14.0;
const SIDEBAR_MAX: f32 = 36.0;
const SIDEBAR_COLLAPSE: f32 = 10.0;
const RAIL: f32 = 4.5;
/// The narrowest page (rem) the instance list may leave on its own: the
/// slim mods table needs about 12 rem before its name has any room, and the
/// hero's title and facts about 8 more: at 16 rem (zoom 175 in the smallest
/// window) names read "Ae2…" and the facts "Mi…". Below this the list folds
/// to its rail (not saved), as it does for the dock.
const LIST_PAGE_MIN: f32 = 20.0;
use crate::widgets::PAGE_MIN;

/// The header's levels for a narrow page (`widgets::Fit`): 1 "Update pack",
/// 2 its icon only, 3 Folder and the pack's page into ⋯, 4 Settings into ⋯,
/// 5 the paired server as its state dot, 6 Play as its icon, 7 History
/// into ⋯ (the page beside the mod peek at its widest).
const HEADER_FIT_MAX: usize = 7;
/// The least height (rem) a tab's content gets under the header; below it
/// the page scrolls instead of squeezing the list to nothing.
const DETAIL_CONTENT_MIN: f32 = 16.0;

/// Header buttons folded into its ⋯ menu for room.
#[derive(Clone, Copy)]
struct HeaderFold {
    folder: bool,
    settings: bool,
    history: bool,
}

pub struct LibraryView {
    /// The list's width while its edge is being dragged.
    drag_width: Option<f32>,
    /// The Mods table's notices as last drawn ([`AddonsView::notice_sig`]):
    /// the page redraws when they change, not on every redraw of the table.
    notice_sig: u64,
    /// The list is folded to its rail while a docked panel needs the room.
    squeezed: bool,
    /// The last fold or unfold was that one, not the player's: it snaps
    /// instead of sliding, so the page beside it has the width it was
    /// laid out for in the same frame (a slide while the window's edge is
    /// dragged left the header and toolbars fitted to the wrong width).
    fold_snap: bool,
    /// Instance groups folded shut.
    folded: std::collections::HashSet<String>,
    store: Entity<Store>,
    /// The Overview's modpack description, its GIFs playing.
    pack_desc: Entity<widgets::DescView>,
    /// The header's History button, for the open instance.
    history_btn: std::cell::RefCell<Option<Entity<crate::history_button::HistoryButton>>>,
    selected: Option<PathBuf>,
    tab: InstTab,
    /// The Friends panel is docked beside the page.
    friends_open: bool,
    /// The tab before the last switch, and when it happened, for the
    /// sliding underline and the hero's height.
    tab_from: InstTab,
    tab_moved: Option<Instant>,
    tab_serial: usize,
    /// Where each tab was last laid out, for the underline.
    /// (left, width) of each tab from the first one's left edge.
    tab_bounds: Rc<RefCell<Vec<(Pixels, Pixels)>>>,
    /// The pack sub-tab "Packs" opens on: the last one shown.
    last_pack: InstTab,
    /// The window's width and rem size at the last render, for fitting the
    /// tab bar.
    view_w: Pixels,
    rem: Pixels,
    /// Blurred pack art per icon file (None while it's being made).
    blurs: HashMap<PathBuf, Option<PathBuf>>,
    /// Folder size per instance (None while it's being counted).
    sizes: HashMap<PathBuf, Option<u64>>,
    /// Each paired server's last start crash, read when its instance is
    /// picked (the header's status dot); the Server tab's own read wins.
    crashes: HashMap<PathBuf, Option<hopper::crashdetect::Crash>>,
    /// The work area's width in rem, as of the last render.
    detail_w: f32,
    /// The header's pills and actions, and the tab bar, fitted to the room
    /// the page has (see `widgets::Fit`).
    hero_pills: widgets::Fit,
    /// The sync chips of the hero, settled in `detail` (see `sync_chip::settled`).
    sync_chips: Vec<crate::sync_chip::Chip>,
    hero_actions: widgets::Fit,
    /// The figures box over the header actions (`hero::HeroFit::stats`).
    hero_stats: widgets::Fit,
    tabs_fit: widgets::Fit,
    addons: Entity<AddonsView>,
    server: Entity<SyncPanel>,
    worlds: Entity<WorldsView>,
    configs: Entity<crate::configs_tab::ConfigsTab>,
    /// A mod's config beside the Mods tab, from its config button.
    config_panel: Option<Entity<crate::configs_tab::ConfigPanel>>,
    /// A config button was pressed: the panel is made on the next draw.
    pending_config: Option<(PathBuf, String)>,
    config_sub: Option<Subscription>,
    /// Bumped whenever the right-hand dock changes hands, so a click beside
    /// a panel that opens another one doesn't close the new one too (see
    /// `dismissable`).
    dock_gen: u64,
    /// `dock_gen` at the last left press outside the docked panel.
    dock_armed: Option<u64>,
    /// Instances whose linked Hopper Server was asked for config pushes
    /// (and sent this PC's settings) this session.
    config_synced: HashSet<PathBuf>,
    shots: Entity<ScreenshotsView>,
    settings: Entity<InstanceSettings>,
    logs: Entity<LogsView>,
    perf: Entity<crate::perf_view::PerfView>,
    /// The Friends panel, docked beside the page from the title bar.
    friends: Entity<crate::friends::FriendsPanel>,
    search: Entity<InputState>,
    query: String,
    /// The instance list and the instance's page (made on first draw, see
    /// `part.rs`): a redraw from the docked peek (a GIF in its
    /// description) or from the logo layer reuses them, mod table and all.
    parts: Option<(Entity<Part<Self>>, Entity<Part<Self>>)>,
    /// The page drew the mod table last time it drew (see `show_logos`).
    addons_drawn: std::cell::Cell<bool>,
    /// Plays the animated logos of the mod table and the peek.
    logo_layer: Entity<crate::logos::LogoLayer>,
    _subscriptions: Vec<Subscription>,
}

/// What can fill the right-hand dock: one at a time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dock {
    /// A mod's config file, from its config button.
    Config,
    /// A mod's (or an author's) page.
    Peek,
    Friends,
}

impl LibraryView {
    /// Whether the Friends panel is docked beside the page.
    pub fn friends_open(&self) -> bool {
        self.friends_open
    }

    /// Friends is open and has the dock (no config file or mod page in it).
    pub fn friends_shown(&self, cx: &App) -> bool {
        self.dock_tenant(cx) == Some(Dock::Friends)
    }

    /// Who is drawn in the right-hand dock. The three never stay open
    /// together (`take_dock`); the order is only for the frame in between.
    fn dock_tenant(&self, cx: &App) -> Option<Dock> {
        if self.config_shown().is_some() {
            Some(Dock::Config)
        } else if self.peek_shown(cx).is_some() {
            Some(Dock::Peek)
        } else if self.friends_open {
            Some(Dock::Friends)
        } else {
            None
        }
    }

    /// Makes `who` the dock's only tenant: the other two close, so nothing
    /// waits underneath to pop back. False, and nothing changes, when a
    /// config file with unsaved edits is open: the edits are never dropped
    /// for another panel (or for the same panel on another mod).
    fn take_dock(&mut self, who: Dock, cx: &mut Context<Self>) -> bool {
        if self.config_unsaved(cx) {
            self.refuse_unsaved(cx);
            return false;
        }
        self.dock_gen += 1;
        if who != Dock::Config && self.config_panel.is_some() {
            self.close_config_panel(cx);
        }
        if who != Dock::Friends && self.friends_open {
            self.friends_open = false;
            self.friends.update(cx, |f, cx| f.shown(false, cx));
        }
        if who != Dock::Peek {
            let peek = self.addons.read(cx).peek().clone();
            if peek.read(cx).is_open() {
                peek.update(cx, |p, cx| p.dismiss_peek(cx));
            }
        }
        cx.notify();
        true
    }

    /// The mod page's open state changed: when it opened, it takes the dock.
    fn peek_changed(&mut self, cx: &mut Context<Self>) {
        let peek = self.addons.read(cx).peek().clone();
        if peek.read(cx).is_open() && !self.take_dock(Dock::Peek, cx) {
            peek.update(cx, |p, cx| p.dismiss_peek(cx));
        }
        cx.notify();
    }

    /// The open config file has edits that aren't saved.
    fn config_unsaved(&self, cx: &App) -> bool {
        self.config_panel.as_ref().is_some_and(|p| p.read(cx).unsaved(cx) > 0)
    }

    /// Says "Not saved yet" inside the config panel (a toast sat over its
    /// close button), and brings the panel back into view if another tab is
    /// hiding it. The one place that rule's answer comes from, whatever
    /// tried to close or replace the panel.
    fn refuse_unsaved(&mut self, cx: &mut Context<Self>) {
        if self.config_shown().is_none() && self.selected.is_some() {
            self.set_tab(InstTab::Mods, cx);
        }
        if let Some(p) = self.config_panel.clone() {
            p.update(cx, |p, cx| p.flash_unsaved(cx));
        }
        cx.notify();
    }

    /// Closes the config panel, unless it holds unsaved edits.
    fn request_close_config(&mut self, cx: &mut Context<Self>) -> bool {
        if self.config_unsaved(cx) {
            self.refuse_unsaved(cx);
            return false;
        }
        self.close_config_panel(cx);
        true
    }

    /// A click beside the docked panel `who` (not the mod page: its view
    /// has its own, `BrowseView::frame`, which Browse uses too).
    fn dismiss_dock(&mut self, who: Dock, cx: &mut Context<Self>) {
        match who {
            Dock::Config => {
                self.request_close_config(cx);
            }
            Dock::Friends => self.set_friends(false, cx),
            Dock::Peek => {
                let peek = self.addons.read(cx).peek().clone();
                peek.update(cx, |p, cx| p.dismiss_peek(cx));
            }
        }
    }

    /// `panel` (the docked Friends or config panel, `width` rem wide) closing on
    /// a click anywhere else, as the mod page does: a left press outside
    /// arms it, and the release closes it only if the dock is still the same
    /// (a click that opens another panel swaps instead), a right press closes
    /// it at once. Not while a dialog is up, or for the popovers Friends
    /// draws beyond its edge. The strip over the resize handle counts as
    /// inside, so dragging the edge never dismisses.
    fn dismissable(&self, who: Dock, width: f32, panel: impl IntoElement, cx: &mut Context<Self>) -> Div {
        // The handle sticks out of the panel by this much (`widgets::side_panel`).
        const HANDLE: f32 = 0.25;
        let arm = cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            if this.dock_ignores_press(who, window, cx) {
                return;
            }
            if e.button == MouseButton::Left {
                this.dock_armed = Some(this.dock_gen);
            } else {
                this.dismiss_dock(who, cx);
            }
        });
        let release = cx.listener(move |this, _: &MouseUpEvent, window, cx| {
            let Some(at) = this.dock_armed.take() else { return };
            if this.dock_ignores_press(who, window, cx) {
                return;
            }
            // After the click's own handlers, which may open another panel.
            cx.defer_in(window, move |this, window, cx| {
                // Checked again: the click may have opened the palette (its
                // title-bar button) or a dialog, which the panel stays under.
                if this.dock_gen == at && this.dock_tenant(cx) == Some(who) && !this.dock_ignores_press(who, window, cx) {
                    this.dismiss_dock(who, cx);
                }
            });
        });
        div()
            .flex_none()
            .h_full()
            .w(rems(width + HANDLE))
            .ml(rems(-HANDLE))
            .pl(rems(HANDLE))
            .on_mouse_down_out(arm)
            .on_mouse_up_out(MouseButton::Left, release)
            .child(panel)
    }

    /// A press that isn't a click beside the panel: inside a dialog, sheet or
    /// the palette (`widgets::press_is_modal`), or in one of Friends' popovers.
    fn dock_ignores_press(&self, who: Dock, window: &mut Window, cx: &mut App) -> bool {
        widgets::press_is_modal(window, cx)
            || (who == Dock::Friends && self.friends.read(cx).popover_busy())
    }

    /// Esc: closes whatever is docked beside the page (a mod or author page,
    /// the Friends panel, a config file). False when nothing is docked.
    pub fn close_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(who) = self.dock_tenant(cx) else { return false };
        // Friends goes back a step (popover, friend's page) before it closes.
        if who == Dock::Friends && self.friends.update(cx, |f, cx| f.escape(window, cx)) {
            return true;
        }
        self.dismiss_dock(who, cx);
        true
    }

    /// The title bar's Friends button: dock or hide the panel.
    pub fn toggle_friends(&mut self, cx: &mut Context<Self>) {
        self.set_friends(!self.friends_open, cx);
    }

    /// Opens the Friends panel on "On this network", working on this
    /// instance.
    pub fn open_nearby(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if !self.select(root.clone(), cx) {
            return;
        }
        self.set_friends(true, cx);
        self.friends.update(cx, |f, cx| f.show_nearby(Some(root), cx));
    }

    fn set_friends(&mut self, open: bool, cx: &mut Context<Self>) {
        if open && !self.take_dock(Dock::Friends, cx) {
            return;
        }
        self.dock_gen += 1;
        self.friends_open = open;
        self.friends.update(cx, |f, cx| f.shown(open, cx));
        cx.notify();
    }

    /// The Friends panel, for its popover (drawn over the whole window).
    pub fn friends(&self) -> &Entity<crate::friends::FriendsPanel> {
        &self.friends
    }

    fn friends_event(&mut self, e: &crate::friends::FriendsEvent, cx: &mut Context<Self>) {
        use crate::friends::FriendsEvent;
        match e {
            FriendsEvent::Close => self.set_friends(false, cx),
            FriendsEvent::Show(root) => {
                self.select(root.clone(), cx);
            }
            FriendsEvent::Project(id) => {
                // The project page docks beside the content tabs.
                if self.tab.class().is_none() {
                    self.set_tab(InstTab::Mods, cx);
                }
                let id = *id;
                self.addons.update(cx, |a, cx| a.open_peek(id, cx));
            }
            FriendsEvent::Popover => {}
        }
    }

    /// Ctrl+F: the Mods search of the picked instance.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab.class().is_none() {
            self.set_tab(InstTab::Mods, cx);
        }
        self.addons.update(cx, |a, cx| a.focus_search(window, cx));
    }

    /// Where dropped files go: the picked instance, and the folder for the
    /// open tab (jars always go to mods).
    pub fn drop_target(&self, cx: &App) -> (Option<PathBuf>, String) {
        let folder = match self.tab {
            InstTab::ResourcePacks => "resourcepacks",
            InstTab::Shaders => "shaderpacks",
            InstTab::Datapacks => {
                // The data pack location shown.
                if let Some(f) = self.addons.read(cx).folder.clone() {
                    return (self.selected.clone(), f);
                }
                "mods"
            }
            InstTab::Worlds => "saves",
            InstTab::Screenshots => "screenshots",
            _ => "mods",
        };
        (self.selected.clone(), folder.to_string())
    }

    /// Selects an instance (from elsewhere in the app).
    pub fn open(&mut self, root: PathBuf, cx: &mut Context<Self>) -> bool {
        self.select(root, cx)
    }

    /// Picks the instance `delta` places up or down the list.
    pub fn step_instance(&mut self, delta: isize, cx: &mut Context<Self>) {
        let list: Vec<PathBuf> = self.ordered(cx).into_iter().flat_map(|(_, l)| l).collect();
        if list.is_empty() {
            return;
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|s| list.iter().position(|r| r == s))
            .map_or(0, |i| i as isize);
        let next = (at + delta).clamp(0, list.len() as isize - 1) as usize;
        self.select(list[next].clone(), cx);
    }

    pub fn selected(&self) -> Option<&PathBuf> {
        self.selected.as_ref()
    }

    pub fn addons(&self) -> &Entity<AddonsView> {
        &self.addons
    }

    /// What either table asks of the Library.
    fn addons_event(&mut self, event: &AddonsEvent, cx: &mut Context<Self>) {
        match event {
            AddonsEvent::AddContent { root, class } => cx.emit(LibraryEvent::Browse {
                root: root.clone(),
                class: *class,
                dest: None,
            }),
            AddonsEvent::AddTo { root, class, dest } => cx.emit(LibraryEvent::Browse {
                root: root.clone(),
                class: *class,
                dest: Some(dest.clone()),
            }),
            AddonsEvent::Find { root, text } => cx.emit(LibraryEvent::Find {
                root: root.clone(),
                text: text.clone(),
            }),
            AddonsEvent::OpenProject { root, project } => cx.emit(LibraryEvent::OpenProject {
                root: root.clone(),
                project: *project,
            }),
            AddonsEvent::Compare(server) => cx.emit(LibraryEvent::Compare(server.clone())),
            AddonsEvent::CollapseList => self.set_collapsed(true, cx),
            AddonsEvent::Config { root, file } => self.open_config_panel(root.clone(), file.clone(), cx),
            AddonsEvent::SeeCrash => self.see_crash(cx),
            AddonsEvent::ShowMods => {
                if self.tab != InstTab::Mods {
                    self.set_tab(InstTab::Mods, cx);
                }
            }
        }
    }

    /// Logs & crashes, on the last crash's report.
    fn see_crash(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.selected.clone() else { return };
        let source = self.store.update(cx, |s, _| s.crash(&root).map(|c| c.source.clone()));
        self.set_tab(InstTab::Logs, cx);
        let rel = source.and_then(|p| p.strip_prefix(&root).ok().map(|r| r.to_string_lossy().replace('\\', "/")));
        if let Some(rel) = rel {
            self.logs.update(cx, |l, cx| l.open_report(rel, cx));
        }
    }

    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search instances"));
        let addons = cx.new(|cx| AddonsView::new(store.clone(), window, cx));
        let server = cx.new(|cx| {
            let mut p = SyncPanel::new(store.clone(), window, cx);
            p.set_in_instance(true);
            p
        });
        let worlds = cx.new(|cx| WorldsView::new(store.clone(), window, cx));
        let configs = cx.new(|cx| crate::configs_tab::ConfigsTab::new(store.clone(), window, cx));
        let peek = addons.read(cx).peek().clone();
        let shots = cx.new(|cx| ScreenshotsView::new(store.clone(), window, cx));
        let settings = cx.new(|cx| InstanceSettings::new(store.clone(), window, cx));
        let logs = cx.new(|cx| LogsView::new(store.clone(), window, cx));
        let perf = cx.new(|cx| crate::perf_view::PerfView::new(store.clone(), window, cx));
        let friends = cx.new(|cx| crate::friends::FriendsPanel::new(store.clone(), window, cx));
        server.update(cx, |s, _| s.set_peek(peek.clone()));
        let control = server.read(cx).control().clone();
        let subs = vec![
            // The header's server dot and sync chip follow the panel's polls
            // and the Server tab's comparison and crash read.
            cx.observe(&control, |_, _, cx| cx.notify()),
            cx.observe(&server, |_, _, cx| cx.notify()),
            cx.subscribe(&server, |_, _, e: &crate::rigsync::SyncEvent, cx| {
                if let crate::rigsync::SyncEvent::SeeCrash(root, rel) = e {
                    cx.emit(LibraryEvent::ServerLogs(root.clone(), rel.clone()));
                }
                cx.notify()
            }),
            // A mod's page that opens takes the dock from the others.
            crate::browse::observe_peek(&peek, cx, |this, cx| this.peek_changed(cx)),
            cx.subscribe(&addons, |this, _, event, cx| this.addons_event(event, cx)),
            // The notice slot above the tabs shows the table's notices.
            cx.observe(&addons, |this, addons, cx| {
                let sig = addons.read(cx).notice_sig(cx);
                if sig != this.notice_sig {
                    this.notice_sig = sig;
                    cx.notify();
                }
            }),
            cx.subscribe(&logs, |this, _, event: &crate::logs::LogsEvent, cx| match event {
                crate::logs::LogsEvent::OpenMods => this.set_tab(InstTab::Mods, cx),
            }),
            cx.subscribe(&friends, |this, _, event, cx| this.friends_event(event, cx)),
            cx.subscribe(&worlds, |this, _, event, cx| this.content_event(event, cx)),
            cx.subscribe(&store, |this, _, event: &store::StoreEvent, cx| this.disk_event(event, cx)),
            cx.observe(&store, |this, _, cx| {
                this.ensure_selection(cx);
                this.follow_paired_server(cx);
                this.watch_paired(false, cx);
                cx.notify();
            }),
            cx.subscribe_in(&search, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = state.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
            }),
        ];
        let first_tab = {
            let st = store.read(cx).settings();
            let key = if st.instance_tab.is_empty() { &st.last_tab } else { &st.instance_tab };
            // Before "Last used", a switch picked Overview or Mods.
            let old_mods = st.unknown.get("instance_opens_mods").and_then(|v| v.as_bool()) == Some(true);
            InstTab::from_key(key).unwrap_or(if old_mods { InstTab::Mods } else { InstTab::Overview })
        };
        let pack_desc = cx.new(|cx| widgets::DescView::new(store.clone(), window, cx));
        let logos = addons.read(cx).logos().clone();
        let logo_layer = cx.new(|cx| crate::logos::LogoLayer::new(store.clone(), logos, window, cx));
        // Back in the window: the header's server dot is read once.
        let mut subs = subs;
        // The open tab's view is cached; the page around it no longer is (its
        // hero animates), so the tab misses the page's changes unless told.
        subs.push(cx.observe_self(|this, cx| {
            if let Some(tab) = this.tab_view() {
                App::notify(cx, tab);
            }
        }));
        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.server.update(cx, |p, cx| p.refresh_state(cx));
                // Packs installed or files added while Hopper was in the
                // background, in case their file events were missed.
                this.store.read(cx).disk_check();
            }
        }));
        let mut view = Self {
            drag_width: None,
            notice_sig: 0,
            squeezed: false,
            fold_snap: false,
            folded: Default::default(),
            store,
            pack_desc,
            history_btn: Default::default(),
            selected: None,
            tab: first_tab,
            friends_open: false,
            tab_from: first_tab,
            tab_moved: None,
            tab_serial: 0,
            tab_bounds: Default::default(),
            last_pack: InstTab::ResourcePacks,
            view_w: px(1440.),
            rem: px(16.),
            blurs: HashMap::new(),
            sizes: HashMap::new(),
            crashes: HashMap::new(),
            detail_w: 80.0,
            hero_pills: Default::default(),
            sync_chips: Vec::new(),
            hero_actions: Default::default(),
            hero_stats: Default::default(),
            tabs_fit: Default::default(),
            addons,
            server,
            worlds,
            configs,
            config_panel: None,
            pending_config: None,
            config_sub: None,
            dock_gen: 0,
            dock_armed: None,
            config_synced: HashSet::new(),
            shots,
            settings,
            logs,
            perf,
            friends,
            search,
            query: String::new(),
            parts: None,
            addons_drawn: Default::default(),
            logo_layer,
            _subscriptions: subs,
        };
        view.ensure_selection(cx);
        view.apply_args(cx);
        view
    }

    /// `--instance name` and `--tab mods|worlds|…`, for scripted runs.
    fn apply_args(&mut self, cx: &mut Context<Self>) {
        let args: Vec<String> = std::env::args().collect();
        let value = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1).cloned())
        };
        self.navigate(value("--instance").as_deref(), value("--tab").as_deref(), cx);
    }

    /// Picks an instance (part of its name) and a tab (start of its label).
    pub fn navigate(&mut self, instance: Option<&str>, tab: Option<&str>, cx: &mut Context<Self>) {
        if let Some(name) = instance {
            let name = name.to_lowercase();
            let root = self
                .store
                .read(cx)
                .instances()
                .iter()
                .find(|i| i.name.to_lowercase().contains(&name))
                .map(|i| i.root.clone());
            // Refused (unsaved config edits): stay put, don't go on to the
            // other instance's tab.
            if let Some(r) = root
                && !self.select(r, cx)
            {
                return;
            }
        }
        if let Some(t) = tab {
            let t = t.to_lowercase().replace(' ', "");
            // The old Friends nearby tab: now a page of the Friends panel.
            if ["peers", "nearby", "onthisnetwork", "friendsnearby"].iter().any(|k| k.starts_with(t.as_str()) && t.len() >= 4) {
                if let Some(root) = self.selected.clone() {
                    self.open_nearby(root, cx);
                }
                return;
            }
            if let Some(tab) = InstTab::ALL
                .into_iter()
                .find(|x| x.label().to_lowercase().replace(' ', "").starts_with(&t))
            {
                self.set_tab(tab, cx);
            }
        }
    }

    /// Keeps a valid instance picked.
    /// On the Server tab, points the compare panel at the paired server once
    /// it is known: at startup the tab opens before the servers have loaded.
    fn follow_paired_server(&mut self, cx: &mut Context<Self>) {
        if self.tab != InstTab::Server {
            return;
        }
        let Some(root) = self.selected.as_ref() else { return };
        let Some(server) = self.store.read(cx).server_of(root).map(|s| s.root.clone()) else {
            return;
        };
        if self.server.read(cx).server() != Some(server.as_path()) {
            self.server.update(cx, |p, cx| p.show(server, cx));
        }
    }

    /// Points the server control at the picked instance's server (for the
    /// header's Start / Stop) and reads its last start's crash, off the UI
    /// thread: once, or again when `again`.
    fn watch_paired(&mut self, again: bool, cx: &mut Context<Self>) {
        let Some(root) = self.selected.as_ref() else { return };
        let Some(server) = self.store.read(cx).server_of(root).map(|s| s.root.clone()) else {
            return;
        };
        self.server.update(cx, |p, cx| {
            p.watch(server.clone(), cx);
            if again {
                p.refresh_state(cx);
                p.refresh_crash(server.clone(), cx);
            }
        });
        if !again && self.crashes.contains_key(&server) {
            return;
        }
        self.crashes.entry(server.clone()).or_insert(None);
        cx.spawn(async move |this, cx| {
            let r = server.clone();
            let crash = cx
                .background_spawn(async move { hopper::crashscan::last_crash(&r) })
                .await;
            this.update(cx, |this, cx| {
                this.crashes.insert(server, crash);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A server's dot color, state word and, when its last start crashed,
    /// why: the Server tab's reading when it has one, else the header's.
    fn server_state(&self, root: &Path, cx: &App) -> (Hsla, &'static str, Option<String>) {
        let panel = self.server.read(cx);
        let crash = match panel.crash_of(root) {
            Some(c) => c.cloned(),
            None => self.crashes.get(root).cloned().flatten(),
        };
        let ctl = panel.control().read(cx);
        // The panel didn't answer: no state to show.
        if ctl.cant_reach(root) {
            return (cx.theme().muted_foreground, "unreachable", Some(format!("Can't reach {}", ctl.panel_name(cx))));
        }
        let store = self.store.read(cx);
        let stats = ctl.stats_of(root).or_else(|| store.panel_stats(root));
        let pinged = store.status(root).map(|s| matches!(s, hopper::server::Status::Online { .. }));
        let busy = ctl.stats_of(root).and(ctl.busy());
        let (color, word) = crate::server_control::state_of(stats, pinged, crash.is_some(), busy, cx);
        let reason = crash
            .filter(|_| word.starts_with("crashed"))
            .map(|c| crate::rigsync::crash_reason(&c));
        (color, word, reason)
    }

    /// The Server tab, on the part the header's server menu asked for.
    fn open_server_tab(&mut self, to: ServerPlace, cx: &mut Context<Self>) {
        self.set_tab(InstTab::Server, cx);
        match to {
            ServerPlace::Page => {}
            ServerPlace::Sync => self.server.update(cx, |p, cx| p.open_sync(cx)),
            ServerPlace::Console => self.server.update(cx, |p, cx| p.open_console(cx)),
        }
    }

    fn ensure_selection(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if self
            .selected
            .as_ref()
            .is_some_and(|s| store.instance(s).is_some())
        {
            return;
        }
        // The one picked last time, else the first in the list.
        let last = PathBuf::from(&store.settings().last_instance);
        let pick = if store.instance(&last).is_some() {
            Some(last)
        } else {
            self.ordered(cx).into_iter().flat_map(|(_, l)| l).next()
        };
        if let Some(root) = pick {
            self.switch_to(root, cx);
        }
    }

    /// Shows the instance at `root`. False, and nothing changes, when that
    /// would drop unsaved config edits (the same "Not saved yet" as every
    /// other way of closing or replacing the panel): callers that go on to
    /// do something for `root` stop on false.
    fn select(&mut self, root: PathBuf, cx: &mut Context<Self>) -> bool {
        if self.selected.as_ref().is_some_and(|s| *s != root) && self.config_unsaved(cx) {
            self.refuse_unsaved(cx);
            return false;
        }
        self.switch_to(root, cx);
        true
    }

    /// `select` without the unsaved-edits guard, for when the instance on
    /// show is gone and there is nothing left to keep the panel for.
    fn switch_to(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("lib.select");
        // The docked panels belong to the instance they were opened on: a
        // config file or mod page left up would show the old instance's data.
        if self.selected.as_ref().is_some_and(|s| *s != root) {
            if self.config_panel.is_some() {
                self.close_config_panel(cx);
            }
            self.pending_config = None;
            let peek = self.addons.read(cx).peek().clone();
            if peek.read(cx).is_open() {
                peek.update(cx, |p, cx| p.peek_project(root.clone(), None, cx));
            }
        }
        self.selected = Some(root.clone());
        // "On this network" in the Friends panel follows the open instance.
        self.friends.update(cx, |f, cx| f.set_instance(Some(root.clone()), cx));
        self.store.read(cx).watch_open(Some(root.clone()));
        self.watch_paired(true, cx);
        let key = root.to_string_lossy().to_string();
        self.store.update(cx, |s, _| {
            if s.settings().last_instance != key {
                s.update_settings_quietly(|st| st.last_instance = key);
            }
        });
        self.want_tab_images(cx);
        cx.notify();
    }

    /// Opens a project's page docked beside an instance, on the Mods tab
    /// unless the tab shown already has the panel.
    pub fn peek(&mut self, root: PathBuf, project: u64, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&root) && !self.select(root.clone(), cx) {
            return;
        }
        if self.tab.class().is_none() && !matches!(self.tab, InstTab::Server | InstTab::Datapacks) {
            self.set_tab(InstTab::Mods, cx);
        }
        let peek = self.addons.read(cx).peek().clone();
        peek.update(cx, |p, cx| {
            // Not a toggle: the same project stays open.
            if p.selected_id() != Some(project) {
                p.peek_project(root, Some(project), cx);
            }
        });
        cx.notify();
    }

    /// Where the Library is, for back and forward: the instance, its tab
    /// and the project open beside it.
    pub(crate) fn nav_loc(&self, cx: &App) -> (Option<PathBuf>, InstTab, Option<u64>) {
        let peek = self.addons.read(cx).peek().read(cx).selected_id();
        (self.selected.clone(), self.tab, peek)
    }

    /// The project panel beside the instance, watched for back and forward.
    pub(crate) fn peek_view(&self, cx: &App) -> Entity<crate::browse::BrowseView> {
        self.addons.read(cx).peek().clone()
    }

    /// Goes back (or forward) to a place `nav_loc` gave.
    pub(crate) fn nav_restore(
        &mut self,
        inst: Option<PathBuf>,
        tab: InstTab,
        peek: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if let Some(r) = inst
            && self.selected.as_ref() != Some(&r)
            && !self.select(r, cx)
        {
            return;
        }
        self.set_tab(tab, cx);
        let Some(root) = self.selected.clone() else { return };
        let view = self.addons.read(cx).peek().clone();
        view.update(cx, |p, cx| {
            if p.selected_id() != peek {
                p.peek_back(root, peek, cx);
            }
        });
    }

    /// Opens a content tab with its Updates filter on.
    fn open_updates(&mut self, tab: InstTab, cx: &mut Context<Self>) {
        self.set_tab(tab, cx);
        self.addons.update(cx, |a, cx| a.show_updates(cx));
    }

    fn set_tab(&mut self, tab: InstTab, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("lib.set_tab");
        if tab.is_pack() {
            self.last_pack = tab;
        }
        if self.tab == InstTab::Server && tab != InstTab::Server {
            self.server.update(cx, |p, cx| p.hidden(cx));
        }
        if tab != self.tab {
            let (a, b) = (self.tab as i32, tab as i32);
            crate::hero_drift::kick(1., (b - a).signum() as f32);
            self.tab_from = self.tab;
            self.tab_moved = Some(Instant::now());
            self.tab_serial += 1;
        }
        self.tab = tab;
        let key = tab.key();
        self.store.update(cx, |s, _| {
            if s.settings().last_tab != key {
                s.update_settings_quietly(|st| st.last_tab = key);
            }
        });
        self.want_tab_images(cx);
        cx.notify();
    }

    /// Files changed outside Hopper in the open instance: the tab showing
    /// them reads them again.
    fn disk_event(&mut self, event: &store::StoreEvent, cx: &mut Context<Self>) {
        use hopper::disk_watch::Area;
        // The paired server's crash reports changed: its dot and reason read
        // them again (the crash notices do it themselves).
        if let store::StoreEvent::CrashesChanged(server) = event {
            let paired = self.selected.as_ref().and_then(|r| self.store.read(cx).server_of(r)).map(|s| s.root.clone());
            if paired.as_ref() == Some(server) {
                self.watch_paired(true, cx);
            }
            return;
        }
        let store::StoreEvent::DiskContent(root, area) = event else { return };
        if self.selected.as_ref() != Some(root) {
            return;
        }
        let shown = match area {
            Area::Mods => self.tab == InstTab::Mods,
            Area::ResourcePacks => self.tab == InstTab::ResourcePacks,
            Area::ShaderPacks => self.tab == InstTab::Shaders,
            Area::Worlds => matches!(self.tab, InstTab::Worlds | InstTab::Datapacks),
            Area::Screenshots => self.tab == InstTab::Screenshots,
        };
        if shown {
            self.want_tab_images(cx);
        }
    }

    fn content_event(&mut self, event: &ContentEvent, cx: &mut Context<Self>) {
        let Some(root) = self.selected.clone() else { return };
        match event {
            // Only a server on a Hopper Server opens its Files tab.
            ContentEvent::OpenFiles(_) => {}
            ContentEvent::Browse { class, dest } => cx.emit(LibraryEvent::Browse {
                root,
                class: *class,
                dest: dest.clone(),
            }),
        }
    }

    /// Points the tab's view at the picked instance.
    fn want_tab_images(&mut self, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("lib.want_tab_images");
        let Some(root) = self.selected.clone() else {
            return;
        };
        // A tab without a list: the Mods table stays on this instance, for
        // the notice slot above the tabs.
        if self.tab.class().is_none() {
            self.addons.update(cx, |a, cx| a.follow(&root, cx));
        }
        match self.tab {
            InstTab::Overview => {
                self.load_overview(root, cx);
                return;
            }
            InstTab::Worlds => {
                self.worlds.update(cx, |w, cx| w.show_for(root, cx));
                return;
            }
            InstTab::Configs => {
                self.configs.update(cx, |w, cx| w.show_for(root, cx));
                return;
            }
            InstTab::Screenshots => {
                self.shots.update(cx, |w, cx| w.show_for(root, cx));
                return;
            }
            InstTab::Settings => {
                self.settings.update(cx, |w, cx| w.show_for(root, cx));
                return;
            }
            InstTab::Logs => {
                self.logs.update(cx, |w, cx| w.show_for(root.clone(), cx));
                // Looked at: the tab's dot goes, and so does the crash banner.
                if let Some(inst) = self.store.read(cx).instance(&root).cloned()
                    && let Some((key, _)) = self.logs_news(&inst, cx)
                {
                    self.store.update(cx, |s, cx| s.hide_notice(&key, cx));
                }
                if let Some(c) = self.store.update(cx, |s, _| s.crash(&root).cloned()) {
                    let key = Self::crash_banner_key(&root, &c);
                    self.store.update(cx, |s, cx| s.hide_notice(&key, cx));
                }
                return;
            }
            InstTab::Performance => {
                self.perf.update(cx, |w, cx| w.show_for(root, cx));
                return;
            }
            _ => {}
        }
        if self.tab == InstTab::Server {
            // A mod page left open on another tab doesn't follow here.
            let peek = self.addons.read(cx).peek().clone();
            peek.update(cx, |p, cx| p.peek_project(root.clone(), None, cx));
            let server = self.store.read(cx).server_of(&root).map(|s| s.root.clone());
            if let Some(s) = server {
                self.server.update(cx, |p, cx| p.show(s, cx));
            }
            return;
        }
        let Some(class) = self.tab.class() else {
            return;
        };
        self.addons.update(cx, |a, cx| a.show_for(root, class, cx));
    }

    /// Asks for the page of the instance's modpack.
    fn load_overview(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let id = self
            .store
            .read(cx)
            .instance(&root)
            .and_then(|i| i.pack.as_ref())
            .map_or(0, |p| p.project_id);
        self.store.update(cx, |s, _| s.want_pack_page(id));
    }

    /// Starts blurring `icon` for the hero backdrop, once.
    fn want_blur(&mut self, icon: &Path, cx: &mut Context<Self>) {
        if self.blurs.contains_key(icon) {
            return;
        }
        let icon = icon.to_path_buf();
        self.blurs.insert(icon.clone(), None);
        cx.spawn(async move |this, cx| {
            let src = icon.clone();
            let r = cx
                .background_spawn(async move {
                    crate::hero_drift::prepare(&src);
                    hopper::imgcache::blurred(&src)
                })
                .await;
            match r {
                Ok(p) => {
                    this.update(cx, |this, cx| {
                        this.blurs.insert(icon, Some(p));
                        cx.notify();
                    })
                    .ok();
                }
                Err(e) => log::debug!("blur {}: {e:#}", icon.display()),
            }
        })
        .detach();
    }

    /// Starts counting the instance folder's size, once per run.
    fn want_size(&mut self, root: &Path, cx: &mut Context<Self>) {
        if self.sizes.contains_key(root) {
            return;
        }
        let root = root.to_path_buf();
        self.sizes.insert(root.clone(), None);
        cx.spawn(async move |this, cx| {
            let dir = root.clone();
            let n = cx
                .background_spawn(async move { hopper::instance_ops::folder_size(&dir) })
                .await;
            this.update(cx, |this, cx| {
                this.sizes.insert(root, Some(n));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether a tab switch is still moving (underline, hero height).
    fn moving(&self) -> bool {
        self.tab_moved.is_some_and(|t| t.elapsed() < MOTION)
    }

    /// Instance roots by group (ungrouped first), sorted and filtered.
    fn ordered(&self, cx: &App) -> Vec<(String, Vec<PathBuf>)> {
        let store = self.store.read(cx);
        let settings = store.settings();
        let mut groups: BTreeMap<String, Vec<&Instance>> = BTreeMap::new();
        for inst in store.instances() {
            if !hopper::fuzzy::words_match(&self.query, &[&inst.name]) {
                continue;
            }
            let g = settings
                .groups
                .get(inst.root.to_string_lossy().as_ref())
                .cloned()
                .unwrap_or_default();
            groups.entry(g).or_default().push(inst);
        }
        let recent = settings.library_by_recent;
        groups
            .into_iter()
            .map(|(g, mut list)| {
                list.sort_by(|a, b| {
                    let by_name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
                    if recent {
                        b.last_played.cmp(&a.last_played).then_with(by_name)
                    } else {
                        by_name()
                    }
                });
                (g, list.into_iter().map(|i| i.root.clone()).collect())
            })
            .collect()
    }

    fn play(&mut self, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        crate::hero_drift::kick(1.6, 0.);
        let native = self.store.read(cx).settings().launch_native;
        if native && !hopper::msauth::has_saved_login() {
            crate::dialogs::open_sign_in(self.store.clone(), window, cx);
            return;
        }
        if let Err(e) = self.store.update(cx, |s, _| s.play(root)) {
            window.push_notification(
                gpui_kit::component::notification::Notification::warning(e),
                cx,
            );
        }
    }

    fn confirm_stop(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let name = store
            .read(cx)
            .instance(&root)
            .map(|i| i.name.clone())
            .unwrap_or_default();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (store, root) = (store.clone(), root.clone());
            alert
                .title(format!("Stop {name}?"))
                .description(
                    "Minecraft closes without saving. Use the game's menu to quit when you can.",
                )
                .confirm()
                .ok_text("Stop game")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    store.read(cx).stop(&root);
                    true
                })
        });
    }

    // ---- instance list -------------------------------------------------

    fn set_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.fold_snap = false;
        self.store.update(cx, |s, cx| {
            s.update_settings(|st| st.sidebar_collapsed = collapsed, cx)
        });
    }

    /// The list's edge was let go: collapse below the threshold, else keep
    /// the new width.
    fn end_resize(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.drag_width.take() else { return };
        self.fold_snap = false;
        self.store.update(cx, |s, cx| {
            s.update_settings(
                |st| {
                    if w < SIDEBAR_COLLAPSE {
                        st.sidebar_collapsed = true;
                    } else {
                        st.sidebar_collapsed = false;
                        st.sidebar_width = w.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
                    }
                },
                cx,
            )
        });
        cx.notify();
    }

    /// Whether the instance list is folded to the rail, its width in rem,
    /// and the width it grows or shrinks from as it folds or opens.
    fn sidebar_size(&self, cx: &App) -> (bool, f32, f32) {
        let settings = self.store.read(cx).settings();
        let saved = settings.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        let (collapsed, width) = match self.drag_width {
            Some(w) if w < SIDEBAR_COLLAPSE => (true, RAIL),
            Some(w) => (false, w.clamp(SIDEBAR_MIN, SIDEBAR_MAX)),
            None if settings.sidebar_collapsed || self.squeezed => (true, RAIL),
            None => (false, saved),
        };
        let from = if self.fold_snap {
            width
        } else if collapsed {
            saved
        } else {
            RAIL
        };
        (collapsed, width, from)
    }

    /// The instance list or the rail, drawn in a part of its own.
    fn sidebar_list(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.sidebar_size(cx) {
            (true, ..) => self.rail(cx).into_any_element(),
            (false, width, _) => self.full_sidebar(width, cx).into_any_element(),
        }
    }

    /// The instance list, or a narrow rail of icons when collapsed. Drag
    /// its edge to resize; below the minimum it collapses. Toggling slides
    /// the width. `list` ([`Self::sidebar_list`]) keeps its final width
    /// meanwhile (clipped), so it's drawn once, not per frame.
    fn sidebar(&self, list: Entity<Part<Self>>, cx: &mut Context<Self>) -> AnyElement {
        let (collapsed, width, from) = self.sidebar_size(cx);
        let inner = AnyView::from(list).cached(StyleRefinement::default().w(rems(width)).flex_none().h_full());
        let theme = cx.theme();
        let (handle_bg, active) = (theme.primary, self.drag_width.is_some());
        div()
            .relative()
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(div().size_full().overflow_hidden().child(inner))
            .child(
                div()
                    .id("sidebar-resize")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(rems(-0.25))
                    .w(rems(0.5))
                    .cursor_col_resize()
                    .when(active, |d| d.bg(handle_bg.opacity(0.5)))
                    .hover(move |s| s.bg(handle_bg.opacity(0.35)))
                    .on_drag(SidebarResize, |_, _, _, cx| cx.new(|_| Blank)),
            )
            .with_animation(
                ElementId::Name(format!("sidebar:{collapsed}").into()),
                Animation::new(std::time::Duration::from_millis(220))
                    .with_easing(ease_out_quint()),
                move |el, t| el.w(rems(from + (width - from) * t)),
            )
            .into_any_element()
    }

    fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let roots: Vec<PathBuf> = self.ordered(cx).into_iter().flat_map(|(_, l)| l).collect();
        let view = cx.entity();
        let store = self.store.read(cx);
        let theme = cx.theme();
        let items: Vec<AnyElement> = roots
            .into_iter()
            .filter_map(|root| {
                let inst = store.instance(&root)?;
                let icon = inst
                    .icon
                    .as_deref()
                    .and_then(|u| store.image(u))
                    .map(Path::to_path_buf);
                let picked = self.selected.as_deref() == Some(root.as_path());
                let playing = store.running(&root).is_some();
                let name = inst.name.clone();
                let r = root.clone();
                Some(
                    div()
                        .id(id("rail", &root))
                        .relative()
                        .p_0p5()
                        .rounded(theme.radius_lg)
                        .border_2()
                        .clickable(cx)
                        .border_color(if picked { theme.primary } else { theme.transparent })
                        .when(picked, |d| {
                            d.shadow(vec![
                                BoxShadow::new(px(0.), px(4.), theme.primary.opacity(0.35)).blur_radius(px(14.)),
                            ])
                        })
                        .hover(|s| s.bg(theme.list_hover))
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(w, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select(r.clone(), cx);
                        }))
                        .context_menu({
                            let (view, root) = (view.clone(), root.clone());
                            move |menu, window, cx| instance_menu(menu, &view, &root, None, window, cx)
                        })
                        .child(widgets::thumb(icon.as_deref(), rems(2.5), cx))
                        .when(playing, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .right_0()
                                    .size_2p5()
                                    .rounded_full()
                                    .border_2()
                                    .border_color(theme.sidebar)
                                    .bg(theme.success),
                            )
                        })
                        .into_any_element(),
                )
            })
            .collect();
        v_flex()
            .w(rems(4.5))
            .h_full()
            .items_center()
            .pt_3()
            .gap_2()
            .child(
                Button::new("expand-sidebar")
                    .ghost()
                    .small()
                    .icon(IconName::PanelLeftOpen)
                    .tooltip(if self.squeezed { "No room for the list at this size" } else { "Show instance list" })
                    .on_click(cx.listener(|this, _, _, cx| this.set_collapsed(false, cx))),
            )
            .child(
                Button::new("rail-new")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .tooltip("New instance")
                    .on_click(cx.listener(|this, _, window, cx| {
                        crate::dialogs::open_create(this.store.clone(), window, cx)
                    })),
            )
            .child(
                Button::new("rail-find-pack")
                    .ghost()
                    .small()
                    .icon(IconName::Package)
                    .tooltip("Find a modpack")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(LibraryEvent::BrowsePacks))),
            )
            .child(div().w_8().h_px().my_1().bg(theme.sidebar_border))
            .child(
                v_flex()
                    .id("rail-list")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .pb_3()
                    .children(items)
                    .overflow_y_scrollbar(),
            )
    }

    fn full_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let recent = self.store.read(cx).settings().library_by_recent;
        v_flex()
            .w(rems(width))
            .h_full()
            .child(
                v_flex()
                    .gap_3()
                    .px_4()
                    .pt_4()
                    .pb_3()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(div().text_lg().font_semibold().child("Instances"))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("new-instance")
                                            .icon(IconName::Plus)
                                            .small()
                                            .ghost()
                                            .tooltip("New instance")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                crate::dialogs::open_create(
                                                    this.store.clone(),
                                                    window,
                                                    cx,
                                                )
                                            })),
                                    )
                                    .child(
                                        Button::new("get-packs")
                                            .icon(IconName::Package)
                                            .small()
                                            .ghost()
                                            .tooltip("Find a modpack")
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(LibraryEvent::BrowsePacks)
                                            })),
                                    )
                                    .child(
                                        Button::new("import-pack")
                                            .icon(IconName::Download)
                                            .small()
                                            .ghost()
                                            .tooltip("Import a modpack zip or .mrpack")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                crate::dialogs::import_pack(this.store.clone(), window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("redeem-code")
                                            .icon(IconName::Link)
                                            .small()
                                            .ghost()
                                            .tooltip("Install from a share code")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                crate::dialogs::open_redeem(this.store.clone(), window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("collapse-sidebar")
                                            .icon(IconName::PanelLeftClose)
                                            .small()
                                            .ghost()
                                            .tooltip("Hide instance list")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.set_collapsed(true, cx)
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        widgets::search_input(&self.search)
                            .small()
                            .prefix(Icon::new(IconName::Search).small())
                            .cleanable(true),
                    )
                    .child(self.sort_bar(recent, cx)),
            )
            .child(self.instance_list(cx))
    }

    /// Name or Recent, styled like Browse's sort row: a SORT label and a
    /// track whose two halves share the width, the picked one tinted.
    fn sort_bar(&self, recent: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, fg, hover, track, radius, color) =
            (theme.muted_foreground, theme.foreground, theme.list_hover, theme.muted, theme.radius, theme.primary);
        let button = |key: &'static str, label: &'static str, icon: IconName, by_recent: bool, cx: &mut Context<Self>| {
            let on = by_recent == recent;
            h_flex()
                .id(ElementId::Name(format!("lib-sort-{key}").into()))
                .flex_1()
                .justify_center()
                .h_7()
                .px_2()
                .gap_1p5()
                .rounded(radius)
                .text_sm()
                .clickable(cx)
                .child(Icon::new(icon).small())
                .child(label)
                .map(|d| {
                    if on {
                        d.bg(color.opacity(0.15)).text_color(crate::theme::ink(color)).font_medium()
                    } else {
                        d.text_color(muted).hover(move |s| s.bg(hover).text_color(fg))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if by_recent != recent {
                        this.store.update(cx, |s, cx| s.update_settings(|st| st.library_by_recent = by_recent, cx));
                    }
                }))
        };
        h_flex()
            .w_full()
            .gap_2()
            .child(div().flex_none().text_xs().font_semibold().text_color(muted).child("SORT"))
            .child(
                h_flex()
                    .flex_1()
                    .p_0p5()
                    .gap_0p5()
                    .rounded(cx.theme().radius_lg)
                    .bg(track)
                    .child(button("name", "Name", IconName::ArrowDownAZ, false, cx))
                    .child(button("recent", "Recent", IconName::Clock, true, cx)),
            )
    }

    fn instance_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let groups = self.ordered(cx);
        let empty = groups.is_empty();
        let mut list = v_flex()
            .id("instance-list")
            .flex_1()
            .min_h_0()
            .px_2()
            .pb_3()
            .gap_0p5();
        for (name, roots) in groups {
            let folded = !name.is_empty() && self.folded.contains(&name);
            if !name.is_empty() {
                let g = name.clone();
                let theme = cx.theme();
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("group:{name}")))
                        .px_2()
                        .pt_3()
                        .pb_1()
                        .gap_2()
                        .text_xs()
                        .font_semibold()
                        .clickable(cx)
                        .text_color(theme.muted_foreground)
                        .hover(|s| s.text_color(theme.foreground))
                        .child(
                            Icon::new(if folded {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .xsmall(),
                        )
                        .child(name.to_uppercase())
                        .child(roots.len().to_string())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.folded.remove(&g) {
                                this.folded.insert(g.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            if folded {
                continue;
            }
            for root in roots {
                list = list.child(self.instance_row(&root, cx));
            }
        }
        if empty {
            list = list.child(if self.query.is_empty() {
                // The choices are in the pane beside it.
                widgets::empty_state(
                    IconName::Package,
                    "No instances yet",
                    Some("Your instances will show up here.".into()),
                    cx,
                )
            } else {
                widgets::empty_state(IconName::Search, "No instance matches", None, cx)
            });
        }
        list.overflow_y_scrollbar()
    }

    fn instance_row(&self, root: &Path, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(inst) = store.instance(root) else {
            return div().into_any_element();
        };
        let picked = self.selected.as_deref() == Some(root);
        let playing = store.running(root).is_some();
        let pack_update = store.pack_update(inst).is_some();
        let counts = update_counts(store, inst);
        let mod_updates: usize = counts.iter().sum();
        let icon = inst
            .icon
            .as_deref()
            .and_then(|u| store.image(u))
            .map(Path::to_path_buf);
        let mut sub = format!(
            "{} · {}",
            inst.game_version,
            store::loader_label(&inst.loader)
        );
        if let Some(p) = &inst.pack
            && !p.version.is_empty()
        {
            sub.push_str(&format!(" · v{}", p.version));
        }
        // A pack update runs behind its closed dialog: the row says how far.
        let pack_job = store.pack_job(root).map(|(to, j)| {
            sub = pack_job_line(&to, &j);
            j.progress
        });
        let name = inst.name.clone();
        let theme = cx.theme();
        let group: SharedString = format!("row:{}", root.display()).into();
        // One update signal: a pack update covers the mods too.
        let what = updates_label(&counts);
        let breakdown = if updates_mixed(&counts) { format!(" ({})", updates_breakdown(&counts)) } else { String::new() };
        let signal = if pack_update {
            Some((
                widgets::chip(cx.theme().primary).xsmall().child("Update"),
                if mod_updates > 0 {
                    format!("Pack update available, and {what}{breakdown}")
                } else {
                    "Pack update available".to_string()
                },
                None,
            ))
        } else if mod_updates > 0 {
            Some((
                widgets::chip(cx.theme().info).xsmall().child(format!("{mod_updates}")),
                format!("{what}{breakdown}"),
                updates_tab(&counts),
            ))
        } else {
            None
        };
        let sub_tip = SharedString::from(sub.clone());

        let thumb = div()
            .relative()
            .flex_none()
            .child(widgets::thumb(icon.as_deref(), rems(2.5), cx))
            .when(!playing, |d| {
                let root = root.to_path_buf();
                d.child(
                    div()
                        .id(id("row-play", &root))
                        .absolute()
                        .inset_0()
                        .rounded(theme.radius)
                        .bg(theme.overlay)
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(0.)
                        .group_hover(group.clone(), |s| s.opacity(1.))
                        .clickable(cx)
                        // Shown while focused too, not only on hover.
                        .focus_visible({
                            let ring = widgets::focus_shadow(cx);
                            move |s| s.opacity(1.).shadow(ring)
                        })

                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Play").build(window, cx)
                        })
                        .child(Icon::new(IconName::Play).text_color(theme.foreground))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.play(&root, window, cx);
                        })),
                )
            });

        let select_root = root.to_path_buf();
        let menu_root = root.to_path_buf();
        let menu_view = cx.entity();
        h_flex()
            .id(id("row", root))
            .group(group)
            .relative()
            .gap_3()
            .px_2()
            .py_1p5()
            .rounded(theme.radius_lg)
            .clickable(cx)
            .when(picked, |r| widgets::row_selected(r, cx))
            .when(!picked, |r| r.hover(|s| widgets::row_hover(s, cx)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select(select_root.clone(), cx);
            }))
            .child(thumb)
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    // In the row's padding, so the row keeps its height.
                    .when_some(pack_job, |d, p| {
                        d.child(
                            div().absolute().left_0().right_0().bottom_neg_1().child(
                                gpui_kit::component::progress::Progress::new(id("row-pack-bar", root))
                                    .xsmall()
                                    .value(p.unwrap_or(0.0) * 100.0),
                            ),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_medium()
                                    .truncate()
                                    .child(name),
                            )
                            .when(playing, |r| {
                                r.child(widgets::chip(cx.theme().success).xsmall().child("Playing"))
                            })
                            .when_some(signal, |r, (tag, tip, open)| {
                                let tip = SharedString::from(tip);
                                let root = root.to_path_buf();
                                r.child(
                                    div()
                                        .id(id("row-update", &root))
                                        .flex_none()
                                        .child(tag)
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                                        })
                                        // The count opens the updates, as the header's does.
                                        .when_some(open, |d, tab| {
                                            d.on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                if this.selected.as_ref() != Some(&root) && !this.select(root.clone(), cx) {
                                                    return;
                                                }
                                                this.open_updates(tab, cx);
                                            }))
                                        }),
                                )
                            }),
                    )
                    .child(
                        // The whole width, so "NeoForge 21.1.x" fits; a
                        // tooltip has it all when it doesn't.
                        widgets::caption(sub, cx)
                            .id(id("row-sub", root))
                            .text_xs()
                            .min_w_0()
                            .truncate()
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(sub_tip.clone()).build(window, cx)
                            }),
                    ),
            )
            .context_menu(move |menu, window, cx| instance_menu(menu, &menu_view, &menu_root, None, window, cx))
            .into_any_element()
    }

    fn duplicate(&mut self, root: &Path, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if let Some(full) = store.instance(root).cloned() {
            // Another launcher's instance is copied into Hopper's folder.
            if !full.source.is_empty() {
                let dest = PathBuf::from(&store.settings().instances_root);
                store.spawn_job(format!("Copying {} into Hopper", full.name), move |job| {
                    Ok(Msg::InstanceChanged(hopper::instance_ops::copy_into(&full, &dest, job)?))
                });
                return;
            }
            store.spawn_job(format!("Duplicating {}", full.name), move |job| {
                Ok(Msg::InstanceChanged(hopper::instance_ops::duplicate(
                    &full, job,
                )?))
            });
        }
    }

    fn repair(&mut self, root: &Path, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if let Some(full) = store.instance(root).cloned() {
            store.spawn_instance_job(&full.root.clone(), format!("Repairing {}", full.name), move |job| {
                job.toast(format!("{} repaired", full.name), format!("{} couldn't be repaired", full.name));
                let n = hopper::instance_ops::repair(&full, job)?;
                // Website-only files it found missing: the download window
                // gets them, as for installs and updates.
                let pages = hopper::modpack::pending_urls_at(&full.root);
                let text = match (n, pages.len()) {
                    (0, 0) => "Nothing was missing".to_string(),
                    (n, 0) => format!("Restored {}", hopper::words::count(n, "file")),
                    (n, w) => format!("Restored {}, getting {} from the CurseForge website", hopper::words::count(n, "file"), hopper::words::count(w, "file")),
                };
                job.toast_body(format!("{text}."), Some(full.root.clone()));
                job.detail(text);
                if pages.is_empty() {
                    return Ok(Msg::InstanceChanged(full.root.clone()));
                }
                Ok(Msg::Updated(full.root.clone(), Vec::new(), pages, None))
            });
        }
    }

    // ---- detail --------------------------------------------------------

    /// The game looks stuck: its notice, for the chip beside the run state
    /// pill (and again for the chip's popover, each time it draws).
    fn run_notices(&mut self, root: &Path, cx: &mut Context<Self>) -> Vec<Notice> {
        let view = cx.entity().downgrade();
        let inst_root = root.to_path_buf();
        crate::stuck::stuck_bar(
            &self.store,
            root,
            move |dump, _, cx| {
                view.update(cx, |this, cx| {
                    this.set_tab(InstTab::Logs, cx);
                    // The dump as the crash list names it: under the instance, with "/".
                    let rel = dump.and_then(|p| p.strip_prefix(&inst_root).ok().map(|r| r.to_string_lossy().replace('\\', "/")));
                    if let Some(rel) = rel {
                        this.logs.update(cx, |l, cx| l.open_report(rel, cx));
                    }
                })
                .ok();
            },
            cx,
        )
        .into_iter()
        .collect()
    }

    /// Every notice the instance has, for its "Needs you" chip (and again
    /// for the chip's popover, each time it draws).
    fn page_notices(&mut self, root: &Path, cx: &mut Context<Self>) -> Vec<Notice> {
        // Drawn with the page on every frame: no addons (see `detail`).
        let Some(inst) = self.store.read(cx).instance(root).map(Instance::clone_header) else { return Vec::new() };
        let hint = self.server_hint(&inst, cx);
        let cf_change = self.cf_change_bar(&inst, cx);
        let mut notices: Vec<Notice> = Vec::new();
        notices.extend(self.crash_banner(&inst, cx));
        notices.extend(cf_change);
        let logs = self.tab == InstTab::Logs;
        notices.extend(self.addons.update(cx, |a, cx| {
            a.crash_hidden = logs;
            a.notices(root, cx)
        }));
        notices.extend(hint);
        notices
    }

    /// The key of the banner for the crash on screen: closing it (or opening
    /// Logs & crashes, or turning the mod off) hides it for this crash only.
    fn crash_banner_key(root: &Path, c: &hopper::crashdetect::Crash) -> String {
        hopper::settings::notice_key(&root.to_string_lossy(), "crash-banner", &format!("crash|{}|{}", c.source.to_string_lossy(), c.when))
    }

    /// Once per crash, on every tab but Logs & crashes: what happened in a
    /// line, the likely mod with how sure Hopper is, "Turn off <mod>" and
    /// "See what happened". The tab's own dot stays until that tab is opened.
    fn crash_banner(&mut self, inst: &Instance, cx: &mut Context<Self>) -> Option<Notice> {
        use hopper::crashdetect::Certainty;
        if self.tab == InstTab::Logs {
            return None;
        }
        let c = self.store.update(cx, |s, _| s.crash(&inst.root).cloned())?;
        let key = Self::crash_banner_key(&inst.root, &c);
        if !c.turned_off.is_empty() || self.store.read(cx).notice_hidden(&key) {
            return None;
        }
        // Only now, with a crash to tell: every addon, for its names.
        let inst = &self.store.read(cx).instance(&inst.root)?.clone();
        let lead = hopper::crashdetect::lead(&c);
        let name_of = |f: &str| {
            inst.addons
                .iter()
                .find(|a| a.file_name.eq_ignore_ascii_case(f.trim_end_matches(".disabled")))
                .map(|a| a.name.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| hopper::crashdetect::jar_known_name(&inst.root.join("mods"), f))
        };
        let name = lead.and_then(|s| name_of(&s.file_name));
        let offer: Vec<String> = hopper::crashdetect::turn_off_offer(&c)
            .into_iter()
            .filter(|s| inst.addons.iter().any(|a| a.enabled && a.file_name.eq_ignore_ascii_case(s.file_name.trim_end_matches(".disabled"))))
            .map(|s| s.file_name.clone())
            .collect();
        let title = if c.stuck { "The game got stuck starting last time." } else { "The game crashed last time you played." };
        let guess = lead.map_or(Certainty::Possible, |s| s.certainty);
        let subject = match (lead, &name) {
            (Some(s), Some(n)) if s.certainty != Certainty::Possible => format!("{n} is the most likely cause ({}).", s.certainty.word()),
            (Some(s), Some(n)) => format!("{n} might be the cause ({}).", s.certainty.word()),
            (Some(s), None) => format!("An unknown mod is the most likely cause ({}).", s.certainty.word()),
            _ => "Hopper is not sure which mod caused it.".to_string(),
        };
        let label = hopper::crashdetect::turn_off_label(name.as_deref().unwrap_or("this mod"), guess, offer.len());
        let playing = self.store.read(cx).running(&inst.root).is_some();
        let r1 = inst.root.clone();
        let mut n = Notice::new("crash-banner", Tier::Stop, title).subject(subject).since(c.when).closable().dismiss_key(&self.store, key);
        if !offer.is_empty() {
            n = n.primary({
                let click = cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let files = offer.clone();
                    let r = this.store.update(cx, |s, cx| {
                        let r = s.crash_turn_off(&r1, &files);
                        cx.notify();
                        r
                    });
                    if let Err(e) = r {
                        window.push_notification(gpui_kit::component::notification::Notification::warning(e), cx);
                    }
                });
                move |fit| {
                    notice_slot::main_button(Button::new("crash-banner-off").small(), fit)
                        .icon(IconName::PowerOff)
                        .label(label)
                        .disabled(playing)
                        .tooltip("You can turn it back on in Mods, and History can undo it.")
                        .on_click(click)
                }
            });
        }
        Some(n.action(
            Button::new("crash-banner-see")
                .small()
                .outline()
                .label("See what happened")
                .on_click(cx.listener(|this, _, _, cx| this.see_crash(cx))),
        ))
    }

    /// With server tools off, once per instance when there's a sign the
    /// user runs a server for it: an offer to set them up.
    fn server_hint(&self, inst: &Instance, cx: &mut Context<Self>) -> Option<Notice> {
        if !self.store.read(cx).server_hint(inst) {
            return None;
        }
        let (r1, r2) = (inst.root.clone(), inst.root.clone());
        let go = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.store.update(cx, |s, cx| s.set_server_tools(true, cx));
            if this.select(r1.clone(), cx) {
                this.set_tab(InstTab::Server, cx);
            }
        });
        let store = self.store.clone();
        Some(
            Notice::new("server-hint", Tier::Info, "Running a server for this pack?")
                .icon(IconName::Server)
                .subject("Hopper can host it, keep its mods in step and start it from here")
                .primary(move |fit| notice_slot::main_button(Button::new("server-hint-go").small(), fit).label("Set it up").on_click(go))
                .dismiss(move |_, cx| store.update(cx, |s, cx| s.dismiss_server_hint(&r2, cx))),
        )
    }

    /// The CurseForge app wrote other pack info over Hopper's (see
    /// `Instance::cf_change`): say so, and let the player pick whose stays.
    fn cf_change_bar(&self, inst: &Instance, cx: &mut Context<Self>) -> Option<Notice> {
        let change = inst.cf_change.as_ref()?;
        let text = cf_change_text(inst, change);
        let busy = self.store.read(cx).is_busy(&inst.root);
        let (r1, r2, r3) = (inst.root.clone(), inst.root.clone(), inst.root.clone());
        let keep = cx.listener(move |this, _: &ClickEvent, _, cx| this.settle_cf_change(&r1, CfChoice::Keep, cx));
        // The subject is the sentence after "The CurseForge app changed
        // this pack's info:"; the full sentence stays in the tooltip.
        let subject = text.split_once(": ").map_or(text.clone(), |(_, rest)| {
            let mut c = rest.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        });
        Some(
            Notice::new("cf-change", Tier::Choice, "The CurseForge app changed this pack's info")
                .subject(subject)
                .primary(move |fit| {
                    notice_slot::main_button(Button::new("cf-change-keep").small(), fit)
                        .label("Keep Hopper's")
                        .disabled(busy)
                        .tooltip("Hopper keeps its pack version and loader. The CurseForge app's file stays as it is.")
                        .on_click(keep)
                })
                .action_fit({
                    let f = cx.listener(move |this, _: &ClickEvent, _, cx| this.settle_cf_change(&r2, CfChoice::KeepAndWrite, cx));
                    move |fit| {
                        Button::new("cf-change-keep-write")
                            .small()
                            .outline()
                            .label(if fit.narrow { "Keep, fix the app" } else { "Keep, and fix the CurseForge app" })
                            .disabled(busy)
                            .tooltip("Hopper keeps its pack version and loader and writes them into the CurseForge app's file, so both apps agree. Close the CurseForge app first.")
                            .on_click(f)
                    }
                })
                .action(
                    Button::new("cf-change-use")
                        .small()
                        .outline()
                        .label("Use the CurseForge app's")
                        .disabled(busy)
                        .tooltip("Hopper takes the CurseForge app's pack version and loader. No files change; a pack update is offered as usual.")
                        .on_click(cx.listener(move |this, _, _, cx| this.settle_cf_change(&r3, CfChoice::UseCurseForge, cx))),
                ),
        )
    }

    fn settle_cf_change(&mut self, root: &Path, choice: CfChoice, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(mut inst) = store.instance(root).cloned() else { return };
        let title = match choice {
            CfChoice::UseCurseForge => format!("Using the CurseForge app's info for {}", inst.name),
            _ => format!("Keeping Hopper's info for {}", inst.name),
        };
        store.spawn_instance_job(root, title, move |job| {
            crate::store::fresh(&mut inst);
            match choice {
                CfChoice::UseCurseForge => hopper::cf_instance::use_curseforge(&mut inst),
                CfChoice::Keep | CfChoice::KeepAndWrite => hopper::cf_instance::keep_hopper(&mut inst)?,
            }
            inst.save()?;
            if choice == CfChoice::KeepAndWrite && store::sync_cf_pack(&mut inst, job) {
                store::sync_cf_loader(&mut inst, job);
            }
            Ok(Msg::InstanceChanged(inst.root.clone()))
        });
    }

    /// The History button for `root`, made once per open instance.
    fn history_button(&self, root: &Path, cx: &mut Context<Self>) -> Entity<crate::history_button::HistoryButton> {
        let mut slot = self.history_btn.borrow_mut();
        if let Some(b) = slot.as_ref().filter(|b| b.read(cx).is_for(root)) {
            return b.clone();
        }
        let (store, root) = (self.store.clone(), root.to_path_buf());
        let b = cx.new(|cx| crate::history_button::HistoryButton::new(store, root, cx));
        *slot = Some(b.clone());
        b
    }

    fn header(&self, inst: &Instance, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let store = self.store.read(cx);
        let playing = store.running(&inst.root).is_some();
        let icon = inst
            .icon
            .as_deref()
            .and_then(|u| store.image(u))
            .map(Path::to_path_buf);
        let root = inst.root.clone();
        let (r_play, r_folder, r_more) = (root.clone(), root.clone(), root.clone());
        // Running or being changed by a job: hold off other changes.
        let hold = store.hold_reason(&root);
        let busy = store.is_busy(&root);
        let starting = store.is_launching(&root);
        let primary = cx.theme().primary;
        // How far the header has given way to a narrow page (HEADER_FIT_MAX).
        let lv = self.hero_actions.level();
        let fold = HeaderFold { folder: lv >= 3, settings: lv >= 4, history: lv >= 7 };
        let mut key_parts: Vec<String> = Vec::new();
        let pack_update = store.pack_update(inst).cloned().map(|f| {
            // The version as the tag under the pack's name says it; the
            // file's full name when none can be read from it.
            let pack_name = inst.pack.as_ref().map(|p| p.name.as_str()).unwrap_or_default();
            let (short, full) = match hopper::groupkey::update_label(pack_name, &f) {
                Some(v) => (format!("Update pack to {v}"), format!("Update pack to {}", f.display_name)),
                None => (format!("Update pack to {}", f.display_name), format!("Update pack to {}", f.display_name)),
            };
            key_parts.push(short.clone());
            let lead = Button::new("update-pack")
                .outline()
                .icon(Icon::new(IconName::Download).text_color(primary));
            let lead = match lv {
                0 => lead.label(short).tooltip(full),
                1 => lead.label("Update pack").tooltip(full),
                _ => lead.tooltip(full),
            };
            let (r1, r2, f1, f2) = (root.clone(), root.clone(), f.clone(), f.clone());
            h_flex()
                .gap_1()
                .child(widgets::split(
                    // Outline: Play is the one filled button. The icon keeps
                    // the update color.
                    widgets::split_lead(lead
                        .disabled(hold.is_some())
                        .when_some(hold, |b, why| b.tooltip(why))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            crate::pack_update::open(
                                this.store.clone(),
                                r1.clone(),
                                f1.clone(),
                                window,
                                cx,
                            )
                        }))),
                    "pack-changes",
                    widgets::Tint::Outline,
                    gpui_kit::component::Size::Medium,
                    "What changed in the pack",
                    {
                        let store = self.store.clone();
                        move |_, window, cx| {
                            let pid = store
                                .read(cx)
                                .instance(&r2)
                                .and_then(|i| i.pack.as_ref().map(|p| p.project_id))
                                .unwrap_or(0);
                            crate::versions::open(store.clone(), r2.clone(), pid, true, Some(f2.clone()), window, cx)
                        }
                    },
                    cx,
                ))
        });
        // While its update runs (the dialog closed on Update) the button
        // shows how far it got, as Tasks does.
        let pack_update = pack_update.or_else(|| {
            let (to, j) = store.pack_job(&root)?;
            let full = pack_job_line(&to, &j);
            key_parts.push(full.clone());
            let label = match (lv, j.progress) {
                (0, _) => full.clone(),
                (_, Some(p)) => format!("{}%", (p.clamp(0.0, 1.0) * 100.0).floor() as u32),
                (_, None) => "Updating".into(),
            };
            let b = Button::new("update-pack-busy").outline().icon(IconName::Download).label(label);
            Some(h_flex().gap_1().child(
                widgets::busy_button(b, j.progress, cx).tooltip(format!("{full}. Tasks has the details")),
            ))
        });
        // The paired server: its name and a state dot (green running, grey
        // stopped, red when its last start crashed). The name opens the
        // Server tab, ▾ the server's actions. Unpaired: "Pair a server…".
        let paired = store.server_of(&inst.root).map(|s| {
            let count = store.panel_stats(&s.root).and_then(|p| p.players_shown());
            let players = store
                .panel_stats(&s.root)
                .filter(|p| p.players_shown().is_some())
                .map(|p| {
                    // TPS and ping too, where they're known.
                    let tps = p.tps.map(|t| format!(", {} TPS", t.text())).unwrap_or_default();
                    let ms = store.status(&s.root).and_then(|st| st.ms());
                    let ping = ms.map(|m| format!(", {} ping", hopper::server::ping_text(m))).unwrap_or_default();
                    format!(", {}/{} players{tps}{ping}", p.online, p.max)
                });
            (s.root.clone(), s.name.clone(), players.unwrap_or_default(), count)
        });
        let can_pair = paired.is_none() && !store.servers().is_empty();
        let on_server_tab = self.tab == InstTab::Server;
        // Server tools off: no server button (the ⋯ menu still has them).
        let paired = paired.filter(|_| store.server_tools());
        let can_pair = can_pair && store.server_tools();
        let sync_to: Option<AnyElement> = match paired {
            Some((sroot, name, players, count)) => {
                key_parts.push(name.clone());
                key_parts.push(format!("{count:?}"));
                let (dot, word, reason) = self.server_state(&sroot, cx);
                let tip = match (&reason, word) {
                    (Some(r), "unreachable") => r.clone(),
                    (Some(r), _) => format!("{name}: {word}, {r}. Opens the Server tab."),
                    (None, "") => format!("{name}: its mods compared with this instance's (the Server tab)"),
                    (None, w) => format!("{name} is {w}{players}. Opens the Server tab."),
                };
                let lead = Button::new("sync-to")
                    .outline()
                    .selected(on_server_tab)
                    // Narrow: the state dot alone; the tooltip names it.
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(widgets::status_dot(dot))
                            // A long name gives way before the count does.
                            .when(lv < 5, |r| r.child(div().min_w_0().max_w(rems(12.)).truncate().child(name)))
                            // The first thing to go when the header is tight, so it never
                            // folds Folder or Settings into the menu sooner than before.
                            .when_some(count.filter(|_| lv == 0), |r, (on, max)| {
                                r.child(widgets::players_figure(on, max, false, cx.theme().foreground.opacity(0.85)))
                            }),
                    )
                    .tooltip(tip)
                    .on_click(cx.listener(|this, _, _, cx| this.set_tab(InstTab::Server, cx)));
                let view = cx.entity();
                let menu = Button::new("server-menu")
                    .outline()
                    .icon(IconName::ChevronDown)
                    .tooltip("Server actions")
                    .rounded_tl(px(0.))
                    .rounded_bl(px(0.))
                    .border_l_0()
                    // Right edges aligned, under the button.
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                        server_menu(menu, &view, &sroot, window, cx)
                    });
                Some(
                    h_flex()
                        .flex_none()
                        .child(widgets::split_lead(lead))
                        .child(menu)
                        .into_any_element(),
                )
            }
            None if can_pair => Some(
                Button::new("pair-server")
                    .outline()
                    .selected(on_server_tab)
                    .icon(IconName::Server)
                    .label("Pair a server…")
                    .tooltip("Pick the server that runs this pack, to compare and sync their mods")
                    .on_click(cx.listener(|this, _, _, cx| this.set_tab(InstTab::Server, cx)))
                    .into_any_element(),
            ),
            None => None,
        };
        let view = cx.entity();

        let play = if playing {
            Button::new("stop")
                .danger()
                .icon(IconName::CircleStop)
                .label("Stop")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.confirm_stop(r_play.clone(), window, cx)
                }))
        } else {
            Button::new("play")
                .success()
                .icon(IconName::Play)
                .map(|b| {
                    let word = if starting { "Starting…" } else if busy { "Working…" } else { "Play" };
                    if lv >= 6 { b.tooltip(word) } else { b.label(word) }
                })
                .loading(busy || starting)
                .disabled(busy || starting)
                .when(busy, |b| b.tooltip("A task is changing this instance"))
                .on_click(cx.listener(move |this, _, window, cx| this.play(&r_play, window, cx)))
        };

        let history = self.history_button(&root, cx);
        // The word beside the icon while the header still has its full row.
        history.update(cx, |h, cx| h.set_labeled(lv < 3, cx));
        let theme = cx.theme();
        let play_color = if playing { theme.danger } else { theme.success };
        // First in the row on every tab, so it never moves.
        let play_small = Some(widgets::glow(if lv >= 6 { play } else { play.min_w_24() }, play_color, cx));
        let site = self.pack_facts(inst, cx).map(|(_, _, _, url, mr)| (url, mr));
        let actions = h_flex()
            .flex_none()
            .flex_nowrap()
            .gap_2()
            .children(play_small);
        // Secondary management tools live on the right end of the tab row
        // (Option C), keeping the hero focused on identity and Play.
        let mut menu_fold = fold;
        menu_fold.folder = true;
        let _ = r_folder;
        let has_actions = pack_update.is_some() || sync_to.is_some();
        let divider_border = cx.theme().border;
        // Wraps (and never grows past the row) so a narrow page shows every
        // tool on a second line rather than clipping the last ones.
        let tab_tools = h_flex()
            .flex_none()
            .max_w_full()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .children(pack_update)
            .children(sync_to)
            .when(has_actions, |r| r.child(div().w(px(1.)).h(rems(1.0)).bg(divider_border).mx_0p5()))
            .child(
                Button::new("inst-settings")
                    .ghost()
                    .small()
                    .selected(self.tab == InstTab::Settings)
                    .icon(IconName::SlidersHorizontal)
                    .tooltip("Instance settings")
                    .on_click(cx.listener(|this, _, _, cx| this.set_tab(InstTab::Settings, cx))),
            )
            .child(history)
            .child(
                Button::new("more")
                    .ghost()
                    .small()
                    .icon(IconName::Ellipsis)
                    .tooltip("More (Folder, Duplicate, Export…)")
                    // Right-aligned to the button, off the window edge.
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                        instance_menu(menu, &view, &r_more, Some((menu_fold, site.clone())), window, cx)
                    }),
            )
            .into_any_element();
        key_parts.push(format!("{playing}{starting}{busy}"));
        let key = widgets::fit_key(key_parts.iter().map(|s| s.as_str()));
        (self.hero(inst, icon, actions, key, cx), tab_tools)
    }

    /// On Overview, the pack's page facts the banner shows in place of the
    /// page's own header: (author, downloads, summary, page url, Modrinth).
    fn pack_facts(&self, inst: &Instance, cx: &App) -> Option<(String, String, String, String, bool)> {
        if self.tab != InstTab::Overview {
            return None;
        }
        let p = inst.pack.as_ref().filter(|p| p.project_id != 0)?;
        match self.store.read(cx).pack_page(p.project_id)? {
            store::PackPage::Ready(m, ..) => Some((
                m.author().to_string(),
                widgets::downloads_label(m.download_count),
                m.summary.clone(),
                m.page(),
                m.modrinth.is_some(),
            )),
            _ => None,
        }
    }

    /// The instance's header: its art large over a blurred copy of itself
    /// (made once, off the UI thread), state pills, name, actions and a
    /// few figures. The same on every tab.
    fn hero(
        &self,
        inst: &Instance,
        icon: Option<PathBuf>,
        actions: Div,
        actions_key: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = self.pack_facts(inst, cx);
        let mut pill_names: Vec<SharedString> = Vec::new();
        let store = self.store.read(cx);
        let theme = cx.theme();

        // State pills.
        let mut pills: Vec<AnyElement> = Vec::new();
        if let Some(r) = store.running(&inst.root) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let mins = now.saturating_sub(r.started) / 60;
            let up = if mins >= 60 {
                format!("{}h {}m", mins / 60, mins % 60)
            } else {
                format!("{mins}m")
            };
            pill_names.push(format!("Running · {up}").into());
            pills.push(widgets::pill(format!("Running · {up}"), theme.success, true).into_any_element());
        }
        // `--dialog sync-chip --state NAME+run`: a made-up Running pill, to
        // see the hero with and without it.
        else if store.sync_chip_preview.as_deref().is_some_and(|n| n.ends_with("+run")) {
            pill_names.push("Running · 4m".into());
            pills.push(widgets::pill("Running · 4m", theme.success, true).into_any_element());
        }
        if store.is_busy(&inst.root) {
            pill_names.push("Working".into());
            pills.push(widgets::pill("Working", theme.warning, true).into_any_element());
        }
        // Pack update / mod update / site pills stay out of the quiet hero
        // (they live on the tab row and Mods tab instead).

        // Minecraft, loader, pack version.
        // Each in its own color (Minecraft green, loader yellow, version
        // blue), as Browse colors a project's facts.
        let fact = |icon: IconName, text: String| {
            let color = match icon {
                IconName::Box => theme.success,
                IconName::Blocks => theme.warning,
                _ => theme.info,
            };
            crate::hero::fact(icon, color, text)
        };
        let fact_texts: Vec<String> = [format!("Minecraft {}", inst.game_version), store::loader_label(&inst.loader)]
            .into_iter()
            .chain(inst.pack.as_ref().filter(|p| !p.version.is_empty()).map(|p| format!("v{}", p.version)))
            .collect();
        let facts = crate::hero::facts_row(cx)
            .child(fact(IconName::Box, format!("Minecraft {}", inst.game_version)))
            .child({
                let f = fact(IconName::Blocks, store::loader_label(&inst.loader));
                if inst.loader.is_empty() {
                    f.into_any_element()
                } else {
                    // Opens the loader's builds and changelog over this tab.
                    let root = inst.root.clone();
                    let fg = theme.foreground;
                    f.id("hero-loader")
                        .clickable(cx)
                        .hover(move |s| s.text_color(fg))
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Loader versions and changelog")
                                .build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            crate::inst_settings::open_loader_versions(this.store.clone(), root.clone(), None, window, cx);
                        }))
                        .into_any_element()
                }
            })
            .when_some(inst.pack.as_ref().filter(|p| !p.version.is_empty()), |r, p| {
                let v = if p.version.starts_with(|c: char| c.is_ascii_digit()) {
                    format!("v{}", p.version)
                } else {
                    p.version.clone()
                };
                // Opens the pack's versions and changelogs (Pack versions).
                let (store, root, pid) = (self.store.clone(), inst.root.clone(), p.project_id);
                let upd = self.store.read(cx).pack_update(inst).cloned();
                let fg = theme.foreground;
                r.child(
                    fact(IconName::Tag, v)
                        .id("hero-pack-version")
                        .when(pid != 0, |d| {
                            d.clickable(cx)
                                .hover(move |s| s.text_color(fg))
                                .tooltip(|window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new("Pack versions and changelogs").build(window, cx)
                                })
                                .on_click(move |_, window, cx| {
                                    crate::versions::open(store.clone(), root.clone(), pid, true, upd.clone(), window, cx)
                                })
                        }),
                )
            })
            .when_some(store::played(inst.play_seconds), |r, t| {
                r.child(crate::hero::soft_fact(IconName::Clock, format!("{t} played"), cx))
            })
            .when_some(self.sizes.get(&inst.root).and_then(|s| *s), |r, n| {
                r.child(crate::hero::soft_fact(IconName::HardDrive, hopper::instance_ops::human_bytes(n), cx))
            })
            .when_some(page.clone(), |r, (author, downloads, ..)| {
                r.child(crate::hero::soft_fact(IconName::User, format!("by {author}"), cx))
                    .child(crate::hero::soft_fact(IconName::Download, downloads, cx))
            });
        let summary = page
            .map(|(_, _, s, ..)| s)
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(s)
            });
        let stats: Vec<(String, String)> = Vec::new();
        let blur = icon.as_ref().and_then(|p| self.blurs.get(p).cloned().flatten());
        crate::hero::render(
            crate::hero::Hero {
                art: icon,
                blur,
                no_art: Icon::new(IconName::Package).large().text_color(theme.muted_foreground).into_any_element(),
                pills,
                chips: self.sync_chips.clone(),
                title: inst.name.clone().into(),
                facts,
                summary: summary.map(IntoElement::into_any_element),
                stats,
                actions,
                fit: Some(crate::hero::HeroFit {
                    pills: self.hero_pills.clone(),
                    pill_names,
                    actions: self.hero_actions.clone(),
                    stats: self.hero_stats.clone(),
                    actions_max: HEADER_FIT_MAX,
                    actions_key,
                    facts: fact_texts,
                    view: cx.entity_id(),
                }),
            },
            cx,
        )
    }

    /// The tab bar: content tabs with an underline that slides from the
    /// last tab to the picked one. Tabs that don't fit the window go in a
    /// "More" menu. Tabs
    /// report where they were laid out; the underline is placed from that
    /// (one frame late the very first time).
    fn tabs(&self, inst: &Instance, tools: AnyElement, dialog: bool, cx: &mut Context<Self>) -> AnyElement {
        let news = self.logs_news(inst, cx).filter(|(key, _)| !self.store.read(cx).notice_hidden(key));
        let theme = cx.theme();
        let slot = |tab: InstTab| if tab.is_pack() { InstTab::ResourcePacks } else { tab };
        // Which bar tabs fit: the bar is measured against the room the page
        // really has (side panels and the instance list taken out). As room
        // runs out the other tabs shrink to icons, then the last tabs fold
        // into "More" one at a time, and last the open tab shrinks to its
        // icon (`widgets::TabLevel`).
        let max = widgets::TabLevel::max(BAR.len());
        let lv = widgets::TabLevel::at(self.tabs_fit.level(), BAR.len());
        let n_show = BAR.len() - lv.folds;
        let mut shown: Vec<InstTab> = BAR[..n_show].to_vec();
        let mut folded: Vec<InstTab> = BAR[n_show..].to_vec();
        // The open tab always shows.
        if let Some(i) = folded.iter().position(|t| *t == slot(self.tab)) {
            let t = folded.remove(i);
            if let Some(last) = shown.pop() {
                folded.insert(0, last);
            }
            shown.push(t);
        }
        let pos = |tab: InstTab| shown.iter().position(|t| *t == slot(tab));
        let (to, from) = (pos(self.tab), pos(self.tab_from));
        // The same jars the table's "All" counts: the mods the game lists
        // plus the loose jars in the folder.
        let counts: Vec<Option<usize>> = {
            let full = self.store.read(cx).instance(&inst.root);
            let loose = self.addons.read(cx).loose_count();
            shown
                .iter()
                .map(|t| {
                    let c = t.class().filter(|_| !t.is_pack())?;
                    Some(full.map_or(0, |i| crate::addons::shown_count(i, c)) + if c == cf::CLASS_MODS { loose } else { 0 })
                })
                .collect()
        };
        let items = shown.iter().enumerate().map(|(i, t)| {
            let active = *t == slot(self.tab);
            let count = counts[i];
            let tab = *t;
            // Labels go first: only the open tab keeps its words (and its
            // count), the others are their icon with the label as tooltip.
            let words = !lv.icons || (active && !lv.tiny);
            let label = Self::bar_label(tab);
            h_flex()
                .id(("inst-tab", i))
                .flex_none()
                .gap_2()
                .when(lv.tiny, |d| d.px_1p5())
                .when(!lv.tiny, |d| d.px_2p5())
                .py_3()
                .text_sm()
                // An icon-only tab is as tall as one with words, so the bar
                // keeps its height whichever tab is open (the Server tab opens
                // from the header and has no word in the strip).
                .line_height(rems(1.375))
                .min_h(rems(2.875)) // line + the 2 x 0.75rem padding
                .items_center()
                .font_weight(FontWeight::MEDIUM)
                .clickable(cx)
                .text_color(if active { theme.foreground } else { theme.muted_foreground })
                .hover(|s| s.text_color(theme.foreground))
                .child(
                    Icon::new(Self::bar_icon(tab))
                        .small()
                        .when(active, |i| i.text_color(theme.primary)),
                )
                .when(words, |d| d.child(label))
                .when(!words && !dialog, |d| d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(label).build(w, cx)))
                .when_some(news.clone().filter(|_| tab == InstTab::Logs && !active), |d, (_, color)| d.child(widgets::tab_dot(color)))
                .when_some(count.filter(|_| words), |d, n| d.child(div().text_xs().text_color(theme.muted_foreground).child(n.to_string())))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let to = if tab.is_pack() { this.last_pack } else { tab };
                    this.set_tab(to, cx)
                }))
        });
        let (bounds, entity) = (self.tab_bounds.clone(), cx.entity_id());
        let strip = h_flex()
            .gap_1()
            .children(items)
            .on_children_prepainted(move |b, _, cx| {
                // Only the tabs' places relative to each other matter, so
                // the strip moving (scrolling, the header animating) doesn't
                // ask for another render.
                let first = b.first().map_or(px(0.), |f| f.left());
                let rel: Vec<(Pixels, Pixels)> =
                    b.iter().map(|b| (b.left() - first, b.size.width)).collect();
                if *bounds.borrow() != rel {
                    *bounds.borrow_mut() = rel;
                    cx.notify(entity);
                }
            });
        let laid = self.tab_bounds.borrow();
        let place = |i: Option<usize>| i.and_then(|i| laid.get(i).copied());
        let underline = place(to).map(|(left, width)| {
            let bar = div()
                .absolute()
                .bottom_0()
                .h(px(2.))
                .rounded_full()
                .bg(theme.primary)
                .shadow(vec![
                    BoxShadow::new(px(0.), px(0.), theme.primary.opacity(0.6)).blur_radius(px(8.)),
                ]);
            match place(from).filter(|_| self.moving() && from != to) {
                Some((l0, w0)) => bar
                    .with_animation(
                        ElementId::Name(format!("tab-ul:{}", self.tab_serial).into()),
                        Animation::new(MOTION).with_easing(ease_out_quint()),
                        move |el, t| el.left(l0 + (left - l0) * t).w(w0 + (width - w0) * t),
                    )
                    .into_any_element(),
                None => bar.left(left).w(width).into_any_element(),
            }
        });
        let more = (!folded.is_empty()).then(|| {
            let view = cx.entity();
            let list = folded.clone();
            let items = folded.iter().map(|t| (Self::bar_label(*t).into(), Self::bar_icon(*t))).collect();
            widgets::tabs_more_button("inst-tabs-more", items, lv.tiny, dialog, move |i, _, cx| {
                let t = list[i];
                view.update(cx, |this, cx| {
                    let to = if t.is_pack() { this.last_pack } else { t };
                    this.set_tab(to, cx)
                });
            })
        });
        let key = widgets::fit_key(BAR.iter().map(|t| Self::bar_label(*t)).chain([Self::bar_label(slot(self.tab))]));
        h_flex()
            .flex_none()
            .w_full()
            .items_center()
            .justify_between()
            // When the tools no longer fit beside the tabs, they drop to
            // their own line instead of squeezing the tabs to nothing.
            .flex_wrap()
            .gap_x_3()
            .px_6()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w(rems(7.))
                    .child(self.tabs_fit.wrap(
                        "inst-tabs-fit",
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .id("inst-tabs")
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_x_scroll()
                                    .child(div().relative().child(strip).children(underline)),
                            )
                            .children(more.map(|m| div().flex_none().child(m))),
                        max,
                        key,
                        cx.entity_id(),
                    )),
            )
            .child(tools)
            .into_any_element()
    }

    /// A bar tab's name: "Packs" for the pack tabs.
    /// What the Logs & crashes tab has to show that wasn't looked at yet:
    /// its settings key and the dot's color (red: the game crashed; amber:
    /// problems it will hit loading). The key names the crash or the
    /// problems, so a new one shows again.
    fn logs_news(&self, inst: &Instance, cx: &mut Context<Self>) -> Option<(String, Hsla)> {
        let place = inst.root.to_string_lossy().into_owned();
        let crash = self.store.update(cx, |s, _| s.crash(&inst.root).map(|c| format!("crash|{}|{}", c.source.to_string_lossy(), c.when)));
        let theme = cx.theme();
        if let Some(id) = crash {
            return Some((hopper::settings::notice_key(&place, "logs-seen", &id), theme.danger));
        }
        let n = self.addons.read(cx).load_problems(&inst.root);
        (n > 0).then(|| (hopper::settings::notice_key(&place, "logs-seen", &format!("load|{n}")), theme.warning))
    }

    fn bar_label(t: InstTab) -> &'static str {
        if t.is_pack() { "Packs" } else { t.label() }
    }

    fn bar_icon(t: InstTab) -> IconName {
        if t.is_pack() { IconName::Layers } else { t.icon() }
    }

    /// Resource packs · Shaders · Data packs, above a pack tab's list.
    fn pack_tabs(&self, inst: &Instance, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tab.is_pack() {
            return None;
        }
        let inst = self.store.read(cx).instance(&inst.root)?;
        // What's in the folder (hand-added packs too). Data packs live in
        // several places: no one count.
        let count = |t: InstTab| match t.class().filter(|c| *c != cf::CLASS_DATAPACKS) {
            Some(c) => {
                let n: usize = hopper::packs::locations(inst, c).iter().filter(|l| l.key == "instance").map(|l| l.count).sum();
                n.to_string()
            }
            None => String::new(),
        };
        // And how many have updates, so a shader update isn't only in the
        // header.
        let ups = update_counts(self.store.read(cx), inst);
        let count = |t: InstTab| {
            let n = KIND_TABS.iter().position(|k| *k == t).map_or(0, |i| ups[i]);
            let more = match n {
                0 => String::new(),
                1 => "· 1 update".to_string(),
                n => format!("· {n} updates"),
            };
            [count(t), more].join(" ").trim().to_string()
        };
        let ix = PACKS.iter().position(|t| *t == self.tab).unwrap_or(0);
        // The page's width less the `px_6` on both sides: past that the
        // labels shrink to icons rather than the last tab being cut off.
        let avail = widgets::page_room_px().map_or(f32::MAX, |room| room - 3. * f32::from(window.rem_size()));
        let tabs = PACKS.iter().map(|t| widgets::FitTab { label: t.label().into(), icon: t.icon() }).collect();
        // The count after the label as plain muted text, like the bar above it.
        let counts: Vec<Option<SharedString>> = PACKS.iter().map(|t| Some(count(*t)).filter(|n| !n.is_empty()).map(Into::into)).collect();
        Some(
            div()
                .flex_none()
                .px_6()
                .pt_3()
                .child(
                    widgets::fit_tabs_counted("pack-tabs", tabs, &counts, true, ix, avail, window, cx)
                        .on_click(cx.listener(|this, ix: &usize, _, cx| this.set_tab(PACKS[*ix], cx))),
                )
                .into_any_element(),
        )
    }

    /// Overview: the page of the modpack the instance came from, from
    /// CurseForge or Modrinth.
    fn overview_body(&self, inst: &Instance, cx: &mut Context<Self>) -> AnyElement {
        let pack_id = inst.pack.as_ref().map_or(0, |p| p.project_id);
        if pack_id != 0 {
            self.pack_desc.update(cx, |d, _| d.show_pack(pack_id));
        }
        let store = self.store.read(cx);
        let body = match inst.pack.as_ref().filter(|p| p.project_id != 0) {
            Some(p) => {
                let page = store.pack_page(p.project_id);
                let icon = match page {
                    Some(store::PackPage::Ready(m, ..)) => m.icon().and_then(|u| store.image(u)),
                    _ => None,
                };
                widgets::pack_page(page, icon, &self.pack_desc, false, cx)
            }
            None => widgets::caption("This instance wasn't installed from a modpack.", cx).into_any_element(),
        };
        div()
            .id("overview")
            .size_full()
            .px_6()
            .pt_2()
            .pb_6()
            .child(body)
            .overflow_y_scrollbar()
            .into_any_element()
    }

    fn tab_body(&self, inst: &Instance, cx: &mut Context<Self>) -> AnyElement {
        // Every tab has its own arm: a new one won't compile until it has a body.
        match self.tab {
            InstTab::Mods | InstTab::ResourcePacks | InstTab::Shaders | InstTab::Datapacks => {
                self.addons_drawn.set(true);
                cached(self.addons.clone())
            }
            InstTab::Overview => self.overview_body(inst, cx),
            InstTab::Server => self.server_tab(cx),
            InstTab::Worlds => cached(self.worlds.clone()),
            InstTab::Configs => cached(self.configs.clone()),
            InstTab::Screenshots => cached(self.shots.clone()),
            InstTab::Settings => cached(self.settings.clone()),
            InstTab::Logs => cached(self.logs.clone()),
            InstTab::Performance => cached(self.perf.clone()),
        }
    }

    /// The open tab's cached view. Not Overview (drawn with the page) nor
    /// Server: the page observes that panel, so telling it would loop.
    fn tab_view(&self) -> Option<EntityId> {
        Some(match self.tab {
            InstTab::Mods | InstTab::ResourcePacks | InstTab::Shaders | InstTab::Datapacks => self.addons.entity_id(),
            InstTab::Worlds => self.worlds.entity_id(),
            InstTab::Configs => self.configs.entity_id(),
            InstTab::Screenshots => self.shots.entity_id(),
            InstTab::Settings => self.settings.entity_id(),
            InstTab::Logs => self.logs.entity_id(),
            InstTab::Performance => self.perf.entity_id(),
            InstTab::Overview | InstTab::Server => return None,
        })
    }

    /// The paired rig server compared in place, or a picker to pair one.
    fn server_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(root) = self.selected.clone() else {
            return div().into_any_element();
        };
        let store = self.store.read(cx);
        match store.servers_of(&root).len() {
            0 => {}
            // One server: the compare panel as it always was.
            1 => return cached(self.server.clone()),
            _ => {
                return v_flex()
                    .size_full()
                    .child(self.server_strip(&root, cx))
                    .child(div().flex_1().min_h_0().child(cached(self.server.clone())))
                    .into_any_element();
            }
        }
        let servers: Vec<(PathBuf, String)> = store
            .servers()
            .iter()
            .map(|s| (s.root.clone(), s.name.clone()))
            .collect();
        let items = servers.iter().map(|(_, n)| (n.clone(), false)).collect();
        let no_servers = servers.is_empty();
        let (store, view) = (self.store.clone(), cx.entity());
        let pick = std::rc::Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
            if let Some((s, _)) = servers.get(ix) {
                let (s, r) = (s.clone(), root.clone());
                store.update(cx, |st, cx| st.set_pairing(&s, &r, cx));
                view.update(cx, |v, cx| v.want_tab_images(cx));
            }
        });
        // No servers yet: host one from this pack instead.
        if no_servers {
            let (store, root) = (self.store.clone(), self.selected.clone());
            return widgets::empty_centered(
                "lib-no-servers-empty",
                    widgets::empty_state(
                        IconName::HardDrive,
                        "No servers yet",
                        Some("Host one on this PC from this pack, or add your servers in Settings › Servers.".into()),
                        cx,
                    )
                    .child(
                        Button::new("server-tab-host")
                            .small()
                            .primary()
                            .icon(IconName::Plus)
                            .label("Host a server from this pack…")
                            .on_click(move |_, window, cx| {
                                store.update(cx, |s, cx| s.set_server_tools(true, cx));
                                crate::host_dialog::open(store.clone(), root.clone(), window, cx)
                            }),
                    ),
                )
                .into_any_element();
        }
        widgets::empty_centered(
            "lib-no-server-paired-empty",
                widgets::empty_state(
                    IconName::HardDrive,
                    "No server paired",
                    Some("This pack isn't paired with a server yet.".into()),
                    cx,
                )
                .child(div().w_64().child(widgets::picker(
                "pair-server",
                "Pick its server".into(),
                items,
                cx.theme().font_size,
                pick,
            ))),
            )
            .into_any_element()
    }

    /// Above the Server tab of a pack that runs on several servers: one tab
    /// per server (its state dot and how it compares) to pick the one
    /// shown, and what acts on them all.
    fn server_strip(&self, root: &Path, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let theme = cx.theme();
        let shown = store.server_of(root).map(|s| (s.root.clone(), s.name.clone()));
        let list: Vec<(PathBuf, String, Option<usize>)> = store
            .servers_of(root)
            .iter()
            .map(|s| (s.root.clone(), s.name.clone(), store.differences(root, &s.root)))
            .collect();
        let others = pair_choices(store, root);
        let (success, warning) = (theme.success, theme.warning);
        // A narrow page (a 960 px window) has no room for every label: the
        // pair and unpair buttons keep their icon and tell the rest on hover.
        let wide = self.detail_w >= 52.;
        let tabs = list.into_iter().enumerate().map(|(i, (sroot, name, diff))| {
            let (dot, _, _) = self.server_state(&sroot, cx);
            let chip = diff.map(|n| match n {
                0 => widgets::chip(success).child("Same as pack"),
                n => widgets::chip(warning).child(format!("{n} differ")),
            });
            let selected = shown.as_ref().is_some_and(|s| s.0 == sroot);
            let (st, r) = (self.store.clone(), root.to_path_buf());
            widgets::underline_tab(ElementId::Name(format!("server-strip:{i}").into()), selected, cx)
                .child(widgets::status_dot(dot))
                .child(name)
                .children(chip)
                .on_click(move |_, _, cx| st.update(cx, |s, cx| s.show_server(&r, &sroot, cx)))
        }).collect::<Vec<_>>();
        let pair = (!others.is_empty()).then(|| {
            let (st, r) = (self.store.clone(), root.to_path_buf());
            let b = Button::new("server-strip-pair").ghost().small().icon(IconName::Plus);
            (if wide { b.label("Pair another server") } else { b.tooltip("Pair another server") })
                .dropdown_menu(move |mut menu, _, _| {
                    for (sroot, label) in &others {
                        let (st, r, sr) = (st.clone(), r.clone(), sroot.clone());
                        menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| st.update(cx, |s, cx| s.set_pairing(&sr, &r, cx))));
                    }
                    menu
                })
        });
        let (st, r) = (self.store.clone(), root.to_path_buf());
        let sync_all = Button::new("server-strip-sync-all")
            .outline()
            .small()
            .icon(IconName::ServerCog)
            .label(if wide { "Sync to all servers…" } else { "Sync all…" })
            .tooltip("Brings every server paired with this pack up to match it (it asks first)")
            .on_click(move |_, window, cx| crate::rigsync::confirm_sync_all(&st, &r, window, cx));
        let unpair = shown.map(|(sroot, name)| {
            let st = self.store.clone();
            let b = Button::new("server-strip-unpair").ghost().small().icon(IconName::Unlink);
            (if wide { b.label(format!("Unpair {name}")) } else { b })
                .tooltip(format!("Unpair {name}: stops comparing this pack with it. Its files stay as they are."))
                .on_click(move |_, _, cx| st.update(cx, |s, cx| s.unpair(&sroot, cx)))
        });
        h_flex()
            .id("server-strip")
            .flex_none()
            .w_full()
            .gap_1()
            .px_4()
            .pt_1()
            .border_b_1()
            .border_color(theme.border)
            // Many or long-named servers clip the tabs, never the buttons.
            .child(h_flex().flex_1().min_w_0().overflow_hidden().gap_1().children(tabs).children(pair))
            .child(h_flex().flex_none().gap_1().child(sync_all).children(unpair))
            .into_any_element()
    }

    fn detail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.addons_drawn.set(false);
        // Without its addons: the page is drawn again on every frame the
        // table scrolls, and a big pack's copy was most of that time. The
        // tab counts read them from the store.
        let Some(inst) = self
            .selected
            .as_ref()
            .and_then(|r| self.store.read(cx).instance(r))
            .map(Instance::clone_header)
        else {
            // Nothing picked (and often nothing to pick): the two ways to
            // start, the same as at the end of the first-run setup.
            let me = cx.entity();
            let pick: crate::first_choices::Pick = {
                let me = me.clone();
                Rc::new(move |c, _, cx| me.update(cx, |_, cx| cx.emit(LibraryEvent::First(c))))
            };
            let bring_in: Rc<dyn Fn(&mut Window, &mut App)> =
                Rc::new(move |_, cx| me.update(cx, |_, cx| cx.emit(LibraryEvent::BringIn)));
            return crate::first_choices::cards(pick, bring_in, cx).into_any_element();
        };
        // A hopper.json Hopper can't read: never written over, so ask.
        if let Some(why) = inst.unreadable.clone() {
            let root = inst.root.clone();
            let theme = cx.theme();
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .px_8()
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(inst.name.clone()))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(format!("Hopper can't read this instance's saved details: {why}")),
                )
                .child(widgets::caption(
                    "Its files are untouched. Start over keeps the damaged file aside and reads the instance again from CurseForge's records and its folders.",
                    cx,
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("unreadable-folder")
                                .outline()
                                .icon(IconName::FolderOpen)
                                .label("Folder")
                                .on_click({
                                    let r = root.clone();
                                    move |_, _, _| crate::store::open_path(&r)
                                }),
                        )
                        .child(
                            Button::new("unreadable-reset")
                                .primary()
                                .label("Start over")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    match hopper::instances::set_aside_unreadable(&root) {
                                        Ok(_) => this.store.update(cx, |s, cx| {
                                            s.refresh();
                                            cx.notify();
                                        }),
                                        Err(e) => window.push_notification(
                                            gpui_kit::component::notification::Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                                            cx,
                                        ),
                                    }
                                })),
                        ),
                )
                .into_any_element();
        }
        // The hero's blurred backdrop and the size figure, made off-thread.
        let icon = inst
            .icon
            .as_deref()
            .and_then(|u| self.store.read(cx).image(u))
            .map(Path::to_path_buf);
        if let Some(icon) = icon {
            self.want_blur(&icon, cx);
        }
        self.want_size(&inst.root, cx);
        // The hero's sync chips: the group's and the paired server's. The
        // server's comparison runs here too, so the chip is there on every
        // tab (the Server tab's own `show` takes over when it opens).
        let paired = self.store.read(cx).server_tools().then(|| self.store.read(cx).server_of(&inst.root).map(|s| s.root.clone())).flatten();
        let paired_root = paired.clone();
        let server_chip = paired.and_then(|root| {
            if self.server.read(cx).server() != Some(root.as_path()) {
                self.server.update(cx, |p, cx| p.quiet(root, cx));
            }
            self.server.update(cx, |p, cx| p.chip(false, cx))
        });
        // The pre-join check (the server would turn the pack away, or has
        // other mods) is part of that chip: red, and its list in the popover.
        let server_chip = crate::join_help::into_chip(&self.store, &inst.root, server_chip, cx);
        // The page's notices are strips docked under the tab's content; the
        // hero says what they are in a chip each, a click on it flashes its
        // strip. A start that looks stuck and the paired server's crash have
        // their chip after the run state pill; every other notice the
        // instance has that no other chip says is in "Needs you".
        let dock_key = format!("instance:{}", inst.root.display());
        let run_notices = self.run_notices(&inst.root, cx);
        let run = {
            let minutes = self.store.read(cx).stuck(&inst.root).and_then(|r| hopper::syncchip::stuck_minutes(&r.headline));
            notice_slot::run_chip(&dock_key, &dock_key, hopper::syncchip::RunProblem::Stuck { minutes }, &run_notices)
        };
        let crash_notices = paired_root.as_ref().map(|root| self.server.update(cx, |p, cx| p.crash_notices(root, cx))).unwrap_or_default();
        let server_crash = paired_root.as_ref().and_then(|root| {
            notice_slot::run_chip(&dock_key, &format!("server:{}", root.display()), hopper::syncchip::RunProblem::ServerCrashed, &crash_notices)
        });
        let page_notices = self.page_notices(&inst.root, cx);
        let needs = notice_slot::chip(&dock_key, &page_notices);
        let dock = notice_slot::dock(&dock_key, run_notices.into_iter().chain(crash_notices).chain(page_notices).collect(), window, cx);
        let made_up = self.store.read(cx).sync_chip_preview.clone();
        self.sync_chips = match made_up {
            Some(name) => crate::sync_chip::preview(name.strip_suffix("+run").unwrap_or(&name)),
            None => [
                run,
                server_crash,
                crate::group_pack::group_chip(&self.store, &inst.root, cx),
                server_chip,
                needs,
                // Files from the CurseForge website, and the window getting them.
                crate::downloads_chip::chip(&self.store, &inst.root, cx),
                // What changed while the game runs, and what waits for it to close.
                self.addons.read(cx).restart_chip_for(&inst.root, cx),
            ]
            .into_iter()
            .flatten()
            .collect(),
        }
        .into_iter()
        .filter_map(|c| crate::sync_chip::settled(c, window, cx))
        .collect();
        let (header, tab_tools) = self.header(&inst, cx);
        let tabs = self.tabs(&inst, tab_tools, window.has_active_dialog(cx), cx);
        let pack_tabs = self.pack_tabs(&inst, window, cx);
        let body = self.tab_body(&inst, cx);
        let anim = format!("{}:{}", inst.root.display(), self.tab.label());
        // The page scrolls when the header, tabs and notices leave the tab
        // less than DETAIL_CONTENT_MIN (zoom 200 in a small window): a flex
        // child with min_h_0 would otherwise get 0 px and the list vanish.
        // The notices sit under that scroll area, not in it: in a short
        // window (zoom 150 at 700 px) they would be pushed below the fold
        // and never seen unless the player scrolled for them.
        v_flex()
            .size_full()
            .child(
                div()
                    .id("detail-scroll")
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .w_full()
                            .min_h_full()
                            .child(widgets::enter(
                                id("detail", &inst.root),
                                div().flex_none().child(header),
                            ))
                            .child(tabs)
                            .children(pack_tabs)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h(rems(DETAIL_CONTENT_MIN))
                                    .pt_3()
                                    .child(widgets::enter(
                                        ElementId::Name(anim.into()),
                                        div().flex_1().min_w_0().size_full().child(body),
                                    )),
                            ),
                    )
                    .overflow_y_scrollbar(),
            )
            // Under the content, never over it: the list above only gets
            // shorter while a notice is up.
            .children(dock)
            .into_any_element()
    }
}

/// What the player picks when the CurseForge app changed a pack's info.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CfChoice {
    Keep,
    KeepAndWrite,
    UseCurseForge,
}

/// "The CurseForge app changed this pack's info: it says v1.71.1 with
/// NeoForge 21.1.256. Hopper's record says v1.78.1 with NeoForge 21.1.259,
/// and the mod files match it."
fn cf_change_text(inst: &Instance, c: &hopper::instances::CfChange) -> String {
    let version = |p: &hopper::instances::PackRef| {
        if p.version.is_empty() { p.file_name.clone() } else { format!("v{}", p.version) }
    };
    let (mut theirs, mut ours) = (Vec::new(), Vec::new());
    if let Some(p) = &c.pack {
        theirs.push(version(p));
        ours.push(inst.pack.as_ref().map(version).unwrap_or_default());
    }
    if !c.loader.is_empty() {
        theirs.push(store::loader_label(&c.loader));
        ours.push(store::loader_label(&inst.loader));
    }
    if !c.game_version.is_empty() {
        theirs.push(format!("Minecraft {}", c.game_version));
        ours.push(format!("Minecraft {}", inst.game_version));
    }
    let files = if c.pack.is_some() { ", and the mod files match it" } else { "" };
    format!(
        "The CurseForge app changed this pack's info: it says {}. Hopper's record says {}{files}.",
        theirs.join(" with "),
        ours.join(" with ")
    )
}

/// Asks for an image and makes it the instance's icon.
fn change_icon(store: Entity<Store>, root: PathBuf, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Use as icon".into()),
    });
    let Some(window) = cx.active_window() else { return };
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(p))) = rx.await else { return };
        let Some(p) = p.into_iter().next() else { return };
        let r = store.update(cx, |s, cx| {
            let r = s.set_icon(&root, &p);
            cx.notify();
            r
        });
        if let Err(e) = r {
            let _ = window.update(cx, |_, window, cx| {
                window.push_notification(
                    gpui_kit::component::notification::Notification::error(format!("Couldn't set the icon: {e:#}")),
                    cx,
                )
            });
        }
    })
    .detach();
}

/// Names a new group and moves the instance into it.
fn new_group_dialog(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("Group name"));
    window.open_dialog(cx, move |dialog, window, _| {
        let (store, root, i2) = (store.clone(), root.clone(), input.clone());
        dialog
            .title("New group")
            .w(rems(24.).to_pixels(window.rem_size()))
            .child(Input::new(&input))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("g-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("g-ok").primary().label("Create"))),
            )
            .on_ok(move |_, _, cx| {
                let name = i2.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return false;
                }
                store.update(cx, |s, cx| s.set_group(&root, Some(name), cx));
                true
            })
    });
}

impl Render for LibraryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _t = crate::frame_log::span("lib.render");
        self.view_w = window.viewport_size().width;
        self.rem = window.rem_size();
        // The work area's width in rem, for what the header has room for.
        let settings = self.store.read(cx).settings();
        let side = match self.drag_width {
            Some(w) if w < SIDEBAR_COLLAPSE => RAIL,
            Some(w) => w.clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            None if settings.sidebar_collapsed => RAIL,
            None => settings.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX),
        };
        // Once a session per instance: its linked Hopper Server's config
        // pushes for this PC, and this PC's settings for the panel's
        // "Players' copy".
        if let Some(root) = self.selected.clone()
            && !self.config_synced.contains(&root)
            && let Some(server) = self.store.read(cx).server_of(&root).filter(|s| s.remote.is_some()).cloned()
        {
            self.config_synced.insert(root.clone());
            crate::config_pushes::send_snapshot(&root, &server);
            crate::config_pushes::check(&self.store, &root, &server, window, cx);
        }
        if let Some((root, file)) = self.pending_config.take() {
            self.make_config_panel(root, file, window, cx);
        }
        // One dock on the right, one tenant (`take_dock`): a config file, a
        // mod's page, or Friends. The filters only cover the frame between
        // a panel opening and the others closing.
        let config_panel = self.config_shown();
        let peek = self.peek_shown(cx).filter(|_| config_panel.is_none());
        let friends_shown = self.friends_shown(cx);
        // The page keeps PAGE_MIN beside the dock: the dock gives way
        // first, down to its minimum, then the instance list folds to its
        // rail for as long as the dock is open (not saved). The window's
        // share alone left the page nothing at 960 px with the dock at its
        // widest.
        let win = window.viewport_size().width / window.rem_size();
        let docked = config_panel.is_some() || peek.is_some() || friends_shown;
        // Too narrow (a small window at high zoom) for the page to stay
        // readable beside even the smallest dock: the dock floats over the
        // page's right edge instead, and the list folds only for its own sake.
        let overlay = docked && widgets::dock_overlay(win, RAIL, widgets::PAGE_READABLE);
        let dock_min = if docked && !overlay { widgets::DOCK.min } else { 0.0 };
        let squeeze = self.drag_width.is_none()
            && side > RAIL
            && ((dock_min > 0. && win - side - dock_min < PAGE_MIN) || win - side < LIST_PAGE_MIN);
        if squeeze != self.squeezed {
            self.squeezed = squeeze;
            self.fold_snap = true;
            cx.notify();
        }
        let side = if squeeze { RAIL } else { side };
        let dock_cap = Some(if overlay { widgets::dock_float_cap(win) } else { widgets::dock_cap(win, side, PAGE_MIN) });
        let peek_w = peek.as_ref().map_or(0.0, |p| {
            if p.read(cx).cap_dock(dock_cap) {
                p.update(cx, |_, cx| cx.notify());
            }
            p.read(cx).panel_width(window, cx)
        });
        let config_w = config_panel.as_ref().map_or(0.0, |p| {
            if p.read(cx).cap_to(dock_cap) {
                p.update(cx, |_, cx| cx.notify());
            }
            p.read(cx).panel_width(window, cx)
        });
        // Friends too: its saved width could leave the page a sliver.
        let friends_w = if friends_shown {
            if self.friends.read(cx).cap_to(dock_cap) {
                self.friends.update(cx, |_, cx| cx.notify());
            }
            self.friends.read(cx).width(window, cx)
        } else {
            0.0
        };
        // A floating dock takes nothing from the page.
        self.detail_w = win - side - if overlay { 0.0 } else { peek_w + config_w + friends_w };
        // The page's header, tabs and toolbars fit themselves to this in
        // the same frame, so they keep up with a dragged edge. After the
        // dock cap and the list fold: that's the room the page really gets.
        widgets::set_page_room(f32::from(window.rem_size()) * self.detail_w);
        // The table fits its columns to this; it is re-laid out whenever
        // the room changes (its bounds change), so no notify is needed.
        let (room, list_open) = (self.detail_w, side > RAIL);
        self.addons.update(cx, |a, _| {
            a.room = Some(room);
            a.list_open = list_open;
        });
        self.server.update(cx, |p, _| p.room = Some(room));
        let view = cx.entity();
        let (list, page) = self
            .parts
            .get_or_insert_with(|| {
                (
                    Part::new(
                        &view,
                        |l, _, _, cx| {
                            let _t = crate::frame_log::span("lib.sidebar");
                            l.sidebar_list(cx)
                        },
                        cx,
                    ),
                    Part::new(
                        &view,
                        |l, _, window, cx| {
                            let _t = crate::frame_log::span("lib.detail");
                            let page = l.detail(window, cx);
                            l.show_logos(cx);
                            page
                        },
                        cx,
                    ),
                )
            })
            .clone();
        // Cached while the hero rests. While it moves, each of its frames
        // would miss the cache and redraw every cached tab inside; left
        // uncached, a hero frame only re-lays out the page around the tab.
        let page = if crate::hero_drift::moving(cx) {
            div().flex_1().min_w_0().h_full().child(AnyView::from(page)).into_any_element()
        } else {
            AnyView::from(page).cached(StyleRefinement::default().flex_1().min_w_0().h_full()).into_any_element()
        };
        // Cached too: its redraws (a GIF in the description) are its own.
        let peek = peek.map(|p| {
            AnyView::from(p).cached(StyleRefinement::default().w(rems(peek_w)).flex_none().h_full())
        });
        let place = |d: AnyElement, w: f32, cx: &App| if overlay { widgets::float_dock(d, w, cx).into_any_element() } else { d };
        let friends_panel = friends_shown.then(|| {
            let d = self.dismissable(Dock::Friends, friends_w, self.friends.clone(), cx).into_any_element();
            place(d, friends_w, cx)
        });
        let config_panel = config_panel.map(|c| {
            let d = self.dismissable(Dock::Config, config_w, c, cx).into_any_element();
            place(d, config_w, cx)
        });
        let peek = peek.map(|p| place(p.into_any_element(), peek_w, cx));
        h_flex()
            .id("library")
            .relative()
            .size_full()
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<SidebarResize>, window, cx| {
                let x = e.event.position.x - e.bounds.left();
                this.drag_width = Some(x / window.rem_size());
                cx.notify();
            }))
            .on_drop(cx.listener(|this, _: &SidebarResize, _, cx| this.end_resize(cx)))
            // The dock's edge (the docked project page or Friends): the
            // panel tracks and saves the drag itself; re-lay out here so the
            // page beside it follows.
            .on_drag_move(cx.listener(|_, _: &DragMoveEvent<widgets::PanelDrag>, _, cx| cx.notify()))
            .items_stretch()
            .child(self.sidebar(list, cx))
            .child(page)
            .children(friends_panel)
            .children(peek)
            .children(config_panel)
            .child(self.logo_layer.clone())
    }
}

impl LibraryView {
    /// A mod's config button: its config beside the Mods tab (made on the
    /// next draw, which has the window).
    fn open_config_panel(&mut self, root: PathBuf, file: String, cx: &mut Context<Self>) {
        // The same mod's button again closes it.
        if let Some(p) = &self.config_panel
            && p.read(cx).key == file
            && p.read(cx).root(cx) == root
        {
            self.request_close_config(cx);
            return;
        }
        self.pending_config = Some((root, file));
        cx.notify();
    }

    fn make_config_panel(&mut self, root: PathBuf, file: String, window: &mut Window, cx: &mut Context<Self>) {
        // Another mod's config over one with unsaved edits would drop them.
        if self.config_unsaved(cx) {
            self.refuse_unsaved(cx);
            return;
        }
        let store = self.store.clone();
        let Some((name, icon, files)) = crate::config_editor::mod_files(&store, &root, 0, &file, cx) else { return };
        if files.is_empty() {
            window.push_notification(gpui_kit::component::notification::Notification::info(format!("{name} has no config files yet. Most mods write them on the first launch.")), cx);
            return;
        }
        let panel = cx.new(|cx| crate::configs_tab::ConfigPanel::new(store, root, file.clone(), name, icon, files, window, cx));
        self.config_sub = Some(cx.subscribe(&panel, |this, _, e: &crate::configs_tab::ConfigPanelEvent, cx| match e {
            crate::configs_tab::ConfigPanelEvent::Close => {
                this.request_close_config(cx);
            }
            crate::configs_tab::ConfigPanelEvent::OpenInTab(k) => {
                let k = k.clone();
                if this.request_close_config(cx) {
                    this.configs.update(cx, |c, cx| c.pick_mod(k, cx));
                    this.set_tab(InstTab::Configs, cx);
                }
            }
        }));
        // It's the panel now: Friends and the mod's page make room.
        self.take_dock(Dock::Config, cx);
        self.config_panel = Some(panel);
        self.addons.update(cx, |a, cx| {
            a.config_open = Some(file);
            cx.notify();
        });
    }

    fn close_config_panel(&mut self, cx: &mut Context<Self>) {
        self.dock_gen += 1;
        self.config_panel = None;
        self.addons.update(cx, |a, cx| {
            a.config_open = None;
            cx.notify();
        });
        cx.notify();
    }

    /// The config panel, while its instance is shown on a tab that lists mods.
    fn config_shown(&self) -> Option<Entity<crate::configs_tab::ConfigPanel>> {
        self.config_panel.clone().filter(|_| self.tab.class().is_some() && self.selected.is_some())
    }

    /// A mod's project page, docked full height beside the instance, when
    /// one is open on a tab that shows it.
    fn peek_shown(&self, cx: &App) -> Option<Entity<crate::browse::BrowseView>> {
        Some(self.addons.read(cx).peek().clone()).filter(|p| {
            (self.tab.class().is_some() || matches!(self.tab, InstTab::Server | InstTab::Datapacks))
                && self.selected.is_some()
                && p.read(cx).is_open()
        })
    }

    /// Tells the logo layer which views' logos are on screen: the mod table
    /// when the page drew it, and the peek when it's open. Called as the
    /// page draws; a reused page keeps what it said.
    fn show_logos(&self, cx: &App) {
        let table = self.addons_drawn.get().then(|| self.addons.entity_id());
        let peek = self.peek_shown(cx).map(|p| p.entity_id());
        self.addons.read(cx).logos().show(table.into_iter().chain(peek));
    }
}

/// The header's server ▾, read when it opens: Start, or Stop and Restart,
/// where a panel is set up (they ask first as on the Server tab), then the
/// Server tab's places.
fn server_menu(menu: PopupMenu, view: &Entity<LibraryView>, root: &Path, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    use hopper::panel::PanelAction;
    let control = view.read(cx).server.read(cx).control().clone();
    let ctl = control.read(cx);
    let configured = ctl.configured(cx);
    let stats = ctl.stats_of(root);
    // The panel lists this server and answered: actions can be sent.
    let ready = ctl.ready() && stats.is_some();
    let running = stats.is_some_and(|s| s.running || s.starting);
    let busy = ctl.busy().is_some();
    let pname = ctl.panel_name(cx);
    let mut menu = menu;
    if configured {
        let act = |label: &'static str, icon: IconName, a: PanelAction| {
            let c = control.clone();
            PopupMenuItem::new(label)
                .icon(icon)
                .disabled(!ready || busy)
                .on_click(move |_, window, cx| c.update(cx, |c, cx| c.request(a, window, cx)))
        };
        menu = if running {
            menu.item(act("Stop", IconName::Square, PanelAction::Stop))
                .item(act("Restart", IconName::RotateCcw, PanelAction::Restart))
        } else {
            menu.item(act("Start", IconName::Play, PanelAction::Start))
        };
        if !ready {
            menu = menu.item(PopupMenuItem::new(format!("Waiting for {pname}…")).disabled(true));
        }
        menu = menu.separator();
    }
    let go = |label: &'static str, icon: IconName, to: ServerPlace| {
        let v = view.clone();
        PopupMenuItem::new(label)
            .icon(icon)
            .on_click(move |_, _, cx| v.update(cx, |this, cx| this.open_server_tab(to, cx)))
    };
    menu = menu
        .item(go("Open server page", IconName::Server, ServerPlace::Page))
        .item(go("Sync to server…", IconName::ServerCog, ServerPlace::Sync));
    if configured {
        menu = menu.item(go("Console", IconName::SquareTerminal, ServerPlace::Console));
    }
    match view.read(cx).selected.clone() {
        Some(inst) => pairing_items(menu, view, &inst, true, window, cx),
        None => menu,
    }
}

/// The pack's pairings in a menu: its servers to switch between (the
/// header's ▾ only, `switch`), pairing another, Sync to all, and unpairing
/// the one shown. Several servers can run one pack.
fn pairing_items(
    menu: PopupMenu,
    view: &Entity<LibraryView>,
    inst: &Path,
    switch: bool,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let store = view.read(cx).store.clone();
    let s = store.read(cx);
    let mine: Vec<(PathBuf, String)> = s.servers_of(inst).iter().map(|x| (x.root.clone(), x.name.clone())).collect();
    let shown = s.server_of(inst).map(|x| (x.root.clone(), x.name.clone()));
    let others = pair_choices(s, inst);
    let mut menu = menu.separator();
    if switch && mine.len() > 1 {
        menu = menu.label("Paired servers");
        for (root, name) in &mine {
            let (st, i, r) = (store.clone(), inst.to_path_buf(), root.clone());
            menu = menu.item(
                PopupMenuItem::new(name.clone())
                    .checked(shown.as_ref().is_some_and(|x| x.0 == *root))
                    .on_click(move |_, _, cx| st.update(cx, |s, cx| s.show_server(&i, &r, cx))),
            );
        }
    }
    if !others.is_empty() {
        let (st, i) = (store.clone(), inst.to_path_buf());
        menu = menu.submenu_with_icon(Some(Icon::new(IconName::Plus)), "Pair another server", window, cx, move |mut sub, _, _| {
            for (root, label) in &others {
                let (st, i, r) = (st.clone(), i.clone(), root.clone());
                sub = sub.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| st.update(cx, |s, cx| s.set_pairing(&r, &i, cx))));
            }
            sub
        });
    }
    if mine.len() > 1 {
        let (st, i) = (store.clone(), inst.to_path_buf());
        menu = menu.item(
            PopupMenuItem::new("Sync to all servers…")
                .icon(IconName::ServerCog)
                .on_click(move |_, window, cx| crate::rigsync::confirm_sync_all(&st, &i, window, cx)),
        );
    }
    if let Some((root, name)) = shown {
        let st = store.clone();
        menu = menu.item(
            PopupMenuItem::new(format!("Unpair {name}"))
                .icon(IconName::Unlink)
                .on_click(move |_, _, cx| st.update(cx, |s, cx| s.unpair(&root, cx))),
        );
    }
    menu
}

/// The servers a pack could be paired with next: every server not already
/// running it, each saying when pairing moves it off another pack.
fn pair_choices(s: &Store, inst: &Path) -> Vec<(PathBuf, String)> {
    s.servers()
        .iter()
        .filter_map(|x| match s.paired(x) {
            Some(i) if i.root == inst => None,
            Some(i) => Some((x.root.clone(), format!("{} (now runs {})", x.name, i.name))),
            None => Some((x.root.clone(), x.name.clone())),
        })
        .collect()
}

/// An instance's menu, the same wherever it opens: right-click in the list
/// or on its icon in the rail, and the header's ⋯ (`header`: Play and the
/// folder have their own buttons there). Read when it opens, so it is
/// never stale.
fn instance_menu(
    menu: PopupMenu,
    view: &Entity<LibraryView>,
    root: &Path,
    // From the header: what it folded away for room, and the pack's page.
    header: Option<(HeaderFold, Option<(String, bool)>)>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (fold, site) = match header.clone() {
        Some((f, site)) => (f, site),
        None => (HeaderFold { folder: true, settings: true, history: false }, None),
    };
    let header = header.is_some();
    let store = view.read(cx).store.clone();
    let s = store.read(cx);
    let Some(inst) = s.instance(root) else { return menu };
    // Paired: pair another server or unpair here; else pick one on the Server tab.
    let paired = s.server_tools() && s.server_of(root).is_some();
    let playing = s.running(root).is_some();
    let tools = s.server_tools();
    // Snapshots and backups, counted when the menu opens.
    // Another launcher's instance: deleting it here would break it there.
    let launcher = hopper::launchers::Kind::from_key(&inst.source).map(|k| k.name());
    let pack = inst.pack.as_ref().map(|p| (p.project_id, s.pack_update(inst).cloned()));
    let server_pack = inst
        .pack
        .as_ref()
        .filter(|p| p.server_pack_file_id != 0)
        .map(|p| (p.project_id, p.server_pack_file_id, p.name.clone()));
    let groups = s.groups();
    let group_now = s.settings().groups.get(root.to_string_lossy().as_ref()).cloned();
    let name = inst.name.clone();
    let (v, r) = (view.clone(), root.to_path_buf());
    // Each item takes its own copies.
    let vr = || (v.clone(), r.clone());
    let st = || store.clone();

    let menu = menu.when(!header, |m| {
        let (v1, r1) = vr();
        m.item(
            PopupMenuItem::new("Play")
                .icon(IconName::Play)
                .disabled(playing)
                .on_click(move |_, window, cx| v1.update(cx, |this, cx| this.play(&r1, window, cx))),
        )
    })
    // The header's own Folder and Settings buttons, unless it folded them
    // in here for room.
    .when(fold.folder, |m| {
        let r2 = r.clone();
        m.item(
            PopupMenuItem::new("Open folder")
                .icon(IconName::FolderOpen)
                .on_click(move |_, _, _| store::open_path(&r2)),
        )
    })
    .when_some(site.filter(|_| fold.folder), |m, (url, mr)| {
        m.item(
            PopupMenuItem::new(if mr { "Open on Modrinth" } else { "Open on CurseForge" })
                .icon(IconName::ExternalLink)
                .on_click(move |_, _, cx| cx.open_url(&url)),
        )
    })
    .when(fold.settings, |m| {
        let (v, r) = vr();
        m.item(PopupMenuItem::new("Settings").icon(IconName::SlidersHorizontal).on_click(move |_, _, cx| {
            v.update(cx, |this, cx| {
                if this.select(r.clone(), cx) {
                    this.set_tab(InstTab::Settings, cx);
                }
            })
        }))
        .when(!fold.history, |m| m.separator())
    })
    // The header's History button, folded in here for room: it opens the
    // same window and marks it seen, as the button does.
    .when(fold.history, |m| {
        let (s, r) = (st(), r.clone());
        m.item(PopupMenuItem::new("History").icon(IconName::RotateCcwClock).on_click(move |_, window, cx| {
            crate::history_button::mark_seen(&r);
            crate::backups_view::open(s.clone(), r.clone(), window, cx)
        }))
        .separator()
    })
    .when_some(pack, |m, (pid, upd)| {
        let (s, r) = (st(), r.clone());
        m.item(PopupMenuItem::new("Pack versions").icon(IconName::Clock).on_click(move |_, window, cx| {
            crate::versions::open(s.clone(), r.clone(), pid, true, upd.clone(), window, cx)
        }))
    })
    .item({
        let (s, r) = (st(), r.clone());
        PopupMenuItem::new("Export…")
            .icon(IconName::Upload)
            .on_click(move |_, window, cx| crate::dialogs::open_export(s.clone(), r.clone(), window, cx))
    })
    .item({
        let (s, r) = (st(), r.clone());
        PopupMenuItem::new("Share code…")
            .icon(IconName::Share2)
            .on_click(move |_, window, cx| crate::dialogs::open_share(s.clone(), r.clone(), window, cx))
    })
    // Always here, server tools on or off: using one turns them on.
    .separator()
    .label("Server")
    .item({
        let (s, r) = (st(), r.clone());
        // A pack with a server pack builds from it (the dialog says so).
        PopupMenuItem::new("Host a server from this pack…")
            .icon(IconName::Server)
            .on_click(move |_, window, cx| {
                s.update(cx, |s, cx| s.set_server_tools(true, cx));
                crate::host_dialog::open(s.clone(), Some(r.clone()), window, cx)
            })
    })
    ;
    let menu = if paired {
        pairing_items(menu, view, root, false, window, cx)
    } else {
        let (v, s) = vr();
        let st2 = st();
        menu.item(
            PopupMenuItem::new("Pair with a server…")
                .icon(IconName::ArrowLeftRight)
                .on_click(move |_, _, cx| {
                    st2.update(cx, |st, cx| st.set_server_tools(true, cx));
                    v.update(cx, |this, cx| {
                        if this.select(s.clone(), cx) {
                            this.set_tab(InstTab::Server, cx);
                        }
                    })
                }),
        )
    };
    menu
    // PCs on this network are a server tool: only with them on. It opens
    // that page of the Friends panel for this instance.
    .when(tools, |m| {
        let (v, r) = vr();
        m.item(PopupMenuItem::new("Share on this network").icon(IconName::Monitor).on_click(move |_, _, cx| {
            v.update(cx, |this, cx| this.open_nearby(r.clone(), cx))
        }))
    })
    .when_some(server_pack.clone(), |m, (pid, fid, name)| {
        let s = st();
        m.item(PopupMenuItem::new("Download server pack…").icon(IconName::Download).on_click(
            move |_, _, cx| {
                s.update(cx, |s, _| s.note_server_files(pid));
                crate::dialogs::save_server_pack(s.clone(), pid, fid, name.clone(), cx)
            },
        ))
    })
    .separator()
    .item({
        let (s, r) = (st(), r.clone());
        PopupMenuItem::new("Change icon…")
            .icon(IconName::Image)
            .on_click(move |_, _, cx| change_icon(s.clone(), r.clone(), cx))
    })
    .item(
        PopupMenuItem::new("Create desktop shortcut")
            .icon(IconName::ExternalLink)
            .on_click(move |_, window, cx| {
                let n = match hopper::shortcut::desktop_shortcut(&name) {
                    Ok(_) => gpui_kit::component::notification::Notification::success(
                        "Shortcut created on the desktop.",
                    ),
                    Err(e) => gpui_kit::component::notification::Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                };
                window.push_notification(n, cx);
            }),
    )
    .separator()
    .label("Group")
    .map(|m| {
        groups.iter().cloned().fold(m, |m, g| {
            let (s, r, g2) = (st(), r.clone(), g.clone());
            m.item(
                PopupMenuItem::new(g.clone())
                    .checked(group_now.as_deref() == Some(g.as_str()))
                    .on_click(move |_, _, cx| s.update(cx, |s, cx| s.set_group(&r, Some(g2.clone()), cx))),
            )
        })
    })
    .item({
        let (s, r) = (st(), r.clone());
        PopupMenuItem::new("New group…")
            .icon(IconName::Plus)
            .on_click(move |_, window, cx| new_group_dialog(s.clone(), r.clone(), window, cx))
    })
    .when(group_now.is_some(), |m| {
        let (s, r) = (st(), r.clone());
        m.item(
            PopupMenuItem::new("Remove from group")
                .on_click(move |_, _, cx| s.update(cx, |s, cx| s.set_group(&r, None, cx))),
        )
    })
    .separator()
    .item({
        let (v, r) = vr();
        PopupMenuItem::new(if launcher.is_some() { "Copy into Hopper" } else { "Duplicate" })
            .icon(IconName::Copy)
            .on_click(move |_, _, cx| v.update(cx, |this, cx| this.duplicate(&r, cx)))
    })
    .item({
        let (v, r) = vr();
        PopupMenuItem::new("Repair")
            .icon(IconName::Wrench)
            .on_click(move |_, _, cx| v.update(cx, |this, cx| this.repair(&r, cx)))
    })
    .separator()
    .item({
        let (s, r) = (st(), r.clone());
        PopupMenuItem::new(match launcher {
            Some(l) => format!("Delete it in {l}"),
            None => "Delete…".to_string(),
        })
        .icon(IconName::Trash)
        .disabled(playing || launcher.is_some())
        .on_click(move |_, window, cx| crate::dialogs::confirm_delete(s.clone(), r.clone(), window, cx))
    })
}

/// A running pack update in a line: "Updating to 1.80.0 · 66%", or what
/// it waits on ("Updating to 1.80.0 · getting 2 files from CurseForge").
pub(crate) fn pack_job_line(to: &str, j: &hopper::jobs::JobState) -> String {
    let what = if to.is_empty() { "Updating".to_string() } else { format!("Updating to {to}") };
    if j.detail.contains("CurseForge website") {
        return format!("{what} · getting files from CurseForge");
    }
    match j.progress {
        Some(p) => format!("{what} · {}%", (p.clamp(0.0, 1.0) * 100.0).floor() as u32),
        None => what,
    }
}
