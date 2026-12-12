//! The Mods, Resource packs, Shaders and Data packs tabs: a sortable, filterable table
//! of what an instance has installed, with updates, toggles and removal.

use crate::drag_pick::{self, DragPick, PickDrag, PickState, Picks, Sweep};
use crate::notice_slot::{Notice, Tier};
use crate::store::Store;
use crate::widgets::{self, Clickable as _};
use crate::widgets::ToastAction as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use crate::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::install::{Risk, Update, load_problems};
use hopper::instances::{Addon, Instance};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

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

/// One button of the Mods filter rail: a pick (what the list shows) or a
/// toggle that combines with the pick.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rail {
    Show(Show),
    /// "Your mods": only what is not from the modpack.
    Added,
    /// "Config changed": only mods whose config is off its defaults.
    Cfg,
}

impl Rail {
    /// The filter state after pressing this button: a pick replaces the pick
    /// and keeps the toggles; a toggle flips and keeps the pick.
    fn apply(self, show: Show, added: bool, cfg: bool) -> (Show, bool, bool) {
        match self {
            Rail::Show(s) => (s, added, cfg),
            Rail::Added => (show, !added, cfg),
            Rail::Cfg => (show, added, !cfg),
        }
    }
}

struct RailItem {
    kind: Rail,
    label: &'static str,
    icon: IconName,
    count: Option<usize>,
    /// Keeps an orange count on the icon while collapsed (Updates).
    badge: bool,
    /// A thin separator before it (the first toggle).
    gap: bool,
}

impl RailItem {
    fn show(show: Show, label: &'static str, icon: IconName, count: Option<usize>) -> Self {
        Self { kind: Rail::Show(show), label, icon, count, badge: false, gap: false }
    }

    fn badged(mut self) -> Self {
        self.badge = true;
        self
    }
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

gpui_kit::actions!(
    addons,
    [
        RowUp, RowDown, RowFirst, RowLast, RowPageUp, RowPageDown, RowToggle, RowOpen, RowPickAll, RowPickNone,
        RowStretchUp, RowStretchDown, RowRemove
    ]
);

/// The table's keys, while it has focus.
pub fn bind_keys(cx: &mut App) {
    let ctx = Some("AddonsTable");
    cx.bind_keys([
        KeyBinding::new("up", RowUp, ctx),
        KeyBinding::new("down", RowDown, ctx),
        KeyBinding::new("home", RowFirst, ctx),
        KeyBinding::new("end", RowLast, ctx),
        KeyBinding::new("pageup", RowPageUp, ctx),
        KeyBinding::new("pagedown", RowPageDown, ctx),
        KeyBinding::new("space", RowToggle, ctx),
        KeyBinding::new("enter", RowOpen, ctx),
        // The file explorer's picking keys, as every list has them
        // (selection.rs).
        KeyBinding::new("ctrl-a", RowPickAll, ctx),
        KeyBinding::new("escape", RowPickNone, ctx),
        KeyBinding::new("shift-up", RowStretchUp, ctx),
        KeyBinding::new("shift-down", RowStretchDown, ctx),
        KeyBinding::new("delete", RowRemove, ctx),
    ]);
}

pub use hopper::update_list::in_class;

// Column widths, shared by the header and every row so they line up.
pub(crate) fn col_check() -> Div {
    div().w_6().flex_none()
}
/// The Update / Changelog column: wide enough for "Updating 100%" and the
/// changelog half, or with `compact` the icon-only pill.
pub(crate) fn col_action(compact: bool) -> Div {
    div()
        .w(rems(if compact { widgets::SPLIT_W_COMPACT + 0.25 } else { 9.5 }))
        .flex_none()
}
pub(crate) fn col_author() -> Div {
    div().w_40().flex_none()
}
pub(crate) fn col_env() -> Div {
    div().w_12().flex_none()
}
pub(crate) fn col_active() -> Div {
    // Room for "Enabled" and the sort arrow.
    div().w(rems(4.75)).flex_none()
}

impl AddonsView {
    /// The On column, wide enough for the Where pill on packs.
    pub(crate) fn col_on(&self) -> Div {
        if self.where_mode() {
            div().w(rems(self.pill_w())).flex_none()
        } else if self.cols.slim {
            div().w(rems(SLIM_ON)).flex_none()
        } else {
            col_active()
        }
    }

    /// The Where pill's width this frame (narrow beside a side panel).
    pub(crate) fn pill_w(&self) -> f32 {
        if self.cols.pill_short { crate::pack_where::PILL_W_SHORT } else { crate::pack_where::PILL_W }
    }
}
pub(crate) fn col_date() -> Div {
    div().w_24().flex_none()
}
/// The row's ⋯ menu and Remove. With `rm` off (no room, see
/// `fit_columns`) Remove is only in the ⋯ menu and the column narrows.
pub(crate) fn col_trash(rm: bool) -> Div {
    col_trash_s(rm, false)
}
/// [`col_trash`] for the slim table: just the ⋯ button's width.
pub(crate) fn col_trash_s(rm: bool, slim: bool) -> Div {
    h_flex().w(rems(if slim { SLIM_TRASH } else { trash_w(rm) })).flex_none().justify_end()
}
/// The ⋯ / Remove column's width in rem.
pub(crate) fn trash_w(rm: bool) -> f32 {
    if rm { 5.5 } else { 3.75 }
}

/// The table's movable columns, in their default order. The user can drag
/// their headers to reorder them and hide all but On (header menu).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Col {
    Author,
    Side,
    On,
    Added,
}

impl Col {
    pub(crate) const ALL: [Col; 4] = [Col::Author, Col::Side, Col::On, Col::Added];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Col::Author => "author",
            Col::Side => "side",
            Col::On => "on",
            Col::Added => "added",
        }
    }

    fn from_key(k: &str) -> Option<Col> {
        Col::ALL.into_iter().find(|c| c.key() == k)
    }
}

/// The user's column order: saved keys first, then any they lack.
pub(crate) fn col_order(s: &hopper::settings::Settings) -> Vec<Col> {
    let mut v: Vec<Col> = s.content_col_order.iter().filter_map(|k| Col::from_key(k)).collect();
    v.dedup();
    for c in Col::ALL {
        if !v.contains(&c) {
            v.push(c);
        }
    }
    v
}

/// Whether the user hid this column.
pub(crate) fn col_hidden(s: &hopper::settings::Settings, c: Col) -> bool {
    c != Col::On && s.content_hidden_cols.iter().any(|k| k == c.key())
}

/// Puts a row's or the header's movable cells in the user's order.
pub(crate) fn in_col_order(order: &[Col], mut cells: Vec<(Col, AnyElement)>) -> Vec<AnyElement> {
    let mut out = Vec::with_capacity(cells.len());
    for c in order {
        if let Some(i) = cells.iter().position(|(k, _)| k == c) {
            out.push(cells.swap_remove(i).1);
        }
    }
    out
}

/// The table header's menu (its columns button, or right-click): sort,
/// show or hide columns, the Server column, reset.
fn columns_menu(view: &Entity<AddonsView>, menu: PopupMenu, _: &mut Window, cx: &mut App) -> PopupMenu {
    let this = view.read(cx);
    let store = this.store.read(cx);
    let settings = store.settings();
    let (sort, asc) = this.sort;
    let has_side = this.class != cf::CLASS_DATAPACKS && this.table.has_side;
    let server = this.class == cf::CLASS_MODS && this.root.as_ref().is_some_and(|r| store.server_of(r).is_some());
    let server_on = settings.mods_server_column;
    let sorts = this.sort_choices();
    let mut shows = vec![(Col::Author, "Author")];
    if has_side {
        shows.push((Col::Side, "Side"));
    }
    shows.push((Col::Added, "Added"));
    let hidden: Vec<(Col, bool)> = shows.iter().map(|(c, _)| (*c, col_hidden(settings, *c))).collect();

    let mut menu = menu.label("Sort by");
    for (col, label) in sorts {
        let v = view.clone();
        let text = if sort == col { format!("{label} {}", if asc { "↑" } else { "↓" }) } else { label.to_string() };
        menu = menu.item(
            PopupMenuItem::new(text)
                .checked(sort == col)
                .on_click(move |_, _, cx| v.update(cx, |this, cx| this.set_sort(col, cx))),
        );
    }
    menu = menu.separator().label("Columns");
    for ((col, label), (_, is_hidden)) in shows.into_iter().zip(hidden) {
        let v = view.clone();
        menu = menu.item(
            PopupMenuItem::new(label)
                .checked(!is_hidden)
                .on_click(move |_, _, cx| v.update(cx, |this, cx| this.set_col_hidden(col, !is_hidden, cx))),
        );
    }
    if server {
        let v = view.clone();
        menu = menu.item(
            PopupMenuItem::new("Server state")
                .checked(server_on)
                .on_click(move |_, _, cx| v.update(cx, |this, cx| this.set_server_column(!server_on, cx))),
        );
    }
    let v = view.clone();
    menu.separator()
        .item(
            PopupMenuItem::new("Reset columns")
                .icon(IconName::RotateCcw)
                .on_click(move |_, _, cx| v.update(cx, |this, cx| this.reset_cols(cx))),
        )
        .label("Drag a header to move its column")
}

/// Which way an order runs, in words, for the Sort menu.
fn sort_direction(col: SortCol, asc: bool) -> &'static str {
    match (col, asc) {
        (SortCol::Added, false) => "Newest first",
        (SortCol::Added, true) => "Oldest first",
        // Off sorts before on.
        (SortCol::Active, true) => "Disabled first",
        (SortCol::Active, false) => "Enabled first",
        (_, true) => "A to Z",
        (_, false) => "Z to A",
    }
}

/// A column header being dragged to a new place.
#[derive(Clone)]
pub(crate) struct ColDrag {
    col: Col,
    label: SharedString,
}

impl Render for ColDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_2p5()
            .py_1()
            .rounded(theme.radius)
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .text_xs()
            .font_medium()
            .child(self.label.clone())
    }
}

/// Gap between the selection bar's list button and the list above it: more than the
/// bar's own padding, so the list ends clear of the bar's top edge.
const BAR_MENU_GAP: f32 = 14.0;
/// The name column's narrowest (columns step aside below it) and widest
/// (on wide windows the actions follow the name instead of the far edge).
const NAME_MIN: f32 = 16.0;
const NAME_MAX: f32 = 40.0;
/// Below this the name shows only a few letters, so the Update column goes
/// too. The cell's end padding and the sync arrows take about 2.5 rem of
/// it: measured at zoom 125 in a 960 px window with the list open, a cell of
/// "8" rem showed 4 letters ("Ae2…", "Bota…"), so 12 is what keeps about
/// 12 characters of a name.
const NAME_READ: f32 = 12.0;
/// Below this the header's "Name" (with its sort arrow and the cell's end
/// padding) doesn't fit, so the header shows nothing there.
const NAME_LABEL_MIN: f32 = 4.0;
/// The slim table's On column and the gap between its cells, in rem.
const SLIM_ON: f32 = 3.0;
const SLIM_GAP: f32 = 0.375;
const SLIM_TRASH: f32 = 2.5;
/// Slim table: its margins (list and bar, each side) and the row's padding.
const SLIM_MARGIN: f32 = 0.75;

/// The toolbar's levels for a narrow page (`widgets::Fit`): 1 Profiles and
/// Find sources as icons, 2 Sort as its icon and no "Up to date" or
/// collapse hint, 3 Update all as its icon and count, 4 Add content as its
/// icon, 5 a narrower search box, 6 the narrowest one (the 960 px window
/// with the instance list as a rail still needs it), 7 the Show filters as
/// one menu button, 8 closer gaps and the narrowest search box (zoom 200
/// with Friends open leaves the page about 16 rem).
const BAR_FIT_MAX: usize = 8;

/// Which optional columns the table shows, fitted to its room each frame.
/// Header and rows read the same value so they line up.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Cols {
    pub(crate) date: bool,
    /// Off: the author goes into the name's tooltip.
    pub(crate) author: bool,
    pub(crate) side: bool,
    /// The Side icon in the name line, once its column has gone.
    pub(crate) side_inline: bool,
    /// The name stops at NAME_MAX and a spacer takes the rest.
    pub(crate) cap: bool,
    /// The row's Remove button. Off when the name would get too little
    /// room: Remove is in the row's ⋯ menu too, and the name matters more.
    pub(crate) rm: bool,
    /// The Update / What changed column. Off only when even without
    /// Remove the name would be cut to a few letters (the widest mod peek
    /// beside a 960 px window): Update moves into the row's ⋯ menu, where
    /// Versions and changelogs already is.
    pub(crate) action: bool,
    /// Packs' Where pill at its narrow width with short labels.
    pub(crate) pill_short: bool,
    /// The narrowest page (zoom 200 with Friends open): no picture column,
    /// a switch-only On column and closer gaps, so the name keeps a few
    /// words instead of being squeezed to nothing and meeting "Enabled".
    /// The margins stay, so the table lines up with the bar above it.
    pub(crate) slim: bool,
}

impl Default for Cols {
    fn default() -> Self {
        Self { date: true, author: true, side: true, side_inline: false, cap: false, rm: true, action: true, pill_short: false, slim: false }
    }
}

/// Row height: a 40 px icon plus breathing room.
pub(crate) const ROW_H: f32 = 3.5;

/// A row's hover group, for controls shown only on the hovered row.
pub(crate) const ROW_GROUP: &str = "addon-row";

/// The updates the table offers. Mods: one per project. Packs and shaders:
/// one per file, because one project can sit in several folders (the
/// instance's resourcepacks and Paxi's), each copy at its own version, and
/// each row must show and update its own copy only.
#[derive(Default, Clone)]
pub(crate) struct Offers {
    by_pid: HashMap<u64, Update>,
    by_file: Option<HashMap<String, Update>>,
}

impl Offers {
    pub(crate) fn by_project(m: HashMap<u64, Update>) -> Self {
        Self { by_pid: m, by_file: None }
    }

    /// Keyed by the file each offer replaces (see `pack_where::row_key`).
    pub(crate) fn by_file(m: HashMap<String, Update>) -> Self {
        Self { by_pid: HashMap::new(), by_file: Some(m) }
    }

    pub(crate) fn get(&self, a: &Addon) -> Option<&Update> {
        match &self.by_file {
            Some(m) => m.get(&hopper::pack_where::row_key(&a.file_name)),
            None => self.by_pid.get(&a.project_id),
        }
    }

    pub(crate) fn contains(&self, a: &Addon) -> bool {
        self.get(a).is_some()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.by_file.as_ref().map_or(self.by_pid.is_empty(), HashMap::is_empty)
    }

    /// Adds one offer: by the file it replaces, or by project for mods.
    pub(crate) fn add(&mut self, u: Update) {
        match &mut self.by_file {
            Some(m) => {
                m.insert(hopper::pack_where::row_key(&u.from), u);
            }
            None => {
                self.by_pid.insert(u.project_id, u);
            }
        }
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&mut Update) -> bool) {
        match &mut self.by_file {
            Some(m) => m.retain(|_, u| keep(u)),
            None => self.by_pid.retain(|_, u| keep(u)),
        }
    }
}

/// What the table shows, built from the store and the disk when the
/// instance, its updates or the jobs change, and kept between frames: the
/// store redraws every 50 ms while jobs run, and scrolling redraws every
/// frame, so nothing here may read files or clone the instance per frame.
#[derive(Default)]
pub(crate) struct Table {
    /// Fingerprint of the store state it was built from.
    pub(crate) sig: Option<u64>,
    pub(crate) inst: Option<Rc<Instance>>,
    /// Pending updates of this tab's class (see [`Offers`]).
    pub(crate) updates: Rc<Offers>,
    /// On a Hopper Server: newer files of mods the pack ships. Each row's
    /// own Update offers them (after a confirm); they're never in
    /// `updates`, so Update all and the counts leave them out.
    pub(crate) pack_ups: Rc<Offers>,
    /// Projects whose installed file the author archived.
    pub(crate) archived: Rc<HashSet<u64>>,
    /// Lower-case resource pack files switched on in game.
    pub(crate) active_rp: Rc<HashSet<String>>,
    /// The shader pack on in game, as options say it.
    pub(crate) shader: Option<String>,
    pub(crate) has_shader_loader: bool,
    /// Other locations holding the same file, by lower-case file name
    /// (resource and data packs), read when the table is built.
    pub(crate) also: Rc<HashMap<String, String>>,
    /// Resource packs in use: each addon's place in game order (1 = top).
    pub(crate) rank: Rc<HashMap<usize, usize>>,
    /// The filtered, sorted rows, and the filters they are for.
    pub(crate) rows: Rc<Vec<Row>>,
    pub(crate) rows_for: Option<RowsKey>,
    /// Some row has a side (client / server / both): else no Side column.
    pub(crate) has_side: bool,
    /// Mods in twice with only one copy on: the shown copy's file → the
    /// other copies (hidden rows, behind its "Old copy" chip).
    pub(crate) extra: Rc<HashMap<String, Vec<String>>>,
}

/// The view's filters and sort, as the rows were built for them.
#[derive(Clone, PartialEq)]
pub(crate) struct RowsKey {
    query: String,
    show: Show,
    added_only: bool,
    /// The "Config changed" filter, with how many mods it keeps (the
    /// config index arriving rebuilds the rows).
    cfg_changed: Option<usize>,
    show_copies: bool,
    /// The "also in" map changed (copies to fold).
    also: usize,
    updates_first: bool,
    yours_first: bool,
    sort: (SortCol, bool),
}

/// Everything the table shows from the store, hashed: a different value
/// means the table must be rebuilt. Cheap (no I/O, no allocation).
fn fingerprint(store: &Store, root: &Path, class: u32) -> Option<u64> {
    let inst = store.instance(root)?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (root, class, &inst.name, &inst.loader, &inst.game_version).hash(&mut h);
    inst.pack.as_ref().map(|p| (p.project_id, p.file_id)).hash(&mut h);
    inst.mod_profiles.len().hash(&mut h);
    for a in &inst.addons {
        (a.project_id, a.shown_as, a.file_id, &a.file_name, &a.name, &a.author, &a.icon).hash(&mut h);
        (a.enabled, a.from_pack, a.locked, a.class_id, &a.env, &a.date_added).hash(&mut h);
        (&a.mr_project, &a.page, &a.locked_version).hash(&mut h);
    }
    // Modrinth's word on untagged mods' sides landed.
    hopper::modsides::generation().hash(&mut h);
    // Switches waiting for the game show on the switch and in the notice.
    let mut waiting: Vec<_> = store.waiting_switches(root).into_iter().flatten().collect();
    waiting.sort();
    waiting.hash(&mut h);
    match store.updates(root) {
        None => 0u8.hash(&mut h),
        Some(u) => {
            (1u8, u.checking, &u.error).hash(&mut h);
            for x in u.ready().into_iter().flatten() {
                (x.project_id, x.file.id).hash(&mut h);
            }
        }
    }
    for u in store.pack_offers(root) {
        (u.project_id, u.file.id).hash(&mut h);
    }
    store.pack_newer(root).hash(&mut h);
    if let Some(s) = store.archived(root) {
        let mut ids: Vec<&u64> = s.iter().collect();
        ids.sort();
        ids.hash(&mut h);
    }
    // The game writes options.txt (resource packs, shaders) as it runs.
    store.running(root).is_some().hash(&mut h);
    // Jobs that ended may have changed the folders (dropped jars, identify).
    for j in store.jobs().snapshot() {
        if j.done {
            j.id.hash(&mut h);
        }
    }
    (store.server_rev(), store.settings().mods_server_column).hash(&mut h);
    for l in store.remote_loose(root) {
        (&l.file, &l.icon).hash(&mut h);
    }
    Some(h.finish())
}

/// How many rows of `class` the table lists: an old copy left off beside
/// the one that's on is one row (see [`Table::extra`]).
/// The pack-mod update confirm's body: what changes, and the tick box that
/// lets its button go.
struct PackUpdateAsk {
    note: String,
    ticked: bool,
}

impl Render for PackUpdateAsk {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_3()
            .child(div().text_sm().child(self.note.clone()))
            .child(div().text_xs().text_color(muted).child("It's recorded in the server's History, where you can undo it."))
            .child(
                gpui_kit::component::checkbox::Checkbox::new("pack-up-tick")
                    .label("Let the server differ from the pack")
                    .checked(self.ticked)
                    .on_change(cx.listener(|this, v: &bool, _, cx| {
                        this.ticked = *v;
                        cx.notify();
                    })),
            )
    }
}

/// Said in place of "Up to date" on a Hopper Server when only mods the pack
/// ships have newer files; names the pack's newer version only when the
/// pack really has one.
fn pack_mods_label(n: usize, pack_newer: Option<&str>) -> String {
    match pack_newer.filter(|v| !v.is_empty()) {
        Some(v) => {
            let v = if v.starts_with(|c: char| c.is_ascii_digit()) { format!("v{v}") } else { v.to_string() };
            format!("Pack mods can update separately ({n}) · pack {v} is out")
        }
        None => format!("Pack mods can update separately ({n})"),
    }
}

/// The confirm's sentence before one of the pack's own mods updates alone.
fn pack_update_note(ships: &str) -> String {
    format!("The pack ships {ships}. Players on the pack keep {ships}; the server will differ until the pack updates.")
}

pub(crate) fn shown_count(inst: &Instance, class: u32) -> usize {
    let n = inst.addons.iter().filter(|a| in_class(a, class)).count();
    if class != cf::CLASS_MODS {
        return n;
    }
    n - hopper::install::off_copies(&inst.addons).values().map(Vec::len).sum::<usize>()
}

/// `file` is an older copy folded into another row (see [`Table::extra`]).
fn hidden_copy(extra: &HashMap<String, Vec<String>>, file: &str) -> bool {
    extra.values().any(|v| v.iter().any(|f| f == file))
}

/// What the Server column was compared for: the server's revision and each
/// mod's file, state and version.
fn marks_key(store: &Store, inst: &Instance) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    store.server_rev().hash(&mut h);
    for a in &inst.addons {
        (&a.file_name, a.enabled, a.file_id).hash(&mut h);
    }
    h.finish()
}

/// Where `remove_files` put `original`: the newest `.hopper-backups/<time>/`
/// entry for its name (repeats are numbered `2-name`), from `since` on.
pub(crate) fn find_backup(root: &Path, original: &Path, since: u64) -> Option<PathBuf> {
    hopper::backups::find(root, original, since)
}

/// A removed file: where it was, where its backup is, and its entry.
#[derive(Clone)]
pub(crate) struct Removed {
    pub(crate) original: PathBuf,
    pub(crate) backup: PathBuf,
    pub(crate) addon: Option<Addon>,
}

/// A dialog's text: a line, then each warning with a triangle.
/// Opens a project in the Library's panel, from inside a dialog.
/// Opens a mod in the panel beside the page; knows each project's icon.
#[derive(Clone)]
struct Peek {
    open: Rc<dyn Fn(u64, &mut Window, &mut App)>,
    icons: Rc<HashMap<u64, PathBuf>>,
}

/// A mod's name that opens it in the panel beside the page (when it's a
/// project), leaving the dialog open.
fn peek_link(id: impl Into<ElementId>, name: String, pid: u64, peek: &Peek, cx: &App) -> AnyElement {
    let open = peek.open.clone();
    widgets::mod_link(id, name, peek.icons.get(&pid).map(PathBuf::as_path), pid, move |p, w, cx| open(p, w, cx), cx)
        .flex_none()
        .into_any_element()
}

/// Mods' names in a wrapping row, each opening its project: the first
/// `cap`, then "and n more" with the rest in a tooltip.
fn peek_links(key: &str, lead: String, mods: &[(String, u64)], cap: usize, peek: &Peek, cx: &App) -> Div {
    let n = mods.len();
    let rest: SharedString = mods.iter().skip(cap).map(|(m, _)| m.as_str()).collect::<Vec<_>>().join(", ").into();
    h_flex()
        .flex_wrap()
        .gap_x_1()
        .min_w_0()
        .children(lead.split(' ').map(|w| div().flex_none().child(w.to_string())))
        .children(mods.iter().take(cap).enumerate().map(|(i, (name, pid))| {
            let comma = i + 1 < n.min(cap) || n > cap;
            h_flex()
                .flex_none()
                .child(peek_link(ElementId::Name(format!("{key}:{i}").into()), name.clone(), *pid, peek, cx))
                .when(comma, |r| r.child(","))
        }))
        .when(n > cap, |r| {
            r.child(
                div()
                    .id(ElementId::Name(format!("{key}:more").into()))
                    .flex_none()
                    .child(format!("and {} more", n - cap))
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(rest.clone()).build(w, cx)),
            )
        })
}

/// "Sync with friends again" for kept mods (by key): puts each back the way
/// friends have it. Asks first when that changes something here, naming
/// what; otherwise just takes the marks off.
pub(crate) fn confirm_sync_again(store: Entity<Store>, root: PathBuf, keys: Vec<String>, window: &mut Window, cx: &mut App) {
    let (changes, what) = {
        let s = store.read(cx);
        let Some(inst) = s.instance(&root) else { return };
        let mut changes: Vec<String> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for k in &keys {
            let Some(kept) = inst.only_here.get(k) else { continue };
            let a = inst.addons.iter().find(|a| hopper::groupkey::addon_key(a) == *k);
            let name = a.map(|a| a.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| kept.name.clone());
            let name = if name.is_empty() { "A mod".to_string() } else { name };
            if let Some(does) = hopper::onlyhere::sync_again_does(a, kept.theirs.as_ref()) {
                changes.push(format!("{name} {does}"));
            }
            names.push(name);
        }
        let what = if names.len() == 1 { names[0].clone() } else { format!("{} mods", names.len()) };
        (changes, what)
    };
    if changes.is_empty() {
        store.read(cx).sync_again(&root, keys, &what);
        return;
    }
    window.open_dialog(cx, move |dialog, window, _| {
        let (store, root, keys, what) = (store.clone(), root.clone(), keys.clone(), what.clone());
        dialog
            .title(format!("Sync {what} with friends again?"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().child("It goes back the way friends have it, and their changes reach this PC again. Here:"))
                    .children(changes.iter().map(|c| div().text_sm().child(format!("• {c}")))),
            )
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("sync-again-cancel").ghost().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("sync-again-ok").primary().label("Sync again"))),
            )
            .on_ok(move |_, _, cx| {
                store.read(cx).sync_again(&root, keys.clone(), &what);
                true
            })
    });
}

/// Names the "Turned off … · Just for me" toast, one per instance.
struct LockedToast;

/// What removing `n` files does, for the remove dialogs: deleted for good,
/// undone from History by downloading again; `unknown` (no download
/// source) are the only ones History keeps a copy of.
pub(crate) fn remove_intro(n: usize, unknown: &[String]) -> String {
    let known = n - unknown.len().min(n);
    let mut s = match known {
        0 => String::new(),
        1 if n == 1 => "The file is deleted from this PC. Undo it any time from History: Hopper downloads the same version again.".to_string(),
        _ => "The files are deleted from this PC. Undo it any time from History: Hopper downloads the same versions again.".to_string(),
    };
    let copy = match unknown {
        [] => String::new(),
        [one] => format!("{one} has no download source, so History keeps a copy of it for Undo."),
        many => format!("{} files have no download source, so History keeps copies of them for Undo.", many.len()),
    };
    if !copy.is_empty() {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(&copy);
    }
    s
}

/// The intro, then "X is required by A, B" for each mod being removed that
/// others need, wrapping so a long list stays inside the dialog.
fn warning_list(intro: String, warnings: &[Dependent], peek: &Peek, cx: &App) -> Div {
    let color = cx.theme().warning;
    v_flex().gap_2().child(intro).children(warnings.iter().enumerate().map(|(i, d)| {
        h_flex()
            .items_start()
            .gap_2()
            .text_color(color)
            .child(div().flex_none().pt_0p5().child(Icon::new(IconName::TriangleAlert).small()))
            .child(
                peek_links(&format!("req{i}"), format!("{} is required by", d.name), &d.by, 12, peek, cx)
                    .flex_1(),
            )
    }))
}

/// A mod being removed and the enabled mods that need it.
struct Dependent {
    name: String,
    by: Vec<(String, u64)>,
}

/// What removing some jars would leave other mods without.
struct Breaks {
    /// (the mod that needs it, its jar, the id it needs), new compared to now.
    lost: Vec<(String, String, String)>,
    /// Which candidate jar provides which ids.
    provides: std::collections::HashMap<String, Vec<String>>,
}

impl Breaks {
    fn check(dir: &std::path::Path, candidates: &[String]) -> Self {
        let jars: Vec<String> = candidates.iter().filter(|f| f.to_lowercase().ends_with(".jar")).cloned().collect();
        if jars.is_empty() {
            return Self { lost: Vec::new(), provides: Default::default() };
        }
        let key = |m: &hopper::deps::Missing| (m.file_name.clone(), m.needs.clone());
        let (now, after) = std::thread::scope(|s| {
            let a = s.spawn(|| hopper::deps::missing(dir));
            let b = s.spawn(|| hopper::deps::missing_without(dir, &jars));
            (a.join().unwrap_or_default(), b.join().unwrap_or_default())
        });
        let had: std::collections::HashSet<_> = now.iter().filter(|m| m.wrong_version.is_none()).map(key).collect();
        let lost = after
            .iter()
            .filter(|m| m.wrong_version.is_none() && !had.contains(&key(m)))
            .map(|m| (m.mod_name.clone(), m.file_name.clone(), m.needs.clone()))
            .collect();
        let provides = jars.iter().map(|f| (f.clone(), hopper::deps::provides(&dir.join(f)))).collect();
        Self { lost, provides }
    }

    /// (the mod, its jar, the id it needs) for what removing `gone` breaks
    /// (mods being removed too don't count).
    fn after(&self, gone: &[String]) -> Vec<(String, String, String)> {
        let mut out: Vec<(String, String, String)> = self
            .lost
            .iter()
            .filter(|(_, jar, _)| !gone.contains(jar))
            .filter(|(_, _, id)| {
                gone.iter().any(|g| self.provides.get(g).is_some_and(|p| p.contains(id)))
            })
            .cloned()
            .collect();
        out.dedup();
        out
    }
}

/// Undo of an install: takes out the files it brought in, all at once (one
/// change in History, which undoes them together).
pub(crate) fn take_out(store: &Entity<Store>, root: &Path, files: &[String], window: &mut Window, cx: &mut App) {
    let r = store.update(cx, |s, cx| {
        let r = s.remove_files(root, files);
        cx.notify();
        r
    });
    window.push_notification(
        match r {
            Ok(()) => Notification::success(format!("Took out {}. Undo in History.", took_out_text(files.len()))),
            Err(e) => Notification::error(hopper::plain_error::plain(e)),
        },
        cx,
    );
}

/// "Sodium" is one mod, "4 mods" are several.
fn took_out_text(n: usize) -> String {
    if n == 1 { "the mod".to_string() } else { format!("{n} mods") }
}

/// Moves removed files back and puts their entries back in the instance.
pub(crate) fn undo_remove(store: &Entity<Store>, root: PathBuf, items: Vec<Removed>, window: &mut Window, cx: &mut App) {
    let s = store.read(cx);
    let Some(mut inst) = s.instance(&root).cloned() else {
        window.push_notification(Notification::error("That instance is gone."), cx);
        return;
    };
    s.spawn_instance_job(&root, "Undoing remove", move |job| {
        crate::store::fresh(&mut inst);
        let mut back = 0;
        for it in &items {
            if it.original.exists() {
                job.note(format!("{} is back already; left it alone", it.original.display()));
                continue;
            }
            if !hopper::backups::exists(&it.backup) {
                job.note(format!("{}: it isn't in History any more", it.original.display()));
                continue;
            }
            // Kept as a note of where to get it: download it again first.
            if let Err(e) = hopper::backups::materialize(&it.backup) {
                job.note(format!("{e:#}"));
                continue;
            }
            if std::fs::rename(&it.backup, &it.original).is_err() {
                std::fs::copy(&it.backup, &it.original)?;
                std::fs::remove_file(&it.backup)?;
            }
            back += 1;
            if let Some(a) = &it.addon
                && !inst.addons.iter().any(|x| x.file_name.eq_ignore_ascii_case(&a.file_name))
            {
                inst.addons.push(a.clone());
            }
        }
        inst.save()?;
        job.detail(format!("Put back {back} files"));
        Ok(crate::store::Msg::InstanceChanged(inst.root.clone()))
    });
}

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
    /// The open "Turned off … · Just for me" toast: its instance, whether it
    /// was a remove, and what Just for me keeps (`None` once used).
    locked_open: Option<(PathBuf, bool, Rc<std::cell::RefCell<Option<crate::store::LockedChange>>>)>,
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
    /// Rows fading out now: (since, projects).
    leaving: Option<(std::time::Instant, HashSet<u64>)>,
    /// Rows sliding up into the room the leaving ones left: (generation,
    /// since, rows of room by project).
    slide: Option<(u64, std::time::Instant, HashMap<u64, usize>)>,
    slide_gen: u64,
    /// Redraws while updates run (button progress) and lets rows go.
    _ticker: Option<Task<()>>,
    /// The row whose ⋯ menu is open (its button stays shown).
    menu_for: Option<String>,
    /// The mod whose config panel is open (its config button stays lit).
    pub(crate) config_open: Option<String>,
    /// Which mods have config files, and which you changed (Mods tab).
    cfg_index: Option<std::sync::Arc<crate::config_view::InstIndex>>,
    _subscriptions: Vec<Subscription>,
}

/// Updated rows fade out over this long, then the rows below slide up.
const LEAVE: std::time::Duration = widgets::FADE;
const SLIDE: std::time::Duration = std::time::Duration::from_millis(220);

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
            bar_menu: None,
            pick: PickState::default(),
            pick_anchor: None,
            swept: HashSet::new(),
            locked_open: None,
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
            leaving: None,
            slide: None,
            slide_gen: 0,
            _ticker: None,
            menu_for: None,
            config_open: None,
            cfg_index: None,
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
        self.crash_stop.as_ref().map(|(st, _)| st.file_name.clone()).hash(&mut h);
        self.store.read(cx).changed_while_running(self.root.as_deref().unwrap_or(Path::new(""))).hash(&mut h);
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

    /// Rebuilds the table when what it shows changed in the store (or
    /// always, with `force`). All the disk reads the table needs happen
    /// here, never while rendering.
    pub(crate) fn sync(&mut self, force: bool, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("addons.sync");
        // The last crash's mods, for their tag (read once, then cached). A
        // server's crash has its own strip on the Servers page.
        if let Some(root) = self.root.clone().filter(|_| !self.server) {
            let c = self.store.update(cx, |s, _| s.crash(&root).cloned());
            // A mod turned off since the crash isn't marked any more.
            let off: HashSet<String> = self
                .store
                .read(cx)
                .instance(&root)
                .map(|i| i.addons.iter().filter(|a| !a.enabled).map(|a| a.file_name.trim_end_matches(".disabled").to_lowercase()).collect())
                .unwrap_or_default();
            let mods_dir = root.join("mods");
            let stop = c.as_ref().and_then(|c| {
                let st = c.stopped.clone()?;
                if off.contains(&st.file_name.trim_end_matches(".disabled").to_lowercase()) {
                    return None;
                }
                // Worked around: its item's switch is off in its config.
                if c.switched_off.iter().any(|s| s.mod_id.eq_ignore_ascii_case(&st.mod_id)) {
                    return None;
                }
                let changed = c.suspects.iter().find(|s| s.file_name == st.file_name).and_then(|s| s.changed.clone());
                // Put back already: the older copy left backups for the mods folder.
                let back = changed.as_ref().is_some_and(|ch| {
                    !hopper::backups::exists(&ch.backup) && ch.backup.file_name().is_some_and(|n| mods_dir.join(n).exists())
                });
                (!back).then_some((st, changed))
            });
            if stop != self.crash_stop {
                self.crash_stop = stop;
                cx.notify();
            }
            let now: HashMap<String, String> = c
                .map(|c| {
                    c.suspects
                        .iter()
                        .filter(|s| !off.contains(&s.file_name.trim_end_matches(".disabled").to_lowercase()))
                        .map(|s| {
                            let file = s.file_name.trim_end_matches(".disabled").to_lowercase();
                            (file, format!("{} in the last crash. {} (Logs & crashes has more.)", s.certainty.label(), s.why))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if now != self.crashed {
                self.crashed = now;
                cx.notify();
            }
        }
        let Some(root) = self.root.clone() else {
            self.table = Table::default();
            return;
        };
        let sig = fingerprint(self.store.read(cx), &root, self.class);
        // A data pack folder or a world came or went.
        let force = self.folder_moved(&root) || force;
        if !force && sig == self.table.sig {
            return;
        }
        let Some(inst) = self.store.read(cx).instance(&root).cloned() else {
            self.table = Table::default();
            return;
        };
        let started = std::time::Instant::now();
        let class = self.class;
        let updates = self.updates(&inst, cx);
        self.load_globals(&inst, cx);
        self.load_locations(&inst, cx);
        let active_rp = if class == cf::CLASS_RESOURCE_PACKS {
            hopper::instance_ops::active_resourcepacks(&inst)
        } else {
            HashSet::new()
        };
        let (shader, has_shader_loader) = if class == cf::CLASS_SHADERS {
            (
                hopper::instance_ops::active_shader(&inst),
                hopper::instance_ops::has_shader_loader(&inst),
            )
        } else {
            // The notice shows on every tab, once there are packs to use.
            (None, !hopper::instance_ops::has_shader_packs(&inst) || hopper::instance_ops::has_shader_loader(&inst))
        };
        if self.remote {
            let loose = self.store.read(cx).remote_loose(&root).to_vec();
            self.remote_icons = loose.iter().filter(|l| !l.icon.is_empty()).map(|l| (l.file.clone(), l.icon.clone())).collect();
            self.loose = (None, loose.into_iter().map(|l| l.file).collect());
        } else {
            self.refresh_loose(&inst, cx);
        }
        self.waiting = self.store.read(cx).waiting_switches(&root).cloned().unwrap_or_default();
        // The notice slot shows these on every tab of an instance.
        if class == cf::CLASS_MODS || !self.server {
            self.want_missing(&inst, cx);
            self.want_sides(&inst, cx);
        }
        let archived = self.store.read(cx).archived(&root).cloned().unwrap_or_default();
        let extra = if class == cf::CLASS_MODS { hopper::install::off_copies(&inst.addons) } else { HashMap::new() };
        // An offer made for an old copy left off is for the copy shown: kept
        // when that one is older than the offer, else there's nothing to do.
        let mut updates = updates;
        updates.retain(|u| {
            let Some(shown) = extra.iter().find(|(_, v)| v.contains(&u.from)).map(|(k, _)| k) else { return true };
            match inst.addons.iter().find(|a| &a.file_name == shown) {
                Some(a) if u.file.age().newer_than(&hopper::file_age::Age::of_addon(a)) => {
                    u.from = shown.clone();
                    true
                }
                _ => false,
            }
        });
        let pack_ups = if class == cf::CLASS_MODS {
            Offers::by_project(self.store.read(cx).pack_offers(&root).into_iter().map(|u| (u.project_id, u.clone())).collect())
        } else {
            Offers::default()
        };
        self.table = Table {
            extra: Rc::new(extra),
            sig,
            inst: Some(Rc::new(inst)),
            updates: Rc::new(updates),
            pack_ups: Rc::new(pack_ups),
            archived: Rc::new(archived),
            active_rp: Rc::new(active_rp),
            shader,
            has_shader_loader,
            also: Rc::default(),
            rank: Rc::default(),
            rows: Rc::default(),
            rows_for: None,
            has_side: false,
        };
        self.ensure_rows();
        log::debug!(
            "addons: rebuilt the {} table ({} rows) in {:?}",
            root.display(),
            self.table.rows.len(),
            started.elapsed()
        );
        self.want_images(cx);
        self.want_marks(cx);
        self.want_loose(cx);
        self.apply_global(cx);
        self.fill_also();
    }

    /// Reads the folders again and rebuilds the table.
    pub(crate) fn resync(&mut self, cx: &mut Context<Self>) {
        self.sync(true, cx);
        cx.notify();
    }

    /// The shader pack on in game and whether a shader loader is installed,
    /// as read when the table was built.
    pub(crate) fn shader_state(&self) -> (Option<String>, bool) {
        (self.table.shader.clone(), self.table.has_shader_loader)
    }

    /// The view's filters and sort now.
    fn rows_key(&self) -> RowsKey {
        RowsKey {
            query: self.query.clone(),
            show: self.show,
            added_only: self.added_only,
            cfg_changed: self.cfg_changed_only.then(|| self.cfg_changed_keys().len()),
            show_copies: self.show_copies,
            also: self.table.also.len(),
            updates_first: self.updates_first,
            yours_first: self.yours_first,
            sort: self.sort,
        }
    }

    /// Re-filters and re-sorts the rows when a filter changed (in memory).
    pub(crate) fn ensure_rows(&mut self) {
        let _t = crate::frame_log::span("addons.ensure_rows");
        let key = self.rows_key();
        if self.table.rows_for.as_ref() == Some(&key) {
            return;
        }
        let rows = match &self.table.inst {
            Some(inst) => self.rows(inst, &self.table.updates),
            None => Vec::new(),
        };
        self.table.rank = Rc::new(if self.where_mode() { self.where_ranks() } else { self.order_ranks() });
        self.table.has_side = self.class == cf::CLASS_MODS
            || self.table.inst.as_ref().is_some_and(|inst| {
                rows.iter().any(|r| match r {
                    Row::Addon(i) => inst.addons.get(*i).is_some_and(|a| hopper::modsides::side_of(a).is_some()),
                    _ => false,
                })
            });
        // The key cursor stays on the same file when a re-sort (an update, a
        // roll back) moves it, not on the same row number.
        let cursor_file = self.cursor.and_then(|ix| self.row_file(ix));
        self.table.rows = Rc::new(rows);
        self.table.rows_for = Some(key);
        if let Some(file) = cursor_file {
            self.cursor = self.row_ix_of(&file);
        }
    }

    /// Compares the mods with the paired server, for the Server column.
    pub(crate) fn want_marks(&mut self, cx: &mut Context<Self>) {
        if self.class != cf::CLASS_MODS || self.server {
            return;
        }
        let store = self.store.read(cx);
        if !store.settings().mods_server_column {
            return;
        }
        let Some(root) = self.root.clone() else { return };
        let Some(server) = store.server_of(&root) else {
            return;
        };
        let Some(inst) = store.instance(&root) else { return };
        // Toggling or updating a mod changes the key, not just adding one.
        let key = marks_key(store, inst);
        if self
            .marks
            .as_ref()
            .is_some_and(|(s, r, _)| *s == server.root && *r == key)
        {
            return;
        }
        let (server, inst) = (server.clone(), inst.clone());
        self.marks = Some((server.root.clone(), key, HashMap::new()));
        let anyway = store.settings().sync_anyway.clone();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::rigsync::compare_marks(&inst, &server, &anyway) })
                .await;
            this.update(cx, |this, cx| {
                if let (Ok(marks), Some((_, k, m))) = (r, this.marks.as_mut())
                    && *k == key
                {
                    // By the pack's jar, a turned-off one included: its row
                    // has no pack side, so keying by that left its card on
                    // "Comparing…" for good.
                    *m = marks.into_iter().collect();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Like CurseForge: look for updates as soon as the instance opens,
    /// and again once the last look is half an hour old.
    fn want_updates(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.store.read(cx).updates_stale(&root) {
            self.store.update(cx, |s, _| s.check_updates(&root, false));
        }
    }

    pub(crate) fn want_images(&mut self, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("addons.want_images");
        let (Some(inst), class) = (self.table.inst.clone(), self.class) else {
            return;
        };
        let loose: Vec<String> = self.loose.1.iter().filter_map(|f| self.loose_icon(f)).collect();
        // The rows shown first: those are the icons wanted now.
        let mut urls: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for r in self.table.rows.iter() {
            if let Row::Addon(i) = r
                && let Some(a) = inst.addons.get(*i)
                && in_class(a, class)
                && seen.insert(*i)
            {
                urls.push(a.icon.clone());
            }
        }
        for (i, a) in inst.addons.iter().enumerate() {
            if in_class(a, class) && !seen.contains(&i) {
                urls.push(a.icon.clone());
            }
        }
        urls.extend(loose);
        self.store.update(cx, |s, _| {
            s.want_images_spread(&urls);
            s.want_categories(inst.addons.iter().filter(|a| in_class(a, class)));
        });
    }

    /// Pending updates of this tab's class, with the ones just done (shown
    /// as Updated for a moment).
    pub(crate) fn updates(&self, inst: &Instance, cx: &App) -> Offers {
        let pending = self.pending_updates(inst, cx);
        let recent = self
            .recent
            .values()
            .filter(|u| inst.addons.iter().any(|a| a.project_id == u.project_id && in_class(a, self.class)));
        if self.class == cf::CLASS_MODS {
            let mut out = pending.into_iter().map(|u| (u.project_id, u)).collect::<HashMap<_, _>>();
            for u in recent {
                out.insert(u.project_id, u.clone());
            }
            return Offers::by_project(out);
        }
        // One just done sits under its new file, where its row is now; a
        // second copy of it elsewhere keeps its own offer.
        let mut out = hopper::pack_where::offers_by_file(pending.iter());
        for u in recent {
            out.insert(hopper::pack_where::row_key(&u.file.file_name), u.clone());
        }
        Offers::by_file(out)
    }

    /// Whether row `a` is one an update just changed: its own file, not
    /// another copy of the same project. `own` is a row of the instance's
    /// tracked file, which still has its old name until the list reloads.
    pub(crate) fn just_updated(&self, a: &Addon, own: bool) -> bool {
        if self.class == cf::CLASS_MODS {
            return self.recent.contains_key(&a.project_id);
        }
        hopper::pack_where::just_updated(self.recent.get(&a.project_id), a.project_id, &a.file_name, own)
    }

    fn pending_updates(&self, inst: &Instance, cx: &App) -> Vec<Update> {
        match self.store.read(cx).updates(&inst.root).and_then(|u| u.ready()) {
            // Same rows as the instance header's count: mods one per
            // project, packs and shaders one per file (see Offers).
            Some(u) => hopper::update_list::pending_rows(&inst.addons, u, self.class).cloned().collect(),
            None => Vec::new(),
        }
    }

    // ---- updated rows ------------------------------------------------------

    /// Takes in updates a job just finished, to show them as Updated.
    fn pull_recent(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let store = self.store.read(cx);
        let mut added = false;
        for u in store.recent_updates(&root) {
            if !self.recent.contains_key(&u.project_id) {
                self.recent.insert(u.project_id, u);
                added = true;
            }
        }
        let running = store.queues_updates(&root);
        if added {
            self.sync(true, cx);
        }
        if running || !self.recent.is_empty() {
            self.start_ticker(cx);
        }
    }

    /// Ticks while updates run or Updated rows wait: repaints the buttons'
    /// progress and lets rows go once the user is done clicking.
    pub(crate) fn start_ticker(&mut self, cx: &mut Context<Self>) {
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let go_on = this.update(cx, |this, cx| this.tick(cx)).unwrap_or(false);
                if !go_on {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(root) = self.root.clone() else {
            self._ticker = None;
            return false;
        };
        let now = std::time::Instant::now();
        // Faded out: drop them, and slide the rows below up.
        if let Some((since, ids)) = self.leaving.clone()
            && now.duration_since(since) >= LEAVE
        {
            let order: Vec<u64> = self.row_projects();
            let mut gone = 0;
            let mut room = HashMap::new();
            for pid in order {
                if ids.contains(&pid) {
                    gone += 1;
                } else if gone > 0 {
                    room.insert(pid, gone);
                }
            }
            self.leaving = None;
            self.drop_recent(&root, &ids, cx);
            self.slide_gen += 1;
            self.slide = (!room.is_empty()).then(|| (self.slide_gen, now, room));
        }
        if self.slide.as_ref().is_some_and(|(_, t, _)| now.duration_since(*t) >= SLIDE) {
            self.slide = None;
        }
        // Done clicking: the pointer left the rows, or rested long enough.
        if self.leaving.is_none() && !self.recent.is_empty() && self.settle.settled() {
            let ids: HashSet<u64> = self.recent.keys().copied().collect();
            if self.show == Show::Updates {
                self.leaving = Some((now, ids));
            } else {
                // Elsewhere the row stays; only its Updated mark goes.
                self.drop_recent(&root, &ids, cx);
            }
        }
        let store = self.store.read(cx);
        let ended: Vec<(String, bool)> = self
            .dep_jobs
            .iter()
            .filter_map(|(id, job)| match store.job_state(*job) {
                Some(j) if !j.done => None,
                Some(j) => Some((id.clone(), j.error.is_none())),
                None => Some((id.clone(), false)),
            })
            .collect();
        for (id, ok) in ended {
            self.dep_jobs.remove(&id);
            if ok {
                self.dep_done.insert(id);
            }
        }
        self.tick_deps(now);
        cx.notify();
        let running = self.store.read(cx).queues_updates(&root);
        let more = running
            || !self.recent.is_empty()
            || self.leaving.is_some()
            || self.slide.is_some()
            || self.deps_holding()
            || self.missing_next.is_some();
        if !more {
            self._ticker = None;
        }
        more
    }

    /// Banner chips: installs that ended become Installed (or go back to
    /// Install when they failed); Installed chips fade once the user is
    /// done clicking; then the missing list read meanwhile shows.
    fn tick_deps(&mut self, now: std::time::Instant) {
        if let Some((since, ids)) = self.dep_leaving.clone()
            && now.duration_since(since) >= widgets::FADE
        {
            self.dep_leaving = None;
            self.dep_done.clear();
            match self.missing_next.take() {
                Some(next) => self.missing.list = next,
                None => self.missing.list.retain(|m| !ids.contains(&m.needs)),
            }
        }
        if self.dep_leaving.is_none() && !self.dep_done.is_empty() && self.dep_jobs.is_empty() && self.settle.settled() {
            self.dep_leaving = Some((now, self.dep_done.clone()));
        }
        if !self.deps_holding()
            && let Some(next) = self.missing_next.take()
        {
            self.missing.list = next;
        }
    }

    pub(crate) fn deps_holding(&self) -> bool {
        !self.dep_jobs.is_empty() || !self.dep_done.is_empty() || self.dep_leaving.is_some()
    }

    fn drop_recent(&mut self, root: &Path, ids: &HashSet<u64>, cx: &mut Context<Self>) {
        self.recent.retain(|k, _| !ids.contains(k));
        self.store.read(cx).forget_updates(root, ids);
        self.sync(true, cx);
    }

    /// The table's projects, top to bottom.
    fn row_projects(&self) -> Vec<u64> {
        let Some(inst) = &self.table.inst else { return Vec::new() };
        self.table
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Addon(i) => inst.addons.get(*i).map(|a| a.project_id),
                _ => None,
            })
            .collect()
    }

    /// Re-lists untracked jars when the mods folder changed.
    fn refresh_loose(&mut self, inst: &Instance, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("addons.loose");
        if self.class != cf::CLASS_MODS {
            self.loose = (None, Vec::new());
            return;
        }
        let mtime = std::fs::metadata(inst.mods_dir())
            .and_then(|m| m.modified())
            .ok();
        let tracked = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for a in &inst.addons {
                a.file_name.hash(&mut h);
            }
            h.finish()
        };
        let key = mtime.map(|t| (inst.root.clone(), t, tracked));
        if key.is_none() || self.loose.0 != key {
            self.loose = (key, hopper::install::loose_jars(inst));
            // Read each jar's looks once (kept per file version), off the UI
            // thread: opening every jar froze the tab (about 1 ms a jar, so a
            // pack with hundreds of loose jars stalled for a moment). Their
            // icons fill in when it's done.
            let mods = inst.mods_dir();
            let jars: Vec<std::path::PathBuf> = self.loose.1.iter().map(|f| mods.join(f)).collect();
            if !jars.is_empty() {
                cx.spawn(async move |this, cx| {
                    cx.background_spawn(async move {
                        for jar in &jars {
                            hopper::sources::looks::loose(jar);
                        }
                        hopper::sources::looks::save();
                    })
                    .await;
                    this.update(cx, |this, cx| {
                        let icons: Vec<String> = this.loose.1.iter().filter_map(|f| this.loose_icon(f)).collect();
                        this.store.update(cx, |s, _| s.want_images_spread(&icons));
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    /// A loose jar's icon, as [`Self::refresh_loose`] read it.
    fn loose_icon(&self, file: &str) -> Option<String> {
        if self.remote {
            return self.remote_icons.get(file).cloned();
        }
        let inst = self.table.inst.as_ref()?;
        let icon = hopper::sources::looks::known(&inst.mods_dir().join(file))?.icon;
        (!icon.is_empty()).then_some(icon)
    }

    fn rows(&self, inst: &Instance, updates: &Offers) -> Vec<Row> {
        let q = &self.query;
        let mut rows: Vec<(usize, String)> = inst
            .addons
            .iter()
            .enumerate()
            .filter(|(_, a)| in_class(a, self.class))
            // An old copy left off shows as a chip on the copy that's on.
            .filter(|(_, a)| !hidden_copy(&self.table.extra, &a.file_name))
            .filter(|(_, a)| !self.added_only || inst.pack.is_none() || !a.from_pack)
            .filter(|(_, a)| !self.cfg_changed_only || self.cfg_index.as_ref().is_some_and(|i| i.mod_changed(a.file_name.trim_end_matches(".disabled")) > 0))
            .filter(|(_, a)| match self.show {
                Show::Updates => updates.contains(a),
                Show::PackNewer => self.table.pack_ups.contains(a),
                Show::Disabled => !self.row_on(a),
                Show::InGame => matches!(
                    self.where_group(&a.file_name),
                    hopper::pack_where::Group::InGame | hopper::pack_where::Group::InWorlds
                ),
                Show::AlwaysOn => matches!(self.where_group(&a.file_name), hopper::pack_where::Group::Global(_)),
                Show::Archived => self.table.archived.contains(&a.project_id),
                Show::ClientOnly => hopper::modsides::side_of(a).is_some_and(|s| s.is("client")),
                Show::Unknown => a.shown_project() == 0 && a.source.is_none(),
                Show::All => true,
            })
            .filter(|(_, a)| {
                hopper::fuzzy::words_match(q, &[&a.name, &a.file_name, &a.author])
            })
            .map(|(i, a)| (i, a.name.to_lowercase()))
            .collect();
        let ((col, asc), lead) = (
            self.sort,
            hopper::listorder::Lead { updates_first: self.updates_first, yours_first: self.yours_first },
        );
        let has_pack = inst.pack.is_some();
        rows.sort_by(|(ia, na), (ib, nb)| {
            let (a, b) = (&inst.addons[*ia], &inst.addons[*ib]);
            let facts = |x: &Addon| hopper::listorder::Facts {
                update: updates.contains(x),
                yours: has_pack && !x.from_pack,
            };
            let lead = lead.cmp(facts(a), facts(b));
            let ord = match col {
                SortCol::Name => na.cmp(nb),
                SortCol::Author => a.author.to_lowercase().cmp(&b.author.to_lowercase()),
                SortCol::Env => hopper::modsides::env_of(a).cmp(&hopper::modsides::env_of(b)),
                SortCol::Active => a.enabled.cmp(&b.enabled),
                SortCol::Added => a.date_added.cmp(&b.date_added),
            };
            lead.then(if asc { ord } else { ord.reverse() })
                .then_with(|| na.cmp(nb))
        });
        // The instance's resource packs that Paxi (or another global
        // folder) also has: packs ship them so CurseForge updates them,
        // and Paxi loads its own copy. Folded away unless asked for or in
        // use here.
        let mut copies = 0usize;
        let mut where_: Vec<String> = Vec::new();
        if self.order_mode() && !self.where_mode() && q.is_empty() && self.show == Show::All {
            rows.retain(|(i, _)| {
                let a = &inst.addons[*i];
                let key = a.file_name.trim_end_matches(".disabled").to_lowercase();
                match self.table.also.get(&key) {
                    Some(at) if !self.row_on(a) => {
                        copies += 1;
                        for w in at.split(", ") {
                            if !where_.iter().any(|x| x == w) {
                                where_.push(w.to_string());
                            }
                        }
                        self.show_copies
                    }
                    _ => true,
                }
            });
        }
        let mut out: Vec<Row> = if self.where_mode() {
            let all = q.is_empty() && self.show == Show::All && !self.added_only;
            self.where_rows(inst, rows.into_iter().map(|(i, _)| i).collect(), all)
        } else if self.order_mode() {
            self.order_rows(inst, rows.into_iter().map(|(i, _)| i).collect())
        } else {
            rows.into_iter().map(|(i, _)| Row::Addon(i)).collect()
        };
        if copies > 0 {
            out.push(Row::Copies(copies, self.show_copies, where_.join(", ")));
        }
        // Shaders: one choice, "Off" first.
        if self.class == cf::CLASS_SHADERS && self.show == Show::All && q.is_empty() && !out.is_empty() {
            out.insert(0, Row::ShaderOff);
        }
        let loose = &self.loose.1;
        if self.class == cf::CLASS_MODS
            && !loose.is_empty()
            && self.show == Show::All
            && !self.added_only
        {
            out.push(Row::LooseHeader(loose.len()));
            out.extend(
                loose
                    .iter()
                    .filter(|f| hopper::fuzzy::words_match(q, &[f.as_str()]))
                    .cloned()
                    .map(Row::Loose),
            );
        }
        out
    }

    // ---- actions -------------------------------------------------------

    fn report(&self, r: Result<(), String>, window: &mut Window, cx: &mut App) {
        if let Err(e) = r {
            window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx);
        }
    }

    fn set_locks(&mut self, files: Vec<String>, locked: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            set_locks(&self.store, root, files, locked, window, cx);
        }
    }

    /// Each of `files` that enabled mods outside `files` need, with them.
    fn dependents(&self, files: &[String], cx: &App) -> Vec<Dependent> {
        let Some(root) = &self.root else { return Vec::new() };
        let Some(inst) = self.store.read(cx).instance(root) else {
            return Vec::new();
        };
        files
            .iter()
            .filter_map(|f| inst.addon_by_file(f))
            .filter_map(|a| {
                let by: Vec<(String, u64)> = inst
                    .addons
                    .iter()
                    .filter(|b| b.enabled && b.requires.contains(&a.project_id) && !files.contains(&b.file_name))
                    .map(|b| (b.name.clone(), b.shown_project()))
                    .collect();
                (!by.is_empty()).then(|| Dependent { name: a.name.clone(), by })
            })
            .collect()
    }

    /// The name of one file's mod, or "N files".
    fn describe(&self, files: &[String], cx: &App) -> String {
        match files {
            // An old copy behind another row's chip: say which.
            [one] if hidden_copy(&self.table.extra, one) => {
                let name = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)).and_then(|i| i.addon_by_file(one)).map_or(one.clone(), |a| a.name.clone());
                format!("the old copy of {name} ({})", hopper::scan::short_version(one))
            }
            [one] => self
                .root
                .as_ref()
                .and_then(|r| self.store.read(cx).instance(r))
                .and_then(|i| i.addon_by_file(one))
                .map_or(one.clone(), |a| a.name.clone()),
            many => format!("{} files", many.len()),
        }
    }

    /// Switches files on or off. Mods that need them (when turning off), or
    /// that they need (when turning on), go along, stay, or are asked
    /// about, as Settings says.
    pub(crate) fn toggle(
        &mut self,
        files: Vec<String>,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Packs: off, or back to where they count.
        if self.where_mode() {
            return self.where_toggle(files, on, window, cx);
        }
        // Resource packs of the instance: on means used in game.
        if self.order_mode() {
            return self.set_in_use(files, on, window, cx);
        }
        if let Some(dir) = self.global_dir() {
            return self.toggle_global(dir, files, on, window, cx);
        }
        let Some(root) = self.root.clone() else { return };
        let (related, mode) = {
            let s = self.store.read(cx);
            let Some(inst) = s.instance(&root) else { return };
            let related: Vec<(String, String)> = if on {
                inst.missing_deps_of(&files)
            } else {
                inst.dependents_of(&files)
            }
            .into_iter()
            .map(|a| (a.file_name.clone(), a.name.clone()))
            .collect();
            (related, s.settings().dependents.clone())
        };
        if related.is_empty() {
            self.set_enabled(files, on, window, cx);
            return;
        }
        let names: Vec<String> = related.iter().map(|(_, n)| n.clone()).collect();
        let with: Vec<String> = files.iter().cloned().chain(related.iter().map(|(f, _)| f.clone())).collect();
        match mode.as_str() {
            "all" => {
                self.set_enabled(with, on, window, cx);
                window.push_notification(
                    Notification::info(format!(
                        "Also turned {} {}.",
                        if on { "on" } else { "off" },
                        names.join(", ")
                    )),
                    cx,
                );
            }
            "only" => self.set_enabled(files, on, window, cx),
            _ => self.ask_related(files, with, names, on, window, cx),
        }
    }

    /// "Y and Z need X. Turn them off too?" (or, turning on, "X needs Y").
    fn ask_related(
        &mut self,
        files: Vec<String>,
        with: Vec<String>,
        names: Vec<String>,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let what = self.describe(&files, cx);
        let view = cx.entity();
        let remember = std::rc::Rc::new(std::cell::Cell::new(false));
        window.open_dialog(cx, move |dialog, window, cx| {
            let (view, files, with, remember) = (view.clone(), files.clone(), with.clone(), remember.clone());
            let n = names.len();
            let (title, intro, all_label, only_label) = if on {
                (
                    format!("Turn on {what}?"),
                    format!(
                        "{what} needs {} that {} off. The game stops at loading without {}.",
                        if n == 1 { "a mod" } else { "mods" },
                        if n == 1 { "is" } else { "are" },
                        if n == 1 { "it" } else { "them" },
                    ),
                    format!("Turn on all {}", n + files.len()),
                    format!("Only {what}"),
                )
            } else {
                (
                    format!("Turn off {what}?"),
                    format!(
                        "{} {what}. The game stops at loading while a mod it needs is off.",
                        if n == 1 { "This mod needs" } else { "These mods need" },
                    ),
                    format!("Turn off all {}", n + files.len()),
                    format!("Only {what}"),
                )
            };
            let color = cx.theme().warning;
            let (v2, f2, r2) = (view.clone(), files.clone(), remember.clone());
            let r3 = remember.clone();
            dialog
                .title(title)
                .w(rems(30.).to_pixels(window.rem_size()))
                .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(window.rem_size()))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child(intro))
                        .children(names.iter().map(|w| {
                            h_flex()
                                .gap_2()
                                .text_sm()
                                .text_color(color)
                                .child(Icon::new(IconName::TriangleAlert).small())
                                .child(w.clone())
                        }))
                        .child(
                            gpui_kit::component::checkbox::Checkbox::new("deps-remember")
                                .mt_2()
                                .label("Do this every time (change it in Settings → General)")
                                .checked(remember.get())
                                .on_click(move |v: &bool, window, _| {
                                    r3.set(*v);
                                    window.refresh();
                                }),
                        ),
                )
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("deps-cancel").ghost().label("Cancel")))
                        .child(Button::new("deps-only").outline().label(only_label).on_click(
                            move |_, window, cx| {
                                v2.update(cx, |v, cx| {
                                    if r2.get() {
                                        v.remember_dependents("only", cx);
                                    }
                                    v.set_enabled(f2.clone(), on, window, cx)
                                });
                                window.close_dialog(cx);
                            },
                        ))
                        .child(DialogAction::new().child(Button::new("deps-all").primary().label(all_label))),
                )
                .on_ok(move |_, window, cx| {
                    view.update(cx, |v, cx| {
                        if remember.get() {
                            v.remember_dependents("all", cx);
                        }
                        v.set_enabled(with.clone(), on, window, cx)
                    });
                    true
                })
        });
    }

    fn remember_dependents(&mut self, mode: &str, cx: &mut Context<Self>) {
        let mode = mode.to_string();
        self.store.update(cx, |s, cx| s.update_settings(|st| st.dependents = mode, cx));
    }

    /// Opens a mod named in a dialog in the panel beside the page, leaving
    /// the dialog open.
    fn dialog_peek(&self, cx: &mut Context<Self>) -> Peek {
        let view = cx.entity();
        let store = self.store.read(cx);
        let icons: HashMap<u64, PathBuf> = self
            .root
            .as_ref()
            .and_then(|r| store.instance(r))
            .map(|i| {
                i.addons
                    .iter()
                    .filter(|a| a.shown_project() != 0)
                    .filter_map(|a| Some((a.shown_project(), store.image(&a.icon)?.to_path_buf())))
                    .collect()
            })
            .unwrap_or_default();
        Peek {
            open: Rc::new(move |pid, window, cx| {
                view.update(cx, |v, cx| v.open_peek(pid, cx));
                window.refresh();
            }),
            icons: Rc::new(icons),
        }
    }

    /// Before turning off or removing files: the locked mods among them
    /// that the change reaches friends with. Packs' other places, global
    /// folders, servers and Hopper Server have no friends to reach.
    fn locked_change(&self, files: &[String], remove: bool, cx: &mut Context<Self>) -> Option<crate::store::LockedChange> {
        if self.server || self.remote || self.where_mode() || self.order_mode() || self.global_dir().is_some() {
            return None;
        }
        let root = self.root.as_ref()?;
        self.store.read(cx).locked_change(root, files, remove)
    }

    /// After turning off or removing locked mods in a pack friends keep the
    /// same: one toast for the lot ("Turned off Sodium for Weekend crew"),
    /// whose "Just for me" puts them back for everyone and keeps the change
    /// only on this PC. No question first: most changes are meant for
    /// everyone, and a dialog every time would be noise. It goes after the
    /// usual few seconds (not while the pointer is on it), like the other
    /// toasts that say what happened and offer an undo; a toast with a button
    /// never goes by itself unless `autohide(true)` says so, which is why this
    /// one once sat on screen for minutes. A row's menu has "Only on this PC"
    /// for later. A second change while it's open joins it rather than
    /// stacking a second toast.
    fn locked_toast(&mut self, mut change: crate::store::LockedChange, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if let Some((r, rm, open)) = self.locked_open.take()
            && r == root
            && rm == remove
            && let Some(prev) = open.borrow_mut().take()
        {
            // The earlier freeze is how friends had those before either change.
            for (k, v) in prev.kept {
                change.kept.insert(k, v);
            }
            let mut names = prev.names;
            names.extend(change.names.into_iter().filter(|n| !names.contains(n)).collect::<Vec<_>>());
            change.names = names;
        }
        let one = change.names.len() == 1;
        let what = if one { change.names[0].clone() } else { format!("{} locked mods", change.names.len()) };
        let mut text = format!("{} {what} for {}.", if remove { "Removed" } else { "Turned off" }, change.with.for_whom());
        if remove {
            text.push_str(" Undo in History.");
        }
        let tip = if remove {
            "Back for everyone else, removed only on this PC"
        } else {
            "Back on for everyone else, off only on this PC"
        };
        let store = self.store.clone();
        let kept = Rc::new(std::cell::RefCell::new(Some(change)));
        self.locked_open = Some((root.clone(), remove, kept.clone()));
        let id = root.to_string_lossy().to_string();
        let closed = kept.clone();
        let note = Notification::success(text)
            .id1::<LockedToast>(SharedString::from(id))
            // Closed without it: the next change gets a toast of its own.
            .on_close(move |_, _| {
                closed.borrow_mut().take();
            })
            .action_below(move |_, _, cx| {
                let (store, root, kept) = (store.clone(), root.clone(), kept.clone());
                let done = kept.borrow().is_none();
                Button::new("locked-just-me")
                    .label("Just for me")
                    .tooltip(tip)
                    .disabled(done)
                    .on_click(cx.listener(move |note, _, window, cx| {
                        if let Some(c) = kept.borrow_mut().take() {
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
            })
            // Giving the toast a button turned autohide off; back on.
            .autohide(true);
        window.push_notification(note, cx);
    }

    /// Marks files' mods "Only on this PC". Returns whether it worked.
    fn keep_only_here(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(root) = self.root.clone() else { return false };
        let r = self.store.update(cx, |s, cx| {
            let r = s.keep_only_here(&root, &files);
            cx.notify();
            r
        });
        let ok = r.is_ok();
        self.report(r, window, cx);
        ok
    }

    /// "Share with friends" for files' mods kept only on this PC: they stay
    /// as they are here and go to friends.
    fn share_kept(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let r = self.store.update(cx, |s, cx| s.share_kept(&root, &files, cx));
        self.report(r, window, cx);
    }

    /// "Sync with friends again" for files' mods.
    fn ask_sync_again(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let keys: Vec<String> = {
            let s = self.store.read(cx);
            let Some(inst) = s.instance(&root) else { return };
            files.iter().filter_map(|f| inst.addon_by_file(f)).map(hopper::groupkey::addon_key).collect()
        };
        confirm_sync_again(self.store.clone(), root, keys, window, cx);
    }

    pub(crate) fn set_enabled(
        &mut self,
        files: Vec<String>,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Packs the instance doesn't track are renamed where they are.
        let (loose, files): (Vec<String>, Vec<String>) = files.into_iter().partition(|f| self.is_loose(f));
        if !loose.is_empty() {
            self.set_loose_enabled(loose, on, window, cx);
        }
        if files.is_empty() {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let locked = if on { None } else { self.locked_change(&files, false, cx) };
        let r = self.store.update(cx, |s, cx| {
            let r = s.set_enabled(&root, &files, on);
            cx.notify();
            r
        });
        if let (Ok(()), Some(change)) = (&r, locked) {
            self.locked_toast(change, false, window, cx);
        }
        self.report(r, window, cx);
    }

    fn ask_remove(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        // Packs: the copies in Paxi, worlds... go to backups here; the
        // instance's own copy goes the usual way.
        let files = if self.where_mode() { self.where_remove(files, window, cx) } else { files };
        if files.is_empty() {
            return;
        }
        if let Some(dir) = self.global_dir() {
            return self.remove_global(dir, files, window, cx);
        }
        // Packs the instance doesn't track go to backups as they are.
        let (loose, files): (Vec<String>, Vec<String>) = files.into_iter().partition(|f| self.is_loose(f));
        if !loose.is_empty() {
            self.remove_loose(loose, window, cx);
        }
        if files.is_empty() {
            return;
        }
        let what = self.describe(&files, cx);
        let warnings = self.dependents(&files, cx);
        // Libraries nothing else needs once these go: offered, ticked.
        let orphans: Vec<(String, String)> = self
            .root
            .as_ref()
            .and_then(|r| self.store.read(cx).instance(r))
            .map(|inst| {
                inst.orphans_of(&files)
                    .into_iter()
                    .map(|a| (a.file_name.clone(), a.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        // Ticked to go along only when mods are being removed; for resource
        // packs, shaders and the like they're listed but left unticked.
        let removing_mods = self
            .root
            .as_ref()
            .and_then(|r| self.store.read(cx).instance(r))
            .is_some_and(|inst| {
                inst.addons
                    .iter()
                    .filter(|a| files.contains(&a.file_name))
                    .any(|a| a.class_id == cf::CLASS_MODS || a.class_id == 0)
            });
        // Offered, never ticked: removing them is the user's call.
        let _ = removing_mods;
        let picked: Rc<std::cell::RefCell<std::collections::HashSet<String>>> = Default::default();
        // Ticks dragged down the list of libraries that could go too.
        let paint = drag_pick::Paint::default();
        // What the remaining jars would lose: checked once in the background
        // for everything that may go; shown for what actually goes.
        let breaks: Rc<std::cell::RefCell<Option<Breaks>>> = Default::default();
        if let Some(dir) = self
            .root
            .as_ref()
            .and_then(|r| self.store.read(cx).instance(r))
            .map(|i| i.mods_dir())
        {
            let candidates: Vec<String> = files.iter().cloned().chain(orphans.iter().map(|(f, _)| f.clone())).collect();
            let holder = breaks.clone();
            cx.spawn(async move |_, cx| {
                let b = cx
                    .background_spawn(async move { Breaks::check(&dir, &candidates) })
                    .await;
                *holder.borrow_mut() = Some(b);
                let _ = cx.update(|cx| cx.refresh_windows());
            })
            .detach();
        }
        let view = cx.entity();
        // Each jar's project, so a mod named in the dialog opens in the panel.
        let pids: Rc<HashMap<String, u64>> = Rc::new(
            self.root
                .as_ref()
                .and_then(|r| self.store.read(cx).instance(r))
                .map(|i| i.addons.iter().map(|a| (a.file_name.clone(), a.project_id)).collect())
                .unwrap_or_default(),
        );
        let single = (files.len() == 1).then(|| pids.get(&files[0]).copied().unwrap_or(0));
        // Files with no download source: History keeps a copy of only these,
        // so Undo works for everything.
        let unknown: Vec<String> = files.iter().filter(|f| pids.get(*f).is_none_or(|p| *p == 0)).cloned().collect();
        // A server's mods go to its backups (Mods › History on a Hopper Server).
        let intro = if self.remote {
            format!("{} the server's backups: undo from the toast or Mods › History.", if files.len() == 1 { "It goes to" } else { "They go to" })
        } else {
            let mut s = remove_intro(files.len(), &unknown);
            // In a pack friends keep the same, it leaves their copy too.
            let reach = self.root.as_ref().and_then(|r| self.store.read(cx).removal_reach(r, &files));
            if let Some(w) = reach {
                if !s.is_empty() {
                    s.push(' ');
                }
                s.push_str(&crate::store::removal_reaches(&w));
            }
            s
        };
        let body_focus = cx.focus_handle();
        let peek: Peek = self.dialog_peek(cx);
        let focus_later = body_focus.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let with = {
                let (files, picked) = (files.clone(), picked.clone());
                move || -> Vec<String> {
                    files.iter().cloned().chain(picked.borrow().iter().cloned()).collect()
                }
            };
            let (files, view, w2) = (with(), view.clone(), what.clone());
            // With a mod open in the panel, the page isn't dimmed so it reads.
            let peeking = view.read(cx).peek().read(cx).is_open();
            let libs = (!orphans.is_empty()).then(|| {
                v_flex()
                    .gap_1p5()
                    .pt_2()
                    .child(div().text_sm().font_semibold().child(if orphans.len() == 1 {
                        "Also remove this mod? Nothing else needs it:".to_string()
                    } else {
                        format!("Also remove these {} mods? Nothing else needs them:", orphans.len())
                    }))
                    .children(orphans.iter().enumerate().map(|(i, (file, name))| {
                        let (p, file) = (picked.clone(), file.clone());
                        let on = picked.borrow().contains(&file);
                        let pid = pids.get(&file).copied().unwrap_or(0);
                        // Press a box and drag down the list: the rows
                        // crossed take its new state.
                        let set = {
                            let (p, file) = (picked.clone(), file.clone());
                            std::rc::Rc::new(move |v: usize, window: &mut Window, _: &mut App| {
                                let changed = if v == 1 {
                                    p.borrow_mut().insert(file.clone())
                                } else {
                                    p.borrow_mut().remove(&file)
                                };
                                if changed {
                                    window.refresh();
                                }
                            })
                        };
                        let (s1, s2, paint2) = (set.clone(), set.clone(), paint.clone());
                        drag_pick::paint_row(h_flex(), &paint, "orphans", move |v, w, cx| s1(v, w, cx))
                            .gap_1()
                            .child(widgets::thumb(peek.icons.get(&pid).map(PathBuf::as_path), rems(1.25), cx))
                            .child(drag_pick::paint_option(div(), &paint, "orphans", usize::from(!on), move |v, w, cx| s2(v, w, cx)).child(
                                gpui_kit::component::checkbox::Checkbox::new(("orphan", i))
                                    .label(name.clone())
                                    .checked(on)
                                    .on_click(move |v: &bool, window, _| {
                                        // The press already set it.
                                        if paint2.active(&"orphans".into()) {
                                            return;
                                        }
                                        if *v {
                                            p.borrow_mut().insert(file.clone());
                                        } else {
                                            p.borrow_mut().remove(&file);
                                        }
                                        window.refresh();
                                    }),
                            ))
                            .when(pid != 0, |r| {
                                let peek = peek.clone();
                                r.child(
                                    Button::new(("orphan-peek", i))
                                        .icon(IconName::PanelRight)
                                        .xsmall()
                                        .ghost()
                                        .tooltip("Show in the panel")
                                        .on_click(move |_, window, cx| (peek.open)(pid, window, cx)),
                                )
                            })
                    }))
            });
            // One mod: its icon beside the name, opening the peek.
            let title = match &single {
                Some(pid) => h_flex()
                    .gap_1p5()
                    .child("Remove")
                    // The "?" belongs to the name: no gap between them.
                    .child(h_flex().child(peek_link("remove-title", what.clone(), *pid, &peek, cx)).child("?"))
                    .into_any_element(),
                None => format!("Remove {what}?").into_any_element(),
            };
            dialog
                .title(title)
                .w(rems(30.).to_pixels(window.rem_size()))
                .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(window.rem_size()))
                .overlay(!peeking)
                .child(div().track_focus(&body_focus).child(warning_list(intro.clone(), &warnings, &peek, cx)))
                .children(libs)
                .child(match &*breaks.borrow() {
                    None => h_flex()
                        .gap_2()
                        .pt_2()
                        .child(gpui_kit::component::spinner::Spinner::new().small())
                        .child(widgets::caption("Checking what the other mods need…", cx))
                        .into_any_element(),
                    Some(b) => {
                        let gone: Vec<String> = with();
                        let hits = b.after(&gone);
                        if hits.is_empty() {
                            div().into_any_element()
                        } else {
                            let danger = cx.theme().danger;
                            v_flex()
                                .gap_1()
                                .mt_2()
                                .p_3()
                                .rounded(cx.theme().radius)
                                .border_1()
                                .border_color(danger.opacity(0.5))
                                .bg(danger.opacity(0.08))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(danger)
                                        .child(Icon::new(IconName::TriangleAlert).small())
                                        .child("The game won't start without these:"),
                                )
                                .children(hits.iter().take(12).enumerate().map(|(i, (name, jar, id))| {
                                    let pid = pids.get(jar).copied().unwrap_or(0);
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .text_sm()
                                        .child(peek_link(("hit", i), name.clone(), pid, &peek, cx))
                                        .child(format!("needs {id}"))
                                }))
                                .when(hits.len() > 12, |c| {
                                    c.child(widgets::caption(format!("and {} more", hits.len() - 12), cx).text_xs())
                                })
                                .into_any_element()
                        }
                    }
                })
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("remove-cancel").ghost().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("remove-ok").danger().icon(IconName::Trash).label("Remove"))),
                )
                .on_ok(move |_, window, cx| {
                    view.update(cx, |v, cx| v.remove(files.clone(), w2.clone(), window, cx));
                    true
                })
        });
        window.defer(cx, move |window, cx| window.focus(&focus_later, cx));
    }

    /// Removes files for good (History keeps where to download each again,
    /// or a copy when there's nowhere), then offers to put them back.
    pub(crate) fn remove(&mut self, files: Vec<String>, what: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.remote {
            self.remove_remote(root, files, what, window, cx);
            return;
        }
        let store = self.store.clone();
        // Where each file is now and its entry, to find and restore it.
        let before: Vec<(PathBuf, Option<Addon>)> = store
            .read(cx)
            .instance(&root)
            .map(|inst| {
                files
                    .iter()
                    .map(|f| match inst.addons.iter().find(|a| &a.file_name == f) {
                        Some(a) => (inst.addon_path(a), Some(a.clone())),
                        None => (inst.mods_dir().join(f), None),
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Backup folders are named by the second; allow for a tick.
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .saturating_sub(1);
        let locked = self.locked_change(&files, true, cx);
        let r = store.update(cx, |s, cx| {
            let r = s.remove_files(&root, &files);
            cx.notify();
            r
        });
        let moved: Vec<Removed> = before
            .into_iter()
            .filter(|(original, _)| !original.exists())
            .filter_map(|(original, addon)| {
                let backup = find_backup(&root, &original, since)?;
                Some(Removed {
                    original,
                    backup,
                    addon,
                })
            })
            .collect();
        if let Err(e) = r {
            window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx);
        }
        // Locked mods friends had too: that toast, with "Just for me" (Undo
        // stays in History), rather than two toasts.
        if let Some(change) = locked.filter(|_| !moved.is_empty()) {
            self.locked_toast(change, true, window, cx);
        } else if !moved.is_empty() {
            let n = moved.len();
            let undone = Rc::new(std::cell::Cell::new(false));
            let note = Notification::success(if n == 1 {
                format!("Removed {what}. Undo here or in History.")
            } else {
                format!("Removed {n} files. Undo here or in History.")
            })
            .action_below(move |_, _, cx| {
                let (store, root, moved, undone) =
                    (store.clone(), root.clone(), moved.clone(), undone.clone());
                Button::new("undo-remove")
                    .label("Undo")
                    .disabled(undone.get())
                    .on_click(cx.listener(move |note, _, window, cx| {
                        if !undone.replace(true) {
                            undo_remove(&store, root.clone(), moved.clone(), window, cx);
                        }
                        note.dismiss(window, cx);
                    }))
            })
            // The undo stays in History; the toast shouldn't cover the header.
            .autohide(true);
            window.push_notification(note, cx);
        }
        self.selected.clear();
        // A loose jar leaves the instance as it was: read the folder again.
        self.sync(true, cx);
        cx.notify();
    }

    /// [`Self::remove`] on a Hopper Server: the panel keeps the jars in its
    /// backups and gives a token for Undo.
    fn remove_remote(&mut self, root: PathBuf, files: Vec<String>, what: String, window: &mut Window, cx: &mut Context<Self>) {
        // Gone from the table at once; the panel's answer fetches the list.
        let gone: HashSet<String> = files.iter().map(|f| f.trim_end_matches(".disabled").to_lowercase()).collect();
        self.store.update(cx, |s, cx| {
            s.hide_server_mods(&root, &gone);
            cx.notify();
        });
        let n = files.len();
        let store = self.store.clone();
        window
            .spawn(cx, async move |cx| {
                let (r2, f2) = (root.clone(), files.clone());
                let r = cx.background_spawn(async move { crate::store::remote_remove(&r2, &f2) }).await;
                cx.update(|window, cx| {
                    store.update(cx, |s, cx| {
                        s.reload_server_mods(&root);
                        if r.is_ok() {
                            s.server_files_changed(&root);
                        }
                        cx.notify();
                    });
                    let token = match r {
                        Ok(t) => t,
                        Err(e) => {
                            window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
                            return;
                        }
                    };
                    let text = if n == 1 {
                        format!("Removed {what}. It's in the server's backups.")
                    } else {
                        format!("Removed {n} mods. They're in the server's backups.")
                    };
                    let mut note = Notification::success(text).autohide(true);
                    if let Some(token) = token {
                        let undone = Rc::new(std::cell::Cell::new(false));
                        note = note.action_below(move |_, _, cx| {
                            let (store, root, token, undone) = (store.clone(), root.clone(), token.clone(), undone.clone());
                            Button::new("undo-remove")
                                .label("Undo")
                                .disabled(undone.get())
                                .on_click(cx.listener(move |note, _, window, cx| {
                                    if !undone.replace(true) {
                                        let (store, root, token) = (store.clone(), root.clone(), token.clone());
                                        window
                                            .spawn(cx, async move |cx| {
                                                let r2 = root.clone();
                                                let r = cx.background_spawn(async move { crate::store::remote_undo_remove(&r2, &token) }).await;
                                                cx.update(|window, cx| {
                                                    store.update(cx, |s, cx| {
                                                        s.reload_server_mods(&root);
                                                        if r.is_ok() {
                                                            s.server_files_changed(&root);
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
                                    note.dismiss(window, cx);
                                }))
                        });
                    }
                    window.push_notification(note, cx);
                })
                .ok();
            })
            .detach();
        self.selected.clear();
        cx.notify();
    }

    /// `only_here`: "Update for me only" (see [`Store::run_updates_with`]).
    fn run_updates(&mut self, updates: Vec<Update>, only_here: bool, cx: &mut Context<Self>) {
        if let Some(dir) = self.global_dir() {
            return self.update_global(dir, updates, cx);
        }
        // Packs whose file is in Paxi or a world update there.
        let updates = if self.where_mode() { self.where_updates(updates, cx) } else { updates };
        if updates.is_empty() {
            return;
        }
        // Untracked packs update in place, like a global folder's: by the
        // file the update replaces, so a tracked file of the same project
        // still goes through the update job.
        let (loose, updates): (Vec<Update>, Vec<Update>) =
            updates.into_iter().partition(|u| self.is_loose(&u.from));
        if let (false, Some(dir)) = (loose.is_empty(), self.own_dir()) {
            self.update_global(dir, loose, cx);
        }
        if updates.is_empty() {
            return;
        }
        let Some(root) = &self.root else { return };
        let store = self.store.read(cx);
        // A running update job takes these into its batch; behind any other
        // job they wait their turn.
        store.run_updates_with(root, updates, only_here);
        cx.notify();
    }

    /// One mod the server's pack ships, updated alone: says the server will
    /// differ from players' copies, and the button only goes once that's
    /// ticked (no typing). The panel records it in History, so it can be undone.
    pub(crate) fn confirm_pack_update(&mut self, u: Update, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let name = self
            .table
            .inst
            .as_ref()
            .and_then(|i| i.addons.iter().find(|a| a.project_id == u.project_id))
            .map_or(u.name.clone(), |a| a.name.clone());
        let (ships, to) = u.versions();
        let form = cx.new(|_| PackUpdateAsk { note: pack_update_note(&ships), ticked: false });
        let store = self.store.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let ticked = form.read(cx).ticked;
            let (f, store, root, u) = (form.clone(), store.clone(), root.clone(), u.clone());
            dialog
                .title(format!("Update {name} on the server only?"))
                .w(rems(30.).to_pixels(window.rem_size()))
                .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(window.rem_size()))
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("pack-up-cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(
                            Button::new("pack-up-ok")
                                .primary()
                                .disabled(!ticked)
                                .label(if ticked { format!("Update {name} to {to}") } else { "Tick the box to update".to_string() }),
                        )),
                )
                .on_ok(move |_, _, cx| {
                    if !f.read(cx).ticked {
                        return false;
                    }
                    store.read(cx).run_remote_pack_update(&root, u.clone());
                    true
                })
        });
    }

    /// Update all, reviewed first: the updates grouped by how big a jump
    /// they are, each one skippable.
    fn review_updates(&mut self, all: Vec<Update>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inst) = self.table.inst.clone() else { return };
        let store = self.store.read(cx);
        let mut skip = HashSet::new();
        let mut held = HashSet::new();
        // Copies of one pack (the instance's and Paxi's) are one row: its
        // tick updates each copy in its own folder.
        let mut grouped: Vec<(Update, Vec<Update>)> = Vec::new();
        for u in all {
            match grouped.iter_mut().find(|(f, _)| f.project_id != 0 && f.project_id == u.project_id) {
                Some((_, more)) => more.push(u),
                None => grouped.push((u, Vec::new())),
            }
        }
        let mut rows: Vec<ReviewRow> = grouped
            .into_iter()
            .map(|(u, more)| {
                let a = inst.addons.iter().find(|a| a.project_id == u.project_id);
                let risk = Risk::of(&u);
                // A test version in place of a release is left out at first.
                if risk == Risk::Pre && a.is_none_or(|a| a.release_type <= 1) {
                    skip.insert(u.project_id);
                }
                let (mut issues, missing) = load_problems(&inst, &u.file);
                // One that would stop another mod loading is held too.
                for (n, r) in store.update_breaks(&inst.root, u.project_id) {
                    issues.push(format!("stops {n} loading (it needs {r})"));
                }
                if let Some(n) = store.update_needs(&inst.root, u.project_id, &u.file.file_name) {
                    issues.push(format!("needs {n}"));
                }
                // A version the user locked out is left out.
                if a.is_some_and(|a| !a.locked_version.is_empty() && a.locked_version == u.file.file_name) {
                    skip.insert(u.project_id);
                }
                // So is one whose new file would stop the game loading.
                if (!issues.is_empty() || !missing.is_empty()) && skip.insert(u.project_id) {
                    held.insert(u.project_id);
                }
                let (from, to) = u.versions();
                let name = a.map_or(u.name.clone(), |a| a.name.clone());
                ReviewRow {
                    icon: a.and_then(|a| store.image(&a.icon)).map(Path::to_path_buf),
                    name: if more.is_empty() { name } else { format!("{name} ({} copies)", more.len() + 1) },
                    from,
                    to,
                    risk,
                    issues,
                    missing: missing.into_iter().map(|id| (id, None)).collect(),
                    update: u,
                    more,
                }
            })
            .collect();
        rows.sort_by_key(|r| r.name.to_lowercase());
        // Every file that changes, like Update all's count.
        let total: usize = rows.iter().map(|r| 1 + r.more.len()).sum();
        // Required mods the instance lacks are known only by id: their
        // names come from the sites, and one installed from the other site
        // (another id) turns out fine.
        let lookup: Vec<u64> = {
            let mut ids: Vec<u64> = rows.iter().flat_map(|r| r.missing.iter().map(|(id, _)| *id)).collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        let review = cx.new(|_| UpdateReview { rows, skip, held, paint: Default::default() });
        if !lookup.is_empty() {
            let (inst, review) = ((*inst).clone(), review.clone());
            window
                .spawn(cx, async move |cx| {
                    let found = cx
                        .background_spawn(async move {
                            lookup
                                .into_iter()
                                .map(|id| match hopper::source::get_mod(id) {
                                    Ok(m) if hopper::browse::installed_addon(&inst, &m).is_some_and(|a| a.enabled) => {
                                        (id, None)
                                    }
                                    Ok(m) => (id, Some(m.name)),
                                    // Unknown: the warning stays, unnamed.
                                    Err(_) => (id, Some(String::new())),
                                })
                                .collect::<Vec<_>>()
                        })
                        .await;
                    cx.update(|window, cx| {
                        review.update(cx, |r, cx| {
                            r.resolve(&found);
                            cx.notify();
                        });
                        // The footer's count is the dialog's.
                        window.refresh();
                    })
                    .ok();
                })
                .detach();
        }
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            let n = review.read(cx).chosen().len();
            let (view, review) = (view.clone(), review.clone());
            let rem = window.rem_size();
            dialog
                .title(if total == 1 { "Review 1 update".to_string() } else { format!("Review {total} updates") })
                .w(rems(40.).to_pixels(rem))
                // Under the title bar like every dialog (see versions.rs).
                .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(rem))
                .child(review.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("review-cancel").ghost().label("Cancel")))
                        .child(DialogAction::new().child(
                            Button::new("review-go")
                                .primary()
                                .icon(IconName::Download)
                                .label(format!("Update {n}"))
                                .disabled(n == 0),
                        )),
                )
                .on_ok(move |_, window, cx| {
                    let chosen = review.read(cx).chosen();
                    if chosen.is_empty() {
                        return false;
                    }
                    view.update(cx, |v, cx| v.start_bulk(chosen, window, cx));
                    true
                })
        });
    }

    /// Runs reviewed updates; once they end, says how it went and offers
    /// Undo (the old files are in `.hopper-backups`).
    fn start_bulk(&mut self, updates: Vec<Update>, window: &mut Window, cx: &mut Context<Self>) {
        self.run_updates_toasted(updates, window, cx);
    }

    /// Every update button goes through here, so each says how it went
    /// ("Updated Sodium 0.5.1 to 0.5.2.") and offers Undo, whichever button
    /// was pressed.
    fn run_updates_toasted(&mut self, updates: Vec<Update>, window: &mut Window, cx: &mut Context<Self>) {
        self.run_updates_as(updates, false, window, cx);
    }

    /// [`Self::run_updates_toasted`]; `only_here` is "Update for me only".
    pub(crate) fn run_updates_as(&mut self, updates: Vec<Update>, only_here: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let watch = UpdateWatch::capture(self.store.read(cx), &root, &updates, self.global_dir().is_some());
        self.run_updates(updates, only_here, cx);
        self.pull_recent(cx);
        watch.start(&self.store, window, cx);
    }
    /// The switch column's name. Mostly it's whether the file is enabled,
    /// the word the Disabled filter uses. Shaders pick the one pack in use
    /// instead, and an instance's resource packs are on when the game uses
    /// them (options.txt), which isn't the same as the file being enabled.
    fn on_label(&self) -> &'static str {
        if self.class == cf::CLASS_SHADERS {
            "Use"
        } else if self.where_mode() {
            "Where"
        } else if self.order_mode() {
            "On"
        } else {
            "Enabled"
        }
    }

    /// The orders the list can take, named as their column headers are.
    fn sort_choices(&self) -> Vec<(SortCol, &'static str)> {
        let on_label = self.on_label();
        let mut sorts = vec![(SortCol::Name, "Name"), (SortCol::Author, "Author")];
        if self.class != cf::CLASS_DATAPACKS && self.table.has_side {
            sorts.push((SortCol::Env, "Side"));
        }
        sorts.extend([(SortCol::Active, on_label), (SortCol::Added, "Added")]);
        sorts
    }

    /// The toolbar's Sort button: shows the current order and opens a menu
    /// that sets the same order the column headers do.
    fn sort_button(&self, has_pack: bool, icon_only: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (sort, asc) = self.sort;
        let first = self.updates_first;
        // Only a list with a pack has mods to tell apart.
        let yours = has_pack && self.yours_first;
        let choices = self.sort_choices();
        let name = choices.iter().find(|(c, _)| *c == sort).map_or("Name", |(_, l)| *l);
        // Arrows are icons: the UI font has no clean ↑ ↓.
        let arrow = |up: bool| Icon::new(if up { IconName::ArrowUp } else { IconName::ArrowDown }).xsmall();
        let order = match (first, yours) {
            (true, true) => format!("Updates, yours first, then {name}"),
            (true, false) => format!("Updates first, then {name}"),
            (false, true) => format!("Your mods first, then {name}"),
            (false, false) => name.to_string(),
        };
        let muted = cx.theme().muted_foreground;
        let view = cx.entity();
        // Icon only while the order is the default; it names itself once
        // changed, so a different order is never a surprise.
        let is_default = icon_only || (first && !yours && (sort, asc) == (SortCol::Added, false));
        Button::new("sort")
            .small()
            .outline()
            .icon(Icon::new(IconName::ArrowUpDown).text_color(muted))
            .tooltip(format!("Sort: {order}"))
            .when(!is_default, |b| {
                b.child(h_flex().gap_1().child(div().text_color(muted).child("Sort:")).child(order.clone()).child(arrow(asc)))
            })
            .dropdown_caret(!is_default)
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.label("Sort by");
                for (col, label) in choices.clone() {
                    let v = view.clone();
                    let dir = (sort == col).then(|| sort_direction(col, asc));
                    menu = menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            h_flex()
                                .w_full()
                                .gap_4()
                                .child(div().when(dir.is_some(), |d| d.font_semibold()).child(label))
                                .child(div().flex_1())
                                .children(dir.map(|d| {
                                    h_flex()
                                        .gap_1()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(d)
                                        .child(arrow(asc))
                                }))
                        })
                        .checked(sort == col)
                        .on_click(move |_, _, cx| v.update(cx, |this, cx| this.set_sort(col, cx))),
                    );
                }
                let v = view.clone();
                menu = menu.separator().item(PopupMenuItem::new("Updates first").checked(first).on_click(move |_, _, cx| {
                    v.update(cx, |this, cx| {
                        this.updates_first = !first;
                        cx.notify();
                    })
                }));
                if has_pack {
                    let v = view.clone();
                    let on = yours;
                    menu = menu.item(PopupMenuItem::new("Your mods first").checked(on).on_click(move |_, _, cx| {
                        v.update(cx, |this, cx| {
                            this.yours_first = !on;
                            cx.notify();
                        })
                    }));
                }
                menu.label("Clicking a column header changes this too.")
            })
    }

    fn set_sort(&mut self, col: SortCol, cx: &mut Context<Self>) {
        self.sort = if self.sort.0 == col {
            (col, !self.sort.1)
        } else {
            // Dates read newest first; text reads A to Z.
            (col, col != SortCol::Added)
        };
        cx.notify();
    }

    // ---- rendering -----------------------------------------------------

    /// Jars in the mods folder that no entry tracks: the list the table shows,
    /// kept by `sync` (here or from a Hopper Server's panel). Not read from
    /// the folder here: this runs on every draw, and listing a big mods
    /// folder each frame made scrolling stutter.
    pub(crate) fn loose_count(&self) -> usize {
        self.loose.1.len()
    }

    fn toolbar(
        &self,
        inst: &Instance,
        updates: &Offers,
        hint: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // How far the bar has given way to a narrow page (BAR_FIT_MAX). The
        // slim table's smaller margins move the bar's room too.
        self.bar_fit.context(self.cols.slim as u64);
        let lv = self.bar_fit.level();
        // Less the ones just done (another copy of the same project still
        // counts: it replaces a different file).
        let mut pending = updates.clone();
        pending.retain(|u| !self.recent.get(&u.project_id).is_some_and(|r| r.from.eq_ignore_ascii_case(&u.from)));
        let updates = &pending;
        let of_class = || inst.addons.iter().filter(|a| in_class(a, self.class) && !hidden_copy(&self.table.extra, &a.file_name));
        // One row per file for packs: two copies of the same name (the
        // instance's and Paxi's) are one row, so they are one update here,
        // the same as in the header and the list.
        let mut row_files = HashSet::new();
        let shown_rows: Vec<&hopper::instances::Addon> = of_class()
            .filter(|a| self.class == cf::CLASS_MODS || row_files.insert(hopper::pack_where::row_key(&a.file_name)))
            .collect();
        let n_up = shown_rows.iter().filter(|a| updates.contains(a)).count();
        // Mods the pack ships with a newer file (a Hopper Server's only).
        let n_pack = shown_rows.iter().filter(|a| self.table.pack_ups.contains(a) && !self.recent.contains_key(&a.project_id)).count();
        let n_off = of_class().filter(|a| !self.row_on(a)).count();
        let n_added = of_class().filter(|a| !a.from_pack).count();
        // Packs filter by where they count; the rest by Updates / Disabled.
        let packs = self.where_mode();
        let n_group = |f: &dyn Fn(&hopper::pack_where::Group) -> bool| {
            of_class().filter(|a| f(&self.where_group(&a.file_name))).count()
        };
        use hopper::pack_where::Group as G;
        let n_arch = of_class().filter(|a| self.table.archived.contains(&a.project_id)).count();
        let mut rail: Vec<RailItem> = vec![RailItem::show(Show::All, "All", IconName::Layers, Some(of_class().count() + if self.class == cf::CLASS_MODS { self.loose_count() } else { 0 }))];
        if packs {
            let dp = self.class == cf::CLASS_DATAPACKS;
            rail.push(RailItem::show(
                Show::InGame,
                if dp { "In worlds" } else { "In game" },
                IconName::CircleCheck,
                Some(n_group(&|g| matches!(g, G::InGame | G::InWorlds))),
            ));
            rail.push(RailItem::show(Show::AlwaysOn, "Always on", IconName::Check, Some(n_group(&|g| matches!(g, G::Global(_))))));
            rail.push(RailItem::show(Show::Disabled, "Off", IconName::CircleOff, Some(n_off)));
            rail.push(RailItem::show(Show::Updates, "Updates", IconName::CircleArrowUp, Some(n_up)).badged());
        } else {
            rail.push(RailItem::show(Show::Updates, "Updates", IconName::CircleArrowUp, Some(n_up)).badged());
            // Apart from Updates: these update one at a time, never with
            // Update all, so they don't add to its count.
            if n_pack > 0 || self.show == Show::PackNewer {
                rail.push(RailItem::show(Show::PackNewer, "Newer than the pack ships", IconName::Package, Some(n_pack)));
            }
            rail.push(RailItem::show(Show::Disabled, "Disabled", IconName::CircleOff, Some(n_off)));
        }
        // Only offered when something here is archived (or is being viewed).
        if n_arch > 0 || self.show == Show::Archived {
            rail.push(RailItem::show(Show::Archived, "Archived", IconName::Archive, Some(n_arch)));
        }
        // Mods: Unknown, when there are any (or it is being viewed); Client-only
        // on server pages, where it says what a server can leave out.
        if self.class == cf::CLASS_MODS && !packs {
            let n_unknown = of_class().filter(|a| a.shown_project() == 0 && a.source.is_none()).count();
            if n_unknown > 0 || self.show == Show::Unknown {
                rail.push(RailItem::show(Show::Unknown, "Unknown", IconName::Info, Some(n_unknown)));
            }
            let n_client = of_class().filter(|a| hopper::modsides::side_of(a).is_some_and(|s| s.is("client"))).count();
            if self.server && (n_client > 0 || self.show == Show::ClientOnly) {
                rail.push(RailItem::show(Show::ClientOnly, "Client-only", IconName::Monitor, Some(n_client)));
            }
        }
        // Then the toggles, which combine with the pick.
        let mut first_toggle = true;
        let mut toggle = |kind: Rail, label: &'static str, icon: IconName, n: usize| {
            rail.push(RailItem { kind, label, icon, count: Some(n), badge: false, gap: first_toggle });
            first_toggle = false;
        };
        if inst.pack.is_some() && self.global_dir().is_none() {
            toggle(Rail::Added, "Your mods", IconName::Plus, n_added);
        }
        if let Some(n) = self.cfg_index.as_ref().filter(|_| self.class == cf::CLASS_MODS).map(|_| self.cfg_changed_keys().len()).filter(|n| *n > 0 || self.cfg_changed_only) {
            toggle(Rail::Cfg, "Config changed", IconName::Settings2, n);
        }
        // The last check's results stay up while a new check runs or after
        // one fails; the spinner or the error sits beside them.
        let (checking, error, listed) = self
            .store
            .read(cx)
            .updates(&inst.root)
            .map_or((false, None, false), |u| (u.checking, u.error.clone(), u.list.is_some()));
        // With results on screen the refresh icon spins instead, so nothing
        // moves; the caption shows only where the list says nothing yet.
        // GitHub told this PC to wait: a check can't ask it, so the GitHub mods
        // show what Hopper saw earlier, and "Up to date" would be a guess.
        let paused: Option<String> = hopper::sources::http::pause()
            .filter(|_| {
                crate::store::on_hopper_server(&inst.root).is_none()
                    && inst.addons.iter().any(|a| a.source.as_ref().is_some_and(|s| s.kind == hopper::sources::Kind::GitHub))
            })
            .map(|p| p.paused_note());
        let note: Option<AnyElement> = if checking && (!listed || updates.is_empty()) {
            Some(
                h_flex()
                    .gap_2()
                    // The refresh button beside it already spins.
                    .child(widgets::caption("Checking for updates", cx))
                    .into_any_element(),
            )
        } else if checking {
            None
        } else if let Some(e) = error.as_ref() {
            Some(
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .child(div().min_w_0().text_sm().text_color(cx.theme().danger).truncate().child(e.clone()))
                    .children(widgets::cf_key_fix("updates-cf-key", e))
                    // A key problem has its own fix; anything else may pass on a second try.
                    .when(!hopper::cf::key_rejected_text(e), |r| {
                        let root = inst.root.clone();
                        r.child(
                            Button::new("updates-retry")
                                .xsmall()
                                .outline()
                                .icon(IconName::RefreshCw)
                                .label("Retry")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.check_updates(&root, true);
                                        cx.notify();
                                    })
                                })),
                        )
                    })
                    .into_any_element(),
            )
        } else {
            paused.as_ref().map(|p| div().min_w_0().truncate().child(widgets::caption(p.clone(), cx)).into_any_element())
        };
        let quiet = checking || error.is_some() || paused.is_some();
        let result: Option<AnyElement> = match listed {
            true if updates.is_empty() => None,
            true => {
                let store = self.store.read(cx);
                // What isn't already updating or queued, one per row shown
                // (the same rows the header counts).
                let all: Vec<Update> = shown_rows
                    .iter()
                    .filter(|a| updates.contains(a))
                    .filter_map(|a| updates.get(a).cloned())
                    .filter(|u| store.update_state(&inst.root, u.project_id).is_none())
                    .collect();
                // The toolbar's one filled button: opens the review first.
                let n = all.len();
                Button::new("update-all")
                    .small()
                    .primary()
                    .icon(IconName::Download)
                    .label(if lv >= 3 { n.to_string() } else { format!("Update all ({n})") })
                    .loading(all.is_empty())
                    .tooltip(if n == 1 {
                        "Review 1 update, then update".to_string()
                    } else {
                        format!("Review {n} updates, then update")
                    })
                    .rounded_tr(px(0.))
                    .rounded_br(px(0.))
                    .on_click(cx.listener(move |this, _, window, cx| this.review_updates(all.clone(), window, cx)))
                    .into_any_element()
                    .into()
            }
            false => None,
        };
        // Past the icon rail: one button with a menu of the same choices.
        let rail_menu: Option<AnyElement> = (lv >= 7).then(|| {
            let view = cx.entity();
            let cur = rail.iter().find(|r| matches!(r.kind, Rail::Show(s) if s == self.show)).unwrap_or(&rail[0]);
            let (icon, tip) = (cur.icon, widgets::rail_tip(cur.label, cur.count));
            let entries: Vec<(Rail, &'static str, IconName, Option<usize>, bool, bool)> = rail
                .iter()
                .map(|r| {
                    let on = match r.kind {
                        Rail::Show(s) => s == self.show,
                        Rail::Added => self.added_only,
                        Rail::Cfg => self.cfg_changed_only,
                    };
                    (r.kind, r.label, r.icon, r.count, on, r.gap)
                })
                .collect();
            Button::new("show-menu")
                .small()
                .outline()
                .icon(icon)
                .dropdown_caret(true)
                .tooltip(format!("Showing: {tip}"))
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu;
                    for (kind, label, icon, count, on, gap) in entries.clone() {
                        if gap {
                            menu = menu.separator();
                        }
                        let v = view.clone();
                        menu = menu.item(PopupMenuItem::new(widgets::rail_tip(label, count)).icon(icon).checked(on).on_click(
                            move |_, _, cx| {
                                v.update(cx, |this, cx| {
                                    let (show, added, cfg) = kind.apply(this.show, this.added_only, this.cfg_changed_only);
                                    this.show = show;
                                    this.added_only = added;
                                    this.cfg_changed_only = cfg;
                                    cx.notify();
                                })
                            },
                        ));
                    }
                    menu
                })
                .into_any_element()
        });
        let rail_el = widgets::Segmented::new("show")
            .rail()
            .children(rail.iter().map(|r| {
                let on = match r.kind {
                    Rail::Show(_) => false,
                    Rail::Added => self.added_only,
                    Rail::Cfg => self.cfg_changed_only,
                };
                let item = widgets::SegItem::new()
                    .label(r.label)
                    .icon(r.icon)
                    .count(r.count)
                    .badge(r.badge)
                    .toggled(on);
                if r.gap { item.gap_before() } else { item }
            }))
            .selected_index(rail.iter().position(|r| matches!(r.kind, Rail::Show(s) if s == self.show)).unwrap_or(0))
            .on_click({
                let view = cx.entity();
                let kinds: Vec<Rail> = rail.iter().map(|r| r.kind).collect();
                move |ix, _, cx| {
                    let Some(kind) = kinds.get(*ix).copied() else { return };
                    view.update(cx, |this, cx| {
                        let (show, added, cfg) = kind.apply(this.show, this.added_only, this.cfg_changed_only);
                        this.show = show;
                        this.added_only = added;
                        this.cfg_changed_only = cfg;
                        cx.notify();
                    });
                }
            }).into_any_element();
        let rail_el = rail_menu.unwrap_or(rail_el);
        // Past the last level the bar wraps: the search box takes a line of
        // its own, whole, instead of being cut to "Searc" at the bar's end.
        let wrapped = lv >= BAR_FIT_MAX;
        let search_el = div()
            .map(|d| {
                if wrapped {
                    d.w_full().flex_none()
                } else {
                    d.flex_1().min_w(rems(match lv { 0..=4 => 12., 5 => 7., 6 | 7 => 4.5, _ => 3.5 })).max_w(rems(26.))
                }
            })
            .child(
                widgets::search_input(&self.search)
                    .small()
                    .prefix(Icon::new(IconName::Search).small())
                    .cleanable(true),
            )
            .into_any_element();
        let mut search_el = Some(search_el);
        let root = inst.root.clone();
        let key = widgets::fit_key([format!("{}{}{}{}{}", self.class, n_up, hint, (self.show == Show::All) as u8, n_pack).as_str()]);
        let bar = h_flex()
            .w_full()
            .map(|r| if lv >= 8 { r.gap_1p5() } else { r.gap_3() })
            .when(wrapped, |r| r.flex_wrap().gap_y_1p5())
            .child({
                // A click browses, as it always did. With mods from links on,
                // the arrow and a right-click offer the other way to add;
                // otherwise Browse is the only way, so there's no arrow.
                let links = self.links_menu(cx);
                // Browse installs into a Hopper Server through its mods route
                // only, so its data packs are added in its web UI for now.
                if self.remote && self.class == cf::CLASS_DATAPACKS {
                    div().into_any_element()
                } else if links {
                    let menu = self.add_menu(cx);
                    let m2 = menu.clone();
                    widgets::split_menu(
                        div().id("add-content-wrap").flex_none().context_menu(move |m, w, cx| m2(m, w, cx)).child(
                            widgets::split_lead(Button::new("add-content").small().outline().icon(IconName::Plus).map(|b| if lv >= 4 { b.tooltip("Add content") } else { b.label("Add content") }))
                                .on_click(cx.listener(|this, _, _, cx| this.add_content(cx))),
                        ),
                        "add-content-more",
                        gpui_kit::component::Size::Small,
                        "Other ways to add",
                        move |m, w, cx| menu(m, w, cx),
                    )
                    .into_any_element()
                } else {
                    Button::new("add-content")
                        .small()
                        .outline()
                        .icon(IconName::Plus)
                        .map(|b| if lv >= 4 { b.tooltip("Add content") } else { b.label("Add content") })
                        .on_click(cx.listener(|this, _, _, cx| this.add_content(cx)))
                        .into_any_element()
                }
            })
            // Jars nobody knows: follow their sources in one go.
            .when_some(
                (self.class == cf::CLASS_MODS && self.links_menu(cx))
                    .then(|| {
                        let inst = self.store.read(cx).instance(&inst.root)?;
                        let n = inst.addons.iter().filter(|a| a.shown_project() == 0 && a.source.is_none() && a.folder() == "mods").count()
                            + self.loose_count();
                        (n > 0).then_some(n)
                    })
                    .flatten(),
                |r, n| {
                    r.child(
                        Button::new("find-sources-bar")
                            .small()
                            .ghost()
                            .icon(IconName::Link)
                            .label(if lv >= 1 { n.to_string() } else { format!("Find sources ({n})") })
                            .tooltip(if n == 1 { "Find a source for 1 unknown mod".to_string() } else { format!("Find sources for {n} unknown mods") })
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(root) = this.root.clone() {
                                    crate::source_dialog::open_find(this.store.clone(), root, window, cx);
                                }
                            })),
                    )
                },
            )
            // Update all and its refresh sit by Add content. The note (checking,
            // errors) goes after them so they don't move.
            .child({
                // Update all and the check button are one split button; with
                // nothing to update the check button stands alone.
                let recheck_tip = if checking {
            "Checking for updates".to_string()
        } else {
            match self.store.read(cx).updates(&inst.root).and_then(|u| u.checked_ago()) {
                Some(ago) => format!("Check for updates · checked {ago}"),
                None => "Check for updates".to_string(),
            }
        };
                let recheck = Button::new("recheck")
                    .small()
                    .icon(IconName::RefreshCw)
                    .loading(checking)
                    .tooltip(recheck_tip)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.check_updates(&root, true);
                            cx.notify();
                        })
                    }));
                match result {
                    Some(lead) => h_flex()
                        .flex_none()
                        .child(lead)
                        .child(
                            recheck
                                .primary()
                                .border_l_1()
                                .border_color(cx.theme().background.opacity(0.35))
                                .rounded_tl(px(0.))
                                .rounded_bl(px(0.)),
                        )
                        .children(note)
                        .into_any_element(),
                    None => h_flex()
                        .flex_none()
                        .gap_2()
                        .child(match listed {
                            // Only the pack's own mods have newer files: not
                            // "Up to date", and a click lists them.
                            true if !quiet && lv < 2 && n_pack > 0 => {
                                let label = if lv == 0 {
                                    pack_mods_label(n_pack, self.store.read(cx).pack_newer(&inst.root))
                                } else {
                                    format!("Pack mods can update ({n_pack})")
                                };
                                Button::new("pack-newer")
                                    .small()
                                    .ghost()
                                    .icon(IconName::Package)
                                    .label(label)
                                    .tooltip("These mods come with the pack. Update one on its own from its row; the pack's players keep the pack's version.")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show = Show::PackNewer;
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            }
                            true if !quiet && lv < 2 => h_flex()
                                .gap_1p5()
                                .text_sm()
                                .text_color(cx.theme().success)
                                .child(Icon::new(IconName::CircleCheck).small())
                                .child("Up to date")
                                .into_any_element(),
                            _ => div().into_any_element(),
                        })
                        .child(recheck.ghost())
                        .children(note)
                        .into_any_element(),
                }
            })
            .child(div().w_px().h_5().flex_none().bg(cx.theme().border))
            .child(rail_el)
            .children(if wrapped { None } else { search_el.take() })
            .child(self.sort_button(inst.pack.is_some(), lv >= 2, cx))
            .when(hint && lv < 2, |r| r.child(self.collapse_hint(cx)))
            .when(!wrapped, |r| r.child(div().flex_1()))
            .when(self.class == cf::CLASS_MODS, |r| r.child(self.profiles_button(inst, lv >= 1, cx)))
            .children(search_el.take());
        // One line at any width: the bar gives way step by step (see
        // BAR_FIT_MAX) instead of wrapping under itself.
        div()
            .map(|d| if self.cols.slim { d.px(rems(SLIM_MARGIN)) } else { d.px_6() })
            .child(self.bar_fit.wrap("content-bar-fit", bar, BAR_FIT_MAX, key, cx.entity_id()))
    }

    /// "Collapse the list for more room": collapses the instance list, or
    /// goes for the session with its ×.
    fn collapse_hint(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        h_flex()
            .flex_none()
            .gap_0p5()
            .pl_2()
            .rounded(theme.radius)
            .bg(theme.primary.opacity(widgets::alpha::TINT))
            .child(
                Button::new("collapse-list")
                    .ghost()
                    .xsmall()
                    .icon(IconName::PanelLeftClose)
                    .label("Collapse the list for more room")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hint_gone = true;
                        cx.emit(AddonsEvent::CollapseList);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("collapse-hint-x")
                    .ghost()
                    .xsmall()
                    .icon(IconName::X)
                    .tooltip("Don't show this again")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hint_gone = true;
                        cx.notify();
                    })),
            )
    }

    fn bulk_bar(
        &self,
        inst: &Instance,
        updates: &Offers,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.selected.is_empty() {
            return None;
        }
        let files = self.picked_in_order();
        let ups: Vec<Update> = files
            .iter()
            .filter_map(|f| inst.addon_by_file(f))
            .filter_map(|a| updates.get(a).cloned())
            .collect();
        // Lock unless every picked mod is locked already.
        let all_locked = files
            .iter()
            .filter_map(|f| inst.addon_by_file(f))
            .all(|a| a.locked);
        // In a pack friends keep the same: keep the picked mods only on this
        // PC, or sync them again when every one is kept.
        let synced = self.store.read(cx).synced_with(&inst.root).is_some();
        // How far the bar has given way to a narrow list: icons only at 1,
        // the buttons folded into "More (N)" at 2 (`selection::bar_pinned`).
        let lv = crate::selection::level("bulk-bar");
        let all_kept = files.iter().filter_map(|f| inst.addon_by_file(f)).all(|a| hopper::onlyhere::is_kept(inst, a));
        let keep_btn = (synced || all_kept).then(|| {
            let f = files.clone();
            widgets::fit_label(
                Button::new("bulk-only-here").small().ghost().icon(if all_kept { IconName::RefreshCw } else { IconName::Monitor }),
                if all_kept { "Sync again" } else { "Only on this PC" },
                lv == 1,
            )
            .when(lv != 1, |b| {
                b.tooltip(if all_kept {
                    "Put them back the way friends have them"
                } else {
                    "Friends' changes skip them here, and yours stay here"
                })
            })
                .on_click(cx.listener(move |this, _, w, cx| {
                    if all_kept {
                        this.ask_sync_again(f.clone(), w, cx)
                    } else {
                        this.keep_only_here(f.clone(), w, cx);
                    }
                }))
                .into_any_element()
        });
        let (f1, f2, f3, f4, f5) = (files.clone(), files.clone(), files.clone(), files.clone(), files);
        let mut extra = vec![
            widgets::fit_label(Button::new("bulk-enable").small().ghost().icon(IconName::CircleCheck), "Enable", lv == 1)
                .on_click(cx.listener(move |this, _, w, cx| this.toggle(f1.clone(), true, w, cx)))
                .into_any_element(),
            widgets::fit_label(Button::new("bulk-disable").small().ghost().icon(IconName::CircleOff), "Disable", lv == 1)
                .on_click(cx.listener(move |this, _, w, cx| this.toggle(f2.clone(), false, w, cx)))
                .into_any_element(),
            widgets::fit_label(
                Button::new("bulk-lock").small().ghost().icon(if all_locked { IconName::LockOpen } else { IconName::Lock }),
                if all_locked { "Unlock" } else { "Lock" },
                lv == 1,
            )
            .when(lv != 1, |b| b.tooltip(if all_locked { "Allow updates again" } else { "Keep this version: updates are ignored" }))
                .on_click(cx.listener(move |this, _, w, cx| this.set_locks(f4.clone(), !all_locked, w, cx)))
                .into_any_element(),
        ];
        extra.extend(keep_btn);
        // The picked mods into another instance, each as the file made for it.
        // (Read from `self`: this view is being drawn, so it can't be read as an entity.)
        let has_other = self.store.read(cx).instances().iter().any(|i| i.root != inst.root && i.unreadable.is_none());
        if !self.remote && self.class != cf::CLASS_DATAPACKS && has_other {
            let (view, files) = (cx.entity(), f5);
            // The bar floats at the bottom, so the list opens above the button.
            // A stock dropdown's gap is smaller than the bar's own padding, which
            // left the list sitting on the bar's edge: this one keeps clear of it.
            let mut pop = Popover::new("bulk-elsewhere-pop")
                .anchor(Anchor::BottomLeft)
                .offset(px(BAR_MENU_GAP))
                .appearance(false)
                .overlay_closable(false)
                .open(self.bar_menu.is_some())
                .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
                    if !*open {
                        this.bar_menu = None;
                        cx.notify();
                        return;
                    }
                    if this.bar_menu.is_some() {
                        return;
                    }
                    // Built after this update ends: the list reads this view.
                    let (v, f) = (view.clone(), files.clone());
                    window.defer(cx, move |window, cx| {
                        let (v2, f2) = (v.clone(), f.clone());
                        let menu = PopupMenu::build(window, cx, move |m, window, cx| Self::elsewhere_list(m, &v2, &f2, window, cx));
                        menu.focus_handle(cx).focus(window, cx);
                        v.update(cx, |this, cx| {
                            // Picking a row (or Esc, or a click elsewhere) closes it.
                            cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
                                this.bar_menu = None;
                                cx.notify();
                            })
                            .detach();
                            this.bar_menu = Some(menu);
                            cx.notify();
                        });
                    });
                }))
                .trigger(
                    widgets::fit_label(
                        // The kit's caret is cut off a button with no label.
                        Button::new("bulk-elsewhere").small().ghost().icon(IconName::Download).dropdown_caret(lv != 1),
                        "Install in another instance",
                        lv == 1,
                    )
                    .when(lv != 1, |b| b.tooltip("Put the picked mods in another instance")),
                );
            if let Some(menu) = self.bar_menu.clone() {
                pop = pop.child(menu);
            }
            extra.push(pop.into_any_element());
        }
        // The filled button stays in the bar when the others fold away.
        let mut pinned: Vec<AnyElement> = Vec::new();
        if !ups.is_empty() {
            let n = ups.len();
            pinned.push(
                widgets::fit_label(Button::new("bulk-update").small().primary().icon(IconName::Download), &format!("Update {n}"), lv >= 2)
                    .on_click(cx.listener(move |this, _, window, cx| this.review_updates(ups.clone(), window, cx)))
                    .into_any_element(),
            );
        }
        let view = cx.entity();
        let remove: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)> = {
            let view = view.clone();
            Box::new(move |_, w, cx| view.update(cx, |this, cx| this.ask_remove(f3.clone(), w, cx)))
        };
        // Floats over the table, bottom centre, so the list doesn't jump.
        let bar = crate::selection::bar_pinned(
            "bulk-bar",
            self.selected.len(),
            extra,
            pinned,
            Some(("Remove".into(), remove)),
            move |_, _, cx| {
                view.update(cx, |this, cx| {
                    this.selected.clear();
                    cx.notify();
                })
            },
            cx,
        );
        Some(crate::selection::floating("bulk-bar", bar))
    }

    fn header(
        &self,
        rows: &[Row],
        inst: &Instance,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let files: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Addon(i) => inst.addons.get(*i).map(|a| a.file_name.clone()),
                _ => None,
            })
            .collect();
        let all = !files.is_empty() && files.iter().all(|f| self.selected.contains(f));
        let theme = cx.theme();
        let (sort, asc) = self.sort;
        let primary = theme.primary;
        // A movable header: drag it onto another to put it there.
        let movable = |c: Col, label: &'static str, el: Stateful<Div>| -> AnyElement {
            el.cursor_grab()
                .on_drag(ColDrag { col: c, label: label.into() }, |d, _, _, cx| cx.new(|_| d.clone()))
                .drag_over::<ColDrag>(move |s, _, _, _| s.border_l_2().border_color(primary))
                .on_drop(cx.listener(move |this, d: &ColDrag, _, cx| this.move_col(d.col, c, cx)))
                .into_any_element()
        };
        let head = |col: SortCol, label: &'static str, cell: Div| {
            let active = sort == col;
            cell.id(SharedString::from(format!("head-{label}"))).child(
                h_flex()
                    .id(label)
                    .clickable_roomy(cx)
                    .gap_1()
                    .hover(|s| s.text_color(theme.foreground))
                    .when(active, |r| r.text_color(theme.foreground))
                    .child(label)
                    .when(active, |r| {
                        r.child(
                            Icon::new(if asc {
                                IconName::ArrowUp
                            } else {
                                IconName::ArrowDown
                            })
                            .xsmall(),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_sort(col, cx))),
            )
        };
        let slim = self.cols.slim;
        h_flex()
            .map(|r| if slim { r.mx(rems(SLIM_MARGIN)) } else { r.mx_6() })
            .pl_3()
            .pr_2()
            .py_2()
            .map(|r| if slim { r.gap_1p5() } else { r.gap_3() })
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .font_medium()
            .text_color(theme.muted_foreground)
            .child(
                col_check().child(
                    Checkbox::new("select-all")
                        .checked(all)
                        .on_change(cx.listener(move |this, v: &bool, _, cx| {
                            if *v {
                                this.selected.extend(files.iter().cloned());
                            } else {
                                this.selected.clear();
                            }
                            cx.notify();
                        })),
                ),
            )
            .when(self.order_mode() && !self.where_mode(), |r| r.child(crate::datapacks::col_order()))
            .when(!slim, |r| r.child(div().w_10().flex_none()))
            // With no room for the word (a zoomed-in page) the header leaves
            // it out rather than show "Nar"; the Sort button still sorts by name.
            .child(if self.name_w < NAME_LABEL_MIN {
                self.name_cell().into_any_element()
            } else {
                head(SortCol::Name, "Name", self.name_cell()).into_any_element()
            })
            .when(self.show_action(), |r| r.child(col_action(self.compact)))
            .children(self.spacer())
            .children(in_col_order(&self.col_order, {
                let mut cells = Vec::new();
                if self.cols.author {
                    cells.push((Col::Author, movable(Col::Author, "Author", head(SortCol::Author, "Author", col_author()))));
                }
            // Data packs run on the server by nature, and packs with no
            // side say nothing: no Side column.
            if self.cols.side {
                cells.push((Col::Side, movable(Col::Side, "Side", head(SortCol::Env, "Side", col_env()).tooltip(|w, cx| {
                gpui_kit::component::tooltip::Tooltip::element(|_, cx| {
                    let muted = cx.theme().muted_foreground;
                    let line = |icon: IconName, text: &'static str| {
                        h_flex().gap_2().child(Icon::new(icon).small().text_color(muted)).child(text)
                    };
                    v_flex()
                        .gap_1()
                        .text_sm()
                        .child("Where the mod runs:")
                        .child(line(IconName::Monitor, "Client only: your game"))
                        .child(line(IconName::Server, "Server only"))
                        .child(line(IconName::ArrowLeftRight, "Client and server: both need it"))
                        .child(div().text_xs().text_color(muted).child("Hover a row's icon for more. Click to sort."))
                })
                .build(w, cx)
            }))));
            }
            let on = self.on_label();
            let tip = if on == "Enabled" {
                "Disabled keeps the file but the game doesn't load it (renamed to .disabled). Click to sort."
            } else {
                "Off keeps the file but the game doesn't load it (renamed to .disabled). Click to sort."
            };
            let tip = if self.where_mode() {
                "Where each pack is loaded: in game, always on through a loader, in worlds, or off. Click to sort."
            } else {
                tip
            };
            let on = if slim && on == "Enabled" { "On" } else { on };
            cells.push((Col::On, movable(Col::On, on, head(SortCol::Active, on, self.col_on()).tooltip(move |w, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx)
            }))));
            if self.cols.date {
                cells.push((Col::Added, movable(Col::Added, "Added", head(SortCol::Added, "Added", col_date()))));
            }
            cells
            }))
            .child(col_trash_s(self.cols.rm, slim).child({
                let v = cx.entity();
                Button::new("columns")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Columns3)
                    .tooltip("Columns · or right-click a header")
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, w, cx| columns_menu(&v, menu, w, cx))
            }))
            .context_menu({
                let v = cx.entity();
                move |menu, w, cx| columns_menu(&v, menu, w, cx)
            })
    }

    /// Moves column `c` to where `to` is.
    fn move_col(&mut self, c: Col, to: Col, cx: &mut Context<Self>) {
        if c == to {
            return;
        }
        let mut order = self.col_order.clone();
        let Some(from) = order.iter().position(|k| *k == c) else { return };
        order.remove(from);
        let at = order.iter().position(|k| *k == to).unwrap_or(order.len());
        // Dropped on a column to its right: after it; to its left: before it.
        let at = if at >= from { at + 1 } else { at };
        order.insert(at.min(order.len()), c);
        let keys: Vec<String> = order.iter().map(|k| k.key().to_string()).collect();
        self.store.update(cx, |s, cx| s.update_settings(|st| st.content_col_order = keys, cx));
        cx.notify();
    }

    fn set_col_hidden(&mut self, c: Col, hide: bool, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.update_settings(
                |st| {
                    st.content_hidden_cols.retain(|k| k != c.key());
                    if hide {
                        st.content_hidden_cols.push(c.key().to_string());
                    }
                },
                cx,
            )
        });
        cx.notify();
    }

    fn reset_cols(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.update_settings(
                |st| {
                    st.content_hidden_cols.clear();
                    st.content_col_order.clear();
                },
                cx,
            )
        });
        cx.notify();
    }

    fn set_server_column(&mut self, v: bool, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.update_settings(|st| st.mods_server_column = v, cx));
        self.marks = None;
        self.want_marks(cx);
        cx.notify();
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let _t = crate::frame_log::span("addons.rows");
        // The list builds row 0 twice a frame only to read its height, which
        // is the same for every row: an empty box that high is enough, and
        // spares two full rows (buttons, menus, cards) per frame.
        if self.measuring > 0 && range == (0..1) {
            self.measuring -= 1;
            return vec![div().h(rems(ROW_H)).into_any_element()];
        }
        self.measuring = 0;
        // Finding the pack's server guesses pairings over every instance:
        // once per frame, not once or twice per row.
        let paired = self.root.as_ref().and_then(|r| self.store.read(cx).server_of(r)).map(|s| (s.root.clone(), s.name.clone()));
        self.paired = paired;
        // All from the table built in `sync`: scrolling reads no files and
        // clones no instance, only these reference counts.
        self.ensure_rows();
        let Some(inst) = self.table.inst.clone() else {
            return Vec::new();
        };
        let updates = self.table.updates.clone();
        let rows = self.table.rows.clone();
        let active_rp = self.table.active_rp.clone();
        let active_shader = self.table.shader.as_ref().map(|s| s.to_lowercase());
        let now = hopper::time::parse_iso(&hopper::time::now_iso()).unwrap_or(0);
        // The ring is for the keys: a click or a moving mouse hands the row
        // back to its own selected look.
        let cursor = self.cursor.filter(|_| self.keys && self.focus.is_focused(window));
        let start = range.start.min(rows.len());
        // Icons on screen still downloading jump the queue: the tab asks for
        // all of them at once (`want_images`), in the instance's order, not
        // the list's.
        let waiting: Vec<String> = {
            let store = self.store.read(cx);
            rows[start..range.end.min(rows.len())]
                .iter()
                .filter_map(|r| match r {
                    Row::Addon(i) => inst.addons.get(*i),
                    _ => None,
                })
                .filter(|a| a.icon.starts_with("http") && store.image(&a.icon).is_none())
                .map(|a| a.icon.clone())
                .collect()
        };
        if !waiting.is_empty() {
            let store = self.store.clone();
            cx.defer(move |cx| store.update(cx, |s, _| waiting.iter().for_each(|u| s.want_image_now(u))));
        }
        rows[start..range.end.min(rows.len())]
            .iter()
            .enumerate()
            .map(|(k, row)| (start + k, row))
            .map(|(ix, row)| {
                let _t = crate::frame_log::span("addons.row");
                let el = self.render_row(row, &inst, &updates, &active_rp, &active_shader, now, cx);
                let pid = match row {
                    Row::Addon(i) => inst.addons.get(*i).map(|a| a.project_id),
                    _ => None,
                };
                let leaving = pid.is_some_and(|p| self.leaving.as_ref().is_some_and(|(_, ids)| ids.contains(&p)));
                let slide = pid.and_then(|p| {
                    let (g, _, room) = self.slide.as_ref()?;
                    Some((*g, p, *room.get(&p)?))
                });
                let el: AnyElement = if leaving {
                    widgets::fade_out(ElementId::Name(format!("leave-{}", pid.unwrap_or(0)).into()), el)
                } else if let Some((g, p, k)) = slide {
                    div()
                        .relative()
                        .child(el)
                        .with_animation(
                            ElementId::Name(format!("slide-{g}-{p}").into()),
                            Animation::new(SLIDE).with_easing(ease_out_quint()),
                            move |d, t| d.top(rems(ROW_H * k as f32 * (1.0 - t))),
                        )
                        .into_any_element()
                } else {
                    el
                };
                let row = div()
                    .relative()
                    .rounded(cx.theme().radius_lg)
                    // A click puts the keys on this row; with Ctrl it also
                    // picks or unpicks it, with Shift it picks every row
                    // from the last one clicked, like a file explorer.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            this.cursor = Some(ix);
                            this.keys = false;
                            window.focus(&this.focus, cx);
                            if e.modifiers.shift {
                                this.select_range(this.anchor.unwrap_or(ix), ix, e.modifiers.control);
                                cx.notify();
                            } else {
                                this.anchor = Some(ix);
                                if e.modifiers.control {
                                    this.toggle_row(ix);
                                    cx.notify();
                                }
                            }
                        }),
                    )
                    .child(el);
                // The keys' row: the theme's focus ring, which doesn't move it.
                widgets::focus_ring(row, cursor == Some(ix), cx).into_any_element()
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &mut self,
        row: &Row,
        inst: &Instance,
        updates: &Offers,
        active_rp: &HashSet<String>,
        active_shader: &Option<String>,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match row {
                Row::Addon(i) => {
                    let a = &inst.addons[*i];
                    let f = a.file_name.to_lowercase();
                    // Order groups and the shader choice say it already.
                    let plain = !self.order_mode() && self.class != cf::CLASS_SHADERS;
                    let in_use = plain && active_rp.contains(&f)
                        || active_shader
                            .as_ref()
                            .is_some_and(|s| *s == f || *s == f.trim_end_matches(".zip"));
                    let new = hopper::time::parse_iso(&a.date_added)
                        .is_some_and(|t| now - t < 3 * 86_400);
                    let flags = Flags {
                        added: inst.pack.is_some() && !a.from_pack,
                        in_use,
                        new,
                        rank: self.table.rank.get(i).copied(),
                    };
                    self.addon_row(a, updates.get(a).or_else(|| self.table.pack_ups.get(a)), flags, cx)
                }
                Row::Section(title, hint) => self.section_row(title, hint, cx),
                Row::Group(g, n) => self.group_row(g, *n, cx),
                Row::ShaderOff => self.shader_off_row(cx),
                Row::Copies(n, shown, at) => h_flex()
                    .h(rems(ROW_H))
                    .w_full()
                    .px_3()
                    .gap_3()
                    .child(widgets::caption(
                        format!(
                            "{n} pack{} also in {at}, which loads {} into every world",
                            if *n == 1 { "" } else { "s" },
                            if *n == 1 { "it" } else { "them" }
                        ),
                        cx,
                    ))
                    .child(
                        Button::new("show-copies")
                            .small()
                            .ghost()
                            .icon(if *shown { IconName::ChevronUp } else { IconName::ChevronDown })
                            .label(if *shown { "Hide" } else { "Show" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_copies = !this.show_copies;
                                this.ensure_rows();
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
                Row::LooseHeader(n) => h_flex()
                    .h(rems(ROW_H))
                    .w_full()
                    .px_3()
                    .gap_3()
                    .child(widgets::caption(
                        if *n == 1 { "1 mod not from CurseForge".to_string() } else { format!("{n} mods not from CurseForge") },
                        cx,
                    ))
                    .child(
                        Button::new("identify")
                            .small()
                            .outline()
                            .icon(IconName::ScanSearch)
                            .label("Identify on CurseForge")
                            .tooltip("Match them by fingerprint, like CurseForge's scan")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(r) = &this.root {
                                    this.store.read(cx).identify(r);
                                }
                            })),
                    )
                    .when(self.store.read(cx).settings().allow_sources, |r| {
                        r.child(
                            Button::new("find-sources")
                                .small()
                                .ghost()
                                .icon(IconName::Link)
                                .label("Find their sources")
                                .tooltip("Jars that link to their GitHub repo can follow it for updates")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(root) = this.root.clone() {
                                        crate::source_dialog::open_find(this.store.clone(), root, window, cx);
                                    }
                                })),
                        )
                    })
                    .into_any_element(),
                Row::Loose(name) => {
                    let file = name.clone();
                    let menu = self.loose_menu(name, cx);
                    let menu2 = menu.clone();
                    let problem = self.problem_marker(name, cx);
                    h_flex()
                        .id(ElementId::Name(format!("loose:{name}").into()))
                        .h(rems(ROW_H))
                        .w_full()
                        .pl_3()
                        .pr_2()
                        .gap_3()
                        .rounded(cx.theme().radius)
                        .hover(|s| widgets::row_hover(s, cx))
                        .context_menu(move |m, w, cx| menu(m, w, cx))
                        .child(col_check())
                        .child({
                            // Its own logo, else its GitHub owner's (read when listed).
                            let url = self.loose_icon(name);
                            let still = url.as_deref().and_then(|u| self.store.read(cx).image(u)).map(Path::to_path_buf);
                            crate::logos::thumb(&self.logos, url.as_deref(), still.as_deref(), rems(2.5), cx)
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .italic()
                                .truncate()
                                .child(name.clone()),
                        )
                        .children(problem)
                        .when(self.class == cf::CLASS_MODS && self.store.read(cx).settings().allow_sources, |r| {
                            let f = name.trim_end_matches(".disabled").to_string();
                            r.child(
                                Button::new(ElementId::Name(format!("src-loose:{name}").into()))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Link)
                                    .label("Add a source to get updates")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(root) = this.root.clone() {
                                            let n = hopper::scan::strip_version_suffix(&f);
                                            crate::source_dialog::open_follow(this.store.clone(), root, f.clone(), n, String::new(), window, cx);
                                        }
                                    })),
                            )
                        })
                        // The columns of the header, empty, so Remove sits
                        // under its own header like on the tracked rows.
                        .when(self.show_action(), |r| r.child(col_action(self.compact)))
                        .children(self.spacer())
                        .children(in_col_order(&self.col_order, {
                            let dash = |c: Div| c.text_sm().text_color(cx.theme().muted_foreground).child("—").into_any_element();
                            let mut cells: Vec<(Col, AnyElement)> = Vec::new();
                            if self.cols.author {
                                cells.push((Col::Author, dash(col_author())));
                            }
                            if self.cols.side {
                                cells.push((Col::Side, col_env().into_any_element()));
                            }
                            cells.push((Col::On, self.col_on().into_any_element()));
                            if self.cols.date {
                                cells.push((Col::Added, dash(col_date())));
                            }
                            cells
                        }))
                        .child(col_trash_s(self.cols.rm, self.cols.slim).child(if self.cols.rm {
                            Button::new(ElementId::Name(format!("rm-loose:{name}").into()))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Trash)
                                .tooltip("Remove (undo from History)")
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.ask_remove(vec![file.clone()], w, cx)
                                }))
                                .into_any_element()
                        } else {
                            // No room for Remove: the ⋯ menu has it, as
                            // on the other rows.
                            Button::new(ElementId::Name(format!("more-loose:{name}").into()))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Ellipsis)
                                .tooltip("More")
                                .dropdown_menu_with_anchor(Anchor::TopRight, move |m, w, cx| menu2(m, w, cx))
                                .into_any_element()
                        }))
                        .into_any_element()
                }
            }
    }

    /// A jar Hopper doesn't track: its right-click menu. Following a source
    /// is offered whether or not mods from links are on yet (choosing it
    /// asks to turn them on).
    fn loose_menu(&self, name: &str, cx: &mut Context<Self>) -> Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu> {
        let view = cx.entity();
        let file = name.to_string();
        let mods = self.class == cf::CLASS_MODS && self.global_dir().is_none();
        let dir = self
            .global_dir()
            .or_else(|| self.own_dir())
            .or_else(|| self.root.as_ref().map(|r| r.join(hopper::instances::folder_for_class(self.class))));
        // A loose jar is the usual jar on no mod site: it can be sent to a
        // group like a tracked one (design/local-jar-sharing.md).
        let jar_ctx = (mods && !self.remote && file.to_ascii_lowercase().ends_with(".jar")).then(|| self.root.clone().map(|r| (self.store.clone(), r))).flatten();
        Rc::new(move |menu, _, cx| {
            let (v1, v2, f1, f2) = (view.clone(), view.clone(), file.clone(), file.clone());
            let dir = dir.clone();
            let (jar_item, jar_off) = match &jar_ctx {
                Some((store, root)) => {
                    let s = store.read(cx);
                    let a = hopper::instances::Addon { file_name: file.clone(), enabled: true, ..Default::default() };
                    let off = s.jar_unavailable(&a);
                    let item = s.jar_can_share(&a).then(|| {
                        let label = match (s.jar_shared_with(&a).is_empty(), s.jar_groups().as_slice()) {
                            (false, _) => "Sharing with friends…".to_string(),
                            (true, [g]) => format!("Share with {}", g.name),
                            (true, _) => "Share with friends…".to_string(),
                        };
                        (store.clone(), root.clone(), label)
                    });
                    (item, off)
                }
                None => (None, None),
            };
            let f_share = file.clone();
            menu.when_some(jar_item, |m, (store, root, label)| {
                m.item(PopupMenuItem::new(label).icon(IconName::Share2).on_click(move |_, window, cx| {
                    crate::jar_share_ui::open_share(store.clone(), root.clone(), f_share.clone(), window, cx)
                }))
                .separator()
            })
            .when_some(jar_off, |m, why| m.item(PopupMenuItem::new(why).icon(IconName::Share2).disabled(true)).separator())
            .when(mods, |m| {
                m.item(PopupMenuItem::new("Follow a source…").icon(IconName::Link).on_click(move |_, window, cx| {
                    let (store, root) = {
                        let this = v1.read(cx);
                        (this.store.clone(), this.root.clone())
                    };
                    if let Some(root) = root {
                        let f = f1.trim_end_matches(".disabled").to_string();
                        let n = hopper::scan::strip_version_suffix(&f);
                        crate::source_dialog::open_follow(store, root, f, n, String::new(), window, cx);
                    }
                }))
                .separator()
            })
            .when_some(dir, |m, dir| {
                let f = file.clone();
                m.item(
                    PopupMenuItem::new("Show in folder")
                        .icon(IconName::FolderOpen)
                        .on_click(move |_, _, _| crate::store::reveal_path(&Self::global_path(&dir, &f))),
                )
            })
            .separator()
            .item(
                PopupMenuItem::new("Remove")
                    .icon(IconName::Trash)
                    .on_click(move |_, window, cx| v2.update(cx, |this, cx| this.ask_remove(vec![f2.clone()], window, cx))),
            )
        })
    }

    /// The file of row `ix`, when it's an addon or loose jar.
    fn row_file(&self, ix: usize) -> Option<String> {
        let inst = self.table.inst.as_ref()?;
        match self.table.rows.get(ix)? {
            Row::Addon(i) => Some(inst.addons.get(*i)?.file_name.clone()),
            Row::Loose(name) => Some(name.clone()),
            Row::LooseHeader(_) | Row::Section(..) | Row::ShaderOff | Row::Copies(..) | Row::Group(..) => None,
        }
    }

    /// The row showing `file`.
    fn row_ix_of(&self, file: &str) -> Option<usize> {
        (0..self.table.rows.len()).find(|&ix| self.row_file(ix).as_deref() == Some(file))
    }

    /// A tick box pressed: Shift ticks the rows from the last pressed box,
    /// else a drag starts (ticking, or unticking from a ticked box).
    fn pick_down(&mut self, file: &str, shift: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.row_ix_of(file) else { return };
        match self.pick_anchor.or(self.cursor).filter(|_| shift) {
            Some(a) => {
                self.select_range(a, ix, true);
                self.pick.drag = None;
            }
            None => {
                let p = DragPick::new(ix, !self.selected.contains(file), self.selected.clone());
                self.selected = p.apply(|i| self.row_file(i));
                drag_pick::start(self, p, cx);
            }
        }
        self.pick_anchor = Some(ix);
        cx.notify();
    }

    /// A switch or Update button pressed: a drag across rows may follow.
    /// `on` is what a switch drag sets.
    fn sweep_down(&mut self, file: &str, kind: Sweep, on: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.row_ix_of(file) else { return };
        self.swept.clear();
        drag_pick::start(self, DragPick::sweep(ix, kind, on), cx);
    }

    /// Row `ix`'s file and whether it's on, when it has an on/off switch
    /// (shaders are a choice instead).
    fn row_switch(&self, ix: usize) -> Option<(String, bool)> {
        if self.class == cf::CLASS_SHADERS {
            return None;
        }
        let inst = self.table.inst.as_ref()?;
        let Row::Addon(i) = self.table.rows.get(ix)? else { return None };
        let a = inst.addons.get(*i)?;
        Some((a.file_name.clone(), self.row_on(a)))
    }

    /// A row whose file isn't the instance's tracked one: a global folder's
    /// pack, an untracked one, or one only Paxi or a world holds. Its update
    /// runs in place, apart from the instance's update job.
    pub(crate) fn copy_elsewhere(&self, a: &Addon) -> bool {
        self.global_dir().is_some() || self.is_loose(&a.file_name) || self.rep_dir(&a.file_name).is_some()
    }

    /// Row `ix`'s update, when its Update button would run now.
    fn row_update(&self, ix: usize, cx: &App) -> Option<(String, Update)> {
        let inst = self.table.inst.as_ref()?;
        let Row::Addon(i) = self.table.rows.get(ix)? else { return None };
        let a = inst.addons.get(*i)?;
        let u = self.table.updates.get(a)?;
        if self.just_updated(a, !self.copy_elsewhere(a)) {
            return None;
        }
        // Locked out, or it would stop another mod loading: only on purpose.
        if !a.locked_version.is_empty() && a.locked_version == u.file.file_name {
            return None;
        }
        let store = self.store.read(cx);
        if let Some(r) = &self.root {
            if !store.update_breaks(r, a.project_id).is_empty() || store.update_needs(r, a.project_id, &u.file.file_name).is_some() {
                return None;
            }
            let busy = store.update_state(r, a.project_id).is_some();
            let from_web = a.project_id != 0 && store.pending(r).iter().any(|p| p.project_id == a.project_id);
            if busy || from_web {
                return None;
            }
        }
        Some((a.file_name.clone(), u.clone()))
    }

    /// Picks row `ix`, or unpicks it if picked (Ctrl+click).
    fn toggle_row(&mut self, ix: usize) {
        if let Some(f) = self.row_file(ix)
            && !self.selected.remove(&f)
        {
            self.selected.insert(f);
        }
    }

    /// Picks rows `a` to `b` (Shift+click); without `add` (Ctrl) the rows
    /// picked before are let go first.
    fn select_range(&mut self, a: usize, b: usize, add: bool) {
        if !add {
            self.selected.clear();
        }
        for ix in a.min(b)..=a.max(b) {
            if let Some(f) = self.row_file(ix) {
                self.selected.insert(f);
            }
        }
    }

    /// Moves the key cursor to `ix` (clamped) and scrolls it into view.
    fn move_cursor(&mut self, ix: isize, cx: &mut Context<Self>) {
        let n = self.row_count(cx);
        if n == 0 {
            return;
        }
        let ix = ix.clamp(0, n as isize - 1) as usize;
        self.cursor = Some(ix);
        // Shift+arrows stretch from where the keys are now, as in Explorer.
        self.anchor = Some(ix);
        self.keys = true;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Shift+Up / Down: the picks become the rows from the anchor to the
    /// row the cursor moves to (selection.rs's `step`).
    fn stretch(&mut self, step: isize, cx: &mut Context<Self>) {
        let n = self.row_count(cx);
        if n == 0 {
            return;
        }
        let next = match self.cursor {
            Some(c) => (c as isize + step).clamp(0, n as isize - 1) as usize,
            None if step < 0 => n - 1,
            None => 0,
        };
        let from = self.anchor.or(self.cursor).unwrap_or(next);
        self.select_range(from, next, false);
        self.anchor = Some(from);
        self.cursor = Some(next);
        self.keys = true;
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Ctrl+A: every row the filter shows.
    fn pick_all(&mut self, cx: &mut Context<Self>) {
        let n = self.row_count(cx);
        self.selected = (0..n).filter_map(|ix| self.row_file(ix)).collect();
        cx.notify();
    }

    /// The picked files in the order the table shows them (any the filter
    /// hides now at the end: they're still picked).
    fn picked_in_order(&self) -> Vec<String> {
        let mut out: Vec<String> = (0..self.table.rows.len())
            .filter_map(|ix| self.row_file(ix))
            .filter(|f| self.selected.contains(f))
            .collect();
        let shown: HashSet<String> = out.iter().cloned().collect();
        let mut rest: Vec<String> = self.selected.iter().filter(|f| !shown.contains(*f)).cloned().collect();
        rest.sort();
        out.extend(rest);
        out
    }

    /// Delete: the picked rows, else the keys' row, go through the usual
    /// Remove question (backups with Undo, or Recently deleted).
    fn on_remove_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_rows();
        let files = if self.selected.is_empty() {
            self.cursor.and_then(|ix| self.row_file(ix)).into_iter().collect()
        } else {
            self.picked_in_order()
        };
        if files.is_empty() {
            cx.propagate();
            return;
        }
        self.ask_remove(files, window, cx);
    }

    fn row_count(&mut self, _: &mut Context<Self>) -> usize {
        self.ensure_rows();
        self.table.rows.len()
    }

    fn cursor_row(&mut self, _: &mut Context<Self>) -> Option<(Rc<Instance>, Row)> {
        let ix = self.cursor?;
        self.ensure_rows();
        let inst = self.table.inst.clone()?;
        let row = self.table.rows.get(ix)?.clone();
        Some((inst, row))
    }

    fn on_row_key(&mut self, step: isize, cx: &mut Context<Self>) {
        let at = self.cursor.map_or(-1, |c| c as isize);
        self.move_cursor(at + step, cx);
    }

    fn on_toggle(&mut self, _: &RowToggle, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((inst, Row::Addon(i))) = self.cursor_row(cx) {
            let a = &inst.addons[i];
            self.toggle(vec![a.file_name.clone()], !self.row_on(a), window, cx);
        }
    }

    fn on_open(&mut self, _: &RowOpen, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((inst, Row::Addon(i))) = self.cursor_row(cx) {
            let pid = inst.addons[i].project_id;
            if pid != 0 {
                let root = inst.root.clone();
                self.peek
                    .update(cx, |p, cx| p.peek_project(root, Some(pid), cx));
            }
        }
    }

    fn addon_row(
        &self,
        a: &Addon,
        update: Option<&Update>,
        flags: Flags,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let old_copy = self.old_copy_chip(a, cx);
        let problem = self.problem_marker(&a.file_name, cx);
        // Packs in one list: the grip in the row's padding (their place is a
        // chip by the name). Resource packs in game order: grip, place, ↑↓.
        let grip = self.where_mode().then(|| self.where_grip(&a.file_name, &a.name, cx));
        let order_cell = (!self.where_mode() && self.order_mode()).then(|| self.order_cell(&a.file_name, &a.name, flags.rank, cx));
        let order_menu = if self.where_mode() { self.where_order_menu(&a.file_name, cx) } else { None };
        // Packs: copies, the modpack's own, its worlds.
        let where_chips = if self.where_mode() { self.where_chips(&a.file_name, cx) } else { Vec::new() };
        let pill = self.where_mode().then(|| self.where_pill(&a.file_name, cx));
        let shader_on = self.class == cf::CLASS_SHADERS && self.is_active_shader(&a.file_name);
        // Iris and Oculus run one pack: a choice, not switches.
        let shader_radio = (self.class == cf::CLASS_SHADERS).then(|| {
            let id = ElementId::Name(format!("use:{}", a.file_name).into());
            self.shader_radio(id, Some(a.file_name.clone()), shader_on, cx)
        });
        let store = self.store.read(cx);
        let theme = cx.theme();
        // A global folder's pack, or one the instance doesn't track.
        let global = self.copy_elsewhere(a);
        // `Some(true)` downloading now, `Some(false)` queued. The instance's
        // update job: a copy elsewhere of the same project isn't in it.
        let updating = self.root.as_ref().filter(|_| !global).and_then(|r| store.update_state(r, a.project_id));
        // Its new file is with the download window (the author allows
        // downloads from CurseForge's website only).
        let from_web = a.project_id != 0
            && self.root.as_ref().is_some_and(|r| store.pending(r).iter().any(|p| p.project_id == a.project_id));
        // A Paxi pack no site knows shows its own pack.png.
        let icon = store.image(&a.icon).map(Path::to_path_buf).or_else(|| {
            (global && !a.icon.starts_with("http")).then(|| PathBuf::from(&a.icon)).filter(|p| p.is_file())
        });
        let file = a.file_name.clone();
        // The row whose project page is open beside the table is marked like a
        // picked one, found by project so a re-sort keeps it on the right row.
        let peeked = a.shown_project() != 0 && self.peek.read(cx).selected_id() == Some(a.shown_project());
        let picked = self.selected.contains(&file);
        // Resource packs of the instance: on is "used in game".
        let on = self.row_on(a);
        let dim = !on;
        let id = |p: &str| ElementId::Name(format!("{p}:{file}").into());
        let (f_sel, f_on, f_rm, f_menu) = (file.clone(), file.clone(), file.clone(), file.clone());
        let also = self.table.also.get(&a.file_name.trim_end_matches(".disabled").to_lowercase()).cloned();

        // The Server column: this mod's state on the paired server.
        let mark = self
            .marks
            .as_ref()
            .and_then(|(_, _, m)| m.get(&a.file_name.to_lowercase()))
            .map(|e| {
                use hopper::model::DiffStatus::*;
                // A mod on the Never sync list says so, not a state syncing ignores.
                if hopper::rigsync::is_hidden(e, &self.store.read(cx).settings().sync_blacklist) {
                    return (theme.muted_foreground, SharedString::from("Server: on your Never sync list, left out of syncing"));
                }
                let (color, text) = match (e.status, &e.skip_reason) {
                    _ if hopper::rigsync::is_off_here(e) => (theme.warning, "Turned off here, still on".to_string()),
                    (Same, _) => (theme.success, "On the server".to_string()),
                    (ClientNewer, _) => (theme.info, "The server has an older version".to_string()),
                    (ServerNewer, _) => (theme.warning, "The server has a newer version".to_string()),
                    (OnlyClient, Some(r)) => (theme.muted_foreground, format!("Kept off the server: {r}")),
                    (OnlyClient, None) => (theme.primary, "Not on the server yet".to_string()),
                    _ => (theme.muted_foreground, String::new()),
                };
                (color, SharedString::from(format!("Server: {text}")))
            });
        let resolved = hopper::modsides::side_of(a);
        let side = crate::side_card::side_of(resolved.as_ref());
        let side_known = side.is_some();
        let side = side.map_or(crate::side_card::SIDE_UNKNOWN.0, |s| s.0);
        // The Side cell, in its column or (narrow) by the name.
        let side_el = (self.cols.side || self.cols.side_inline).then(|| {
            let card = self.side_card(a, cx);
            let theme = cx.theme();
            crate::side_card::wrap(
                id("side-card"),
                h_flex()
                    .id(id("side"))
                    .flex_none()
                    .gap_1()
                    .px_1()
                    .py_0p5()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .hover(|s| widgets::row_hover(s, cx))
                    .child(
                        // A fixed slot, so the server dot lines up on every row.
                        div()
                            .size_4()
                            .flex_none()
                            .text_color(if side_known { theme.muted_foreground } else { theme.muted_foreground.opacity(0.75) })
                            .child(Icon::new(side).small()),
                    )
                    .when_some(mark, |c, (color, _)| {
                        c.child(div().size_2().rounded_full().bg(color))
                    }),
                card,
            )
        });
        let (side_inline, side_col) = if self.cols.side_inline { (side_el, None) } else { (None, side_el) };
        // The Author column gone: the name's tooltip says it.
        let by = (!self.cols.author && !a.author.is_empty()).then(|| format!("by {}", a.author));

        // The offered file locked out (the user keeps this version), and
        // the mods the update would stop loading.
        let vlocked = update.is_some_and(|u| !a.locked_version.is_empty() && a.locked_version == u.file.file_name);
        let breaks: Vec<(String, String)> = match (&self.root, update) {
            (Some(r), Some(_)) => store.update_breaks(r, a.project_id).to_vec(),
            _ => Vec::new(),
        };
        // Reverted because its newer versions need a newer mod: what they need.
        let needs: Option<String> = match (&self.root, update) {
            (Some(r), Some(u)) => store.update_needs(r, a.project_id, &u.file.file_name).map(str::to_string),
            _ => None,
        };
        // "breaks" / "needs" / Lock chips share the tag line: categories
        // fold into "+n" so it isn't clipped off.
        let lock_line = update.is_some() && (vlocked || !breaks.is_empty() || needs.is_some());
        // A group pack kept both ways: who changed this mod last.
        let changed_by = self.root.as_ref().and_then(|r| store.group_mark(r, a));
        // The lock icon says who locked it, when a group member did.
        let lock_tip: SharedString = match self.root.as_ref().and_then(|r| store.group_lock_mark(r, a)) {
            Some(who) => format!("{who}. Updates ignored. Right-click to allow them.").into(),
            None => "Updates ignored. Right-click to allow them.".into(),
        };
        // Kept only on this PC; and in a pack friends keep the same, the
        // row menu offers to keep it (or sync it again).
        let kept = !global && self.root.as_ref().and_then(|r| store.instance(r)).is_some_and(|i| hopper::onlyhere::is_kept(i, a));
        let keep_menu = (!global && (kept || self.root.as_ref().is_some_and(|r| store.synced_with(r).is_some()))).then_some(kept);
        let tags = widgets::mod_tags(
            widgets::ModTags {
                key: &file,
                // Shaders say "Active" instead.
                in_use: flags.in_use && self.class != cf::CLASS_SHADERS,
                // One marker: "Your mod" says it's new to the pack already.
                new: flags.new && !flags.added,
                added: flags.added,
                yours: match self.class {
                    cf::CLASS_RESOURCE_PACKS | cf::CLASS_DATAPACKS => "Your pack",
                    cf::CLASS_SHADERS => "Your shader",
                    _ => "Your mod",
                },
                checking: a.checking,
                changed_by: changed_by.as_deref(),
                only_here: kept,
                env: resolved.as_ref().map_or("", |s| s.side.as_str()),
                env_from: resolved.as_ref().map(|s| s.from),
                // Narrow, the categories give the version chip room.
                categories: if self.compact { &[] } else { store.categories(a) },
                modrinth: !a.mr_project.is_empty(),
                // Packs say which site named them; mods keep the quiet default.
                curseforge: a.is_pack_class() && a.on_curseforge(),
                crashed: self.crashed.get(&a.file_name.trim_end_matches(".disabled").to_lowercase()).map(String::as_str),
                // One category fewer next to who changed it.
                max_categories: if lock_line { Some(0) } else { (changed_by.is_some() || kept).then_some(1) },
                source: a.source.as_ref().map(|s| s.kind.label()),
                source_changed: update.is_some_and(|u| u.file.source.as_ref().is_some_and(|s| s.changed)),
                // The name column less its right padding, the gap and the
                // version chip beside the tags (at most 16 rem wide).
                room: Some(self.name_w - 1.0 - 0.5 - {
                    let est = match update.map(|u| u.versions()) {
                        Some((old, new)) => widgets::chip_w(&old) + widgets::chip_w(&new) + 0.5,
                        None => widgets::chip_w(&hopper::scan::short_version(&a.file_name)),
                    };
                    est.min(16.)
                }),
            },
            cx,
        );
        let name_line = h_flex()
            .gap_1p5()
            .child({
                // A pack's own override jar has no project but shows as the
                // pack's entry for the mod: same icon, same peek.
                let pid = a.shown_project();
                let tip: Option<SharedString> = match (by, pid != 0) {
                    (Some(by), true) => Some(format!("{by}
Details").into()),
                    (Some(by), false) => Some(by.into()),
                    (None, true) => Some("Details".into()),
                    (None, false) => None,
                };
                div()
                    .id(id("name"))
                    .min_w_0()
                    .text_sm()
                    .font_medium()
                    .truncate()
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                    })
                    .when(pid != 0, |d| {
                        d.clickable_roomy(cx)
                            .hover(|s| s.text_color(crate::theme::ink(theme.primary)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_peek(pid, cx);
                            }))
                    })
                    .child(a.name.clone())
            })
            .children(side_inline)
            .when(shader_on, |r| r.child(widgets::chip(theme.success).child("Active")))
            .children(where_chips)
            .when_some(also, |r, also| {
                r.child(
                    div()
                        .id(id("also"))
                        .flex_none()
                        .child(widgets::chip(theme.primary).child(format!("Also in: {also}")))
                        .tooltip(|w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("The same file is in these places too").build(w, cx)
                        }),
                )
            })
            .when(a.locked, |r| {
                r.child(
                    div()
                        .id(id("locked"))
                        .text_color(theme.muted_foreground)
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(lock_tip.clone()).build(w, cx))
                        .child(Icon::new(IconName::Lock).xsmall()),
                )
            });

        // An unknown jar: a quiet way to follow its source. A source that
        // came with a pack or sync: a way to turn its updates on (on a
        // Hopper Server, whether the panel trusts it).
        let src_prompt: Option<(SharedString, Option<hopper::sources::ModSource>)> =
            if self.class != cf::CLASS_MODS || global || !store.settings().allow_sources {
                None
            } else if a.project_id == 0 && a.source.is_none() && a.shown_as == 0 {
                // Not for the pack's own override jar: the pack updates it.
                Some(("Add a source to get updates".into(), None))
            } else {
                a.source
                    .as_ref()
                    .filter(|s| self.root.as_deref().is_some_and(|r| !crate::source_dialog::trusted(r, &a.file_name, s)))
                    .map(|s| (format!("Turn on updates from {}", s.publisher).into(), Some(s.clone())))
            };
        let name_line = name_line.when_some(src_prompt, |r, (label, src)| {
            let (f, n) = (a.file_name.clone(), a.name.clone());
            r.child(
                Button::new(id("src-prompt"))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Link)
                    .label(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let Some(root) = this.root.clone() else { return };
                        let store = this.store.clone();
                        match &src {
                            Some(s) => crate::source_dialog::confirm_trust(store, root, f.clone(), s.clone(), window, cx),
                            None => crate::source_dialog::open_follow(store, root, f.clone(), n.clone(), String::new(), window, cx),
                        }
                    })),
            )
        });
        // Updated: this row's own file changed, not another copy's.
        let done = self.just_updated(a, !global);
        let breaking = (!breaks.is_empty() || needs.is_some()) && !vlocked;
        // A newer file of a mod the pack ships (a Hopper Server's): its own
        // Update only, after a confirm.
        let pack_only = update.is_some() && !self.table.updates.contains(a) && self.table.pack_ups.contains(a);
        // "Update for me only": a plain update of a mod in a pack kept the
        // same as friends, one not already kept here (that stays here as it
        // is). Locked, breaking, held and website-only ones keep their own
        // steps and don't offer it.
        let for_me_update = update
            .filter(|_| {
                keep_menu == Some(false)
                    && !vlocked
                    && !breaking
                    && !pack_only
                    && updating.is_none()
                    && !from_web
                    && !done
                    && [cf::CLASS_MODS, cf::CLASS_RESOURCE_PACKS, cf::CLASS_SHADERS].contains(&self.class)
            })
            .cloned();
        // A drag across switches or Update buttons: what letting go does.
        let sweep = self.pick.sweeping();
        let swept = self.swept.contains(&file);
        let swept_update = swept && sweep == Some(Sweep::Action);
        let swept_switch = swept && sweep == Some(Sweep::Switch);
        // Hover-only controls stay shown on a picked row, the key cursor's
        // row and the row whose menu is open.
        let shown = picked
            || (self.keys && self.cursor.and_then(|c| self.row_file(c)).as_deref() == Some(file.as_str()))
            || self.menu_for.as_deref() == Some(file.as_str());
        let progress = self
            .root
            .as_ref()
            .filter(|_| updating == Some(true))
            .and_then(|r| store.update_progress(r, a.project_id));
        // The new file comes through the download window: its step on the
        // button, which shows the window (or retries once it failed).
        let fetch = self.root.as_ref().and_then(|r| store.fetch_view(Some(r), a.project_id)).filter(|_| from_web);
        let progress = progress.or_else(|| fetch.as_ref().filter(|v| v.running()).and_then(|v| v.progress));
        let compact = self.compact;
        let pill_w = rems(if compact { widgets::SPLIT_W_COMPACT } else { widgets::SPLIT_W });
        // The author archived the installed file (the CurseForge app warns
        // about these too): a warning beside Update, or a chip with no update.
        let archived = self.table.archived.contains(&a.project_id) && !done;
        let action = col_action(compact).when(done, |c| {
            // Updated: a quiet green mark where the button was, until the
            // row goes.
            c.child(widgets::done_mark(id("updated"), "Updated", false, cx))
        }).when(archived, |c| {
            let color = cx.theme().warning;
            let (tip, tint) = if update.is_some() {
                ("The author archived this version. Update to get the newer one.", false)
            } else {
                ("The author archived this version. No newer version on CurseForge.", true)
            };
            c.child(
                div()
                    .id(id("archived"))
                    .flex_none()
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
                    .child(if tint {
                        widgets::chip(color).child("Archived").into_any_element()
                    } else {
                        Icon::new(IconName::TriangleAlert).small().text_color(color).into_any_element()
                    }),
            )
        }).when_some(update.cloned().filter(|_| !done), |c, u| {
            let tip = if pack_only {
                format!("{}  →  {}\nThe pack ships this mod: updating it here makes the server differ from players' copies.", u.from, u.file.file_name)
            } else {
                format!("{}  →  {}", u.from, u.file.file_name)
            };
            let (pid, file) = (u.project_id, u.file.clone());
            let view = cx.entity();
            let f_sweep = a.file_name.clone();
            let (for_me_click, for_me_btn, for_me_ctx, view_ctx) = (for_me_update.clone(), for_me_update.clone(), for_me_update.clone(), view.clone());
            let can_run = updating.is_none() && !from_web;
            // Its new file waits for the website but no window is on it (Hopper
            // restarted, or the player picked it by hand): a click starts one.
            let web_url = self
                .root
                .as_ref()
                .filter(|_| from_web && fetch.is_none())
                .and_then(|r| store.pending(r).iter().find(|p| p.project_id == a.project_id && !p.url.is_empty()))
                .map(|p| p.url.clone());
            let (fetch, fetch_tip) = (fetch.clone(), fetch.as_ref().map(|v| {
                if v.running() {
                    format!("{}. Click to show the download window", v.detail())
                } else {
                    format!("{}. Click to open the download window again", v.detail())
                }
            }));
            // Drag-updates pass over a locked or breaking update, and over
            // the pack's own mods (each asks first).
            let sweepable = can_run && !vlocked && breaks.is_empty() && !pack_only;
            let lead = {
                // Pressed and dragged across rows: their Update buttons too.
                let lead = drag_pick::handle(div().id(id("update-sweep")).flex_1().flex(), cx, move |this, _, cx| {
                    if sweepable {
                        this.sweep_down(&f_sweep, Sweep::Action, true, cx)
                    }
                })
                .child(widgets::split_lead(
                        Button::new(id("update"))
                            .flex_1()
                            .small()
                            .map(|b| {
                                if swept_update {
                                    b.primary()
                                } else if breaking {
                                    b.with_variant(ButtonVariant::Warning).outline()
                                } else {
                                    b.outline()
                                }
                            })
                            .when(vlocked, |b| b.opacity(0.6))
                            .icon(if let Some(v) = &fetch {
                                if v.running() { IconName::Hourglass } else { IconName::RefreshCw }
                            } else if vlocked {
                                IconName::Lock
                            } else if breaking {
                                IconName::TriangleAlert
                            } else {
                                IconName::Download
                            })
                            // Narrow, the icon alone (the tooltip says the rest).
                            .when(!compact, |b| {
                                b.label(match (updating, progress) {
                                    _ if fetch.is_some() => fetch.as_ref().map(|v| v.pill_label()).unwrap_or_default(),
                                    // Downloaded, waiting for the rest of its batch to be put in place.
                                    (Some(true), Some(p)) if p >= 1.0 => "Installing".to_string(),
                                    (Some(true), Some(p)) => format!("Updating {}%", (p * 100.0).floor() as u32),
                                    (Some(true), None) => "Updating".to_string(),
                                    (Some(false), _) => "Queued".to_string(),
                                    (None, _) if from_web => "Download".to_string(),
                                    (None, _) => "Update".to_string(),
                                })
                            })
                            .loading(updating == Some(true))
                            .tooltip({
                              let base = if let Some(t) = fetch_tip {
                                t
                            } else if from_web && updating.is_none() {
                                "The author only allows downloads from CurseForge's website. Click to get it through Hopper's download window; a file you download yourself is picked up from Downloads too".to_string()
                            } else if vlocked {
                                let (old, new) = u.versions();
                                format!("{new} is locked: you keep {old}.\nShift+click to update anyway, or click the lock tag to unlock.")
                            } else if let Some(n) = needs.as_ref().filter(|_| breaking && breaks.is_empty()) {
                                format!("{tip}\nIt needs {n}: Hopper went back to this version for that.")
                            } else if breaking {
                                format!(
                                    "{tip}\nThis stops {} loading: {}",
                                    breaks.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "),
                                    breaks.iter().map(|(n, r)| format!("{n} needs {r}")).collect::<Vec<_>>().join("; ")
                                )
                            } else if dim {
                                // Updating keeps it off (see install::apply_updates).
                                format!("{tip}
It stays disabled after updating: turn it on in the On column.")
                            } else {
                                tip
                            };
                              // Where Update can be kept off friends: the way
                              // there, as in the browser's Install.
                              if for_me_btn.is_some() {
                                  widgets::for_me_tip(Some(&base), "Update")
                              } else {
                                  base.into()
                              }
                            })
                            .disabled(!can_run && fetch.is_none() && web_url.is_none())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if drag_pick::click_swallowed(this) {
                                    return;
                                }
                                if let Some(v) = &fetch {
                                    crate::fetch_progress::click(&this.store, v, cx);
                                    return;
                                }
                                if let (Some(u), Some(r)) = (&web_url, this.root.clone()) {
                                    this.store.read(cx).fetch_pages(&r, vec![u.clone()], None);
                                    return;
                                }
                                // A locked version installs only with Shift.
                                if vlocked && !window.modifiers().shift {
                                    window.push_notification(
                                        Notification::info("This version is locked: Shift+click Update to install it anyway."),
                                        cx,
                                    );
                                    return;
                                }
                                // One the pack ships: asked first, then on its own.
                                if pack_only {
                                    this.confirm_pack_update(u.clone(), window, cx);
                                    return;
                                }
                                this.settle.clicked();
                                // Shift: kept off friends, where that's offered.
                                let only_here = for_me_click.is_some() && window.modifiers().shift;
                                this.run_updates_as(vec![u.clone()], only_here, window, cx);
                            })),
                ));
                // Right-click: the same two choices, as in the browser's Install.
                match for_me_ctx {
                    Some(u) => {
                        let (view, u2) = (view_ctx.clone(), u.clone());
                        lead.context_menu(move |menu, _, _| {
                            let (v1, v2, u1, u2) = (view.clone(), view.clone(), u.clone(), u2.clone());
                            menu.item(PopupMenuItem::new("Update").icon(IconName::Download).on_click(move |_, window, cx| {
                                v1.update(cx, |this, cx| {
                                    this.settle.clicked();
                                    this.run_updates_as(vec![u1.clone()], false, window, cx);
                                })
                            }))
                            .item(PopupMenuItem::new("Update for me only").icon(IconName::Monitor).on_click(move |_, window, cx| {
                                v2.update(cx, |this, cx| {
                                    this.settle.clicked();
                                    this.run_updates_as(vec![u2.clone()], true, window, cx);
                                })
                            }))
                        })
                        .into_any_element()
                    }
                    None => lead.into_any_element(),
                }
            };
            let split = widgets::split(
                lead,
                id("changes"),
                widgets::Tint::Outline,
                gpui_kit::component::Size::Small,
                "What changed",
                move |_, window, cx| view.update(cx, |this, cx| this.versions(pid, Some(file.clone()), window, cx)),
                cx,
            );
            // The download fills the button from the left.
            c.child(widgets::progress_fill(split.min_w(pill_w), progress, cx))
        })
        // Its new file comes through the download window (the update itself
        // finished): the window's step in the pill's place.
        .when_some(fetch.clone().filter(|_| update.is_none() && !done), |c, v| {
            let store = self.store.clone();
            let b = Button::new(id("fetch")).small().outline().min_w(pill_w);
            let v2 = v.clone();
            c.child(crate::fetch_progress::button(b, &v, cx).on_click(move |_, _, cx| {
                cx.stop_propagation();
                crate::fetch_progress::click(&store, &v2, cx)
            }))
        })
        // Nothing to update: the changelog alone, in the pill's place, only
        // on the hovered or selected row so the column stays quiet.
        .when(update.is_none() && !done && a.project_id != 0 && fetch.is_none(), |c| {
            let (pid, view) = (a.project_id, cx.entity());
            c.child(
                div()
                    .when(!shown, |d| d.invisible().group_hover(ROW_GROUP, |s| s.visible()))
                    .child(widgets::split_alone(
                        id("changes"),
                        compact,
                        gpui_kit::component::Size::Small,
                        "Versions and changelogs",
                        move |_, window, cx| view.update(cx, |this, cx| this.versions(pid, None, window, cx)),
                        cx,
                    )),
            )
        });

        let view = cx.entity();
        // Copy to / Move to: the other places packs of this kind can be.
        let places = self.other_places();
        // A mod of the instance: its config can be reset.
        let reset_cfg = (!global && self.class == cf::CLASS_MODS)
            .then(|| self.root.clone())
            .flatten()
            .map(|r| {
                // A group pack kept both ways: its settings can be shared.
                let st = self.store.read(cx);
                let share = (st.settings_sharing() && !self.remote).then(|| st.group_of(&r)).flatten().map(|g| (st.settings_shared_jar(&r, &a.file_name), g));
                (self.store.clone(), r, a.project_id, a.file_name.clone(), share)
            });
        let (pid_menu, update_file) = (a.project_id, update.map(|u| u.file.clone()));
        let (page, locked, mr, has_project) = (
            a.page.clone(),
            a.locked,
            !a.mr_project.is_empty(),
            a.project_id != 0,
        );
        // Following a source (or able to): only mods of the instance itself.
        let src_menu = (!global && self.class == cf::CLASS_MODS).then(|| SrcMenu {
            name: a.name.clone(),
            source: a.source.as_ref().map(|s| (s.kind.label(), s.page())),
        });
        let menu_fn = Self::row_menu(
            view,
            f_menu,
            places,
            page,
            update_file,
            reset_cfg,
            (pid_menu, locked, mr, has_project, global, on, !global && !self.remote && self.class != cf::CLASS_DATAPACKS),
            update.map(|u| (u.versions(), u.file.file_name.clone(), vlocked)),
            src_menu,
            keep_menu,
            // Only a plain update: locked, breaking, held or website-only
            // ones need the column's tooltip and its extra steps.
            update
                .filter(|_| !self.cols.action && !vlocked && !breaking && updating.is_none() && !from_web && !done)
                .cloned(),
            for_me_update.clone().filter(|_| keep_menu == Some(false)),
        );
        // A pack in a ranked group: Move up / Move down after the rest.
        let menu_fn: Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu> = match order_menu {
            Some(extra) => Rc::new(move |m, w, cx| extra(menu_fn(m, w, cx))),
            None => menu_fn,
        };
        h_flex()
            .id(id("row"))
            .group(ROW_GROUP)
            .h(rems(ROW_H))
            .w_full()
            .pl_3()
            .pr_2()
            .map(|r| if self.cols.slim { r.gap_1p5() } else { r.gap_3() })
            .relative()
            .rounded(theme.radius_lg)
            // A clear border so a selection's edge doesn't shift the row.
            .border_1()
            .border_color(theme.transparent)
            .when(picked || peeked, |r| widgets::row_selected(r, cx))
            // A quiet wash, no outline.
            .when(!(picked || peeked), |r| r.hover(|s| widgets::row_hover(s, cx)))
            // Additions on top of the pack get a stripe on the leading edge.
            .when(flags.added, |r| {
                r.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_2()
                        .bottom_2()
                        .w_0p5()
                        .rounded_full()
                        .bg(theme.warning),
                )
            })
            .children(grip)
            .child(
                drag_pick::handle(
                    col_check().id(id("pick")).h_full().flex().items_center().cursor_pointer(),
                    cx,
                    move |this, e, cx| this.pick_down(&f_sel, e.modifiers.shift, cx),
                )
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(Checkbox::new(id("sel")).checked(picked)),
            )
            .children(order_cell)
            .when(!self.cols.slim, |r| r.child({
                let pid = a.shown_project();
                div()
                    .id(id("thumb"))
                    // Dimmed logos stay still: the layer paints at full strength.
                    .when(dim, |d| d.opacity(0.45))
                    .when(pid != 0, |d| {
                        d.clickable_roomy(cx).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_peek(pid, cx);
                        }))
                    })
                    .child(crate::logos::thumb(&self.logos, (!dim).then_some(a.icon.as_str()), icon.as_deref(), rems(2.5), cx))
            }))
            .child(
                self.name_cell()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    // A row that is off fades, but its text stays at 4.5:1:
                    // the name a little, the file name and chips less (they
                    // are already muted, and fading both dropped them to 3:1).
                    .child(name_line.when(dim, |d| d.opacity(0.65)))
                    .child(h_flex().gap_2().min_w_0().overflow_hidden().when(dim, |d| d.opacity(0.95)).child(tags).child({
                        // File name and version chip. Click either to pick
                        // another version.
                        let (pid, upd) = (a.project_id, update.map(|u| u.file.clone()));
                        let primary = if breaking {
                            theme.warning
                        } else if vlocked {
                            theme.muted_foreground
                        } else {
                            theme.primary
                        };
                        // It narrows with a squeezed name cell (beside a
                        // mod's page) instead of being cut at its edge.
                        let chip = h_flex()
                            .flex_shrink(1.)
                            .max_w(rems(16.))
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1()
                            .px_1p5()
                            .map(widgets::chip_lift)
                            .rounded(crate::theme::radius_sm())
                            .text_xs();
                        let chip = match update.map(|u| u.versions()) {
                            // The update inline: installed → offered.
                            Some((old, new)) => Some(
                                chip.bg(primary.opacity(widgets::alpha::TINT))
                                    .group_hover("file", move |s| s.bg(primary.opacity(widgets::alpha::TINT * 2.)))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(crate::theme::chip_ink(theme.muted_foreground))
                                            .child(old),
                                    )
                                    .child(
                                        Icon::new(IconName::ArrowRight)
                                            .xsmall()
                                            .flex_none()
                                            .text_color(primary),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(crate::theme::chip_ink(primary))
                                            .child(new),
                                    ),
                            ),
                            None => {
                                let mut v = if global {
                                    hopper::instance_ops::pack_version_label(&a.file_name)
                                } else {
                                    hopper::scan::short_version(&a.file_name)
                                };
                                // A name that doesn't say ("foxstweaks-1.18.0+neoforge-1.21.1"
                                // reads as two Minecraft versions): the jar's, else the release's.
                                if v.is_empty() && !global && let Some(inst) = &self.table.inst {
                                    v = hopper::sources::looks::version_for(inst, &a.file_name);
                                }
                                (!v.is_empty()).then(|| {
                                    chip.bg(theme.muted)
                                        .text_color(crate::theme::chip_ink(theme.muted_foreground))
                                        .group_hover("file", move |s| {
                                            s.bg(primary.opacity(widgets::alpha::TINT)).text_color(crate::theme::chip_ink(primary))
                                        })
                                        .child(div().min_w_0().truncate().child(v))
                                })
                            }
                        };
                        // The chip says the version: the file name moves to
                        // the tooltip rather than repeat it.
                        let has_chip = chip.is_some();
                        let tip: SharedString = if has_chip {
                            format!("{}
Change version", a.file_name).into()
                        } else {
                            "Change version".into()
                        };
                        // What answers hover and click is the chip itself:
                        // its bounds are what it draws, while the row around
                        // it can be squeezed narrower than the chip (then only
                        // the chip's start answered). Without a chip, the
                        // file name.
                        let target: Stateful<Div> = match chip {
                            Some(c) => c.id(id("file")),
                            None => div().id(id("file")).min_w_0().child(
                                widgets::caption(a.file_name.clone(), cx)
                                    .text_xs()
                                    .min_w_0()
                                    .group_hover("file", move |s| s.text_color(crate::theme::ink(primary))),
                            ),
                        };
                        target.when(pid != 0, |d| {
                            d.clickable(cx)
                                .group("file")
                                .child(
                                    div()
                                        .flex_none()
                                        .invisible()
                                        .group_hover("file", |s| s.visible())
                                        .text_color(primary)
                                        .child(Icon::new(IconName::ChevronDown).xsmall()),
                                )
                                .tooltip(move |w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.versions(pid, upd.clone(), window, cx)
                                }))
                        })
                    }).children(self.lock_tags(a, update, &breaks, needs.as_deref(), vlocked, cx))
                    .children(problem)
                    .children(old_copy)),
            )
            .when(self.show_action(), |r| r.child(action))
            .children(self.spacer())
            .children(in_col_order(&self.col_order, {
            let mut cells: Vec<(Col, AnyElement)> = Vec::new();
            if self.cols.author {
                // A mod from GitHub or a link: who made it, and the repo
                // (or host) it comes from on hover.
                let from: Option<SharedString> = a
                    .source
                    .as_ref()
                    .filter(|s| !s.publisher.is_empty())
                    .map(|s| format!("From {}: {}", s.kind.label(), s.publisher).into());
                let author = if a.author.is_empty() {
                    a.source.as_ref().map(|s| s.publisher.clone()).unwrap_or_default()
                } else {
                    a.author.clone()
                };
                // Its author's other projects, when the mod is a project on
                // CurseForge or Modrinth (a jar from nowhere, or from GitHub
                // or a link, has no author page to list).
                let by_pid = (!a.author.is_empty() && a.project_id != 0 && !hopper::sources::is_src(a.project_id)).then_some(a.project_id);
                let accent = theme.primary;
                let author_text = div()
                    .id(id("author-link"))
                    .min_w_0()
                    .max_w_full()
                    .truncate()
                    .when_some(by_pid, |d, pid| {
                        d.clickable_roomy(cx)
                            .hover(move |s| s.text_color(crate::theme::ink(accent)).underline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // Not a click on the row under it.
                                cx.stop_propagation();
                                this.open_author(pid, cx);
                            }))
                    })
                    .child(author);
                cells.push((Col::Author,
                    col_author()
                        .id(id("author"))
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(h_flex().child(author_text))
                        .when_some(from, |d, from| {
                            d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(from.clone()).build(w, cx))
                        })
                        .into_any_element(),
                ));
            }
            if let Some(el) = side_col {
                cells.push((Col::Side, col_env().child(el).into_any_element()));
            }
            cells.push((Col::On, self.col_on().child(if let Some(radio) = shader_radio {
                radio
            } else if let Some(pill) = pill {
                pill
            } else {
                let order = self.order_mode();
                let f_sweep = f_on.clone();
                // Pressed and dragged across rows: their switches too, all
                // switched (and checked for what they need) on letting go.
                drag_pick::handle(div().id(id("on-sweep")), cx, move |this, _, cx| {
                    this.sweep_down(&f_sweep, Sweep::Switch, !on, cx)
                })
                .child(
                    Switch::new(id("on"))
                        .small()
                        // While dragging: the state letting go will set.
                        .checked(on != swept_switch)
                        .tooltip(match (order, on) {
                            (true, true) => "Stop using it in game",
                            (true, false) => "Use it in game (adds it at the top)",
                            (false, true) => "Turn off",
                            (false, false) => "Turn on",
                        })
                        .on_change(cx.listener(move |this, v: &bool, w, cx| {
                            if drag_pick::click_swallowed(this) {
                                return;
                            }
                            this.toggle(vec![f_on.clone()], *v, w, cx)
                        })),
                )
                .into_any_element()
            }).into_any_element()));
            if self.cols.date {
                let exact = hopper::time::date_of(&a.date_added);
                cells.push((Col::Added, col_date()
                    .id(id("added"))
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .when(!exact.is_empty(), |d| {
                        d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(exact.clone()).build(w, cx))
                    })
                    .child(hopper::time::relative(&a.date_added))
                    .into_any_element()));
            }
            cells
            }))
            .child(
                col_trash_s(self.cols.rm, self.cols.slim)
                    .children(self.config_button(a, shown, cx))
                    .child(
                        // The right-click menu, for those who don't right-click.
                        div()
                            .when(!shown, |d| d.invisible().group_hover(ROW_GROUP, |s| s.visible()))
                            .child({
                                let (m, v, f) = (menu_fn.clone(), cx.entity(), file.clone());
                                Button::new(id("more"))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Ellipsis)
                                    .tooltip("More")
                                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, w, cx| m(menu, w, cx))
                                    .on_open_change(move |open, _, cx| {
                                        let f = f.clone();
                                        v.update(cx, |this, cx| {
                                            if *open {
                                                this.menu_for = Some(f);
                                            } else if this.menu_for.as_ref() == Some(&f) {
                                                this.menu_for = None;
                                            }
                                            cx.notify();
                                        })
                                    })
                            }),
                    )
                    .when(self.cols.rm, |c| {
                        c.child(
                            Button::new(id("rm"))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Trash)
                                .tooltip("Remove (undo from History)")
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.ask_remove(vec![f_rm.clone()], w, cx)
                                })),
                        )
                    }),
            )
            .map(|r| if self.where_mode() { self.where_drop(r, &file, cx) } else { self.order_drop(r, &file, flags.rank, cx) })
            .context_menu(move |menu, w, cx| menu_fn(menu, w, cx))
            .into_any_element()
    }

    /// The row menu's source items: "Follow a source…", or for a mod that
    /// follows one, open it, change it or stop following.
    fn src_items(menu: PopupMenu, view: &Entity<Self>, file: &str, s: SrcMenu) -> PopupMenu {
        let open = {
            let (v, f, name) = (view.clone(), file.to_string(), s.name.clone());
            move |link: String, window: &mut Window, cx: &mut App| {
                let (store, root) = {
                    let this = v.read(cx);
                    (this.store.clone(), this.root.clone())
                };
                if let Some(root) = root {
                    crate::source_dialog::open_follow(store, root, f.clone(), name.clone(), link, window, cx);
                }
            }
        };
        let menu = menu.separator();
        match s.source {
            None => menu.item(
                PopupMenuItem::new("Follow a source…")
                    .icon(IconName::Link)
                    .on_click(move |_, window, cx| open(String::new(), window, cx)),
            ),
            Some((label, page)) => {
                let (v, f) = (view.clone(), file.to_string());
                let p2 = page.clone();
                menu.item(
                    PopupMenuItem::new(format!("Open on {label}"))
                        .icon(IconName::ExternalLink)
                        .on_click(move |_, _, cx| cx.open_url(&p2)),
                )
                .item(
                    PopupMenuItem::new("Change source…")
                        .icon(IconName::Link)
                        .on_click(move |_, window, cx| open(String::new(), window, cx)),
                )
                .item(PopupMenuItem::new("Stop following").icon(IconName::Unlink).on_click(move |_, _, cx| {
                    let (store, root) = {
                        let this = v.read(cx);
                        (this.store.clone(), this.root.clone())
                    };
                    if let Some(root) = root {
                        crate::source_dialog::unfollow(store, root, f.clone(), cx);
                    }
                }))
            }
        }
    }

    /// Add content's menu (its arrow, or a right-click), shown only with
    /// mods from links on: Browse, or a mod from GitHub or another link.
    /// The instance header's Folder button covers dropping files in.
    fn add_menu(&self, cx: &mut Context<Self>) -> Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu> {
        let view = cx.entity();
        Rc::new(move |menu, _, _| {
            let (v1, v2) = (view.clone(), view.clone());
            menu.item(
                PopupMenuItem::new("Browse CurseForge and Modrinth")
                    .icon(IconName::Search)
                    .on_click(move |_, _, cx| v1.update(cx, |this, cx| this.add_content(cx))),
            )
            .item(
                PopupMenuItem::new("From GitHub or a link…")
                    .icon(IconName::Link)
                    .on_click(move |_, window, cx| v2.update(cx, |this, cx| this.add_from_link(window, cx))),
            )
        })
    }

    /// "From GitHub or a link…": the dialog that adds a mod (or, on the
    /// Resource packs and Shaders tabs, a pack) from there. The Add content
    /// menu, the empty tab and the Ctrl K palette all open it.
    pub(crate) fn add_from_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dest = self.globals.picked.filter(|_| self.class == cf::CLASS_RESOURCE_PACKS).map(str::to_string);
        let (store, class) = (self.store.clone(), self.class);
        match self.root.clone() {
            Some(root) if class == cf::CLASS_MODS => crate::source_dialog::open_add(store, root, window, cx),
            Some(root) => crate::source_dialog::open_add_pack(store, root, class, dest, window, cx),
            None => {}
        }
    }

    /// Add content gets its menu (Browse, or from GitHub or a link) with
    /// mods from links on: for mods in the instance's own folder, and for
    /// resource packs and shaders wherever they go.
    fn links_menu(&self, cx: &App) -> bool {
        // A Hopper Server adds mods from links through its panel; its packs
        // from links are added in its web UI.
        if self.remote && self.class != cf::CLASS_MODS {
            return false;
        }
        let kind = match self.class {
            cf::CLASS_MODS => self.global_dir().is_none(),
            cf::CLASS_RESOURCE_PACKS | cf::CLASS_SHADERS => true,
            _ => false,
        };
        kind && self.store.read(cx).settings().allow_sources
    }

    /// Add content: Browse for this kind of content (into Paxi's folder
    /// when that's the one shown).
    fn add_content(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        // With Paxi's folder shown, what's added goes there.
        let rel = self
            .folder
            .clone()
            .filter(|_| self.class == cf::CLASS_DATAPACKS)
            .or_else(|| self.globals.picked.filter(|_| self.class == cf::CLASS_RESOURCE_PACKS).map(str::to_string))
            // Data packs in one list: into Paxi (every world) when it's
            // there, else the world played last.
            .or_else(|| {
                let l = self.locs.iter().find(|l| l.key == hopper::pack_where::PAXI).or(self.locs.first())?;
                (self.class == cf::CLASS_DATAPACKS)
                    .then(|| l.dir.strip_prefix(&root).unwrap_or(&l.dir).to_string_lossy().replace('\\', "/"))
            });
        match rel {
            Some(rel) => cx.emit(AddonsEvent::AddTo { root, class: self.class, dest: rel }),
            None => cx.emit(AddonsEvent::AddContent { root, class: self.class }),
        }
    }

    /// Locks the offered file of `file`'s mod out (`Some(its file name)`),
    /// or lifts the lock (`None`).
    pub(crate) fn lock_version(&mut self, file: String, lock: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let r = self.store.update(cx, |s, cx| {
            let r = s.set_version_lock(&root, &file, lock);
            cx.notify();
            r
        });
        self.report(r, window, cx);
        cx.notify();
    }

    /// Beside the version chip: what the update breaks (each mod with its
    /// icon, opening its page) and Lock, or the locked tag (a click unlocks).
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
        if client.is_empty() || store.synced_with(&inst.root).is_none() {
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
                .subject_rich(subject, rich)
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

    /// What stops play about this mod, or differs from the paired server, as a
    /// marker beside its name: "Needs X", "Stops loading", "Not on <server>".
    /// A click shows what lists it: the notice's strip in the page's dock
    /// (flashed, its details open), or the server chip's popover.
    fn problem_marker(&self, file_name: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        use hopper::groupstatus::Tone;
        use hopper::syncchip::RowProblem;
        let root = self.root.as_ref()?;
        let bare = file_name.trim_end_matches(".disabled");
        // `Ok`: the page's dock and the notice in it; `Err`: a chip to open.
        let (problem, target): (RowProblem, Result<(String, &'static str), String>) = match self.row_stop(file_name) {
            // The page's own notice, in the dock as the instance page or the server page keys it.
            Some(p) => {
                let page = if self.store.read(cx).instance(root).is_some() { "instance" } else { "server" };
                let notice = if matches!(p, RowProblem::Needs(_)) { "missing" } else { "blockers" };
                (p, Ok((format!("{page}:{}", root.display()), notice)))
            }
            None => {
                let (shown, _) = self.paired.as_ref()?;
                let lacks = self
                    .store
                    .read(cx)
                    .pre_join_with(root, shown)
                    .filter(|p| p.add.iter().any(|d| d.client.as_ref().is_some_and(|c| c.file_name.eq_ignore_ascii_case(bare))))
                    .map(|p| p.server.clone());
                (RowProblem::NotOnServer(lacks?), Err("server".to_string()))
            }
        };
        let theme = cx.theme();
        let color = match problem.tone() {
            Tone::Bad => theme.danger,
            _ => theme.warning,
        };
        let label = problem.label();
        let tip = match &problem {
            RowProblem::NotOnServer(server) => format!("This mod is in the pack but not on {server}. Click to see what to do."),
            _ => format!("{label}. Click to see what to do."),
        };
        Some(
            div()
                .id(SharedString::from(format!("row-problem:{file_name}")))
                .flex_none()
                .clickable(cx)
                .rounded(px(crate::theme::RADIUS))
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                .on_click(cx.listener(move |_, _, window, cx| {
                    cx.stop_propagation();
                    match &target {
                        Ok((dock, notice)) => crate::notice_slot::flash(dock, Some(notice), true, cx),
                        Err(chip_id) => crate::sync_chip::request_open(chip_id),
                    }
                    window.refresh();
                }))
                .child(widgets::chip(color).child(label))
                .into_any_element(),
        )
    }

    /// "Old copy": the mod is in twice, an older file kept turned off beside
    /// this one. Clicking it offers to remove the extra file.
    fn old_copy_chip(&self, a: &Addon, cx: &mut Context<Self>) -> Option<AnyElement> {
        let extra = self.table.extra.get(&a.file_name)?.clone();
        let n = extra.len();
        let tip = format!(
            "Also here, turned off: {}. It's an older copy of this mod, so the list showed the mod twice. Click to remove {}.",
            extra.join(", "),
            if n == 1 { "it" } else { "them" }
        );
        let warn = cx.theme().warning;
        Some(
            div()
                .id(SharedString::from(format!("old-copy:{}", a.file_name)))
                .flex_none()
                .clickable(cx)
                .rounded(px(crate::theme::RADIUS))
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.ask_remove(extra.clone(), window, cx);
                }))
                .child(widgets::chip(warn).child(if n == 1 { "Old copy".to_string() } else { format!("{n} old copies") }))
                .into_any_element(),
        )
    }

    fn lock_tags(
        &self,
        a: &Addon,
        update: Option<&Update>,
        breaks: &[(String, String)],
        needs: Option<&str>,
        vlocked: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(u) = update else { return Vec::new() };
        let theme = cx.theme().clone();
        let (_, new) = u.versions();
        let file = a.file_name.clone();
        let key = |p: &str| ElementId::Name(format!("{p}:{}", a.file_name).into());
        let mut out = Vec::new();
        if vlocked {
            let (f, tip) = (file.clone(), SharedString::from(format!("{new} is locked: you keep this version. Click to unlock.")));
            out.push(
                div()
                    .id(key("vlocked"))
                    .flex_none()
                    .clickable(cx)
                    .child(
                        widgets::chip(theme.muted_foreground)
                            .child(h_flex().gap_1().child(Icon::new(IconName::Lock).xsmall()).child(format!("{new} locked"))),
                    )
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.lock_version(f.clone(), None, window, cx)
                    }))
                    .into_any_element(),
            );
            return out;
        }
        if breaks.is_empty() && needs.is_none() {
            return out;
        }
        if let Some(n) = needs {
            let tip = SharedString::from(format!("{new} needs {n}. Hopper went back to this version for that."));
            let warn = theme.warning;
            out.push(
                h_flex()
                    .id(key("needs"))
                    .flex_none()
                    .gap_1()
                    .px_1p5()
                    .map(widgets::chip_lift)
                    .rounded(crate::theme::radius_sm())
                    .text_xs()
                    .bg(warn.opacity(widgets::alpha::TINT))
                    .text_color(crate::theme::chip_ink(warn))
                    .child(Icon::new(IconName::TriangleAlert).xsmall())
                    .child(format!("needs {n}"))
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                    .into_any_element(),
            );
        }
        if !breaks.is_empty() {
            let inst = self.table.inst.clone();
            // "breaks X": the first mod with its icon (its page on click), and
            // how many more in the tooltip.
            let (first, range) = (breaks[0].0.clone(), breaks[0].1.clone());
            let found = inst.as_ref().and_then(|i| i.addons.iter().find(|x| x.name == first)).map(|x| (x.shown_project(), x.icon.clone()));
            let icon = found.as_ref().and_then(|(_, i)| self.store.read(cx).image(i)).map(std::path::Path::to_path_buf);
            let tip: SharedString = breaks
                .iter()
                .map(|(n, r)| format!("{n} needs {r}"))
                .collect::<Vec<_>>()
                .join("\n")
                .into();
            let more = breaks.len() - 1;
            let pid = found.map_or(0, |(p, _)| p);
            let warn = theme.warning;
            out.push(
                h_flex()
                    .id(key("breaks"))
                    .flex_none()
                    .gap_1()
                    .px_1p5()
                    .map(widgets::chip_lift)
                    .rounded(crate::theme::radius_sm())
                    .text_xs()
                    .bg(warn.opacity(widgets::alpha::TINT))
                    .text_color(crate::theme::chip_ink(warn))
                    .child(Icon::new(IconName::TriangleAlert).xsmall())
                    .child("breaks")
                    .child(widgets::thumb(icon.as_deref(), rems(0.85), cx))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(first.clone()))
                    .when(more > 0, |r| r.child(format!("+{more}")))
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(format!("{tip}\n(needs {range} now)")).build(w, cx))
                    .when(pid != 0, |d| {
                        d.clickable(cx).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_peek(pid, cx)
                        }))
                    })
                    .into_any_element(),
            );
        }
        let lock_file = u.file.file_name.clone();
        out.push(
            div()
                .id(key("lock-this"))
                .flex_none()
                .clickable(cx)
                .child(
                    widgets::chip(theme.muted_foreground)
                        .child(h_flex().gap_1().child(Icon::new(IconName::Lock).xsmall()).child(format!("Lock {new}"))),
                )
                .tooltip(|w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Keep this version: the update stays listed, but only installs with Shift+click")
                        .build(w, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.lock_version(file.clone(), Some(lock_file.clone()), window, cx)
                }))
                .into_any_element(),
        );
        out
    }

    /// The row's menu, for right-click and its ⋯ button.
    #[allow(clippy::too_many_arguments)]
    /// Mods (jar names) whose config has settings not at their default.
    fn cfg_changed_keys(&self) -> Vec<String> {
        let Some(i) = &self.cfg_index else { return Vec::new() };
        let Some(inst) = &self.table.inst else { return Vec::new() };
        inst.addons.iter().map(|a| a.file_name.trim_end_matches(".disabled").to_string()).filter(|k| i.mod_changed(k) > 0).collect()
    }

    /// A mod's config button: orange when you changed its config (always
    /// shown), grey on hover when it has config files, none without.
    fn config_button(&self, a: &Addon, shown: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let idx = self.cfg_index.as_ref()?;
        let key = a.file_name.trim_end_matches(".disabled");
        let files = idx.mod_files(key);
        if files.is_empty() {
            return None;
        }
        let changed = idx.mod_changed(key);
        let open = self.config_open.as_deref() == Some(key);
        let theme = cx.theme();
        let (accent, root, file, pid) = (theme.primary, self.root.clone()?, key.to_string(), a.project_id);
        let n = files.len();
        let tip = match (changed, n) {
            (0, 1) => "Config (1 file)".to_string(),
            (0, n) => format!("Config ({n} files)"),
            (c, _) => format!("Config: {c} setting{} not at default", if c == 1 { "" } else { "s" }),
        };
        let id = ElementId::Name(format!("cfg:{}", a.file_name).into());
        Some(
            div()
                .when(!shown && changed == 0 && !open, |d| d.invisible().group_hover(ROW_GROUP, |s| s.visible()))
                .child(
                    Button::new(id)
                        .xsmall()
                        .map(|b| if open { b.outline() } else { b.ghost() })
                        .icon(Icon::new(IconName::SlidersHorizontal).when(changed > 0 || open, |i| i.text_color(accent)))
                        .tooltip(tip)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            // The side panel reads files here; a Hopper
                            // Server's open in the config dialog, through its panel.
                            if this.remote {
                                crate::config_editor::open_for_mod(this.store.clone(), root.clone(), pid, file.clone(), window, cx);
                            } else {
                                cx.emit(AddonsEvent::Config { root: root.clone(), file: file.clone() })
                            }
                        })),
                )
                .into_any_element(),
        )
    }

    fn row_menu(
        view: Entity<Self>,
        f_menu: String,
        places: Vec<(String, PathBuf)>,
        page: String,
        update_file: Option<hopper::cf::File>,
        reset_cfg: Option<(Entity<Store>, PathBuf, u64, String, Option<(bool, String)>)>,
        (pid_menu, locked, mr, has_project, global, on, elsewhere): (u64, bool, bool, bool, bool, bool, bool),
        // The offered update's (versions, file name, locked out).
        vlock: Option<((String, String), String, bool)>,
        src_menu: Option<SrcMenu>,
        // In a pack friends keep the same: whether this mod is kept only
        // on this PC.
        keep: Option<bool>,
        // The update to offer here while the Update column is folded away
        // (`Cols::action`).
        update_now: Option<Update>,
        // "Update for me only", when this mod's update can be kept off
        // friends (`Self::update_for_me`).
        for_me: Option<Update>,
    ) -> Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu> {
            // A source-tracked mod isn't on either site.
            let followed = src_menu.as_ref().is_some_and(|s| s.source.is_some());
            let has_site = has_project && !followed;
            Rc::new(move |menu, window, cx| {
                let f = f_menu.clone();
                let (v1, v2, v3, v4, v5) = (
                    view.clone(),
                    view.clone(),
                    view.clone(),
                    view.clone(),
                    view.clone(),
                );
                let (f1, f2, f3, f4, f5) = (f.clone(), f.clone(), f.clone(), f.clone(), f.clone());
                let page = page.clone();
                let (v6, v7) = (view.clone(), view.clone());
                let upd = update_file.clone();
                // "Share with <group>" for a jar that is on no mod site.
                let jar_item = reset_cfg.as_ref().and_then(|(store, root, _, file, _)| {
                    let s = store.read(cx);
                    let a = s.instance(root)?.addon_by_file(file)?;
                    if !s.jar_can_share(a) {
                        return None;
                    }
                    let groups = s.jar_groups();
                    let label = match (s.jar_shared_with(a).is_empty(), groups.as_slice()) {
                        (false, _) => "Sharing with friends…".to_string(),
                        (true, [g]) => format!("Share with {}", g.name),
                        (true, _) => "Share with friends…".to_string(),
                    };
                    Some((store.clone(), root.clone(), file.clone(), label))
                });
                // The sync service can't take files: say so instead of
                // leaving the entry out (the friends' service may be older).
                let jar_off = reset_cfg.as_ref().and_then(|(store, root, _, file, _)| {
                    let s = store.read(cx);
                    let a = s.instance(root)?.addon_by_file(file)?;
                    s.jar_unavailable(a)
                });
                let menu = menu.when_some(update_now.clone(), |m, u| {
                    let v = view.clone();
                    m.item(
                        PopupMenuItem::new(format!("Update to {}", u.versions().1))
                            .icon(IconName::Download)
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| {
                                    this.settle.clicked();
                                    this.run_updates_toasted(vec![u.clone()], window, cx);
                                })
                            }),
                    )
                });
                // Beside "Update to ..." when that is shown, else alone.
                let menu = menu.when_some(for_me.clone(), |m, u| {
                    let v = view.clone();
                    m.item(
                        PopupMenuItem::new(format!("Update to {} for me only", u.versions().1))
                            .icon(IconName::Monitor)
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| {
                                    this.settle.clicked();
                                    this.run_updates_as(vec![u.clone()], true, window, cx);
                                })
                            }),
                    )
                });
                let menu = menu.when(update_now.is_some() || for_me.is_some(), |m| m.separator());
                let menu = menu.when(has_site, |m| {
                    m.item(
                        PopupMenuItem::new("Open in Browse")
                            .icon(IconName::Search)
                            .on_click(move |_, _, cx| {
                                v7.update(cx, |this, cx| {
                                    if let Some(root) = this.root.clone() {
                                        cx.emit(AddonsEvent::OpenProject { root, project: pid_menu });
                                    }
                                })
                            }),
                    )
                })
                .when(has_project, |m| {
                    m.item(
                        PopupMenuItem::new("Versions and changelogs")
                            .icon(IconName::Clock)
                            .on_click(move |_, window, cx| {
                                v6.update(cx, |this, cx| this.versions(pid_menu, upd.clone(), window, cx))
                            }),
                    )
                })
                .item(
                    PopupMenuItem::new("Show in folder")
                        .icon(IconName::FolderOpen)
                        .on_click(move |_, _, cx| {
                            v1.update(cx, |this, cx| this.show_in_folder(&f1, cx))
                        }),
                )
                .when_some(jar_item, |m, (store, root, file, label)| {
                    // A jar on no mod site: send the file itself to the group
                    // (design/local-jar-sharing.md).
                    m.item(PopupMenuItem::new(label).icon(IconName::Share2).on_click(move |_, window, cx| {
                        crate::jar_share_ui::open_share(store.clone(), root.clone(), file.clone(), window, cx)
                    }))
                })
                .when_some(jar_off, |m, why| m.item(PopupMenuItem::new(why).icon(IconName::Share2).disabled(true)))
                .when_some(reset_cfg.clone().and_then(|(s, r, _, f, share)| share.map(|sh| (s, r, f, sh))), |m, (store, root, file, (shared, group))| {
                    let v = view.clone();
                    m.item(
                        PopupMenuItem::new(if shared { "Stop sharing settings".to_string() } else { format!("Share settings with {group}") })
                            .icon(IconName::Users)
                            .on_click(move |_, _, cx| {
                                if shared {
                                    let key = store.read(cx).instance(&root).and_then(|i| i.addons.iter().find(|a| a.file_name == file)).map(hopper::groupkey::addon_key);
                                    if let Some(k) = key {
                                        store.update(cx, |s, cx| s.set_settings_shared(&root, &k, false, cx));
                                    }
                                } else {
                                    // The switch and what it sends are in the mod's config panel.
                                    let (root, file) = (root.clone(), file.clone());
                                    v.update(cx, |_, cx| cx.emit(AddonsEvent::Config { root, file }));
                                }
                            }),
                    )
                })
                .when_some(reset_cfg.clone(), |m, (store, root, pid, file, _)| {
                    let (s2, r2, f2) = (store.clone(), root.clone(), file.clone());
                    // On a Hopper Server the dialog reads and saves through its panel.
                    m.item(
                        PopupMenuItem::new("Edit config…")
                            .icon(IconName::Pencil)
                            .on_click(move |_, window, cx| {
                                crate::config_editor::open_for_mod(s2.clone(), r2.clone(), pid, f2.clone(), window, cx)
                            }),
                    )
                    .item(
                        PopupMenuItem::new("Reset config…")
                            .icon(IconName::Settings2)
                            .on_click(move |_, window, cx| {
                                crate::versions::open_reset_config(store.clone(), root.clone(), pid, file.clone(), window, cx)
                            }),
                    )
                })
                .when(!page.is_empty() && !followed, |m| {
                    m.item(
                        PopupMenuItem::new(if mr { "Open on Modrinth" } else { "Open on CurseForge" })
                            .icon(IconName::ExternalLink)
                            .on_click(move |_, _, cx| cx.open_url(&page)),
                    )
                })
                .when_some(src_menu.clone(), |m, s| Self::src_items(m, &view, &f_menu, s))
                .when(has_site && !global, |m| {
                    m.item(
                        PopupMenuItem::new(if mr {
                            "Switch to CurseForge"
                        } else {
                            "Switch to Modrinth"
                        })
                        .icon(IconName::Shuffle)
                        .on_click(move |_, _, cx| {
                            v2.update(cx, |this, cx| {
                                if let Some(r) = &this.root {
                                    this.store.read(cx).switch_source(r, f2.clone());
                                }
                            })
                        }),
                    )
                })
                .when_some(vlock.clone().filter(|_| !global), |m, ((old, new), file, is_locked)| {
                    let (v, f) = (view.clone(), f_menu.clone());
                    m.item(
                        PopupMenuItem::new(if is_locked {
                            format!("Unlock {new}")
                        } else {
                            format!("Lock {new} (keep {old})")
                        })
                        .icon(if is_locked { IconName::LockOpen } else { IconName::Lock })
                        .on_click(move |_, window, cx| {
                            let lock = (!is_locked).then(|| file.clone());
                            v.update(cx, |this, cx| this.lock_version(f.clone(), lock, window, cx))
                        }),
                    )
                })
                .when(!global, |m| m.item(
                    PopupMenuItem::new(if locked {
                        "Allow updates"
                    } else {
                        "Ignore updates"
                    })
                    .icon(if locked {
                        IconName::LockOpen
                    } else {
                        IconName::Lock
                    })
                    .on_click(move |_, window, cx| {
                        v3.update(cx, |this, cx| {
                            this.set_locks(vec![f3.clone()], !locked, window, cx)
                        })
                    }),
                ))
                .when_some(keep, |m, kept| {
                    let (v, f) = (view.clone(), f_menu.clone());
                    // Kept here: send this PC's version to friends, the
                    // way back for "Install for me only".
                    let m = m.when(kept, |m| {
                        let (v, f) = (view.clone(), f_menu.clone());
                        m.item(PopupMenuItem::new("Share with friends").icon(IconName::Share2).on_click(move |_, window, cx| {
                            v.update(cx, |this, cx| this.share_kept(vec![f.clone()], window, cx))
                        }))
                    });
                    m.item(
                        PopupMenuItem::new(if kept { "Sync with friends again" } else { "Only on this PC" })
                            .icon(if kept { IconName::RefreshCw } else { IconName::Monitor })
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| {
                                    if kept {
                                        this.ask_sync_again(vec![f.clone()], window, cx)
                                    } else {
                                        this.keep_only_here(vec![f.clone()], window, cx);
                                    }
                                })
                            }),
                    )
                })
                .item(
                    PopupMenuItem::new(if on { "Disable" } else { "Enable" }).on_click(
                        move |_, window, cx| {
                            v4.update(cx, |this, cx| {
                                this.toggle(vec![f4.clone()], !on, window, cx)
                            })
                        },
                    ),
                );
                // The same mod in another instance, from its source first.
                let menu = if elsewhere { Self::elsewhere_items(menu, &view, &f, window, cx) } else { menu };
                // Copy to / Move to the other places this kind of pack loads from.
                crate::datapacks::copy_move_items(menu, &view, &f, &places)
                .separator()
                .item(PopupMenuItem::new("Remove").icon(IconName::Trash).on_click(
                    move |_, window, cx| {
                        v5.update(cx, |this, cx| this.ask_remove(vec![f5.clone()], window, cx))
                    },
                ))
            })
    }

    /// "Install in another instance ▸": the mods this menu is for, the
    /// picked ones when this row is among them (see [`Self::elsewhere_list`]).
    fn elsewhere_items(
        menu: PopupMenu,
        view: &Entity<Self>,
        file: &str,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let files = {
            let this = view.read(cx);
            if this.selected.len() > 1 && this.selected.contains(file) { this.picked_in_order() } else { vec![file.to_string()] }
        };
        if Self::elsewhere_targets(view, cx).is_none() {
            return menu;
        }
        let view = view.clone();
        menu.separator().submenu("Install in another instance", window, cx, move |sub, window, cx| {
            Self::elsewhere_list(sub, &view, &files, window, cx)
        })
    }

    /// This instance and the others it can hand mods to; `None` for a
    /// server (not in the instance list) or when there is no other one.
    fn elsewhere_targets(view: &Entity<Self>, cx: &App) -> Option<(Instance, Vec<Instance>)> {
        let this = view.read(cx);
        let store = this.store.read(cx);
        let from = this.root.as_ref().and_then(|r| store.instance(r)).cloned()?;
        let others: Vec<Instance> = store
            .instances()
            .iter()
            .filter(|i| Some(&i.root) != this.root.as_ref() && i.unreadable.is_none())
            .cloned()
            .collect();
        (!others.is_empty()).then_some((from, others))
    }

    /// The other instances, those every picked mod (or at least one) has a
    /// file for first. The rest stay in the list, greyed, with the reason.
    /// Shared by the row menu and the selection bar's button.
    fn elsewhere_list(sub: PopupMenu, view: &Entity<Self>, files: &[String], window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let Some((from, others)) = Self::elsewhere_targets(view, cx) else { return sub };
        // Many instances: the list scrolls (up to half the window) instead of running off screen.
        let sub = sub.scrollable(true);
        let names: Vec<String> = files.iter().map(|f| from.addon_by_file(f).map_or(f.clone(), |a| a.name.clone())).collect();
        let (from, others, files) = (std::sync::Arc::new(from), std::sync::Arc::new(others), std::sync::Arc::new(files.to_vec()));
        let known = hopper::browse::fits_many(&from, &files, &others, false);
        if known.iter().flatten().all(Option::is_some) {
            return Self::fit_rows(sub, view, &files, &names, &others, &known);
        }
        // The sites are asked off the UI thread; the rows say "Checking…"
        // until the answer swaps them in.
        let (v, fl, nm, fr, ot) = (view.clone(), files.clone(), names.clone(), from.clone(), others.clone());
        cx.spawn_in(window, async move |menu, cx| {
            let (fr2, ot2, fl2) = (fr.clone(), ot.clone(), fl.clone());
            let got = cx.background_executor().spawn(async move { hopper::browse::fits_many(&fr2, &fl2, &ot2, true) }).await;
            menu.update_in(cx, |menu, window, cx| {
                menu.rebuild(window, cx, |m, _, _| Self::fit_rows(m, &v, &fl, &nm, &ot, &got));
            })
            .ok();
        })
        .detach();
        Self::fit_rows(sub, view, &files, &names, &others, &known)
    }

    /// The rows of the "Install in another instance" list. `fits[file][game]`
    /// is one answer per mod and instance, `None` while it's being looked up.
    fn fit_rows(
        mut sub: PopupMenu,
        view: &Entity<Self>,
        files: &[String],
        names: &[String],
        games: &[Instance],
        fits: &[Vec<Option<hopper::browse::Fit>>],
    ) -> PopupMenu {
        use hopper::browse::{Fit, Plan};
        let many = files.len() > 1;
        // Per game: still looking, and what the batch would do there.
        let state: Vec<(bool, Plan)> = (0..games.len())
            .map(|g| {
                let col: Vec<Option<Fit>> = fits.iter().map(|row| row[g].clone()).collect();
                let items: Vec<(String, Fit)> = names.iter().cloned().zip(col.iter().flatten().cloned()).collect();
                (col.iter().any(Option::is_none), Plan::of(&items))
            })
            .collect();
        let can = |g: usize| !state[g].0 && !state[g].1.go.is_empty();
        let checking = state.iter().any(|(c, _)| *c);
        // Offered first; the rest keep their order after them.
        let mut order: Vec<usize> = (0..games.len()).filter(|&g| can(g)).collect();
        let none_fit = order.is_empty() && !checking;
        order.extend((0..games.len()).filter(|&g| !can(g)));
        if none_fit {
            sub = sub.label(if many { "No other instance fits these mods" } else { "No other instance fits this mod" });
        }
        for g in order {
            let game = &games[g];
            let name = game.name.clone();
            // The line under the name: why not, or how many fit.
            let note = if state[g].0 {
                "Checking…".to_string()
            } else if many {
                state[g].1.note(files.len(), game)
            } else {
                fits[0][g].as_ref().and_then(|f| f.reason(game)).unwrap_or_default()
            };
            let ok = can(g);
            let item = PopupMenuItem::element(move |_, cx| {
                v_flex()
                    .py_0p5()
                    .max_w(rems(20.))
                    .child(div().text_sm().truncate().child(name.clone()))
                    .when(!note.is_empty(), |d| {
                        d.child(div().text_xs().truncate().text_color(cx.theme().muted_foreground).child(note.clone()))
                    })
            })
            .icon(IconName::Download);
            sub = if ok {
                let (v, f, r) = (view.clone(), files.to_vec(), game.root.clone());
                sub.item(item.on_click(move |_, window, cx| {
                    v.update(cx, |this, cx| this.install_elsewhere(f.clone(), r.clone(), window, cx))
                }))
            } else {
                sub.item(item.disabled(true))
            };
        }
        sub
    }

    /// Gets the same mods into instance `to`: each from its source as the
    /// file made for `to`'s Minecraft and loader, else (same Minecraft and
    /// loader) a copy of the file. See `browse::install_same`. A mod that
    /// doesn't fit is left out, and the one result line says which.
    fn install_elsewhere(&mut self, files: Vec<String>, to: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let store = self.store.read(cx);
        let (Some(from), Some(into)) = (store.instance(&root).cloned(), store.instance(&to).cloned()) else { return };
        let what = match files.as_slice() {
            [f] => from.addon_by_file(f).map_or(f.clone(), |a| a.name.clone()),
            many => format!("{} mods", many.len()),
        };
        let allow = store.settings().allow_sources;
        let title = format!("Adding {what} to {}", into.name);
        store.spawn_instance_job(&to, title.clone(), move |job| {
            let mut into = into;
            crate::store::fresh(&mut into);
            let before = crate::store::Before::at(&into.root);
            let line = match files.as_slice() {
                [f] => hopper::browse::install_same(&from, f, &into, allow, job)?,
                _ => {
                    // One History row for the whole batch (the mods they needed
                    // included), so Undo there takes it back in one step too.
                    let _one = hopper::actor::batch(&into.root, hopper::actor::Who::you());
                    hopper::browse::install_many(&from, &files, &into, allow, job)?
                }
            };
            job.detail(line);
            job.show();
            Ok(crate::store::Msg::added(into.root.clone(), &before, None))
        });
        window.push_notification(Notification::info(title), cx);
    }

    /// Whether the rows show the Update / Changelog column.
    /// Fits the optional columns to the room. When the name would get
    /// less than NAME_MIN they step aside in order: Added, Author (into
    /// the name's tooltip), Side (to an icon by the name); then Update
    /// shrinks to its icon. Wide, the name stops at NAME_MAX. Only from
    /// widths known before layout, so it never flips back and forth.
    fn fit_columns(&mut self, window: &Window, cx: &App) {
        let room = self.room.unwrap_or_else(|| window.viewport_size().width / window.rem_size());
        let settings = self.store.read(cx).settings();
        let (no_author, no_side, no_date) =
            (col_hidden(settings, Col::Author), col_hidden(settings, Col::Side), col_hidden(settings, Col::Added));
        self.col_order = col_order(settings);
        let has_side = self.class != cf::CLASS_DATAPACKS && self.table.has_side && !no_side;
        let mut c = Cols { date: !self.tight && !no_date, author: !no_author, side: has_side, side_inline: false, cap: false, rm: true, action: true, pill_short: false, slim: false };
        let mut compact = self.compact;
        if self.name_room(room, &c, compact) < NAME_MIN {
            c.date = false;
        }
        // Packs: the Where pill narrows (short labels) before the author goes.
        if self.where_mode() && self.name_room(room, &c, compact) < NAME_MIN {
            c.pill_short = true;
        }
        if self.name_room(room, &c, compact) < NAME_MIN {
            c.author = false;
        }
        if has_side && self.name_room(room, &c, compact) < NAME_MIN {
            c.side = false;
            c.side_inline = true;
        }
        if self.name_room(room, &c, compact) < NAME_MIN {
            compact = true;
        }
        // Remove goes before the name gives way: it's in the ⋯ menu too.
        if self.name_room(room, &c, compact) < NAME_MIN {
            c.rm = false;
        }
        if self.name_room(room, &c, compact) < NAME_READ {
            c.action = false;
        }
        if self.name_room(room, &c, compact) < NAME_READ {
            c.slim = true;
        }
        c.cap = self.name_room(room, &c, compact) > NAME_MAX;
        self.name_w = self.name_room(room, &c, compact).min(NAME_MAX);
        self.cols = c;
        self.compact = compact;
    }

    /// The name column's width in rem with these columns, from the
    /// widths in `col_*` and the row's padding and gaps.
    fn name_room(&self, room: f32, c: &Cols, compact: bool) -> f32 {
        // List padding, row padding and border, tick, icon, On, ⋯ and Remove.
        if c.slim {
            // Margins, row padding and border, tick, On and ⋯: what is
            // left of the page is the name's (measured: 3.6 rem short of
            // the earlier estimate at zoom 200 beside Friends).
            let fixed = 2. * SLIM_MARGIN + 1.4 + 1.5 + SLIM_ON + SLIM_TRASH + 0.5;
            return room - fixed - SLIM_GAP * 3.;
        }
        let mut fixed = 3.0 + 1.4 + 1.5 + 2.5 + 4.0 + 4.0 - (trash_w(true) - trash_w(c.rm));
        // In-flow cells, the name included.
        let mut cells = 5;
        // Packs' grip sits in the row's padding, so no order column; only
        // the pill is wider than the Enabled switch.
        let pill = if c.pill_short { crate::pack_where::PILL_W_SHORT } else { crate::pack_where::PILL_W };
        for (on, w) in [
            (self.order_mode() && !self.where_mode(), 5.75),
            (self.where_mode(), pill - 4.75),
            (self.action_fits() && c.action, if compact { widgets::SPLIT_W_COMPACT + 0.25 } else { 9.5 }),
            (c.author, 10.0),
            (c.side, 3.0),
            (c.date, 6.0),
        ] {
            if on {
                fixed += w;
                cells += 1;
            }
        }
        room - fixed - 0.75 * (cells - 1) as f32
    }

    /// The name cell. Wide, it is NAME_MAX (it may still shrink) and a
    /// spacer after the actions takes the rest; a max width on a growing
    /// cell would share the room with the spacer instead.
    pub(crate) fn name_cell(&self) -> Div {
        // Room between the tag line and the Update button.
        // Clipped, so a name squeezed to nothing (a zoomed-in page) is cut
        // at its cell and never paints over the columns beside it.
        let d = div().min_w_0().overflow_hidden().pr_4();
        if self.cols.cap { d.flex_shrink(1.).w(rems(NAME_MAX)) } else { d.flex_1() }
    }

    /// Takes the room the capped name leaves, after the actions.
    pub(crate) fn spacer(&self) -> Option<Div> {
        self.cols.cap.then(|| div().flex_1())
    }

    pub(crate) fn action_fits(&self) -> bool {
        !self.tight || !self.table.updates.is_empty()
    }

    /// Whether the rows draw the Update / Changelog column this frame.
    pub(crate) fn show_action(&self) -> bool {
        self.action_fits() && self.cols.action
    }

    fn versions(
        &mut self,
        pid: u64,
        update: Option<hopper::cf::File>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A global or Paxi folder isn't the instance's own content, so its
        // packs get the one changelog (the update's, else the installed
        // file's) instead of the versions to switch between.
        if self.global_dir().is_some() || self.loose_pid(pid) || self.rep_pid(pid) {
            let root = self.root.clone();
            let head = self
                .table
                .inst
                .as_ref()
                .and_then(|i| i.addons.iter().find(|a| a.project_id == pid))
                .map(|a| (a.name.clone(), a.icon.clone()));
            if let Some(f) = update {
                return crate::versions::open_file(self.store.clone(), root, f, head, window, cx);
            }
            let found = self
                .table
                .inst
                .as_ref()
                .and_then(|i| i.addons.iter().find(|a| a.project_id == pid))
                .map(|a| (a.file_id, a.name.clone(), a.icon.clone()));
            match found {
                Some((file_id, name, icon)) if file_id != 0 => {
                    crate::versions::open_file_id(self.store.clone(), root, pid, file_id, name, icon, window, cx)
                }
                _ => self.open_peek(pid, cx),
            }
            return;
        }
        if let Some(root) = self.root.clone() {
            crate::versions::open(self.store.clone(), root, pid, false, update, window, cx);
        }
    }

    fn show_in_folder(&self, file: &str, cx: &App) {
        // A Hopper Server's data pack: its folder in the panel's Files.
        if self.remote
            && let Some(dir) = self.rep_dir(file)
        {
            return crate::pack_where::open_pack_dir(&dir, cx);
        }
        if let Some(dir) = self
            .global_dir()
            .or_else(|| self.rep_dir(file))
            .or_else(|| self.own_dir().filter(|_| self.is_loose(file)))
        {
            let path = Self::global_path(&dir, file);
            crate::store::reveal_path(&path);
            return;
        }
        let Some(root) = &self.root else { return };
        // On a Hopper Server: its mods folder in the panel's Files.
        if self.remote {
            if let Some(url) = hopper::hopperd::web_url(&root.join("mods")) {
                cx.open_url(&url);
            }
            return;
        }
        if let Some(inst) = self.store.read(cx).instance(root)
            && let Some(a) = inst.addon_by_file(file)
        {
            crate::store::reveal_path(&inst.addon_path(a));
        }
    }
}

/// Keeps `files` out of (or back in) update offers and version changes,
/// and tells CurseForge's own file so the CurseForge app agrees.
pub fn set_locks(
    store: &Entity<Store>,
    root: PathBuf,
    files: Vec<String>,
    locked: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let res = store.update(cx, |s, cx| {
        let res = s.set_locked_many(&root, &files, locked);
        cx.notify();
        res
    });
    if let Err(e) = res {
        window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx);
        return;
    }
    // A server's folder has no CurseForge app list to tell.
    if store.read(cx).is_server_list(&root) {
        return;
    }
    let store = store.clone();
    window
        .spawn(cx, async move |cx| {
            let root2 = root.clone();
            let r = cx
                .background_spawn(async move {
                    let mut synced = hopper::cf_instance::Synced::Nothing;
                    hopper::instances::Instance::update_on_disk(&root, |i| {
                        synced = match hopper::cf_instance::write_locks(i) {
                            Ok(s) => s,
                            Err(e) => {
                                log::warn!("writing CurseForge locks for {}: {e:#}", i.name);
                                hopper::cf_instance::Synced::Nothing
                            }
                        };
                    })
                    .map(|_| synced)
                })
                .await;
            cx.update(|window, cx| match r {
                // Pick up the new file time and cf_locked flags.
                Ok(hopper::cf_instance::Synced::Written) => {
                    store.read(cx).spawn(move || crate::store::Msg::InstanceChanged(root2))
                }
                Ok(hopper::cf_instance::Synced::CurseForgeOpen) => window.push_notification(
                    Notification::warning(
                        "Saved in Hopper. CurseForge is open, so it can still update these mods. Close it, then use Update CurseForge in the instance's Settings.",
                    ),
                    cx,
                ),
                _ => {}
            })
            .ok();
        })
        .detach();
}

/// How Risk shows in the review (the kind itself is hopper::install::Risk).
trait RiskUi {
    fn tag(self, cx: &App) -> gpui_kit::component::tag::Tag;
}

impl RiskUi for Risk {
    /// A tinted chip, like every chip.
    fn tag(self, cx: &App) -> gpui_kit::component::tag::Tag {
        let theme = cx.theme();
        match self {
            Risk::Patch => widgets::chip(theme.success).child(self.name()),
            Risk::Major => widgets::chip(theme.warning).child(self.name()),
            Risk::Pre => widgets::chip(theme.danger).child(self.name()),
        }
    }
}

/// One update in the review.
struct ReviewRow {
    update: Update,
    /// The same update for other copies of the pack (Paxi's, a world's),
    /// each replacing its own file.
    more: Vec<Update>,
    risk: Risk,
    name: String,
    icon: Option<PathBuf>,
    from: String,
    to: String,
    /// What would stop the game loading, by name (see [`load_problems`]).
    issues: Vec<String>,
    /// Required projects the instance lacks: id and, once looked up, the
    /// name (empty when the lookup failed).
    missing: Vec<(u64, Option<String>)>,
}

impl ReviewRow {
    /// One line on what would stop the game loading, if anything.
    fn problem(&self) -> Option<String> {
        let mut parts = self.issues.clone();
        for (_, name) in &self.missing {
            parts.push(match name.as_deref() {
                Some(n) if !n.is_empty() => format!("needs {n}, which isn't installed"),
                _ => "needs a mod that isn't installed".to_string(),
            });
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// The review before Update all: every pending update, grouped, with a box
/// to skip each one or a whole group.
struct UpdateReview {
    rows: Vec<ReviewRow>,
    /// Skipped, by project.
    skip: HashSet<u64>,
    /// Skipped only for a problem, and not touched since: ticked again if
    /// the problem turns out not to be one.
    held: HashSet<u64>,
    /// Ticks dragged down the list.
    paint: drag_pick::Paint,
}

impl UpdateReview {
    /// Names the required projects looked up; `None` is one that's
    /// installed after all (from the other site).
    fn resolve(&mut self, found: &[(u64, Option<String>)]) {
        for r in &mut self.rows {
            r.missing.retain_mut(|(id, name)| match found.iter().find(|(f, _)| f == id) {
                Some((_, None)) => false,
                Some((_, Some(n))) => {
                    *name = Some(n.clone());
                    true
                }
                None => true,
            });
            let pid = r.update.project_id;
            if r.issues.is_empty() && r.missing.is_empty() && self.held.remove(&pid) {
                self.skip.remove(&pid);
            }
        }
    }

    fn chosen(&self) -> Vec<Update> {
        self.rows
            .iter()
            .filter(|r| !self.skip.contains(&r.update.project_id))
            .flat_map(|r| std::iter::once(&r.update).chain(&r.more).cloned())
            .collect()
    }

    fn set_group(&mut self, risk: Risk, on: bool) {
        for r in self.rows.iter().filter(|r| r.risk == risk) {
            self.held.remove(&r.update.project_id);
            if on {
                self.skip.remove(&r.update.project_id);
            } else {
                self.skip.insert(r.update.project_id);
            }
        }
    }
}

impl Render for UpdateReview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rem = window.rem_size();
        let row_h = rems(2.);
        let groups: Vec<(Risk, Vec<&ReviewRow>)> = [Risk::Patch, Risk::Major, Risk::Pre]
            .into_iter()
            .map(|g| (g, self.rows.iter().filter(|r| r.risk == g).collect::<Vec<_>>()))
            .filter(|(_, rows)| !rows.is_empty())
            .collect();
        // Rows whose new file would stop the game loading.
        let n_bad = self.rows.iter().filter(|r| r.problem().is_some()).count();
        // As tall as the list, up to the window less the dialog's top
        // offset, title and footer (the same math as every dialog, see
        // versions.rs); then the list scrolls.
        let want = row_h.to_pixels(rem) * self.rows.len() as f32
            + rem * (4. + 3. * groups.len() as f32 + n_bad as f32 + if n_bad > 0 { 1.5 } else { 0. });
        let room = (window.viewport_size().height - rem * crate::widgets::DIALOG_CHROME_FOOTER).max(rem * 12.);
        let summary = h_flex().gap_2().flex_wrap().children(groups.iter().map(|(g, rows)| {
            let picked = rows.iter().filter(|r| !self.skip.contains(&r.update.project_id)).count();
            h_flex()
                .gap_1()
                .child(g.tag(cx))
                .child(widgets::caption(format!("{picked} of {}", rows.len()), cx).text_xs())
        }));
        let bad_note = (n_bad > 0).then(|| {
            h_flex()
                .gap_1p5()
                .text_sm()
                .text_color(theme.danger)
                .child(Icon::new(IconName::TriangleAlert).small().flex_none())
                .child(
                    div().min_w_0().child(if n_bad == 1 {
                        "1 would stop the game loading: left unticked".to_string()
                    } else {
                        format!("{n_bad} would stop the game loading: left unticked")
                    }),
                )
        });
        let sections = groups.iter().map(|(g, rows)| {
            let g = *g;
            let picked = rows.iter().filter(|r| !self.skip.contains(&r.update.project_id)).count();
            let key = match g {
                Risk::Patch => "patch",
                Risk::Major => "major",
                Risk::Pre => "pre",
            };
            v_flex()
                .child(
                    h_flex()
                        .gap_2()
                        .py_1()
                        .child(
                            Checkbox::new(ElementId::Name(format!("review-group:{key}").into()))
                                .checked(picked == rows.len())
                                .on_click(cx.listener(move |this, v: &bool, window, cx| {
                                    this.set_group(g, *v);
                                    // The footer's count is the dialog's.
                                    window.refresh();
                                    cx.notify();
                                })),
                        )
                        .child(g.tag(cx))
                        .child(widgets::caption(g.note(rows.len()), cx).text_xs().min_w_0()),
                )
                .children(rows.iter().map(|r| {
                    let pid = r.update.project_id;
                    let on = !self.skip.contains(&pid);
                    let problem = r.problem();
                    // Skipped rows fade; their warning stays readable.
                    let dim = |d: Div| if on { d } else { d.opacity(0.55) };
                    // Press a box and drag down the list: the rows crossed
                    // take its new state.
                    let view = cx.entity();
                    let set = std::rc::Rc::new(move |v: usize, window: &mut Window, cx: &mut App| {
                        view.update(cx, |this, cx| {
                            let changed = if v == 1 { this.skip.remove(&pid) } else { this.skip.insert(pid) };
                            if changed {
                                this.held.remove(&pid);
                                window.refresh();
                                cx.notify();
                            }
                        })
                    });
                    let (s1, s2, paint) = (set.clone(), set.clone(), self.paint.clone());
                    drag_pick::paint_row(h_flex(), &self.paint, "review", move |v, w, cx| s1(v, w, cx))
                        .min_h(row_h)
                        .pl_6()
                        .gap_2()
                        .child(drag_pick::paint_option(div(), &self.paint, "review", usize::from(!on), move |v, w, cx| s2(v, w, cx)).child(
                            Checkbox::new(("review-row", pid as usize))
                                .checked(on)
                                .on_click(cx.listener(move |this, v: &bool, window, cx| {
                                    // The press already set it.
                                    if paint.active(&"review".into()) {
                                        return;
                                    }
                                    this.held.remove(&pid);
                                    if *v {
                                        this.skip.remove(&pid);
                                    } else {
                                        this.skip.insert(pid);
                                    }
                                    window.refresh();
                                    cx.notify();
                                })),
                        ))
                        .child(dim(div().flex_none().child(widgets::thumb(r.icon.as_deref(), rems(1.25), cx))))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(dim(div().text_sm().truncate().child(r.name.clone())))
                                .when_some(problem, |c, p| {
                                    let tip = SharedString::from(p.clone());
                                    c.child(
                                        h_flex()
                                            .id(("review-problem", pid as usize))
                                            .gap_1()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(theme.danger)
                                            .child(Icon::new(IconName::TriangleAlert).xsmall().flex_none())
                                            .child(div().min_w_0().truncate().child(p))
                                            .tooltip(move |w, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(format!(
                                                    "{tip}. Hopper doesn't add or turn on mods with an update."
                                                ))
                                                .build(w, cx)
                                            }),
                                    )
                                }),
                        )
                        .child(dim(
                            // The versions on a tinted chip, like the mods list's.
                            h_flex()
                                .flex_none()
                                .max_w(rems(14.))
                                .min_w_0()
                                .gap_1()
                                .px_1p5()
                                .rounded(crate::theme::radius_sm())
                                .bg(theme.primary.opacity(widgets::alpha::TINT))
                                .text_xs()
                                .child(div().min_w_0().truncate().text_color(crate::theme::chip_ink(theme.muted_foreground)).child(r.from.clone()))
                                .child(Icon::new(IconName::ArrowRight).xsmall().flex_none().text_color(theme.primary))
                                .child(div().min_w_0().truncate().text_color(crate::theme::chip_ink(theme.primary)).child(r.to.clone())),
                        ))
                }))
        });
        v_flex()
            .h(want.min(room))
            .gap_3()
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().text_color(cx.theme().muted_foreground).child(
                        "You can undo it from History when it's done.",
                    ))
                    .child(summary)
                    .children(bad_note),
            )
            .child(
                div()
                    .id("review-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(v_flex().gap_3().children(sections)),
            )
    }
}

/// A mod an update replaced: its entry and file before, and where the old
/// file went.
#[derive(Clone)]
struct Replaced {
    old: Addon,
    original: PathBuf,
    backup: PathBuf,
}

/// What a batch of updates replaced, taken before it starts so the toast can
/// name the versions and Undo can put the old files back.
pub(crate) struct UpdateWatch {
    root: PathBuf,
    olds: Vec<(Addon, PathBuf)>,
    labels: HashMap<u64, (String, String, String)>,
    since: u64,
}

impl UpdateWatch {
    pub(crate) fn capture(store: &Store, root: &Path, updates: &[Update], global: bool) -> Self {
        // What the toast names once it's done.
        let labels = updates
            .iter()
            .map(|u| {
                let (from, to) = u.versions();
                (u.project_id, (u.name.clone(), from, to))
            })
            .collect();
        // Each mod as it is now, and where its file is.
        let olds = if global {
            Vec::new()
        } else {
            store
                .instance(root)
                .map(|inst| {
                    updates
                        .iter()
                        .filter_map(|u| inst.addons.iter().find(|a| a.project_id == u.project_id && !a.locked))
                        .map(|a| (a.clone(), inst.addon_path(a)))
                        .collect()
                })
                .unwrap_or_default()
        };
        // Backup folders are named by the second; allow for a tick.
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .saturating_sub(1);
        UpdateWatch { root: root.to_path_buf(), olds, labels, since }
    }

    /// Call after the updates were handed to the store: waits for the update
    /// job (and anything else on the instance) to end, then shows the toast.
    pub(crate) fn start(self, store: &Entity<Store>, window: &mut Window, cx: &mut App) {
        let UpdateWatch { root, olds, labels, since } = self;
        if olds.is_empty() || !store.read(cx).queues_updates(&root) {
            return;
        }
        let store = store.clone();
        window
            .spawn(cx, async move |cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    let Ok(done) = cx.update(|_, cx| {
                        let s = store.read(cx);
                        !s.queues_updates(&root) && !s.is_busy(&root)
                    }) else {
                        return;
                    };
                    if done {
                        break;
                    }
                }
                // The saved instance says which files changed.
                let r2 = root.clone();
                let sum = cx.background_spawn(async move { BulkSum::read(&r2, olds, since, &labels) }).await;
                let Some(sum) = sum else { return };
                cx.update(|window, cx| sum.notify(store, root, window, cx)).ok();
            })
            .detach();
    }
}

/// Starts `updates` on an instance and toasts how it went, with Undo. For
/// update buttons outside the mod list (mod page, version picker).
pub(crate) fn run_updates_toasted(store: &Entity<Store>, root: &Path, updates: Vec<Update>, window: &mut Window, cx: &mut App) {
    let watch = UpdateWatch::capture(store.read(cx), root, &updates, false);
    store.read(cx).run_updates(root, updates);
    watch.start(store, window, cx);
}
/// How a reviewed Update all went.
struct BulkSum {
    updated: usize,
    failed: usize,
    /// Waiting for Hopper's download window (website-only files).
    web: usize,
    replaced: Vec<Replaced>,
    /// What each updated mod went from and to, in list order: name, old
    /// version, new version.
    changes: Vec<(String, String, String)>,
}

/// Marks the "Updated ..." toast so its timer can close it.
struct UpdatedToast;

/// How long the update toast stays: long enough to read the names and reach
/// for Undo (the kit's own autohide is 5 s).
const UPDATED_TOAST_SECS: u64 = 15;

/// The toast's words: the mod and its versions, or the first mod and how
/// many more. `failed` and `web` add what didn't go through.
fn updated_text(changes: &[(String, String, String)], failed: usize, web: usize) -> String {
    let mut text = match changes {
        [] => "Updated 0 mods".to_string(),
        [first, rest @ ..] => {
            let (name, from, to) = first;
            let one = match (from.as_str(), to.as_str()) {
                ("", "") => format!("Updated {name}"),
                // File names that don't say a version: "yours" isn't one.
                ("" | "yours", to) => format!("Updated {name} to {to}"),
                (from, "") => format!("Updated {name} from {from}"),
                (from, to) => format!("Updated {name} {from} to {to}"),
            };
            match rest.len() {
                0 => one,
                n => format!("{one} and {n} more"),
            }
        }
    };
    if failed > 0 {
        text.push_str(&format!(", {failed} failed (the task list says why)"));
    }
    if web > 0 {
        text.push_str(&format!(", {web} coming from the website"));
    }
    text.push('.');
    text
}

impl BulkSum {
    /// Reads the saved instance and the backups (off the UI thread).
    /// `labels` is each update's name and versions, by project.
    fn read(root: &Path, olds: Vec<(Addon, PathBuf)>, since: u64, labels: &HashMap<u64, (String, String, String)>) -> Option<Self> {
        let after = hopper::instances::load(root)?;
        let web: HashSet<u64> = hopper::modpack::pending_downloads(&after).iter().map(|p| p.project_id).collect();
        let mut sum = BulkSum { updated: 0, failed: 0, web: 0, replaced: Vec::new(), changes: Vec::new() };
        for (old, original) in olds {
            let now = after.addons.iter().find(|a| a.project_id == old.project_id);
            match now {
                Some(a) if a.file_id != old.file_id || a.file_name != old.file_name => {
                    sum.updated += 1;
                    sum.changes.push(labels.get(&old.project_id).cloned().unwrap_or_else(|| (old.name.clone(), String::new(), String::new())));
                    // None when the new file took the old one's name, or the
                    // game still holds the old one.
                    if let Some(backup) = find_backup(root, &original, since) {
                        sum.replaced.push(Replaced { old, original, backup });
                    }
                }
                _ if web.contains(&old.project_id) => sum.web += 1,
                _ => sum.failed += 1,
            }
        }
        Some(sum)
    }

    /// "Updated Sodium 0.5.1 to 0.5.2 and 2 more", with Undo when the old
    /// files can go back. Stays 15 s, or until closed.
    fn notify(self, store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
        let text = updated_text(&self.changes, self.failed, self.web);
        // One key per toast: a second Update all doesn't replace this one,
        // and the timer below closes only its own.
        let key = SharedString::from(format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())));
        let note = if self.failed > 0 { Notification::warning(text) } else { Notification::success(text) };
        let note = note.id1::<UpdatedToast>(key.clone()).autohide(false);
        let timer_key = key;
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(UPDATED_TOAST_SECS)).await;
                cx.update(|window, cx| window.remove_notification1::<UpdatedToast>(timer_key, cx)).ok();
            })
            .detach();
        let replaced = self.replaced;
        if replaced.is_empty() {
            window.push_notification(note, cx);
            return;
        }
        let undone = Rc::new(std::cell::Cell::new(false));
        let note = note.action_below(move |_, _, cx| {
            let (store, root, replaced, undone) = (store.clone(), root.clone(), replaced.clone(), undone.clone());
            Button::new("undo-update")
                .label("Undo")
                .disabled(undone.get())
                .on_click(cx.listener(move |note, _, window, cx| {
                    if !undone.replace(true) {
                        undo_update(&store, root.clone(), replaced.clone(), window, cx);
                    }
                    note.dismiss(window, cx);
                }))
        });
        window.push_notification(note, cx);
    }
}

/// Puts the old files of an Update all back. The new files go to backups
/// too, so nothing is lost either way.
fn undo_update(store: &Entity<Store>, root: PathBuf, items: Vec<Replaced>, window: &mut Window, cx: &mut App) {
    let s = store.read(cx);
    let Some(mut inst) = s.instance(&root).cloned() else {
        window.push_notification(Notification::error("That instance is gone."), cx);
        return;
    };
    s.spawn_instance_job(&root, "Undoing update", move |job| {
        crate::store::fresh(&mut inst);
        let mut back = 0;
        for it in &items {
            if !hopper::backups::exists(&it.backup) {
                job.note(format!("{}: it isn't in History any more", it.old.name));
                continue;
            }
            // Kept as a note of where to get it: download it again first.
            if let Err(e) = hopper::backups::materialize(&it.backup) {
                job.note(format!("{e:#}"));
                continue;
            }
            if let Some(i) = inst.addons.iter().position(|a| a.project_id == it.old.project_id) {
                let path = inst.addon_path(&inst.addons[i]);
                if path == it.original {
                    job.note(format!("{}: the new file has the old one's name; left it", it.old.name));
                    continue;
                }
                if path.exists() {
                    hopper::sync::backup_into(&inst.root, &path)?;
                }
                inst.addons.remove(i);
            }
            if it.original.exists() {
                job.note(format!("{} is back already; left it alone", it.original.display()));
            } else if std::fs::rename(&it.backup, &it.original).is_err() {
                std::fs::copy(&it.backup, &it.original)?;
                std::fs::remove_file(&it.backup)?;
            }
            inst.addons.retain(|a| !a.file_name.eq_ignore_ascii_case(&it.old.file_name));
            inst.addons.push(it.old.clone());
            back += 1;
        }
        inst.save()?;
        job.detail(format!("Rolled back {back} files"));
        Ok(crate::store::Msg::InstanceChanged(inst.root.clone()))
    });
    // Once it's done, look for updates again so the undone ones are offered.
    let store = store.clone();
    window
        .spawn(cx, async move |cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                let Ok(busy) = cx.update(|_, cx| store.read(cx).is_busy(&root)) else { return };
                if !busy {
                    break;
                }
            }
            cx.update(|_, cx| {
                store.update(cx, |s, cx| {
                    s.check_updates(&root, true);
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
}

/// Badges for a row.
#[derive(Clone, Copy)]
struct Flags {
    /// Added by the user on top of the instance's modpack.
    added: bool,
    /// Switched on in game (resource pack or shader).
    in_use: bool,
    /// Added in the last three days.
    new: bool,
    /// A resource pack in use: its place in game order.
    rank: Option<usize>,
}

impl Picks for AddonsView {
    fn picks(&mut self) -> &mut PickState {
        &mut self.pick
    }

    fn pick_list(&self) -> (UniformListScrollHandle, usize) {
        (self.scroll.clone(), self.table.rows.len())
    }

    fn pick_changed(&mut self, p: &DragPick, cx: &mut Context<Self>) -> SharedString {
        match p.kind {
            Sweep::Tick => {
                self.selected = p.apply(|i| self.row_file(i));
                p.tick_label()
            }
            // Only the switches that change.
            Sweep::Switch => {
                self.swept = p
                    .rows()
                    .filter_map(|i| self.row_switch(i))
                    .filter(|(_, on)| *on != p.on)
                    .map(|(f, _)| f)
                    .collect();
                let (verb, none) = match (self.order_mode(), p.on) {
                    (true, true) => ("Using", "All in use"),
                    (true, false) => ("Not using", "None in use"),
                    (false, true) => ("Turning on", "All on"),
                    (false, false) => ("Turning off", "All off"),
                };
                DragPick::count_label(verb, none, self.swept.len())
            }
            Sweep::Action => {
                self.swept = p.rows().filter_map(|i| self.row_update(i, cx)).map(|(f, _)| f).collect();
                DragPick::count_label("Updating", "No updates", self.swept.len())
            }
        }
    }

    fn pick_commit(&mut self, p: DragPick, window: &mut Window, cx: &mut Context<Self>) {
        self.swept.clear();
        match p.kind {
            Sweep::Tick => {}
            // All at once, so the mods they need (or that need them) are
            // checked once, for the lot.
            Sweep::Switch => {
                let files: Vec<String> = p
                    .rows()
                    .filter_map(|i| self.row_switch(i))
                    .filter(|(_, on)| *on != p.on)
                    .map(|(f, _)| f)
                    .collect();
                if !files.is_empty() {
                    self.toggle(files, p.on, window, cx);
                }
            }
            Sweep::Action => {
                let ups: Vec<Update> = p.rows().filter_map(|i| self.row_update(i, cx)).map(|(_, u)| u).collect();
                if !ups.is_empty() {
                    self.settle.clicked();
                    self.run_updates_toasted(ups, window, cx);
                }
            }
        }
        cx.notify();
    }
}

impl AddonsView {
    /// The tab's empty state when it has nothing in it and no search or
    /// filter is on: the same block at the same height on every content
    /// tab, worded for the tab, with one button to add some.
    fn bare_empty(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.class == cf::CLASS_DATAPACKS && self.locs.is_empty() {
            return Some(widgets::empty_top(self.no_datapack_folders(cx)).into_any_element());
        }
        let filtered = !(self.query.is_empty() && self.show == Show::All && !self.added_only && !self.cfg_changed_only);
        // A global folder or world picked has its own empty state, in the table.
        if filtered || self.global_dir().is_some() {
            return None;
        }
        // Group headings alone (packs) aren't content.
        let any = self.table.rows.iter().any(|r| matches!(r, Row::Addon(_) | Row::Loose(_) | Row::Copies(..)));
        (!any).then(|| widgets::empty_top(self.content_empty(cx)).into_any_element())
    }

    /// "No mods yet" and the like, per tab, with the button that adds some.
    fn content_empty(&self, cx: &mut Context<Self>) -> Div {
        let (icon, title, body, add) = match self.class {
            cf::CLASS_RESOURCE_PACKS => (
                IconName::Image,
                "No resource packs yet",
                "They change how blocks, items and menus look. Find some, or drop .zip files on the window.",
                "Add resource packs",
            ),
            cf::CLASS_SHADERS => (
                IconName::Sun,
                "No shaders yet",
                "Shaders add light, shadows and water effects. They need Iris or Oculus.",
                "Add shaders",
            ),
            cf::CLASS_DATAPACKS => (
                IconName::Database,
                "No data packs yet",
                "They change recipes, loot and world generation, in every world or one.",
                "Add data packs",
            ),
            _ if self.server => (
                IconName::Package,
                "No mods yet",
                "Add mods, or drop mod files on the window.",
                "Add mods",
            ),
            _ => (
                IconName::Package,
                "No mods yet",
                "Add mods, or drop mod files on the window.",
                "Add mods",
            ),
        };
        // A Hopper Server's data packs are added in its web UI for now
        // (Browse installs into it through its mods route only).
        let can_add = !(self.remote && self.class == cf::CLASS_DATAPACKS);
        // With mods from links on, the empty tab offers that way too: the
        // Add content menu that holds it only shows once something is listed.
        let links = can_add && self.links_menu(cx);
        widgets::empty_state(icon, title, Some(body.into()), cx).when(can_add, |d| {
            d.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .justify_center()
                    .child(
                        Button::new("empty-add")
                            .small()
                            .primary()
                            .icon(IconName::Plus)
                            .label(add)
                            .on_click(cx.listener(|this, _, _, cx| this.add_content(cx))),
                    )
                    .when(links, |r| {
                        r.child(
                            Button::new("empty-add-link")
                                .small()
                                .outline()
                                .icon(IconName::Link)
                                .label("From GitHub or a link…")
                                .on_click(cx.listener(|this, _, window, cx| this.add_from_link(window, cx))),
                        )
                    }),
            )
        })
    }
}

impl Render for AddonsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _t = crate::frame_log::span("addons.render");
        // The rows' logos are marked again as they lay out.
        self.logos.clear(cx.entity_id());
        let peek_open = self.peek.read(cx).is_open();
        self.compact = peek_open;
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
                return div().px_6().pt_4().child(widgets::skeleton_rows(6, rems(ROW_H), cx)).into_any_element();
            }
            return div().into_any_element();
        };
        // A Hopper Server's data packs: being read, or out of reach.
        match self.remote_waiting() {
            Some(Some(e)) => {
                return widgets::empty_state(IconName::TriangleAlert, "Can't read this server's data packs", Some(e.into()), cx)
                    .into_any_element();
            }
            Some(None) => return div().px_6().pt_4().child(widgets::skeleton_rows(6, rems(ROW_H), cx)).into_any_element(),
            None => {}
        }
        // Nothing here at all (data packs: not even a folder for them): the
        // tab's empty state, with no toolbar or columns, like Worlds.
        if let Some(empty) = self.bare_empty(cx) {
            return empty;
        }
        // A drag that ended anywhere: the headings stop saying "Drop here".
        if self.wh.dragging.is_some() && !cx.has_active_drag() {
            self.wh.dragging = None;
        }
        let tabs = self.location_row(cx);
        let global_head = self.location_caption(cx);
        let updates = self.table.updates.clone();
        let rows = self.table.rows.clone();
        // Narrow with the instance list open: offer its room, once.
        let hint = self.class == cf::CLASS_MODS
            && self.list_open
            && !self.hint_gone
            && self.room.is_some()
            && window.viewport_size().width < px(1100.);
        let toolbar = self.toolbar(&inst, &updates, hint, cx);
        let bulk = self.bulk_bar(&inst, &updates, cx);
        let header = self.header(&rows, &inst, cx);
        let count = rows.len();
        let body: AnyElement = if count == 0 {
            let filtered = !(self.query.is_empty() && self.show == Show::All && !self.added_only && !self.cfg_changed_only);
            // Only the Updates filter on, and nothing to update.
            let up_to_date = self.show == Show::Updates && self.query.is_empty() && !self.added_only;
            // Only the pack's own mods have newer files: say so, and list them.
            let n_pack = self.table.pack_ups.by_pid.len();
            let state = if up_to_date && n_pack > 0 {
                widgets::empty_state(
                    IconName::CircleCheck,
                    "Your mods are up to date",
                    Some("Some mods the pack ships have newer files. They update one at a time.".into()),
                    cx,
                )
                .child(
                    Button::new("empty-pack-newer")
                        .small()
                        .outline()
                        .label(format!("Newer than the pack ships ({n_pack})"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show = Show::PackNewer;
                            cx.notify();
                        })),
                )
            } else if up_to_date {
                widgets::empty_state(
                    IconName::CircleCheck,
                    "All up to date",
                    Some("Every item here is on its newest version.".into()),
                    cx,
                )
                .child(
                    Button::new("empty-show-all")
                        .small()
                        .outline()
                        .label("Show all")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show = Show::All;
                            cx.notify();
                        })),
                )
            } else if filtered {
                widgets::empty_state(
                    IconName::Search,
                    "Nothing matches",
                    Some("No item here fits the search and filters.".into()),
                    cx,
                )
                .child(
                    Button::new("empty-clear")
                        .small()
                        .outline()
                        .label("Clear search and filters")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.search.update(cx, |s, cx| s.set_value("", window, cx));
                            this.query.clear();
                            this.show = Show::All;
                            this.added_only = false;
                            this.cfg_changed_only = false;
                            cx.notify();
                        })),
                )
            } else if let Some(empty) = self.location_empty(cx) {
                empty
            } else {
                self.content_empty(cx)
            };
            widgets::empty_top(state).into_any_element()
        } else {
            // The list measures its first row twice before drawing the rows
            // on screen (see `render_rows`).
            self.measuring = 2;
            div()
                .id("addon-table")
                .on_drag_move::<PickDrag>(cx.listener(|this, e: &DragMoveEvent<PickDrag>, window, cx| {
                    let row_h = rems(ROW_H).to_pixels(window.rem_size());
                    drag_pick::moved(this, e.event.position.y, row_h, window, cx)
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, w, cx| drag_pick::released(this, w, cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, w, cx| drag_pick::released(this, w, cx)))
                .on_hover(cx.listener(|this, h: &bool, _, _| this.settle.pointer_in = *h))
                // The mouse takes over: the key cursor's row stops showing
                // its controls, and a menu that closed without saying so
                // lets its row go too.
                .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, _, cx| {
                    if this.keys {
                        this.keys = false;
                        cx.notify();
                    }
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.menu_for = None))
                .track_focus(&self.focus)
                .key_context("AddonsTable")
                .on_action(cx.listener(|this, _: &RowUp, _, cx| this.on_row_key(-1, cx)))
                .on_action(cx.listener(|this, _: &RowDown, _, cx| this.on_row_key(1, cx)))
                .on_action(cx.listener(|this, _: &RowPageUp, _, cx| this.on_row_key(-10, cx)))
                .on_action(cx.listener(|this, _: &RowPageDown, _, cx| this.on_row_key(10, cx)))
                .on_action(cx.listener(|this, _: &RowFirst, _, cx| this.move_cursor(0, cx)))
                .on_action(cx.listener(|this, _: &RowLast, _, cx| this.move_cursor(isize::MAX, cx)))
                .on_action(cx.listener(Self::on_toggle))
                .on_action(cx.listener(Self::on_open))
                .on_action(cx.listener(|this, _: &RowStretchUp, _, cx| this.stretch(-1, cx)))
                .on_action(cx.listener(|this, _: &RowStretchDown, _, cx| this.stretch(1, cx)))
                .on_action(cx.listener(|this, _: &RowPickAll, _, cx| this.pick_all(cx)))
                .on_action(cx.listener(|this, _: &RowRemove, w, cx| this.on_remove_key(w, cx)))
                .on_action(cx.listener(|this, _: &RowPickNone, _, cx| {
                    // Nothing picked: Esc goes on to close the panel or page.
                    if this.selected.is_empty() {
                        cx.propagate();
                        return;
                    }
                    this.selected.clear();
                    cx.notify();
                }))
                .flex_1()
                .min_h_0()
                .relative()
                .child(
                    uniform_list(
                        "addon-rows",
                        count,
                        cx.processor(|this, range: Range<usize>, window, cx| {
                            this.render_rows(range, window, cx)
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .size_full()
                    .map(|l| if self.cols.slim { l.px(rems(SLIM_MARGIN)) } else { l.px_6() })
                    // Room for the floating selection bar under the last row.
                    .map(|l| if self.selected.is_empty() { l.pb_4() } else { l.pb_20() }),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };
        let list = v_flex()
            .gap_3()
            .children(tabs)
            .children(global_head)
            .child(toolbar)
            .child(v_flex().flex_1().min_h_0().child(header).child(body));
        list.size_full().relative().children(bulk).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{find_backup, Rail, Show};

    #[test]
    fn updated_toast_names_the_mod_and_versions() {
        let c = |n: &str, a: &str, b: &str| (n.to_string(), a.to_string(), b.to_string());
        assert_eq!(super::updated_text(&[c("Sodium", "0.5.1", "0.5.2")], 0, 0), "Updated Sodium 0.5.1 to 0.5.2.");
        assert_eq!(
            super::updated_text(&[c("Sodium", "0.5.1", "0.5.2"), c("Lithium", "1", "2"), c("Iris", "3", "4")], 0, 0),
            "Updated Sodium 0.5.1 to 0.5.2 and 2 more."
        );
        assert_eq!(super::updated_text(&[c("Pack", "yours", "2026-11-02")], 0, 0), "Updated Pack to 2026-11-02.");
        assert_eq!(super::updated_text(&[c("Iris", "", "")], 1, 2), "Updated Iris, 1 failed (the task list says why), 2 coming from the website.");
        assert_eq!(super::updated_text(&[], 2, 0), "Updated 0 mods, 2 failed (the task list says why).");
    }


    #[test]
    fn pack_mods_label_names_a_newer_pack_only_when_there_is_one() {
        assert_eq!(super::pack_mods_label(3, Some("8.6")), "Pack mods can update separately (3) · pack v8.6 is out");
        assert_eq!(super::pack_mods_label(1, Some("v2.9.3")), "Pack mods can update separately (1) · pack v2.9.3 is out");
        assert_eq!(super::pack_mods_label(2, None), "Pack mods can update separately (2)");
        assert_eq!(super::pack_mods_label(2, Some("")), "Pack mods can update separately (2)");
        assert_eq!(
            super::pack_update_note("1.2"),
            "The pack ships 1.2. Players on the pack keep 1.2; the server will differ until the pack updates."
        );
    }

    #[test]
    fn rail_pick_keeps_toggles_and_toggle_keeps_pick() {
        // Updates picked, then Your mods on: both hold.
        let (s, a, c) = Rail::Show(Show::Updates).apply(Show::All, false, false);
        let (s, a, c) = Rail::Added.apply(s, a, c);
        assert_eq!((s, a, c), (Show::Updates, true, false));
        // Config changed on too, then another pick keeps both toggles.
        let (s, a, c) = Rail::Cfg.apply(s, a, c);
        let (s, a, c) = Rail::Show(Show::Disabled).apply(s, a, c);
        assert_eq!((s, a, c), (Show::Disabled, true, true));
        // A toggle flips off again without touching the pick.
        let (s, a, c) = Rail::Added.apply(s, a, c);
        assert_eq!((s, a, c), (Show::Disabled, false, true));
    }

    #[test]
    fn finds_the_newest_backup_of_a_removed_file() {
        let root = std::env::temp_dir().join(format!("hopper-undo-test-{}", std::process::id()));
        let b = root.join(hopper::sync::BACKUP_DIR);
        for (dir, name) in [("100", "a.jar"), ("200", "a.jar"), ("200", "2-a.jar"), ("200", "b.jar")] {
            std::fs::create_dir_all(b.join(dir)).unwrap();
            std::fs::write(b.join(dir).join(name), "x").unwrap();
        }
        let original = root.join("mods").join("a.jar");
        assert_eq!(find_backup(&root, &original, 150), Some(b.join("200").join("2-a.jar")));
        assert_eq!(find_backup(&root, &original, 300), None);
        assert_eq!(find_backup(&root, &root.join("mods").join("c.jar"), 0), None);
        // Real `sync::backup_into` lands where it looks.
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods").join("c.jar"), "y").unwrap();
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 1;
        let moved = hopper::sync::backup_into(&root, &root.join("mods").join("c.jar"))
            .unwrap()
            .unwrap();
        assert_eq!(find_backup(&root, &root.join("mods").join("c.jar"), since), Some(moved));
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// What a mod row's menu needs for its source items.
#[derive(Clone)]
struct SrcMenu {
    name: String,
    /// The source's chip label and page, when it follows one.
    source: Option<(&'static str, String)>,
}
