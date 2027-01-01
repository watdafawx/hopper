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
use crate::servers::{ServersEvent, ServersView};
use crate::store::{self, Msg, Store};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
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
    Logs,
    // Last, as in the bar: the tab switch's drift goes the way the bar does.
    Settings,
    Server,
}

impl InstTab {
    pub(crate) const ALL: [InstTab; 11] = [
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
        }
    }

    /// Its key in settings.
    pub(crate) fn key(self) -> String {
        self.label().to_lowercase()
    }

    pub(crate) fn from_key(key: &str) -> Option<InstTab> {
        // Performance was a page of its own, now a tab inside Logs.
        let key = if key == "performance" { "logs & crashes" } else { key };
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
            InstTab::Server => IconName::Server,
            InstTab::Settings => IconName::SlidersHorizontal,
            InstTab::Logs => IconName::Stethoscope,
        }
    }

    /// Which of [`GROUPS`] it is a sub-tab of.
    fn group(self) -> Option<usize> {
        GROUPS.iter().position(|g| g.tabs.contains(&self))
    }

    /// The bar tab it shows under: its group's first, else itself.
    fn slot(self) -> InstTab {
        self.group().map_or(self, |g| GROUPS[g].tabs[0])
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

/// A bar tab that stands for several pages, with sub-tabs above the body.
/// Its first page is the one in [`BAR`].
struct Group {
    label: &'static str,
    icon: IconName,
    tabs: &'static [InstTab],
}

const GROUPS: [Group; 1] =
    [Group { label: "Packs", icon: IconName::Layers, tabs: &[InstTab::ResourcePacks, InstTab::Shaders, InstTab::Datapacks] }];

/// What a click on the bar tab `tab` opens: its group's sub-tab used last
/// (`last`, one per group), else itself.
fn bar_opens(tab: InstTab, last: &[InstTab; GROUPS.len()]) -> InstTab {
    tab.group().map_or(tab, |g| last[g])
}

/// The bar's tabs, left to right; a group's first tab stands for it (see
/// [`GROUPS`]). The Server tab comes last when there is one (see
/// `server_tab_look`). "On this network" is a page of the Friends panel.
const BAR: [InstTab; 8] = [
    InstTab::Overview,
    InstTab::Mods,
    InstTab::ResourcePacks,
    InstTab::Worlds,
    InstTab::Configs,
    InstTab::Screenshots,
    InstTab::Logs,
    InstTab::Settings,
];

/// Which bar tabs fold into "More" first on a narrow page: Settings stays
/// longer than the tabs before it, since players look for it (memory).
const FOLD_FIRST: [InstTab; 9] = [
    InstTab::Logs,
    InstTab::Screenshots,
    InstTab::Configs,
    InstTab::Worlds,
    InstTab::ResourcePacks,
    InstTab::Server,
    InstTab::Mods,
    InstTab::Settings,
    InstTab::Overview,
];

/// How the Server bar tab looks: the paired server's state dot, name and
/// players, or "Pair a server…".
struct ServerTabLook {
    dot: Option<Hsla>,
    label: String,
    count: Option<(u32, u32)>,
    tip: Option<String>,
}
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
    /// What the paired server's page in the Server tab asks for.
    Servers(ServersEvent),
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

/// The header's levels for a narrow page (`widgets::Fit`): 1 History as its
/// icon, 2 Play as its icon, 3 History into ⋯ (the page beside the mod peek
/// at its widest). The pack update in the facts line shortens by that line's
/// room (`version_chip`).
const HEADER_FIT_MAX: usize = 3;
/// The page's width (rem) from which the tab row has the pack's name beside
/// its picture, and the word on Play, while a server has the header.
const ROW_NAME: f32 = 64.;
const ROW_PLAY_WORD: f32 = 48.;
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
    /// The crash banner's card (its verdict), by crash; `None` while reading.
    banner_card: Option<(String, Option<std::rc::Rc<hopper::crashdetect::Card>>)>,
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
    /// Each group's sub-tab shown last.
    last_sub: [InstTab; GROUPS.len()],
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
    /// The header's facts line, as wide as it was last drawn (px): its main
    /// facts shorten by it (`fact_fold`).
    facts_w: Rc<std::cell::Cell<f32>>,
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
    /// The Server tab: the Servers page's view of the paired server.
    page: Entity<ServersView>,
    /// The page's own comparison with the pack, control and crash, for the
    /// header above it.
    server: Entity<SyncPanel>,
    control: Entity<crate::server_control::ServerControl>,
    strip: Entity<crate::server_crash::CrashStrip>,
    worlds: Entity<WorldsView>,
    configs: Entity<crate::configs_tab::ConfigsTab>,
    /// A mod's config beside the Mods tab, from its config button.
    config_panel: Option<Entity<crate::configs_tab::ConfigPanel>>,
    /// A config button was pressed: the panel is made on the next draw.
    pending_config: Option<(PathBuf, String)>,
    /// The pack update panel, and the instance it is about. Closed, it is
    /// kept: opening it again shows what was already worked out.
    pack: Option<(PathBuf, Entity<crate::pack_panel::PackPanel>, Subscription)>,
    pack_open: bool,
    /// Play was clicked in it: started on the next draw, which has the window.
    pending_play: Option<PathBuf>,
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
    /// The Friends panel, docked beside the page from the title bar.
    friends: Entity<crate::friends::FriendsPanel>,
    search: Entity<InputState>,
    query: String,
    /// The instance whose name is being typed in the header, and its field.
    renaming: Option<(PathBuf, Entity<InputState>, Subscription)>,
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
    /// The pack update. Under a config file or a mod's page it waits, and is
    /// back when that closes (its own rows open mod pages).
    Pack,
}

impl LibraryView {
    /// The open instance tab's name.
    pub fn tab_label(&self) -> &'static str {
        self.tab.label()
    }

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
        } else if self.pack_shown().is_some() {
            Some(Dock::Pack)
        } else {
            None
        }
    }

    /// The pack update panel, on the instance it is about.
    fn pack_shown(&self) -> Option<&Entity<crate::pack_panel::PackPanel>> {
        self.pack.as_ref().filter(|(root, ..)| self.pack_open && self.selected.as_ref() == Some(root)).map(|(_, p, _)| p)
    }

    /// Opens the pack update panel of `root` for `file`; `back`: an older
    /// version than the installed one.
    pub fn open_pack(&mut self, root: PathBuf, file: hopper::cf::File, back: bool, cx: &mut Context<Self>) {
        if !self.select(root.clone(), cx) || !self.take_dock(Dock::Pack, cx) {
            return;
        }
        self.pack_open = true;
        if let Some((_, p, _)) = self.pack.as_ref().filter(|(r, ..)| *r == root) {
            p.update(cx, |p, cx| p.show(file, back, cx));
            return;
        }
        let store = self.store.clone();
        let p = cx.new(|cx| crate::pack_panel::PackPanel::new(store, root.clone(), file, back, cx));
        let sub = cx.subscribe(&p, |this, _, e: &crate::pack_panel::PackPanelEvent, cx| this.pack_event(e, cx));
        self.pack = Some((root, p, sub));
        cx.notify();
    }

    /// Back to the update panel of `root`, as it was left: a running update
    /// or how it went.
    pub fn show_pack(&mut self, root: &Path, cx: &mut Context<Self>) {
        if !self.pack.as_ref().is_some_and(|(r, ..)| r == root) {
            let Some(d) = self.store.read(cx).pack_done(root) else { return };
            return self.open_pack(root.to_path_buf(), d.plan.file.clone(), d.back, cx);
        }
        if self.select(root.to_path_buf(), cx) && self.take_dock(Dock::Pack, cx) {
            self.pack_open = true;
        }
        cx.notify();
    }

    /// The pack update panel is in view and says how job `id` went.
    pub fn pack_tells(&self, id: u64, cx: &App) -> bool {
        self.dock_tenant(cx) == Some(Dock::Pack) && self.pack_shown().is_some_and(|p| p.read(cx).tells(id))
    }

    fn pack_event(&mut self, e: &crate::pack_panel::PackPanelEvent, cx: &mut Context<Self>) {
        use crate::pack_panel::PackPanelEvent;
        match e {
            PackPanelEvent::Close => self.dismiss_dock(Dock::Pack, cx),
            // The window starts it on its next draw.
            PackPanelEvent::Play => self.pending_play = self.pack.as_ref().map(|(r, ..)| r.clone()),
            // The panel says it, when it's in view.
            PackPanelEvent::Undone(v) if self.dock_tenant(cx) != Some(Dock::Pack) || self.pack_shown().is_none() => {
                let said = format!("Back on {v}, exactly as it was.");
                self.store.update(cx, |_, cx| cx.emit(store::StoreEvent::Notice(said, false)));
            }
            PackPanelEvent::Undone(_) => {}
            PackPanelEvent::Project(id) => {
                let id = *id;
                self.addons.update(cx, |a, cx| a.open_peek(id, cx));
            }
        }
        cx.notify();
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
        if who == Dock::Friends {
            self.pack_open = false;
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
            // An update goes on: the header and Tasks show it.
            Dock::Pack => {
                self.dock_gen += 1;
                self.pack_open = false;
                cx.notify();
            }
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
        // A file shown on its own goes back to the update's list first.
        if who == Dock::Pack && self.pack_shown().cloned().is_some_and(|p| p.update(cx, |p, cx| p.back_to_list(window, cx))) {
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

    /// Ctrl+S on the Settings tab: saves the picked instance's settings.
    pub fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == InstTab::Settings {
            self.settings.update(cx, |s, cx| s.save_if_dirty(window, cx));
        }
        if let Some(p) = self.open_server_page() {
            p.update(cx, |p, cx| p.save_settings(window, cx));
        }
    }

    /// The paired server's page (it keeps settings not saved yet).
    pub(crate) fn server_page(&self) -> &Entity<ServersView> {
        &self.page
    }

    /// That page while the Server tab is open.
    pub(crate) fn open_server_page(&self) -> Option<&Entity<ServersView>> {
        (self.tab == InstTab::Server).then_some(&self.page)
    }

    /// The Settings of the server in `server`, in its pack's Server tab.
    pub(crate) fn open_server_settings(&mut self, server: &Path, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(inst) = store.server(server).and_then(|s| store.paired(s)).map(|i| i.root.clone()) else { return };
        self.store.update(cx, |s, cx| s.show_server(&inst, server, cx));
        if self.select(inst, cx) {
            self.set_tab(InstTab::Server, cx);
            self.page.update(cx, |p, cx| p.set_tab_named("Settings", cx));
        }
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

    /// Opens an instance on its Settings tab, scrolled to the top.
    pub fn open_settings(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.select(root, cx);
        self.set_tab(InstTab::Settings, cx);
        self.settings.update(cx, |s, cx| s.jump_to_minecraft(cx));
    }

    /// Opens an instance on its Settings tab, at Memory.
    pub fn open_memory(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.select(root, cx);
        self.set_tab(InstTab::Settings, cx);
        self.settings.update(cx, |s, cx| s.jump_to_memory(cx));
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
        let worlds = cx.new(|cx| WorldsView::new(store.clone(), window, cx));
        let configs = cx.new(|cx| crate::configs_tab::ConfigsTab::new(store.clone(), window, cx));
        let peek = addons.read(cx).peek().clone();
        let shots = cx.new(|cx| ScreenshotsView::new(store.clone(), window, cx));
        let settings = cx.new(|cx| InstanceSettings::new(store.clone(), window, cx));
        let logs = cx.new(|cx| LogsView::new(store.clone(), window, cx));
        let friends = cx.new(|cx| crate::friends::FriendsPanel::new(store.clone(), window, cx));
        let page = cx.new(|cx| ServersView::new(store.clone(), Some(peek.clone()), window, cx));
        // The page's tables took it for their logos.
        let logos = addons.read(cx).logos().clone();
        peek.update(cx, |p, _| p.set_logos(logos));
        let (server, control, strip) = {
            let p = page.read(cx);
            (p.sync().clone(), p.control().clone(), p.strip().clone())
        };
        let subs = vec![
            // The header's server dot and chips follow the panel's polls, the
            // comparison and the crash.
            cx.observe(&control, |_, _, cx| cx.notify()),
            cx.observe(&server, |_, _, cx| cx.notify()),
            cx.observe(&strip, |_, _, cx| cx.notify()),
            cx.subscribe(&page, |this, page, e: &ServersEvent, cx| match e {
                // In place: the server's Logs & crashes is right here.
                ServersEvent::SeeCrash(rel) => {
                    this.set_tab(InstTab::Server, cx);
                    page.update(cx, |p, cx| p.see_crash(rel.clone(), cx));
                }
                e => cx.emit(LibraryEvent::Servers(e.clone())),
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
            cx.subscribe(&friends, |this, _, event, cx| this.friends_event(event, cx)),
            cx.subscribe(&worlds, |this, _, event, cx| this.content_event(event, cx)),
            cx.subscribe(&store, |this, _, event: &store::StoreEvent, cx| this.disk_event(event, cx)),
            cx.observe(&store, |this, _, cx| {
                this.ensure_selection(cx);
                this.follow_paired_server(cx);
                this.watch_paired(false, cx);
                if let Some(p) = this.pack_shown().cloned() {
                    p.update(cx, |p, cx| p.check_version(cx));
                }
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
                this.control.update(cx, |c, cx| c.refresh(cx));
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
            banner_card: None,
            selected: None,
            tab: first_tab,
            friends_open: false,
            tab_from: first_tab,
            tab_moved: None,
            tab_serial: 0,
            tab_bounds: Default::default(),
            last_sub: std::array::from_fn(|g| {
                let tabs = GROUPS[g].tabs;
                if tabs.contains(&first_tab) { first_tab } else { tabs[0] }
            }),
            view_w: px(1440.),
            rem: px(16.),
            blurs: HashMap::new(),
            sizes: HashMap::new(),
            crashes: HashMap::new(),
            detail_w: 80.0,
            facts_w: Default::default(),
            hero_pills: Default::default(),
            sync_chips: Vec::new(),
            hero_actions: Default::default(),
            hero_stats: Default::default(),
            tabs_fit: Default::default(),
            addons,
            page,
            server,
            control,
            strip,
            worlds,
            configs,
            config_panel: None,
            pending_config: None,
            pack: None,
            pack_open: false,
            pending_play: None,
            config_sub: None,
            dock_gen: 0,
            dock_armed: None,
            config_synced: HashSet::new(),
            shots,
            settings,
            logs,
            friends,
            search,
            renaming: None,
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

    /// On the Server tab, points its page at the paired server once it is
    /// known: at startup the tab opens before the servers have loaded.
    fn follow_paired_server(&mut self, cx: &mut Context<Self>) {
        if self.tab != InstTab::Server {
            return;
        }
        let Some(root) = self.selected.as_ref() else { return };
        let Some(server) = self.store.read(cx).server_of(root).map(|s| s.root.clone()) else {
            return;
        };
        self.page.update(cx, |p, cx| p.follow(server, cx));
    }

    /// Points the server control at the picked instance's server (for the
    /// header's Start / Stop) and reads its last start's crash, off the UI
    /// thread: once, or again when `again`.
    fn watch_paired(&mut self, again: bool, cx: &mut Context<Self>) {
        let Some(root) = self.selected.as_ref() else { return };
        let Some(server) = self.store.read(cx).server_of(root).map(|s| s.root.clone()) else {
            return;
        };
        self.control.update(cx, |c, cx| {
            c.show(server.clone(), cx);
            if again {
                c.refresh(cx);
            }
        });
        if again {
            self.strip.update(cx, |s, cx| s.refresh(server.clone(), cx));
        }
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
                crate::server_state::note_crash(&server, crash.is_some(), cx);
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
        let strip = self.strip.read(cx);
        let crash = match strip.crash_for(root) {
            Some(c) => c.cloned(),
            None => self.crashes.get(root).cloned().flatten(),
        };
        let look = crate::server_state::look(self.store.read(cx), root, cx);
        let reason = match look.kind {
            crate::server_state::Kind::Unreachable => Some(format!("Can't reach {}", self.control.read(cx).panel_name(cx))),
            crate::server_state::Kind::Crashed => crash.map(|c| strip.card_line(root, &c).unwrap_or_else(|| crate::rigsync::crash_reason(&c))),
            _ => None,
        };
        (look.color(cx), look.kind.word(), reason)
    }

    /// The Server bar tab: the paired server (state dot, name, players and
    /// the same words on hover the header's server button had), or "Pair a
    /// server…" while there are servers to pair. None: no Server tab, unless
    /// it is the open one (it always shows).
    fn server_tab_look(&self, inst: &Instance, cx: &App) -> Option<ServerTabLook> {
        let store = self.store.read(cx);
        let tools = store.server_tools();
        if let Some(s) = store.server_of(&inst.root).filter(|_| tools) {
            let stats = store.panel_stats(&s.root);
            let count = stats.and_then(|p| p.players_shown());
            let players = stats.filter(|p| p.players_shown().is_some()).map(|p| {
                // TPS and ping too, where they're known.
                let tps = p.tps.map(|t| format!(", {} TPS", t.text())).unwrap_or_default();
                let ms = store.status(&s.root).and_then(|st| st.ms());
                let ping = ms.map(|m| format!(", {} ping", hopper::server::ping_text(m))).unwrap_or_default();
                format!(", {}/{} players{tps}{ping}", p.online, p.max)
            });
            let players = players.unwrap_or_default();
            let name = s.name.clone();
            let (dot, word, reason) = self.server_state(&s.root, cx);
            let tip = match (&reason, word) {
                (Some(r), "unreachable") => r.clone(),
                (Some(r), _) => crashed_tip(&name, word, r),
                (None, "") => format!("{name}: its page, and its mods compared with this instance's"),
                (None, w) => format!("{name} is {w}{players}"),
            };
            // Open, the server's own header says all of it.
            let tip = (self.tab != InstTab::Server).then_some(tip);
            return Some(ServerTabLook { dot: Some(dot), label: name, count, tip });
        }
        if tools && !store.servers().is_empty() {
            return Some(ServerTabLook {
                dot: None,
                label: "Pair a server…".into(),
                count: None,
                tip: Some("Pick the server that runs this pack, to compare and sync their mods".into()),
            });
        }
        (self.tab == InstTab::Server).then(|| ServerTabLook { dot: None, label: "Server".into(), count: None, tip: None })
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
        self.store.update(cx, |s, cx| {
            if s.settings().last_instance != key {
                s.update_settings_quietly(|st| st.last_instance = key);
            }
            s.prefetch_packs(&root, cx);
        });
        self.want_tab_images(cx);
        cx.notify();
    }

    /// Opens a project's page docked beside an instance, on the Mods tab
    /// unless the tab shown already has the panel.
    ///
    /// False for a server the Server tab isn't showing: it has no page here.
    /// Selecting it showed the server as an instance, with a Play button that
    /// started the game in the server's folder.
    pub fn peek(&mut self, root: PathBuf, project: u64, cx: &mut Context<Self>) -> bool {
        // The Server tab's page opens it beside itself, about its server too.
        if self.tab == InstTab::Server && self.page.update(cx, |p, cx| p.take_peek(&root, project, cx)) {
            return true;
        }
        if self.store.read(cx).is_server(&root) {
            return false;
        }
        if self.selected.as_ref() != Some(&root) && !self.select(root.clone(), cx) {
            return true;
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
        true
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
        if let Some(g) = tab.group() {
            self.last_sub[g] = tab;
        }
        if self.tab == InstTab::Server && tab != InstTab::Server {
            self.page.update(cx, |p, cx| p.closed(cx));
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
                    // Something unseen wins over an open Performance.
                    if !self.store.read(cx).notice_hidden(&key) {
                        self.logs.update(cx, |w, cx| w.leave_performance(cx));
                    }
                    self.store.update(cx, |s, cx| s.hide_notice(&key, cx));
                }
                if let Some(c) = self.store.update(cx, |s, _| s.crash(&root).cloned()) {
                    let key = Self::crash_banner_key(&root, &c);
                    self.store.update(cx, |s, cx| s.hide_notice(&key, cx));
                }
                return;
            }
            _ => {}
        }
        if self.tab == InstTab::Server {
            // A mod page left open on another tab doesn't follow here.
            let peek = self.addons.read(cx).peek().clone();
            peek.update(cx, |p, cx| p.peek_project(root.clone(), None, cx));
            let server = self.store.read(cx).server_of(&root).map(|s| s.root.clone());
            self.page.update(cx, |p, cx| match server {
                Some(s) => p.embed(s, cx),
                // This instance has none: the last one's polls slow down.
                None => p.closed(cx),
            });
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

    /// A single-player world damaged by a power cut.
    fn world_notice(&self, root: &Path, cx: &mut Context<Self>) -> Option<Notice> {
        let store = self.store.read(cx);
        let status = store.world_checks.get(root)?;
        let stopped = store.running(root).is_none();
        let (view, root) = (cx.entity().downgrade(), root.to_path_buf());
        let pick: crate::world_notice::Pick = std::rc::Rc::new(move |choice, start, window, cx| {
            let (view, root) = (view.clone(), root.clone());
            let done = {
                let root = root.clone();
                cx.background_executor().spawn(async move { hopper::worldcheck::act(&root, choice) })
            };
            window
                .spawn(cx, async move |cx| {
                    let r = done.await;
                    cx.update(|window, cx| {
                        view.update(cx, |this, cx| {
                            this.store.update(cx, |s, cx| s.world_checked(&root, cx));
                            match r {
                                Ok(()) if start => this.play(&root, window, cx),
                                Ok(()) => {}
                                Err(e) => window.push_notification(gpui_kit::component::notification::Notification::error(format!("{e:#}")), cx),
                            }
                        })
                        .ok();
                    })
                    .ok();
                })
                .detach();
        });
        crate::world_notice::notice(status, stopped, true, pick, cx)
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

    /// The instance list or the rail, drawn in a part of its own. Not the
    /// list's header (`sidebar_head`): its search box would redraw every
    /// row each time the caret blinks.
    fn sidebar_list(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.sidebar_size(cx) {
            (true, ..) => self.rail(cx).into_any_element(),
            (false, width, _) => v_flex().w(rems(width)).h_full().child(self.instance_list(cx)).into_any_element(),
        }
    }

    /// The instance list, or a narrow rail of icons when collapsed. Drag
    /// its edge to resize; below the minimum it collapses. Toggling slides
    /// the width. `list` ([`Self::sidebar_list`]) keeps its final width
    /// meanwhile (clipped), so it's drawn once, not per frame.
    fn sidebar(&self, list: Entity<Part<Self>>, cx: &mut Context<Self>) -> AnyElement {
        let (collapsed, width, from) = self.sidebar_size(cx);
        let inner = if collapsed {
            AnyView::from(list).cached(StyleRefinement::default().w(rems(width)).flex_none().h_full()).into_any_element()
        } else {
            v_flex()
                .w(rems(width))
                .h_full()
                .child(self.sidebar_head(cx))
                .child(AnyView::from(list).cached(StyleRefinement::default().w(rems(width)).flex_1().min_h_0()))
                .into_any_element()
        };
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
            .child(
                Button::new("rail-import")
                    .ghost()
                    .small()
                    .icon(IconName::Download)
                    .tooltip("Import a modpack zip or .mrpack")
                    .on_click(cx.listener(|this, _, window, cx| {
                        crate::dialogs::import_pack(this.store.clone(), window, cx)
                    })),
            )
            .child(
                Button::new("rail-redeem")
                    .ghost()
                    .small()
                    .icon(IconName::Link)
                    .tooltip("Install from a share code")
                    .on_click(cx.listener(|this, _, window, cx| {
                        crate::dialogs::open_redeem(this.store.clone(), window, cx)
                    })),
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

    /// The list's title, buttons, search box and sort, above its part.
    fn sidebar_head(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let recent = self.store.read(cx).settings().library_by_recent;
        v_flex()
            .flex_none()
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
        let pack_job = store.pack_job(root).map(|(doing, j)| {
            sub = pack_job_line(&doing, &j);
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

    /// Every notice the instance has, for its "Needs you" chip and the dock.
    /// `mods`: with the Mods table's.
    fn page_notices(&mut self, root: &Path, mods: bool, cx: &mut Context<Self>) -> Vec<Notice> {
        // Drawn with the page on every frame: no addons (see `detail`).
        let Some(inst) = self.store.read(cx).instance(root).map(Instance::clone_header) else { return Vec::new() };
        let hint = self.server_hint(&inst, cx);
        let cf_change = self.cf_change_bar(&inst, cx);
        let mut notices: Vec<Notice> = Vec::new();
        notices.extend(self.crash_banner(&inst, cx));
        notices.extend(cf_change);
        let logs = self.logs_shown(cx);
        if mods {
            notices.extend(self.addons.update(cx, |a, cx| {
                a.crash_hidden = logs;
                a.notices(root, cx)
            }));
        }
        notices.extend(hint);
        notices.extend(self.world_notice(&inst.root, cx));
        // The paired server's, when it was moved away (its Start is off). On
        // the Server tab its own page says it.
        if self.tab != InstTab::Server
            && self.store.read(cx).server_tools()
            && let Some(server) = self.store.read(cx).server_of(&inst.root).map(|s| s.root.clone())
        {
            notices.extend(self.control.update(cx, |c, cx| c.moved_notice(&server, cx)));
            notices.extend(self.control.update(cx, |c, cx| c.world_notice(&server, cx)));
        }
        notices
    }

    /// The logs or crash reports are on screen (not Performance beside them).
    fn logs_shown(&self, cx: &App) -> bool {
        self.tab == InstTab::Logs && !self.logs.read(cx).on_performance()
    }

    /// The key of the banner for the crash on screen: closing it (or opening
    /// Logs & crashes, or turning the mod off) hides it for this crash only.
    fn crash_banner_key(root: &Path, c: &hopper::crashdetect::Crash) -> String {
        hopper::settings::notice_key(&root.to_string_lossy(), "crash-banner", &format!("crash|{}|{}", c.source.to_string_lossy(), c.when))
    }
    /// Once per crash, on every tab but Logs & crashes: what happened in a
    /// line with the crash card's verdict ("X stopped the game.", "It
    /// stopped in one of 3 mods."), "Turn off X" only when Hopper is sure,
    /// and "See what happened". The tab's own dot stays until that tab is
    /// opened.
    fn crash_banner(&mut self, inst: &Instance, cx: &mut Context<Self>) -> Option<Notice> {
        use hopper::crashdetect::Verdict;
        if self.logs_shown(cx) {
            return None;
        }
        let c = self.store.update(cx, |s, _| s.crash(&inst.root).cloned())?;
        let key = Self::crash_banner_key(&inst.root, &c);
        if !c.turned_off.is_empty() || self.store.read(cx).notice_hidden(&key) {
            return None;
        }
        // The card's verdict, read off the UI thread once per crash.
        let ck = crate::crash_card::key(&c);
        let card = match &self.banner_card {
            Some((k, card)) if *k == ck => card.clone(),
            _ => {
                self.banner_card = Some((ck.clone(), None));
                let (root, crash) = (inst.root.clone(), c.clone());
                cx.spawn(async move |this, cx| {
                    let card = cx.background_spawn(async move { hopper::crashdetect::card(&root, &crash) }).await;
                    this.update(cx, |this, cx| {
                        if this.banner_card.as_ref().is_some_and(|(k, _)| *k == ck) {
                            this.banner_card = Some((ck, Some(std::rc::Rc::new(card))));
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
                None
            }
        };
        let inst = &self.store.read(cx).instance(&inst.root)?.clone();
        let name_of = |f: &str| {
            inst.addons
                .iter()
                .find(|a| a.file_name.eq_ignore_ascii_case(f.trim_end_matches(".disabled")))
                .map(|a| a.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| hopper::crashdetect::jar_name(&inst.root.join("mods"), f))
        };
        let title = if c.stuck { "The game got stuck starting last time." } else { "The game crashed last time you played." };
        let subject = match &card {
            Some(card) => crate::crash_card::verdict_line(card, &name_of),
            None => "Hopper is reading the crash.".to_string(),
        };
        // One mod, and Hopper is sure: turning it off is the one fix here.
        // Its add-ons and the mods that need it go with it.
        let offer: Option<(String, Vec<String>)> = card.as_ref().and_then(|card| match &card.verdict {
            Verdict::Sure { suspect } => {
                let on = |f: &str| inst.addons.iter().any(|a| a.enabled && a.file_name.eq_ignore_ascii_case(f.trim_end_matches(".disabled")));
                on(&suspect.m.file_name).then_some(())?;
                let add_ons: Vec<&hopper::crashdetect::ModRef> = suspect.add_ons.iter().filter(|a| on(&a.file_name)).collect();
                let needed: Vec<&hopper::crashdetect::ModRef> = suspect.needed_by.iter().filter(|a| on(&a.file_name)).collect();
                let files: Vec<String> = std::iter::once(&suspect.m.file_name).chain(add_ons.iter().chain(&needed).map(|a| &a.file_name)).cloned().collect();
                let name = name_of(&suspect.m.file_name);
                Some((crate::crash_card::turn_off_label(&name, add_ons.len(), needed.len()), files))
            }
            _ => None,
        });
        let playing = self.store.read(cx).running(&inst.root).is_some();
        let r1 = inst.root.clone();
        let mut n = Notice::new("crash-banner", Tier::Stop, title).subject(subject).since(c.when).closable().dismiss_key(&self.store, key);
        if let Some((label, files)) = offer {
            n = n.primary({
                let click = cx.listener(move |this, _: &ClickEvent, window, cx| {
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

    fn header(&self, inst: &Instance, cx: &mut Context<Self>) -> AnyElement {
        // How far the header has given way to a narrow page (HEADER_FIT_MAX).
        let lv = self.hero_actions.level();
        let (actions, key) = self.pack_actions(inst, lv, cx);
        let icon = self.pack_icon(inst, cx);
        self.hero(inst, icon, actions, key, cx)
    }

    fn pack_icon(&self, inst: &Instance, cx: &App) -> Option<PathBuf> {
        inst.icon.as_deref().and_then(|u| self.store.read(cx).image(u)).map(Path::to_path_buf)
    }

    /// The pack's History, ⋯ and Play, at the header's level `lv`, and a key
    /// for what they show. While a server has the header they are in the tab
    /// row, and History is in ⋯.
    fn pack_actions(&self, inst: &Instance, lv: usize, cx: &mut Context<Self>) -> (Div, u64) {
        let store = self.store.read(cx);
        let playing = store.running(&inst.root).is_some();
        let root = inst.root.clone();
        let (r_play, r_more) = (root.clone(), root.clone());
        let busy = store.is_busy(&root);
        let starting = store.is_launching(&root);
        // Folder and the pack's page are always in ⋯; Settings is a tab.
        let merged = self.server_shown(inst, cx);
        let fold = HeaderFold { folder: true, settings: false, history: merged || lv >= 3 };
        let mut key_parts: Vec<String> = Vec::new();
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
                // An hourglass while busy, not a spinner: each of its frames
                // would draw the whole page again.
                .icon(if busy || starting { IconName::Hourglass } else { IconName::Play })
                .map(|b| {
                    let word = if starting { "Starting…" } else if busy { "Working…" } else { "Play" };
                    if lv >= 2 { b.tooltip(word) } else { b.label(word) }
                })
                .disabled(busy || starting)
                .when(busy, |b| b.tooltip("A task is changing this instance"))
                .on_click(cx.listener(move |this, _, window, cx| this.play(&r_play, window, cx)))
        };

        let history = self.history_button(&root, cx);
        // The word beside the icon while the header still has its full row.
        history.update(cx, |h, cx| h.set_labeled(lv < 1, cx));
        let theme = cx.theme();
        let play_color = if playing { theme.danger } else { theme.success };
        let play = widgets::glow(if lv >= 2 { play } else { play.min_w_24() }, play_color, cx);
        let site = self.pack_facts(inst, cx).map(|(_, _, _, url, mr)| (url, mr));
        // Left to right: History, ⋯, then Play, always last so it never
        // moves. Narrow, they give way by the levels above (the pack update
        // is in the facts row, see `version_chip`).
        let actions = h_flex()
            .flex_none()
            .flex_nowrap()
            .items_center()
            .gap_2()
            .when(!fold.history, |r| r.child(div().flex_none().child(history)))
            .child(
                Button::new("more")
                    .outline()
                    .icon(IconName::Ellipsis)
                    .tooltip("More (Folder, Duplicate, Export…)")
                    // Right-aligned to the button, off the window edge.
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                        instance_menu(menu, &view, &r_more, Some((fold, site.clone())), window, cx)
                    }),
            )
            .child(play);
        key_parts.push(format!("{playing}{starting}{busy}"));
        let key = widgets::fit_key(key_parts.iter().map(|s| s.as_str()));
        (actions, key)
    }

    /// A server's page is open under the tab row. The server has the header
    /// then; the pack's name and Play are in the tab row.
    fn server_shown(&self, inst: &Instance, cx: &App) -> bool {
        self.tab == InstTab::Server && !self.store.read(cx).servers_of(&inst.root).is_empty()
    }

    /// The pack in the tab row's two ends, while a server has the header: its
    /// picture and name, and its chips that need the player, ⋯ and Play.
    fn row_ends(&self, inst: &Instance, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let icon = self.pack_icon(inst, cx);
        let (actions, _) = self.pack_actions(inst, if self.detail_w >= ROW_PLAY_WORD { 1 } else { 2 }, cx);
        let name: SharedString = inst.name.clone().into();
        let words = self.detail_w >= ROW_NAME;
        let lead = h_flex()
            .id("row-pack")
            .flex_none()
            .gap_2()
            .pr_3()
            .mr_2()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(widgets::thumb(icon.as_deref(), rems(1.75), cx))
            .when(words, |r| r.child(div().max_w(rems(14.)).truncate().text_sm().font_semibold().child(name.clone())))
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(w, cx))
            .into_any_element();
        let chips: Vec<AnyElement> = self
            .sync_chips
            .iter()
            .filter(|c| c.look.fixed)
            .map(|c| crate::sync_chip::render(c, hopper::syncchip::Form::Icon, cx))
            .collect();
        (lead, h_flex().flex_none().gap_2().pl_2().children(chips).child(actions).into_any_element())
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

    /// The pack update, in the facts row where the pack's version is: one
    /// accented button ("Update to v8.7", same as the update dialog's own
    /// "What's new") while an update waits, its progress while it runs.
    /// Narrow (the header's levels) it says "Update", then is its icon.
    /// None: no update, the plain version fact shows. Also the words the
    /// name column keeps room for.
    /// What the update chip says in full, when there is one (`version_chip`).
    fn chip_words(&self, inst: &Instance, cx: &App) -> Option<String> {
        let store = self.store.read(cx);
        if let Some(f) = store.pack_update(inst) {
            // The version as the tag under the pack's name says it; the
            // file's full name when none can be read from it.
            let pack_name = inst.pack.as_ref().map(|p| p.name.as_str()).unwrap_or_default();
            return Some(match hopper::groupkey::update_label(pack_name, f) {
                Some(v) => format!("Update to {v}"),
                None => "Update pack".to_string(),
            });
        }
        store.pack_job(&inst.root).map(|(doing, j)| pack_job_line(&doing, &j))
    }

    /// `chip`: how much it says (`FactFold::chip`): 0 all its words,
    /// 1 "Update" (or how far it got), 2 its icon.
    fn version_chip(&self, inst: &Instance, chip: u8, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        let full = self.chip_words(inst, cx)?;
        let store = self.store.read(cx);
        let theme = cx.theme();
        let now = inst
            .pack
            .as_ref()
            .filter(|p| !p.version.is_empty())
            .map(|p| if p.version.starts_with(|c: char| c.is_ascii_digit()) { format!("v{}", p.version) } else { p.version.clone() });
        let now_line = now.as_ref().map(|v| format!(". Now on {v}")).unwrap_or_default();
        if let Some(f) = store.pack_update(inst).cloned() {
            let tip = match store.hold_reason(&inst.root) {
                Some(why) => why.to_string(),
                None => format!("Update pack to {}{now_line}", f.display_name),
            };
            let words = match chip {
                0 => full,
                1 => "Update".into(),
                _ => String::new(),
            };
            let root = inst.root.clone();
            let pid = inst.pack.as_ref().map_or(0, |p| p.project_id);
            let (log_store, log_root, log_file) = (self.store.clone(), root.clone(), f.clone());
            let b = Button::new("update-pack")
                .outline()
                .xsmall()
                // The changelog half's border (`Tint::Primary`).
                .border_color(theme.primary.opacity(0.45))
                .icon(Icon::new(IconName::Download).text_color(theme.primary))
                .when(!words.is_empty(), |b| b.label(words.clone()))
                .disabled(store.hold_reason(&inst.root).is_some())
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_pack(root.clone(), f.clone(), false, cx)
                }));
            // What the update brings, without starting anything: Update
            // downloads the new pack to compare it.
            let split = widgets::split(
                widgets::split_lead(b),
                "pack-changes",
                widgets::Tint::Primary,
                gpui_kit::component::Size::XSmall,
                "What changed in the pack",
                move |_, window, cx| {
                    crate::versions::open(log_store.clone(), log_root.clone(), pid, true, Some(log_file.clone()), window, cx)
                },
                cx,
            );
            return Some((split.into_any_element(), words));
        }
        // While its update runs (the dialog closed on Update) the same spot
        // shows how far it got, as Tasks does.
        let (_, j) = store.pack_job(&inst.root)?;
        let words = match (chip == 0, j.progress) {
            (true, _) => full.clone(),
            // The last files come from the website one by one, each with a
            // progress of its own.
            _ if j.detail.contains("CurseForge website") => "Finishing".into(),
            (_, Some(p)) if p >= 1.0 => "Finishing".into(),
            (_, Some(p)) => format!("{}%", (p.clamp(0.0, 1.0) * 100.0).floor() as u32),
            (_, None) => "Updating".into(),
        };
        let b = Button::new("update-pack-busy").outline().xsmall().icon(IconName::Download).label(words.clone());
        let b = widgets::busy_button(b, j.progress, cx);
        // Started from the panel: back to it.
        let b = if self.pack.as_ref().is_some_and(|(r, ..)| *r == inst.root) {
            let root = inst.root.clone();
            b.disabled(false).tooltip(format!("{full}{now_line}. Show the update")).on_click(cx.listener(move |this, _, _, cx| this.show_pack(&root, cx)))
        } else {
            b.tooltip(format!("{full}{now_line}. Tasks has the details"))
        };
        Some((div().flex_none().child(b).into_any_element(), words))
    }

    /// The instance's header: its art large over a blurred copy of itself
    /// (made once, off the UI thread), state pills, name, actions and a
    /// few figures. The same on every tab.
    /// The header's name: click it to type another, Enter or clicking away
    /// keeps it, Escape leaves the old one.
    fn title_name(&self, inst: &Instance, cx: &mut Context<Self>) -> AnyElement {
        if let Some((root, input, _)) = &self.renaming
            && *root == inst.root
        {
            return div()
                .w(rems(22.))
                .max_w_full()
                .capture_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| {
                    this.renaming = None;
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(Input::new(input).h(rems(2.)).text_size(rems(1.4)))
                .into_any_element();
        }
        let (root, name) = (inst.root.clone(), inst.name.clone());
        h_flex()
            .id("hero-name")
            .group("hero-name")
            .min_w_0()
            .gap_2()
            .clickable(cx)
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Rename this instance").build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.start_rename(root.clone(), name.clone(), window, cx)))
            .child(div().min_w_0().truncate().child(inst.name.clone()))
            // Shows where the click leads, only while the pointer is there.
            .child(
                div()
                    .flex_none()
                    // Level with the capitals, which sit low in the line.
                    .relative()
                    .top(rems(0.08))
                    .opacity(0.)
                    .group_hover("hero-name", |s| s.opacity(1.))
                    // Its own size: left alone it grows to the title's.
                    .child(Icon::new(IconName::Pencil).small().text_color(cx.theme().muted_foreground)),
            )
            .into_any_element()
    }

    fn start_rename(&mut self, root: PathBuf, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        let sub = cx.subscribe_in(&input, window, |this, _, e: &InputEvent, window, cx| {
            if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_rename(window, cx);
            }
        });
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(0..name.len(), cx);
        });
        self.renaming = Some((root, input, sub));
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // None: Escape already dropped it.
        let Some((root, input, _)) = self.renaming.take() else {
            return;
        };
        cx.notify();
        let name = input.read(cx).value().trim().to_string();
        let Some(mut inst) = self.store.read(cx).instance(&root).cloned() else {
            return;
        };
        if name.is_empty() || name == inst.name {
            return;
        }
        inst.name = name.clone();
        match inst.save() {
            Ok(()) => {
                self.store.update(cx, |s, cx| s.reload_instance(&root, cx));
                self.settings.update(cx, |s, cx| s.renamed(&root, &name, window, cx));
            }
            Err(e) => window.push_notification(
                gpui_kit::component::notification::Notification::error(format!("Couldn't rename: {e:#}")),
                cx,
            ),
        }
    }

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
        let updating = {
            let s = self.store.read(cx);
            s.pack_update(inst).is_some() || s.pack_job(&inst.root).is_some()
        };
        let fold = {
            let s = self.store.read(cx);
            let mem = s
                .instance(&inst.root)
                .map(|full| ram_label(hopper::memory::effective_mb(full, s.settings().default_memory_mb)))
                .unwrap_or_default();
            let ver = inst.pack.as_ref().filter(|p| !p.version.is_empty()).map(|p| pack_version_label(&p.version));
            let rem: f32 = cx.theme().font_size.into();
            let room = match self.facts_w.get() {
                w if w > 0. => w / rem,
                _ => f32::MAX,
            };
            let chip = self.chip_words(inst, cx);
            fact_fold(room, &inst.game_version, &store::loader_label(&inst.loader), ver.as_deref(), chip.as_deref(), &mem)
        };
        let chip = self.version_chip(inst, fold.chip, cx);
        let title_el = self.title_name(inst, cx);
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
        // The main facts (Minecraft, loader, version or update, memory), then
        // the quiet ones, which go whole from the end when the row is short
        // (`hero::soft_facts`): size, then time played.
        let main = h_flex()
            .gap_4()
            .min_w_0()
            .overflow_hidden()
            .child({
                let fg = theme.foreground;
                // Opens Settings at the Minecraft version, as the memory does.
                fact(
                    IconName::Box,
                    if fold.mc_short { inst.game_version.clone() } else { format!("Minecraft {}", inst.game_version) },
                )
                .id("hero-minecraft")
                .clickable(cx)
                .hover(move |s| s.text_color(fg))
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Change this instance's Minecraft version").build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_tab(InstTab::Settings, cx);
                    this.settings.update(cx, |s, cx| s.jump_to_minecraft(cx));
                }))
            })
            .child({
                let loader = store::loader_label(&inst.loader);
                let f = fact(IconName::Blocks, if fold.loader_short { loader_name(&loader).to_string() } else { loader });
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
            // An update in the version's place (see `version_chip`).
            .when_some(chip, |r, (el, _)| r.child(el))
            .when_some(inst.pack.as_ref().filter(|p| !p.version.is_empty() && !updating), |r, p| {
                let v = pack_version_label(&p.version);
                // Opens the pack's versions and changelogs (Pack versions).
                let (store, root, pid) = (self.store.clone(), inst.root.clone(), p.project_id);
                let upd = self.store.read(cx).pack_update(inst).cloned();
                let fg = theme.foreground;
                r.child(
                    fact(IconName::Tag, v)
                        // Kept whole with the memory (see `fact_fold`).
                        .flex_none()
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
            // The memory its next start gets, as its Settings tab shows it;
            // a click opens that tab at Memory.
            .when_some(store.instance(&inst.root), |r, full| {
                let mb = hopper::memory::effective_mb(full, store.settings().default_memory_mb);
                let fg = theme.foreground;
                r.child(
                    fact(IconName::MemoryStick, ram_label(mb))
                        // Short and what players look for: whole, while the
                        // loader's longer text gives way.
                        .flex_none()
                        .id("hero-ram")
                        .clickable(cx)
                        .hover(move |s| s.text_color(fg))
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Change this instance's memory").build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_tab(InstTab::Settings, cx);
                            this.settings.update(cx, |s, cx| s.jump_to_memory(cx));
                        })),
                )
            })
            ;
        let soft: Vec<Div> = [
            store::played(inst.play_seconds).map(|t| crate::hero::soft_fact(IconName::Clock, format!("{t} played"), cx)),
            self.sizes
                .get(&inst.root)
                .and_then(|s| *s)
                .map(|n| {
                    // Opens the instance's folder (instances are always on this PC).
                    let (root, fg) = (inst.root.clone(), theme.foreground);
                    div().child(
                        crate::hero::soft_fact(IconName::HardDrive, hopper::instance_ops::human_bytes(n), cx)
                            .id("hero-size")
                            .clickable(cx)
                            .hover(move |s| s.text_color(fg))
                            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Open folder").build(window, cx))
                            .on_click(move |_, _, _| store::open_path(&root)),
                    )
                }),
        ]
        .into_iter()
        .flatten()
        .collect();
        // The pack's author and downloads (Overview only) go after its name.
        let title_extra = page.clone().map(|(author, downloads, ..)| {
            crate::hero::soft_facts(vec![
                crate::hero::soft_fact(IconName::User, format!("by {author}"), cx),
                crate::hero::soft_fact(IconName::Download, downloads, cx),
            ])
        });
        let facts = crate::hero::facts_row(cx)
            .relative()
            .gap_0()
            .child(main)
            .child(crate::hero::soft_facts(soft))
            .child(widgets::width_probe(self.facts_w.clone(), cx.entity_id()));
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
        let (icon_store, icon_root) = (self.store.clone(), inst.root.clone());
        crate::hero::render(
            crate::hero::Hero {
                change_art: Some(Box::new(move |window, cx| crate::icon_pick::open_instance(icon_store.clone(), icon_root.clone(), window, cx))),
                title_el: Some(title_el),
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
                inline_actions: true,
                title_extra,
                fit: Some(crate::hero::HeroFit {
                    pills: self.hero_pills.clone(),
                    pill_names,
                    actions: self.hero_actions.clone(),
                    stats: self.hero_stats.clone(),
                    actions_max: HEADER_FIT_MAX,
                    actions_key,
                    // The facts have their own line (inline actions).
                    facts: Vec::new(),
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
    fn tabs(&self, inst: &Instance, dialog: bool, cx: &mut Context<Self>) -> AnyElement {
        let ends = self.server_shown(inst, cx).then(|| self.row_ends(inst, cx));
        // The pack's name and Play beside the tabs take room from them.
        self.tabs_fit.context(ends.is_some() as u64);
        let (lead, tail) = ends.unzip();
        let logs_shown = self.logs_shown(cx);
        // Looked at, the dot keeps its room so the tabs after it don't move.
        let news = self.logs_news(inst, cx).map(|(key, color)| {
            let seen = logs_shown || self.store.read(cx).notice_hidden(&key);
            if seen { gpui_kit::transparent_black() } else { color }
        });
        let server = self.server_tab_look(inst, cx);
        let theme = cx.theme();
        let bar: Vec<InstTab> = BAR.iter().copied().chain(server.as_ref().map(|_| InstTab::Server)).collect();
        // Which bar tabs fit: the bar is measured against the room the page
        // really has (side panels and the instance list taken out). As room
        // runs out the other tabs shrink to icons, then tabs fold into
        // "More" one at a time in FOLD_FIRST's order, and last the open tab
        // shrinks to its icon (`widgets::TabLevel`).
        let max = widgets::TabLevel::max(bar.len());
        let lv = bar_level(self.tabs_fit.level(), bar.len());
        // The open tab always shows: the next in line folds in its place.
        let hide: Vec<InstTab> =
            FOLD_FIRST.iter().copied().filter(|t| bar.contains(t) && *t != self.tab.slot()).take(lv.folds).collect();
        let (shown, folded): (Vec<InstTab>, Vec<InstTab>) = bar.iter().partition(|t| !hide.contains(t));
        let pos = |tab: InstTab| shown.iter().position(|t| *t == tab.slot());
        let (to, from) = (pos(self.tab), pos(self.tab_from));
        // The same jars the table's "All" counts: the mods the game lists
        // plus the loose jars in the folder.
        let counts: Vec<Option<usize>> = {
            let full = self.store.read(cx).instance(&inst.root);
            let table = self.addons.read(cx);
            shown
                .iter()
                .map(|t| {
                    let c = t.class().filter(|_| t.group().is_none())?;
                    Some(full.map_or(0, |i| table.shown_total(i, c)))
                })
                .collect()
        };
        let items = shown.iter().enumerate().map(|(i, t)| {
            let active = *t == self.tab.slot();
            let count = counts[i];
            let tab = *t;
            // Labels go first: only the open tab keeps its words (and its
            // count), the others are their icon with the label as tooltip.
            let words = !lv.icons || (active && !lv.tiny);
            let look = server.as_ref().filter(|_| tab == InstTab::Server);
            let label: SharedString = match look {
                Some(l) => l.label.clone().into(),
                None => Self::bar_label(tab).into(),
            };
            let tip: Option<SharedString> = match look {
                Some(l) => l.tip.clone().map(Into::into).or_else(|| (!words).then(|| label.clone())),
                None => (!words).then(|| label.clone()),
            };
            let players = look.and_then(|l| l.count).filter(|_| words);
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
                .child(match look.and_then(|l| l.dot) {
                    // The paired server's state dot stands in for its icon,
                    // in the icon's box so the tab keeps its size.
                    Some(dot) => h_flex().flex_none().size(rems(1.)).justify_center().child(widgets::status_dot(dot)).into_any_element(),
                    None => Icon::new(Self::bar_icon(tab))
                        .small()
                        .when(active, |i| i.text_color(theme.primary))
                        .into_any_element(),
                })
                // A long server name ends in "…" before the players go.
                .when(words, |d| d.child(div().min_w_0().when(look.is_some(), |d| d.max_w(rems(12.))).truncate().child(label)))
                .when_some(players, |d, (on, max)| d.child(widgets::players_figure(on, max, false, theme.muted_foreground)))
                .when_some(tip.filter(|_| !dialog), |d, tip| d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)))
                .when_some(news.filter(|_| tab == InstTab::Logs), |d, color| d.child(widgets::tab_dot(color)))
                .when_some(count.filter(|_| words), |d, n| d.child(div().text_xs().text_color(theme.muted_foreground).child(n.to_string())))
                .on_click(cx.listener(move |this, _, _, cx| this.set_tab(bar_opens(tab, &this.last_sub), cx)))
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
            let items = folded
                .iter()
                .map(|t| match server.as_ref().filter(|_| *t == InstTab::Server) {
                    Some(l) => (l.label.clone().into(), Self::bar_icon(*t)),
                    None => (Self::bar_label(*t).into(), Self::bar_icon(*t)),
                })
                .collect();
            widgets::tabs_more_button("inst-tabs-more", items, lv.tiny, dialog, move |i, _, cx| {
                let t = list[i];
                view.update(cx, |this, cx| this.set_tab(bar_opens(t, &this.last_sub), cx));
            })
        });
        let server_key = server.as_ref().map(|l| format!("{}{:?}", l.label, l.count)).unwrap_or_default();
        let key = widgets::fit_key(
            BAR.iter().map(|t| Self::bar_label(*t)).chain([Self::bar_label(self.tab.slot()), server_key.as_str()]),
        );
        h_flex()
            .flex_none()
            .w_full()
            .items_center()
            .px_6()
            .border_b_1()
            // The Server tab's page starts with its own line (`server_divider`).
            .border_color(if self.tab == InstTab::Server && self.server_paired(inst, cx) { gpui_kit::transparent_black() } else { theme.border })
            .children(lead)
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
            .children(tail)
            .into_any_element()
    }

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

    /// A bar tab's name: its group's, for one that stands for several.
    fn bar_label(t: InstTab) -> &'static str {
        match t {
            // Performance is a tab inside it.
            InstTab::Logs => "Logs & performance",
            _ => t.group().map_or_else(|| t.label(), |g| GROUPS[g].label),
        }
    }

    fn bar_icon(t: InstTab) -> IconName {
        t.group().map_or_else(|| t.icon(), |g| GROUPS[g].icon.clone())
    }

    /// The open group's sub-tabs, above its page: Resource packs · Shaders ·
    /// Data packs.
    fn sub_tabs(&self, inst: &Instance, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let g = self.tab.group()?;
        let subs = GROUPS[g].tabs;
        let inst = self.store.read(cx).instance(&inst.root)?;
        // Unique packs across all locations (instance + Paxi + worlds) from
        // Store::packs when scanned, falling back to pack_where::list.
        let store = self.store.read(cx);
        let count = |t: InstTab| match t.class() {
            Some(c @ (cf::CLASS_RESOURCE_PACKS | cf::CLASS_DATAPACKS)) => {
                let n = store.pack_catalog(&inst.root, c).filter(|cat| !cat.locs.is_empty()).map_or_else(
                    || {
                        let locs = hopper::packs::locations(inst, c);
                        hopper::pack_where::list(inst, c, &locs).len()
                    },
                    |cat| cat.entries.len(),
                );
                n.to_string()
            }
            Some(c) => {
                let n: usize = hopper::packs::locations(inst, c).iter().filter(|l| l.key == "instance").map(|l| l.count).sum();
                n.to_string()
            }
            None => String::new(),
        };
        // And how many have updates: use Store::packs (which includes Paxi &
        // untracked pack updates) when available, or the open table's count.
        let ups = update_counts(store, inst);
        let active_updates = self.addons.read(cx).table.updates.len();
        let count = |t: InstTab| {
            let n = if t == self.tab && matches!(t, InstTab::ResourcePacks | InstTab::Datapacks) {
                active_updates
            } else if let Some(c) = t.class().filter(|c| matches!(*c, cf::CLASS_RESOURCE_PACKS | cf::CLASS_DATAPACKS))
                && let Some(cat) = store.pack_catalog(&inst.root, c)
                && !cat.updates.is_empty()
            {
                cat.updates.len()
            } else {
                KIND_TABS.iter().position(|k| *k == t).map_or(0, |i| ups[i])
            };
            let more = match n {
                0 => String::new(),
                1 => "· 1 update".to_string(),
                n => format!("· {n} updates"),
            };
            [count(t), more].join(" ").trim().to_string()
        };
        let ix = subs.iter().position(|t| *t == self.tab).unwrap_or(0);
        // The page's width less the `px_6` on both sides: past that the
        // labels shrink to icons rather than the last tab being cut off.
        let avail = widgets::page_room_px().map_or(f32::MAX, |room| room - 3. * f32::from(window.rem_size()));
        let tabs = subs.iter().map(|t| widgets::FitTab { label: t.label().into(), icon: t.icon() }).collect();
        // The count after the label as plain muted text, like the bar above it.
        let counts: Vec<Option<SharedString>> = subs.iter().map(|t| Some(count(*t)).filter(|n| !n.is_empty()).map(Into::into)).collect();
        Some(
            div()
                .flex_none()
                .px_6()
                .pt_3()
                .child(
                    widgets::fit_tabs_counted(("sub-tabs", g), tabs, &counts, true, ix, avail, window, cx)
                        .on_click(cx.listener(move |this, ix: &usize, _, cx| this.set_tab(subs[*ix], cx))),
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

    fn tab_body(&self, inst: &Instance, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // Every tab has its own arm: a new one won't compile until it has a body.
        match self.tab {
            InstTab::Mods | InstTab::ResourcePacks | InstTab::Shaders | InstTab::Datapacks => {
                self.addons_drawn.set(true);
                // Uncached while its search box has the caret: each blink
                // redraws the tab, and a cached tab that redraws draws its
                // cached table again too (see `AddonsView::typing`).
                if self.typing(window, cx) {
                    div().size_full().child(self.addons.clone()).into_any_element()
                } else {
                    cached(self.addons.clone())
                }
            }
            InstTab::Overview => self.overview_body(inst, cx),
            InstTab::Server => self.server_tab(cx),
            InstTab::Worlds => cached(self.worlds.clone()),
            InstTab::Configs => cached(self.configs.clone()),
            InstTab::Screenshots => cached(self.shots.clone()),
            InstTab::Settings => cached(self.settings.clone()),
            InstTab::Logs => cached(self.logs.clone()),
        }
    }

    /// Whether the caret blinks in the open Mods (or packs) tab's search box.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        matches!(self.tab, InstTab::Mods | InstTab::ResourcePacks | InstTab::Shaders | InstTab::Datapacks)
            && self.addons.read(cx).typing(window, cx)
    }

    /// The open tab's cached view. Not Overview (drawn with the page).
    fn tab_view(&self) -> Option<EntityId> {
        Some(match self.tab {
            InstTab::Mods | InstTab::ResourcePacks | InstTab::Shaders | InstTab::Datapacks => self.addons.entity_id(),
            InstTab::Worlds => self.worlds.entity_id(),
            InstTab::Configs => self.configs.entity_id(),
            InstTab::Screenshots => self.shots.entity_id(),
            InstTab::Settings => self.settings.entity_id(),
            InstTab::Logs => self.logs.entity_id(),
            InstTab::Server => self.page.entity_id(),
            InstTab::Overview => return None,
        })
    }

    fn server_paired(&self, inst: &Instance, cx: &App) -> bool {
        !self.store.read(cx).servers_of(&inst.root).is_empty()
    }

    /// Where the pack's tabs end and the server begins: a line with "SERVER"
    /// on it.
    fn server_divider(cx: &App) -> Div {
        let theme = cx.theme();
        h_flex()
            .flex_none()
            .w_full()
            .h(rems(1.25))
            // Clear of the selected tab's underline, which the pill sits
            // right under in a narrow window.
            .mt(rems(0.25))
            .items_center()
            .child(div().flex_1().h(px(2.)).bg(theme.primary))
            .child(
                div().flex_none().rounded_full().border_1().border_color(theme.primary).bg(theme.primary.opacity(widgets::alpha::TINT)).child(
                    widgets::chip_lift(h_flex())
                        .px_3()
                        .items_center()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(crate::theme::chip_ink(theme.primary))
                        .child("SERVER"),
                ),
            )
            .child(div().flex_1().h(px(2.)).bg(theme.primary))
    }

    /// The paired server's page, or a picker to pair one.
    fn server_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(root) = self.selected.clone() else {
            return div().into_any_element();
        };
        let store = self.store.read(cx);
        match store.servers_of(&root).len() {
            0 => {}
            1 => {
                return v_flex()
                    .size_full()
                    // The header's own top padding is the gap under the line.
                    .child(Self::server_divider(cx).mb(rems(-0.5)))
                    .child(div().flex_1().min_h_0().child(cached(self.page.clone())))
                    .into_any_element();
            }
            _ => {
                return v_flex()
                    .size_full()
                    .child(Self::server_divider(cx))
                    .child(self.server_strip(&root, cx))
                    .child(div().flex_1().min_h_0().child(cached(self.page.clone())))
                    .into_any_element();
            }
        }
        let servers: Vec<(PathBuf, String)> = store
            .servers()
            .iter()
            .map(|s| (s.root.clone(), s.name.clone()))
            .collect();
        let items = servers.iter().map(|(_, n)| (n.clone(), false)).collect();
        // A server whose name looks like this pack's: offered, never paired by itself.
        let suggestion = store
            .servers()
            .iter()
            .find(|s| hopper::rigsync::suggested(&store.settings().pairings, s, store.instances()).is_some_and(|i| i.root == root))
            .map(|s| (s.root.clone(), s.name.clone()));
        let no_servers = servers.is_empty();
        let (store, view) = (self.store.clone(), cx.entity());
        let pair = std::rc::Rc::new(move |s: &Path, cx: &mut App| {
            store.update(cx, |st, cx| st.set_pairing(s, &root, cx));
            view.update(cx, |v, cx| v.want_tab_images(cx));
        });
        let pair_picked = pair.clone();
        let pick = std::rc::Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
            if let Some((s, _)) = servers.get(ix) {
                pair_picked(s, cx);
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
                    Some(match &suggestion {
                        Some((_, name)) => format!("Looks like \u{201c}{name}\u{201d} runs this pack. Pair them?").into(),
                        None => "This pack isn't paired with a server yet.".into(),
                    }),
                    cx,
                )
                .children(suggestion.as_ref().map(|(sroot, _)| {
                    let sroot = sroot.clone();
                    Button::new("pair-suggested")
                        .small()
                        .primary()
                        .icon(IconName::Link)
                        .label("Pair this server")
                        .on_click(move |_, _, cx| pair(&sroot, cx))
                }))
                .child(div().w_64().child(widgets::picker(
                "pair-server",
                if suggestion.is_some() { "Pick another server".into() } else { "Pick its server".into() },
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
        // On the Server tab the server's own header and notices say these.
        let here = self.tab == InstTab::Server;
        let paired_root = paired.clone().filter(|_| !here);
        let server_chip = paired.filter(|_| !here).and_then(|root| {
            if self.server.read(cx).server() != Some(root.as_path()) {
                self.server.update(cx, |p, cx| p.quiet(root, cx));
            }
            self.server.update(cx, |p, cx| p.chip(false, cx))
        });
        // The pre-join check (the server would turn the pack away, or has
        // other mods) is part of that chip: red, and its list in the popover.
        let server_chip = crate::join_help::into_chip(&self.store, &inst.root, server_chip, cx).filter(|c| !here || c.look.fixed);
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
        let crash_notices: Vec<Notice> = paired_root
            .as_ref()
            .and_then(|root| {
                let up = crate::rigsync::server_online(self.store.read(cx), Some(self.control.read(cx)), root);
                self.strip.update(cx, |s, cx| {
                    s.show(root.clone(), up, cx);
                    s.notice(cx)
                })
            })
            .into_iter()
            .collect();
        let server_crash = paired_root.as_ref().and_then(|root| {
            notice_slot::run_chip(&dock_key, &format!("server:{}", root.display()), hopper::syncchip::RunProblem::ServerCrashed, &crash_notices)
        });
        let mut page_notices = self.page_notices(&inst.root, true, cx);
        let mut needs = notice_slot::chip(&dock_key, &page_notices);
        // The Server tab docks the server's own notices: the pack's mod ones
        // under them would read as the server's. The chip still counts them,
        // and leads to the Mods tab.
        if here {
            let all = page_notices.len();
            page_notices = self.page_notices(&inst.root, false, cx);
            if page_notices.len() < all
                && let Some(chip) = &mut needs
                && let Some(flash) = chip.on_click.take()
            {
                let view = cx.entity().downgrade();
                chip.on_click = Some(std::rc::Rc::new(move |window, cx| {
                    view.update(cx, |this, cx| this.set_tab(InstTab::Mods, cx)).ok();
                    flash(window, cx);
                }));
            }
        }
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
        let header = (!self.server_shown(&inst, cx)).then(|| {
            let header = self.header(&inst, cx);
            widgets::enter(id("detail", &inst.root), div().flex_none().child(header))
        });
        let tabs = self.tabs(&inst, window.has_active_dialog(cx), cx);
        let sub_tabs = self.sub_tabs(&inst, window, cx);
        let body = self.tab_body(&inst, window, cx);
        // The server's header starts right under the tab row.
        let server = self.server_shown(&inst, cx);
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
                            .children(header)
                            .child(tabs)
                            .children(sub_tabs)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h(rems(DETAIL_CONTENT_MIN))
                                    .when(!server, |r| r.pt_3())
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

/// The bar's level (`widgets::TabLevel`) with this bar's order: the first
/// [`EARLY_FOLDS`] tabs fold into "More" with every label kept, then the
/// others become icons, then the rest fold; the same number of levels.
fn bar_level(level: usize, n: usize) -> widgets::TabLevel {
    let early = EARLY_FOLDS.min(n.saturating_sub(1));
    let l = level.min(widgets::TabLevel::max(n));
    widgets::TabLevel {
        icons: l > early,
        folds: if l <= early { l } else { (l - 1).min(n.saturating_sub(1)) },
        tiny: l >= widgets::TabLevel::max(n),
    }
}

/// How many tabs fold, labels kept, before the bar turns to icons:
/// Logs & performance and Screenshots (FOLD_FIRST), so a page a little short
/// keeps its words.
const EARLY_FOLDS: usize = 2;

/// The hero's memory fact: "12 GB RAM", or "4.5 GB RAM" for a part GB (the
/// Settings tab's figure, without its ".0").
/// A pack's version as the header shows it: "v8.7", or as it is when it
/// doesn't start with a number.
fn pack_version_label(v: &str) -> String {
    if v.starts_with(|c: char| c.is_ascii_digit()) { format!("v{v}") } else { v.to_string() }
}

/// The Server tab's hover words for a crashed server. `why` may be a whole
/// sentence already.
fn crashed_tip(name: &str, word: &str, why: &str) -> String {
    format!("{name}: {word}, {}.", why.trim_end_matches('.'))
}

/// A loader's name without its version ("NeoForge 21.1.259" to "NeoForge").
fn loader_name(label: &str) -> &str {
    label.split_whitespace().next().unwrap_or(label)
}

/// How far the header's main facts shorten.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct FactFold {
    /// The update chip: 0 all its words, 1 "Update", 2 its icon.
    chip: u8,
    /// The loader by its name alone.
    loader_short: bool,
    /// Minecraft by its version alone.
    mc_short: bool,
}

/// How far the header's main facts (Minecraft, loader, version or update,
/// memory) shorten to fit the facts line's `room` (rem): word by word, and
/// never into a cut-off stub. The chip says "Update", the loader only its
/// name, the chip goes to its icon, Minecraft only its version; the version
/// and the memory stay whole to the last. Texts are reckoned at the facts'
/// widest letters (0.45 rem), with each fact's icon and the gap before it.
fn fact_fold(room: f32, mc: &str, loader: &str, ver: Option<&str>, chip: Option<&str>, mem: &str) -> FactFold {
    let w = |t: &str| t.chars().count() as f32 * 0.45 + 2.1;
    let need = |f: FactFold| {
        let mc = if f.mc_short { w(mc) } else { w(&format!("Minecraft {mc}")) };
        let loader = if loader.is_empty() { 0. } else if f.loader_short { w(loader_name(loader)) } else { w(loader) };
        let chip = match (chip, f.chip) {
            (None, _) => ver.map_or(0., w),
            // Each with the changelog half beside it.
            (Some(c), 0) => w(c) + 2.25,
            (Some(_), 1) => w("Update") + 2.25,
            (Some(_), _) => 4.25,
        };
        mc + loader + chip + w(mem) - 1.
    };
    let (update, has_version) = (chip.is_some(), loader_name(loader) != loader);
    let steps: [(bool, fn(&mut FactFold)); 4] = [
        (update, |f| f.chip = 1),
        (has_version, |f| f.loader_short = true),
        (update, |f| f.chip = 2),
        (true, |f| f.mc_short = true),
    ];
    let mut at = FactFold::default();
    for (go, shorten) in steps {
        if need(at) <= room {
            break;
        }
        if go {
            shorten(&mut at);
        }
    }
    at
}

fn ram_label(mb: u32) -> String {
    let gb = mb as f32 / 1024.;
    if mb % 1024 == 0 { format!("{} GB RAM", mb / 1024) } else { format!("{gb:.1} GB RAM") }
}

#[cfg(test)]
mod header_tests {
    use super::{bar_level, bar_opens, crashed_tip, fact_fold, ram_label, FactFold, InstTab, BAR, EARLY_FOLDS, FOLD_FIRST};

    #[test]
    fn crashed_server_tip_has_one_full_stop() {
        for why in ["It ran out of memory.", "It ran out of memory"] {
            assert_eq!(crashed_tip("Survival", "crashed", why), "Survival: crashed, It ran out of memory.");
        }
    }

    #[test]
    fn grouped_pages_share_a_bar_tab_and_keep_their_keys() {
        for t in InstTab::ALL {
            assert!(t == InstTab::Server || BAR.contains(&t.slot()));
            assert!(InstTab::from_key(&t.key()) == Some(t));
        }
        assert!(InstTab::Datapacks.slot() == InstTab::ResourcePacks);
        // The old Performance page's saved key.
        assert!(InstTab::from_key("performance") == Some(InstTab::Logs));
    }

    #[test]
    fn a_group_opens_the_sub_tab_used_last() {
        let last = [InstTab::Shaders];
        assert!(bar_opens(InstTab::ResourcePacks, &last) == InstTab::Shaders);
        assert!(bar_opens(InstTab::Mods, &last) == InstTab::Mods);
    }

    #[test]
    fn main_facts_shorten_by_words_and_keep_version_and_memory() {
        let f = |room| fact_fold(room, "1.21.1", "NeoForge 21.1.259", Some("v8.7"), Some("Update to v8.7"), "12 GB RAM");
        assert_eq!(f(100.), FactFold::default());
        let steps: Vec<FactFold> = (0..100).rev().map(|r| f(r as f32)).collect();
        // Each narrower room shortens as much or more, in order.
        assert!(steps.windows(2).all(|p| p[1].chip >= p[0].chip));
        assert_eq!(f(0.), FactFold { chip: 2, loader_short: true, mc_short: true });
        // "Update" goes before the loader's version; the icon after it.
        let at = steps.iter().find(|s| s.loader_short).unwrap();
        assert_eq!(at.chip, 1);
        // With no update the version takes the chip's place, never shortened.
        let n = fact_fold(0., "1.21.1", "Fabric", Some("v8.7"), None, "12 GB RAM");
        assert_eq!(n, FactFold { chip: 0, loader_short: false, mc_short: true });
    }

    #[test]
    fn ram_reads_like_the_settings_tab() {
        assert_eq!(ram_label(12288), "12 GB RAM");
        assert_eq!(ram_label(4608), "4.5 GB RAM");
    }

    #[test]
    fn the_bar_folds_a_few_tabs_before_it_turns_to_icons() {
        let n = BAR.len() + 1;
        for l in 0..=EARLY_FOLDS {
            let lv = bar_level(l, n);
            assert!(!lv.icons && lv.folds == l, "level {l}");
        }
        let next = bar_level(EARLY_FOLDS + 1, n);
        assert!(next.icons && next.folds == EARLY_FOLDS);
        let last = bar_level(usize::MAX, n);
        assert!(last.tiny && last.folds == n - 1);
        // Every level folds at least as many tabs as the one before.
        assert!((1..=n + 1).all(|l| bar_level(l, n).folds >= bar_level(l - 1, n).folds));
    }

    #[test]
    fn settings_folds_after_the_tabs_before_it() {
        let at = |t| FOLD_FIRST.iter().position(|x| *x == t).unwrap();
        let settings = at(super::InstTab::Settings);
        for t in BAR.iter().take_while(|t| **t != super::InstTab::Settings).filter(|t| **t != super::InstTab::Overview) {
            assert!(at(*t) < settings);
        }
        // Every bar tab and Server have a place in the fold order.
        assert!(BAR.iter().chain([&super::InstTab::Server]).all(|t| FOLD_FIRST.contains(t)));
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
pub(crate) fn change_icon(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Use as icon".into()),
    });
    let window = window.window_handle();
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
        if let Some(root) = self.pending_play.take() {
            self.play(&root, window, cx);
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
        let pack_shown = self.dock_tenant(cx) == Some(Dock::Pack);
        let docked = config_panel.is_some() || peek.is_some() || friends_shown || pack_shown;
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
        let pack = self.pack_shown().filter(|_| pack_shown).cloned();
        if let (Some(p), Some((root, ..))) = (&pack, &self.pack) {
            let n = self.addons.read(cx).stops(root);
            p.update(cx, |p, cx| p.set_stops(n, cx));
        }
        let pack_w = pack.as_ref().map_or(0.0, |p| {
            if p.read(cx).cap_to(dock_cap) {
                p.update(cx, |_, cx| cx.notify());
            }
            p.read(cx).panel_width(window, cx)
        });
        // A floating dock takes nothing from the page.
        self.detail_w = win - side - if overlay { 0.0 } else { peek_w + config_w + friends_w + pack_w };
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
        self.page.update(cx, |p, cx| p.set_room(room, list_open, cx));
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
        // The same while a caret blinks in the tab's search box.
        let page = if crate::hero_drift::moving(cx) || self.typing(window, cx) {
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
        // Stays open on a click beside it: the page is used meanwhile.
        let pack = pack.map(|p| place(div().flex_none().h_full().w(rems(pack_w)).child(p).into_any_element(), pack_w, cx));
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
            .children(pack)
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
            // Over the pack update on any tab: its rows open mod pages.
            (self.tab.class().is_some() || matches!(self.tab, InstTab::Server | InstTab::Datapacks) || self.pack_shown().is_some())
                && self.selected.is_some()
                && p.read(cx).is_open()
        })
    }

    /// Tells the logo layer which views' logos are on screen: the mod table
    /// when the page drew it, and the peek when it's open. Called as the
    /// page draws; a reused page keeps what it said.
    fn show_logos(&self, cx: &App) {
        let table = self.addons_drawn.get().then(|| [Some(self.addons.entity_id()), self.addons.read(cx).table_view()]);
        let peek = self.peek_shown(cx).map(|p| p.entity_id());
        self.addons.read(cx).logos().show(table.into_iter().flatten().flatten().chain(peek));
    }
}

/// The pack's pairings in a menu: pairing another server, Sync to all, and
/// unpairing the one shown (the Server tab's strip switches between them).
/// Several servers can run one pack.
fn pairing_items(
    menu: PopupMenu,
    view: &Entity<LibraryView>,
    inst: &Path,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let store = view.read(cx).store.clone();
    let s = store.read(cx);
    let mine: Vec<(PathBuf, String)> = s.servers_of(inst).iter().map(|x| (x.root.clone(), x.name.clone())).collect();
    let shown = s.server_of(inst).map(|x| (x.root.clone(), x.name.clone()));
    let others = pair_choices(s, inst);
    let mut menu = menu.separator();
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
    // same window (which marks it seen).
    .when(fold.history, |m| {
        let (s, r) = (st(), r.clone());
        m.item(PopupMenuItem::new("History").icon(IconName::RotateCcwClock).on_click(move |_, window, cx| {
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
        pairing_items(menu, view, root, window, cx)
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
            .on_click(move |_, window, cx| crate::icon_pick::open_instance(s.clone(), r.clone(), window, cx))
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
pub(crate) fn pack_job_line(what: &str, j: &hopper::jobs::JobState) -> String {
    if j.detail.contains("CurseForge website") {
        return format!("{what} · getting files from CurseForge");
    }
    match j.progress {
        Some(p) if p >= 1.0 => format!("{what} · finishing"),
        Some(p) => format!("{what} · {}%", (p.clamp(0.0, 1.0) * 100.0).floor() as u32),
        None => what.to_string(),
    }
}
