//! The table's columns: widths, order, header, sorting and fitting them to the room.

use super::{AddonsView, SortCol, Row};
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::instances::{Addon, Instance};
use hopper::update_list::in_class;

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

/// The name column's narrowest (columns step aside below it) and widest
/// (on wide windows the actions follow the name instead of the far edge).
const NAME_MIN: f32 = 16.0;
pub(super) const NAME_MAX: f32 = 40.0;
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
pub(super) const SLIM_MARGIN: f32 = 0.75;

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

impl AddonsView {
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
    pub(super) fn sort_button(&self, has_pack: bool, icon_only: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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

    pub(super) fn header(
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

    /// Whether the rows show the Update / Changelog column.
    /// Fits the optional columns to the room. When the name would get
    /// less than NAME_MIN they step aside in order: Added, Author (into
    /// the name's tooltip), Side (to an icon by the name); then Update
    /// shrinks to its icon. Wide, the name stops at NAME_MAX. Only from
    /// widths known before layout, so it never flips back and forth.
    pub(super) fn fit_columns(&mut self, window: &Window, cx: &App) {
        self.has_beta = self.root.as_ref().is_some_and(|r| self.store.read(cx).has_betas(r));
        let room = self.room.unwrap_or_else(|| window.viewport_size().width / window.rem_size());
        let settings = self.store.read(cx).settings();
        let (no_author, no_side, no_date) =
            (col_hidden(settings, Col::Author), col_hidden(settings, Col::Side), col_hidden(settings, Col::Added));
        self.col_order = col_order(settings);
        let has_side = self.class != cf::CLASS_DATAPACKS && self.table.has_side && !no_side;
        // Data packs: a column no row fills is only a heading over nothing.
        let (has_author, has_date) = match (&self.table.inst, self.class) {
            (Some(inst), cf::CLASS_DATAPACKS) => filled_columns(inst.addons.iter().filter(|a| in_class(a, self.class))),
            _ => (true, true),
        };
        let mut c = Cols { date: !self.tight && !no_date && has_date, author: !no_author && has_author, side: has_side, side_inline: false, cap: false, rm: true, action: true, pill_short: false, slim: false };
        // Keep the Update button full & consistent across all widths; drop
        // lower-priority columns (Added -> Side -> Author) before touching it.
        let compact = false;
        if self.name_room(room, &c, compact) < NAME_MIN {
            c.date = false;
        }
        // Packs: the Where pill narrows (short labels) before Side/Author go.
        if self.where_mode() && self.name_room(room, &c, compact) < NAME_MIN {
            c.pill_short = true;
        }
        if has_side && self.name_room(room, &c, compact) < NAME_MIN {
            c.side = false;
            c.side_inline = true;
        }
        if self.name_room(room, &c, compact) < NAME_MIN {
            c.author = false;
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
        // What the cell really gets, for the chips that fit themselves to it.
        // `name_room` takes the On column as 4 rem and ⋯ / Remove as 4 (2.25
        // without Remove); they are 4.75 and 5.5 (3.75). When columns step
        // aside is tuned to its own number, so that stays.
        let drawn = if c.slim { 0. } else { 2.25 };
        self.name_w = (self.name_room(room, &c, compact) - drawn).min(NAME_MAX);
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
            (self.action_fits() && c.action, (if compact { widgets::SPLIT_W_COMPACT + 0.25 } else { 9.5 })),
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
        !self.tight || !self.table.updates.is_empty() || self.has_beta
    }

    /// Whether the rows draw the Update / Changelog column this frame.
    pub(crate) fn show_action(&self) -> bool {
        self.action_fits() && self.cols.action
    }
}

/// Whether any row has an author (or who published it), and any a date
/// that shows: a server's packs carry a 1970 placeholder, drawn as nothing.
fn filled_columns<'a>(rows: impl Iterator<Item = &'a Addon>) -> (bool, bool) {
    rows.fold((false, false), |(author, date), a| {
        let by = !a.author.is_empty() || a.source.as_ref().is_some_and(|s| !s.publisher.is_empty());
        (author || by, date || !hopper::time::relative(&a.date_added).is_empty())
    })
}

#[cfg(test)]
mod filled_tests {
    use super::{Addon, filled_columns};

    #[test]
    fn a_column_counts_as_filled_when_one_row_has_it() {
        let bare = Addon::default();
        let by = Addon { author: "a".into(), ..Addon::default() };
        let dated = Addon { date_added: "2027-01-01T00:00:00Z".into(), ..Addon::default() };
        let epoch = Addon { date_added: "1970-01-01T00:00:00.000Z".into(), ..Addon::default() };
        assert_eq!(filled_columns([&bare, &epoch].into_iter()), (false, false));
        assert_eq!(filled_columns([&bare, &by].into_iter()), (true, false));
        assert_eq!(filled_columns([&by, &dated].into_iter()), (true, true));
    }
}
