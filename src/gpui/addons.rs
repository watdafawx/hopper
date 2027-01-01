//! The Mods, Resource packs, Shaders and Data packs tabs: a sortable, filterable table
//! of what an instance has installed, with updates, toggles and removal.

mod actions;
mod columns;
mod model;
mod picking;
mod review;
mod row;
mod row_menu;
mod rows;
mod toolbar;
mod update_toast;
mod updates;

pub(crate) use actions::{Removed, confirm_sync_again, take_out, undo_remove};
pub use actions::set_locks;
pub(crate) use columns::{Col, col_action, col_active, col_author, col_check, col_date, col_env, col_trash, in_col_order};
pub(crate) use model::Offers;
pub use picking::{RowPickAll, RowPickNone, bind_keys};
pub(crate) use update_toast::run_updates_toasted;
pub(crate) use updates::ask_pack_change;

use crate::drag_pick::PickState;
use crate::notice_slot::{Notice, Tier};
use crate::store::Store;
use crate::widgets::{self};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{Sizable as _, v_flex};
use gpui_kit::*;
use hopper::cf;
use hopper::install::Update;
use hopper::instances::{Addon, Instance};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use self::columns::{Cols, NAME_MAX};
use self::model::{Table, hidden_copy};
use self::picking::BulkFacts;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Show {
    All,
    Updates,
    /// On a Hopper Server: mods the pack ships with a newer file out.
    PackNewer,
    Disabled,
    /// Packs: In game (resource packs) or In worlds (data packs).
    InGame,
    /// Packs a loader (Paxi…) puts in every world.
    AlwaysOn,
    /// The author archived the installed file.
    Archived,
    /// Mods that only do something in the game (Side: client).
    ClientOnly,
    /// Mods Hopper can't name: no CurseForge / Modrinth project or source.
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol {
    Name,
    Author,
    Env,
    Active,
    Added,
}

/// One line of the table.
#[derive(Clone)]
pub(crate) enum Row {
    /// Index into `Instance::addons`.
    Addon(usize),
    /// "N jars not from CurseForge".
    LooseHeader(usize),
    Loose(String),
    /// A group's heading: resource packs "In game · top wins", "Not in use".
    Section(&'static str, &'static str),
    /// Shaders' "Off" choice, above the packs.
    ShaderOff,
    /// Resource packs a global folder (Paxi…) also has and loads itself,
    /// folded away: how many, whether shown, and where.
    Copies(usize, bool, String),
    /// Packs' group heading (In game, Always on · Paxi, Off…) and how
    /// many rows it has.
    Group(hopper::pack_where::Group, usize),
}

pub use hopper::update_list::in_class;

/// Row height: a 40 px icon plus breathing room.
pub(crate) const ROW_H: f32 = 3.5;

/// A row's hover group, for controls shown only on the hovered row.
pub(crate) const ROW_GROUP: &str = "addon-row";

/// What the table asks its owner to do.
pub enum AddonsEvent {
    /// Find more content of the table's class for its instance.
    AddContent { root: PathBuf, class: u32 },
    /// Find content that goes into a folder of the instance.
    AddTo {
        root: PathBuf,
        class: u32,
        dest: String,
    },
    /// Search Browse for a mod by name or id.
    Find { root: PathBuf, text: String },
    /// Show a project's page in Browse.
    OpenProject { root: PathBuf, project: u64 },
    /// Compare the instance with this server in Server sync.
    Compare(PathBuf),
    /// Collapse the Library's instance list to its rail, for room.
    CollapseList,
    /// A mod's config button: its config in the side panel.
    Config { root: PathBuf, file: String },
    /// A notice's "See why →": the last crash in Logs & crashes.
    SeeCrash,
    /// A notice's button that acts on the Mods list (Review, Show): the
    /// Mods tab, when the notice was clicked on another tab.
    ShowMods,
}

impl EventEmitter<AddonsEvent> for AddonsView {}

pub struct AddonsView {
    /// The table, for its keys.
    focus: FocusHandle,
    /// The row the keys act on.
    cursor: Option<usize>,
    /// The keys moved the cursor last (not the mouse): its row shows its
    /// controls as if hovered.
    keys: bool,
    /// Where a Shift+click range starts: the row last clicked without Shift.
    anchor: Option<usize>,
    pub(crate) store: Entity<Store>,
    pub(crate) root: Option<PathBuf>,
    pub(crate) class: u32,
    /// A server's mods (Servers page), not an instance's: no crash tags,
    /// Server column or CurseForge app locks.
    pub(crate) server: bool,
    /// A server on a Hopper Server: the panel has the files, so what reads
    /// them here (missing mods, configs, the folder) is left out.
    pub(crate) remote: bool,
    /// Icons of the untracked jars on a Hopper Server, by file.
    remote_icons: HashMap<String, String>,
    /// Mods switched while the game holds their jar, by lower-case file name
    /// without `.disabled`: what they turn into once it lets go.
    pub(crate) waiting: HashMap<String, bool>,
    pub(crate) globals: crate::addons_extra::GlobalPacks,
    /// Each mod's state on the paired server, by lower-case file name, for
    /// the server root and [`marks_key`] it was compared at.
    pub(crate) marks: Option<(PathBuf, u64, HashMap<String, hopper::model::DiffEntry>)>,
    pub(crate) missing: crate::addons_extra::MissingDeps,
    search: Entity<InputState>,
    query: String,
    show: Show,
    added_only: bool,
    /// Only mods whose config has settings not at their default.
    cfg_changed_only: bool,
    updates_first: bool,
    /// "Your mods first": the player's own mods lead (after updates).
    yours_first: bool,
    sort: (SortCol, bool),
    pub(crate) selected: HashSet<String>,
    /// What the selection bar says about the picks (see [`BulkFacts`]).
    bulk_facts: Option<BulkFacts>,
    /// The headings and rows as a cached view of their own: a caret blink
    /// in the search box redraws this view, and they needn't draw again.
    table_part: Option<Entity<crate::part::Part<AddonsView>>>,
    /// The selection bar's "Install in another instance" list while it is open.
    bar_menu: Option<Entity<PopupMenu>>,
    /// Resource packs Paxi (or another global folder) also has: shown,
    /// rather than folded into one row.
    pub(crate) show_copies: bool,
    /// A drag across the tick boxes, switches or Update buttons, while the
    /// button is down.
    pick: PickState,
    /// The row a tick box was last pressed on, for Shift.
    pick_anchor: Option<usize>,
    /// The files a switch or Update drag will act on when let go.
    swept: HashSet<String>,
    /// The open "Turned off … · Just for me" toast: its instance and what Just
    /// for me keeps (`None` once used).
    locked_open: Option<(PathBuf, Rc<std::cell::RefCell<Option<crate::store::LockedChange>>>)>,
    /// The open "Removed …" toast: what has been removed while it stayed open
    /// (a removal meanwhile joins it).
    pub(crate) removed_open: Option<Rc<std::cell::RefCell<Option<crate::addons_remove::OpenRun>>>>,
    /// Removals whose files a task is still moving to History.
    pub(crate) moving: Vec<Rc<std::cell::RefCell<crate::addons_remove::Moving>>>,
    /// Their files (no ".disabled"): the rows leave them out meanwhile.
    pub(crate) removing: HashSet<String>,
    /// Moves when `removing` does (the rows are built again).
    pub(crate) removing_rev: u64,
    /// What the last removal or switch-off left broken, for the banner.
    pub(crate) change: Option<crate::addons_remove::Pending>,
    /// Jars in the mods folder Hopper doesn't track, by folder mtime.
    /// Keyed by folder, its mtime and the tracked file names (identifying
    /// jars tracks them without touching the folder).
    loose: (Option<(PathBuf, std::time::SystemTime, u64)>, Vec<String>),
    /// What the table shows, built when it changes rather than per frame.
    pub(crate) table: Table,
    pub(crate) scroll: UniformListScrollHandle,
    /// Each instance and type's filter and scroll spot when it was left,
    /// so going back to it (Back, or picking it again) finds it as it was.
    kept: HashMap<(PathBuf, u32), (Show, Point<Pixels>)>,
    /// A mod's project page, docked on the right.
    peek: Entity<crate::browse::BrowseView>,
    /// Where the rows and the peek drew animated logos, which the page
    /// around them plays (see `logos.rs`).
    logos: crate::logos::Slots,
    /// A data pack folder shown instead of the instance's content
    /// (instance-relative), and its packs once read.
    pub(crate) folder: Option<String>,
    pub(crate) folder_packs: Option<Vec<hopper::instance_ops::PackFile>>,
    /// Where this class's packs can be (resource and data packs).
    pub(crate) locs: Vec<hopper::packs::Location>,
    /// The shown data pack folder's and saves/' times as last read, to
    /// notice files and worlds coming and going.
    pub(crate) folder_stamp: (Option<std::time::SystemTime>, Option<std::time::SystemTime>),
    /// Resource packs as the game orders them, top (wins) first.
    pub(crate) rp_order: Rc<Vec<String>>,
    /// Packs in the instance's own folder it doesn't track (added by hand,
    /// copied in): the folder, its time when read, and the packs.
    pub(crate) loose_packs: Option<(PathBuf, Option<std::time::SystemTime>, Vec<hopper::instance_ops::PackFile>)>,
    /// Lower-case names of those listed now.
    pub(crate) loose_set: HashSet<String>,
    /// Resource and data packs as one list: each pack's places and group.
    pub(crate) wh: crate::pack_where::WhereState,
    /// The optional columns that fit; set each frame from `room`.
    pub(crate) cols: Cols,
    /// The movable columns in the user's order, read each frame.
    pub(crate) col_order: Vec<Col>,
    /// The work area's width in rem, from the Library (None: the window's).
    pub(crate) room: Option<f32>,
    /// The toolbar fitted to the room the page has (`widgets::Fit`; levels
    /// in [`BAR_FIT_MAX`]).
    bar_fit: widgets::Fit,
    /// The name column's width in rem, from the last fit (its tag line
    /// folds chips that don't fit into "+n").
    name_w: f32,
    /// The Library's instance list is open (not the rail).
    pub(crate) list_open: bool,
    /// "Collapse the list for more room" was dismissed this session.
    hint_gone: bool,
    /// The list is narrow (the project panel is open, or it's a global or
    /// Paxi folder beside its folder list): the action column shrinks to
    /// icon buttons and leaves the name its room.
    pub(crate) compact: bool,
    /// The list has a beta to flag: the action column stays for it.
    has_beta: bool,
    /// Narrower still (a global or Paxi folder with the project panel
    /// open): the Added column goes, and the changelog column unless a row
    /// has an update (the open panel lists the files and their changelogs).
    pub(crate) tight: bool,
    /// Mods just updated, still shown (as Updated) until the user stops
    /// clicking Update, so rows don't move under the pointer.
    recent: HashMap<u64, Update>,
    /// Mods the instance's last game crash names: lower-case file name → why.
    crashed: HashMap<String, String>,
    /// The last crash's mod that stopped the game loading, and the update
    /// its error names (with the older copy), for the top notice. None
    /// once that mod is off or the older copy is back.
    pub(crate) crash_stop: Option<(hopper::crashdetect::Stopped, Option<hopper::crashdetect::Changed>)>,
    /// The page shows Logs & crashes, whose card tells the crash: the top
    /// notice leaves it out.
    pub(crate) crash_hidden: bool,
    /// Modrinth is being asked where untagged mods run (one ask at a time).
    pub(crate) sides_busy: bool,
    /// Clicks and pointer, for when Updated rows may go.
    pub(crate) settle: widgets::Settle,
    /// Missing mods installing from the banner: mod id → its job.
    pub(crate) dep_jobs: HashMap<String, u64>,
    /// Installed from the banner, shown as Installed until they go.
    pub(crate) dep_done: HashSet<String>,
    /// Missing mods' projects, by mod id, looked up once: (project, name,
    /// icon URL), `None` when none was found. Absent while looking.
    pub(crate) dep_projects: std::cell::RefCell<HashMap<String, Option<(u64, String, String)>>>,
    /// Installed chips fading out now.
    pub(crate) dep_leaving: Option<(std::time::Instant, HashSet<String>)>,
    /// A missing list read while chips were installing or done: shown once
    /// they've gone, so the banner doesn't reflow under the pointer.
    pub(crate) missing_next: Option<Vec<hopper::deps::Missing>>,
    /// Row-0 measurements the list still has to make this frame.
    measuring: u8,
    /// The server shown with the pack, read once per frame of rows:
    /// (folder, name).
    pub(crate) paired: Option<(PathBuf, String)>,
    /// The side card's server action while it runs.
    pub(crate) server_busy: Option<hopper::rigsync::ModAct>,
    /// Rows fading out now: (since, projects).
    leaving: Option<(std::time::Instant, HashSet<u64>)>,
    /// Rows sliding up into the room the leaving ones left: (generation,
    /// since, rows of room by project).
    slide: Option<(u64, std::time::Instant, HashMap<u64, usize>)>,
    slide_gen: u64,
    /// Redraws while updates run (button progress) and lets rows go.
    _ticker: Option<Task<()>>,
    /// What the rows showed at the ticker's last look (see `tick`).
    tick_shape: Option<(u64, u64)>,
    /// [`inst_print`] of the instance shown, as of `Store::inst_rev`.
    inst_print: Option<(u64, PathBuf, u64)>,
    /// The row whose ⋯ menu is open (its button stays shown).
    menu_for: Option<String>,
    /// The mod whose config panel is open (its config button stays lit).
    pub(crate) config_open: Option<String>,
    /// Which mods have config files, and which you changed (Mods tab).
    cfg_index: Option<std::sync::Arc<crate::config_view::InstIndex>>,
    /// [`Self::cfg_changed_count`] and the list and index it counted.
    cfg_count: std::cell::RefCell<self::model::CfgCount>,
    _subscriptions: Vec<Subscription>,
}

impl AddonsView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let peek = cx.new(|cx| crate::browse::BrowseView::peek(store.clone(), window, cx));
        Self::with_peek(store, peek, window, cx)
    }

    /// A table that opens projects in `peek` (another table's panel).
    pub fn with_peek(
        store: Entity<Store>,
        peek: Entity<crate::browse::BrowseView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let logos = crate::logos::Slots::default();
        peek.update(cx, |p, _| p.set_logos(logos.clone()));
        let cfg_indexes = crate::config_view::indexes(cx);
        let subs = vec![
            crate::browse::observe_peek(&peek, cx, |_, cx| cx.notify()),
            cx.observe(&cfg_indexes, |_, _, cx| cx.notify()),
            cx.observe(&store, |this, _, cx| {
                this.want_updates(cx);
                this.pull_recent(cx);
                this.sync(false, cx);
                cx.notify();
            }),
            cx.subscribe_in(&search, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = state.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
            }),
        ];
        Self {
            focus: cx.focus_handle(),
            cursor: None,
            anchor: None,
            store,
            root: None,
            class: cf::CLASS_MODS,
            server: false,
            remote: false,
            remote_icons: HashMap::new(),
            waiting: HashMap::new(),
            globals: Default::default(),
            folder: None,
            folder_packs: None,
            locs: Vec::new(),
            folder_stamp: (None, None),
            rp_order: Rc::default(),
            loose_packs: None,
            loose_set: HashSet::new(),
            wh: Default::default(),
            marks: None,
            missing: Default::default(),
            search,
            query: String::new(),
            show: Show::All,
            added_only: false,
            cfg_changed_only: false,
            show_copies: false,
            updates_first: true,
            yours_first: false,
            sort: (SortCol::Added, false),
            selected: HashSet::new(),
            bulk_facts: None,
            table_part: None,
            bar_menu: None,
            pick: PickState::default(),
            pick_anchor: None,
            swept: HashSet::new(),
            locked_open: None,
            removed_open: None,
            moving: Vec::new(),
            removing: HashSet::new(),
            removing_rev: 0,
            change: None,
            loose: (None, Vec::new()),
            table: Table::default(),
            scroll: UniformListScrollHandle::new(),
            kept: HashMap::new(),
            peek,
            logos,
            cols: Cols::default(),
            col_order: Col::ALL.to_vec(),
            room: None,
            bar_fit: Default::default(),
            name_w: NAME_MAX,
            list_open: false,
            hint_gone: false,
            compact: false,
            has_beta: false,
            tight: false,
            recent: HashMap::new(),
            settle: Default::default(),
            crashed: HashMap::new(),
            crash_stop: None,
            crash_hidden: false,
            sides_busy: false,
            dep_jobs: HashMap::new(),
            dep_done: HashSet::new(),
            dep_projects: Default::default(),
            dep_leaving: None,
            missing_next: None,
            measuring: 0,
            paired: None,
            server_busy: None,
            leaving: None,
            slide: None,
            slide_gen: 0,
            _ticker: None,
            tick_shape: None,
            inst_print: None,
            menu_for: None,
            config_open: None,
            cfg_index: None,
            cfg_count: Default::default(),
            keys: false,
            _subscriptions: subs,
        }
    }

    /// The project panel, which the Library docks beside the page.
    pub fn peek(&self) -> &Entity<crate::browse::BrowseView> {
        &self.peek
    }

    /// The animated logos the rows and the peek drew, for the page's
    /// `logos::LogoLayer`.
    pub fn logos(&self) -> &crate::logos::Slots {
        &self.logos
    }

    /// The view the rows are drawn in, under which their logos are marked.
    pub(crate) fn table_view(&self) -> Option<EntityId> {
        self.table_part.as_ref().map(Entity::entity_id)
    }

    /// Whether the caret blinks in the search box. Each blink redraws this
    /// view and every view around it; the views around leave their caches
    /// off meanwhile, so the cached table inside is reused as it was (a view
    /// drawn again inside a cached one that redraws is always drawn again).
    pub(crate) fn typing(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
    }

    pub(crate) fn open_peek(&mut self, project: u64, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            self.peek
                .update(cx, |p, cx| p.peek_project(root, Some(project), cx));
        }
    }

    /// The peek's list of everything the author of `project` made.
    pub(crate) fn open_author(&mut self, project: u64, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            self.peek.update(cx, |p, cx| p.peek_author(root, project, cx));
        }
    }

    /// Shows only the mods with an update (the header pill links here).
    pub fn show_updates(&mut self, cx: &mut Context<Self>) {
        self.show = Show::Updates;
        cx.notify();
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Puts `text` in the search box (the command palette's jump to a mod).
    pub fn set_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let t = text.to_string();
        self.search.update(cx, |s, cx| s.set_value(t, window, cx));
        self.query = text.trim().to_lowercase();
        cx.notify();
    }

    /// The notices the table knows about (load problems, missing and
    /// doubled mods, notes), for the notice slot above an instance's or a
    /// server's tabs. Empty while the table shows another instance.
    pub fn notices(&mut self, root: &Path, cx: &mut Context<Self>) -> Vec<Notice> {
        if self.root.as_deref() != Some(root) {
            return Vec::new();
        }
        let Some(inst) = self.table.inst.clone() else { return Vec::new() };
        let mut out: Vec<Notice> = Vec::new();
        out.extend(self.blocker_banner(&inst, cx));
        out.extend(self.change_banner(&inst, cx));
        out.extend(self.missing_banner(&inst, cx));
        out.extend(self.duplicate_banner(&inst, cx));
        out.extend(self.client_on_note(&inst, cx));
        out.extend(self.shader_notes(&inst, cx));
        out.extend(self.only_here_note(&inst, cx));
        out
    }

    /// The Restart chip for the instance's hero (what [`Self::notices`] used
    /// to say as two strips). Empty while the table shows another instance.
    pub fn restart_chip_for(&self, root: &Path, cx: &App) -> Option<crate::sync_chip::Chip> {
        if self.root.as_deref() != Some(root) {
            return None;
        }
        let inst = self.table.inst.clone()?;
        self.restart_chip(&inst, cx)
    }

    /// What [`Self::notices`] depends on that the store doesn't: the
    /// folder reads and the last crash. The Library redraws when it changes.
    pub fn notice_sig(&self, cx: &App) -> u64 {
        let mut h = std::hash::DefaultHasher::new();
        let m = &self.missing;
        (&self.root, self.class, self.show == Show::ClientOnly, self.table.sig, self.table.has_shader_loader).hash(&mut h);
        // The pages' Mods counts include the loose jars.
        self.loose.1.len().hash(&mut h);
        (&m.root, m.mtime, m.listed, m.list.len(), m.dups.len(), m.blockers.len(), m.queued, m.switch_off, m.switch_on, m.loaded_fine, m.ghosts.len()).hash(&mut h);
        (m.rollbacks.len(), m.rolling.len()).hash(&mut h);
        self.change_sig(cx).hash(&mut h);
        self.crash_stop.as_ref().map(|(st, _)| st.file_name.clone()).hash(&mut h);
        for r in self.store.read(cx).changes_while_running(self.root.as_deref().unwrap_or(Path::new(""))) {
            (r.kind as u8, &r.file, &r.from, &r.to, &r.by).hash(&mut h);
        }
        h.finish()
    }

    /// Keeps the table on `root` while a tab without a list is open, so the
    /// notice slot there has the Mods tab's notices. Points it at the mods
    /// when it shows another instance.
    pub fn follow(&mut self, root: &Path, cx: &mut Context<Self>) {
        if self.root.as_deref() != Some(root) {
            self.show_for(root.to_path_buf(), cf::CLASS_MODS, cx);
        }
    }

    /// A notice's button acting on the Mods list: the table goes to the
    /// mods first (a class change would clear what it picks).
    pub(crate) fn to_mods(&mut self, cx: &mut Context<Self>) {
        if self.class != cf::CLASS_MODS
            && let Some(root) = self.root.clone()
        {
            self.point(root, cf::CLASS_MODS, cx);
        }
    }

    /// Points the table at an instance and class.
    pub fn show_for(&mut self, root: PathBuf, class: u32, cx: &mut Context<Self>) {
        self.server = false;
        self.remote = false;
        self.point(root, class, cx);
    }

    /// Points the table at a server's mods (on this PC or a Hopper
    /// Server); `name` is the server's. Its list is read (or fetched) again.
    pub fn show_server(&mut self, root: PathBuf, name: &str, cx: &mut Context<Self>) {
        self.show_server_class(root, name, cf::CLASS_MODS, cx);
    }

    /// [`Self::show_server`] for another class (a server's data packs).
    pub fn show_server_class(&mut self, root: PathBuf, name: &str, class: u32, cx: &mut Context<Self>) {
        self.server = true;
        self.remote = crate::store::on_hopper_server(&root).is_some();
        self.store.update(cx, |s, _| s.open_server_mods(&root, name));
        self.point(root, class, cx);
    }

    fn point(&mut self, root: PathBuf, class: u32, cx: &mut Context<Self>) {
        if self.root.as_ref() != Some(&root) || self.class != class {
            if let Some(old) = self.root.clone() {
                let at = self.scroll.0.borrow().base_handle.offset();
                self.kept.insert((old, self.class), (self.show, at));
            }
            self.selected.clear();
            self.cursor = None;
            match self.kept.get(&(root.clone(), class)).copied() {
                Some((show, at)) => {
                    self.show = show;
                    self.scroll.0.borrow().base_handle.set_offset(at);
                }
                None => {
                    self.show = Show::All;
                    self.scroll.scroll_to_item(0, ScrollStrategy::Top);
                }
            }
            self.peek
                .update(cx, |p, cx| p.peek_project(root.clone(), None, cx));
        }
        self.root = Some(root);
        self.class = class;
        self.want_updates(cx);
        // Opening the tab reads the folders again (files may have been
        // added by hand since).
        self.sync(true, cx);
        cx.notify();
    }

    /// In a pack friends keep the same: the mods that only change this
    /// player's own game (CurseForge and Modrinth tag them client-side),
    /// offered to keep only on this PC. Nothing is marked until they pick;
    /// Review picks them in the list, next to the selection's "Only on
    /// this PC". Shown once per pack.
    fn only_here_note(&self, inst: &Instance, cx: &mut Context<Self>) -> Option<Notice> {
        if self.server || self.remote {
            return None;
        }
        // Marks live in the store; the table's copy can be a step behind.
        let store = self.store.read(cx);
        let marked = |a: &Addon| store.instance(&inst.root).unwrap_or(inst).only_here.contains_key(&hopper::groupkey::addon_key(a));
        let client: Vec<&Addon> = inst
            .addons
            .iter()
            .filter(|a| in_class(a, cf::CLASS_MODS) && hopper::modsides::side_of(a).is_some_and(|s| s.is("client")) && !hidden_copy(&self.table.extra, &a.file_name))
            .filter(|a| !marked(a))
            .collect();
        // A copy that follows a lead sends nothing: there is nothing to keep back.
        if client.is_empty() || store.synced_with(&inst.root).is_none() || store.lead_followed(&inst.root).is_some() {
            return None;
        }
        let n = client.len();
        let names: Vec<(String, String)> = client.iter().map(|a| (a.name.clone(), a.file_name.clone())).collect();
        let title = format!(
            "{} only change{} your own game. Keep {} only on this PC?",
            if n == 1 { "1 mod".to_string() } else { format!("{n} mods") },
            if n == 1 { "s" } else { "" },
            if n == 1 { "it" } else { "them" },
        );
        let key = hopper::settings::notice_key(&inst.root.to_string_lossy(), "only-here", "");
        if crate::notice_slot::hidden(&self.store, &key, cx) {
            return None;
        }
        let files: Vec<String> = client.iter().map(|a| a.file_name.clone()).collect();
        let (subject, rich) = crate::addons_extra::mods_subject(&self.store, &inst.root, names, "only-here", cx);
        let view = cx.entity().downgrade();
        Some(
            Notice::new("only-here", Tier::Info, title)
                .subject_pieces(subject, rich)
                .primary(move |fit| {
                    crate::notice_slot::main_button(Button::new("only-here-review").small(), fit)
                        .label("Review")
                        .tooltip("Picks them in the Mods list, next to \"Only on this PC\"")
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.to_mods(cx);
                                this.selected = files.iter().cloned().collect();
                                cx.emit(AddonsEvent::ShowMods);
                                cx.notify();
                            })
                            .ok();
                        })
                })
                .dismiss_key(&self.store, key),
        )
    }

    /// A server's mods: "N client-only mods on", as Hopper Server's web UI
    /// says, with Show (the Client-only filter). Hidden once closed, until
    /// the count changes.
    fn client_on_note(&self, inst: &Instance, cx: &mut Context<Self>) -> Option<Notice> {
        if !self.server || (self.class == cf::CLASS_MODS && self.show == Show::ClientOnly) {
            return None;
        }
        let n = inst
            .addons
            .iter()
            .filter(|a| in_class(a, cf::CLASS_MODS) && a.enabled && hopper::modsides::side_of(a).is_some_and(|s| s.is("client")) && !hidden_copy(&self.table.extra, &a.file_name))
            .count();
        if n == 0 {
            return None;
        }
        let title = format!("{n} client-only mod{} on", if n == 1 { "" } else { "s" });
        let key = hopper::settings::notice_key(&inst.root.to_string_lossy(), "client-on", &n.to_string());
        if crate::notice_slot::hidden(&self.store, &key, cx) {
            return None;
        }
        let view = cx.entity().downgrade();
        Some(
            Notice::new("client-on", Tier::Choice, title)
                .subject(format!("Servers usually don't need {}, and some won't start with them", if n == 1 { "it" } else { "them" }))
                .primary(move |fit| {
                    crate::notice_slot::main_button(Button::new("client-on-show").small(), fit)
                        .label("Show")
                        .tooltip("Shows only the client-only mods")
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.to_mods(cx);
                                this.show = Show::ClientOnly;
                                cx.emit(AddonsEvent::ShowMods);
                                cx.notify();
                            })
                            .ok();
                        })
                })
                .dismiss_key(&self.store, key),
        )
    }
}

impl Render for AddonsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _t = crate::frame_log::span("addons.render");
        // The rows' logos are marked again as they lay out.
        self.logos.clear(cx.entity_id());
        self.tab(window, cx).unwrap_or_else(|other| {
            // The table clears its marks as it draws. Left out, its last
            // marks would go on being played over what took its place.
            if let Some(table) = self.table_view() {
                self.logos.clear(table);
            }
            other
        })
    }
}

impl AddonsView {
    /// The tab with its table, or (`Err`) what shows when there is no table.
    fn tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<AnyElement, AnyElement> {
        let peek_open = self.peek.read(cx).is_open();
        self.compact = false;
        self.tight = peek_open && self.global_dir().is_some();
        // Which mods have config files, for their config buttons.
        self.cfg_index = match (&self.root, self.class == cf::CLASS_MODS) {
            // A Hopper Server's: the panel's index, shared with its Configs tab.
            (Some(root), true) if self.remote => {
                let root = root.clone();
                crate::config_view::indexes(cx).update(cx, |i, cx| {
                    i.peek(&root).or_else(|| {
                        // Being read, or out of reach (the Configs tab says why):
                        // no new client every frame.
                        if i.tried(&root) {
                            return None;
                        }
                        let t = crate::panel_tabs::Target::new(crate::store::on_hopper_server(&root)?).ok()?;
                        i.get_server(&root, &crate::config_view::Source::Panel(t), cx)
                    })
                })
            }
            (Some(root), true) => {
                let (root, store) = (root.clone(), self.store.clone());
                crate::config_view::indexes(cx).update(cx, |i, cx| i.get(&root, &store, cx))
            }
            _ => None,
        };
        // Built by `sync` when the store changes; here only the filters
        // may need applying again (in memory).
        self.ensure_rows();
        self.fit_columns(window, cx);
        let Some(inst) = self.table.inst.clone() else {
            // A Hopper Server's list on its way the first time (nothing
            // kept from the last run): rows to come, not a blank area.
            if self.remote {
                return Err(div().px_6().pt_4().child(widgets::skeleton_rows(6, rems(ROW_H), cx)).into_any_element());
            }
            return Err(div().into_any_element());
        };
        // A Hopper Server's data packs: being read, or out of reach.
        match self.remote_waiting() {
            Some(Some(e)) => {
                return Err(widgets::empty_state(IconName::TriangleAlert, "Can't read this server's data packs", Some(e.into()), cx)
                    .into_any_element());
            }
            Some(None) => return Err(div().px_6().pt_4().child(widgets::skeleton_rows(6, rems(ROW_H), cx)).into_any_element()),
            None => {}
        }
        // Nothing here at all (data packs: not even a folder for them): the
        // tab's empty state, with no toolbar or columns, like Worlds.
        if let Some(empty) = self.bare_empty(cx) {
            return Err(empty);
        }
        // A drag that ended anywhere: the headings stop saying "Drop here".
        if self.wh.dragging.is_some() && !cx.has_active_drag() {
            self.wh.dragging = None;
        }
        let tabs = self.location_row(cx);
        let global_head = self.location_caption(cx);
        let updates = self.table.updates.clone();
        // Narrow with the instance list open: offer its room, once.
        let hint = self.class == cf::CLASS_MODS
            && self.list_open
            && !self.hint_gone
            && self.room.is_some()
            && window.viewport_size().width < px(1100.);
        let toolbar = self.toolbar(&inst, &updates, hint, cx);
        let bulk = self.bulk_bar(&inst, &updates, cx);
        let table = self
            .table_part
            .get_or_insert_with(|| {
                let view = cx.entity();
                crate::part::Part::new(
                    &view,
                    |a, me, _, cx| {
                        // Its logos are marked again as it lays out.
                        a.logos.clear(me);
                        a.table_body(cx)
                    },
                    cx,
                )
            })
            .clone();
        let list = v_flex()
            .gap_3()
            .children(tabs)
            .children(global_head)
            .child(toolbar)
            // The column's size is in the cache style (a cached view sizes by it).
            .child(AnyView::from(table).cached(StyleRefinement::default().flex_1().min_h_0().w_full()));
        Ok(list.size_full().relative().children(bulk).into_any_element())
    }
}
