//! The bar above the table: filters, Update all, search, sort and Add content.

use super::{AddonsView, AddonsEvent, Show, in_class};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::install::Update;
use hopper::instances::Instance;
use std::collections::HashSet;
use std::rc::Rc;
use super::columns::SLIM_MARGIN;
use super::model::hidden_copy;
use super::updates::pack_mods_label;
use super::model::Offers;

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

/// The toolbar's levels for a narrow page (`widgets::Fit`): 1 Profiles and
/// Find sources as icons, 2 Sort as its icon and no "Up to date" or
/// collapse hint, 3 Update all as its icon and count, 4 Add content as its
/// icon, 5 a narrower search box, 6 the narrowest one (the 960 px window
/// with the instance list as a rail still needs it), 7 the Show filters as
/// one menu button, 8 closer gaps and the narrowest search box (zoom 200
/// with Friends open leaves the page about 16 rem).
const BAR_FIT_MAX: usize = 8;

impl AddonsView {
    pub(super) fn toolbar(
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
        let of_class = || {
            inst.addons.iter().filter(|a| in_class(a, self.class) && !hidden_copy(&self.table.extra, &a.file_name) && !self.leaving(&a.file_name))
        };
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
            let n_unknown = of_class().filter(|a| hopper::packjar::is_unknown(inst.pack.as_ref(), a)).count();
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
        if let Some(n) = self.cfg_index.as_ref().filter(|_| self.class == cf::CLASS_MODS).map(|_| self.cfg_changed_count()).filter(|n| *n > 0 || self.cfg_changed_only) {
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
        // A version the player locked out isn't part of it: it only installs
        // on purpose, from its own row.
        let open: Vec<Update> = shown_rows
            .iter()
            .filter(|a| updates.contains(a))
            .filter_map(|a| updates.get(a).filter(|u| !a.locks_out(&u.file.file_name)).cloned())
            .collect();
        let result: Option<AnyElement> = match listed {
            true if updates.is_empty() || (open.is_empty() && n_up > 0) => None,
            true => {
                let store = self.store.read(cx);
                // What isn't already updating or queued, one per row shown
                // (the same rows the header counts).
                let all: Vec<Update> = open.into_iter().filter(|u| store.update_state(&inst.root, u.project_id).is_none()).collect();
                // The toolbar's one filled button: opens the review first.
                let n = all.len();
                Button::new("update-all")
                    .small()
                    .primary()
                    // All under way: an hourglass, not a spinner (it would
                    // draw the whole page again each frame), in the
                    // loading look.
                    .icon(if all.is_empty() { IconName::Hourglass } else { IconName::Download })
                    .label(if lv >= 3 { n.to_string() } else { format!("Update all ({n})") })
                    .when(all.is_empty(), |b| b.opacity(0.8))
                    .tooltip(if n == 1 {
                        "Review 1 update, then update".to_string()
                    } else {
                        format!("Review {n} updates, then update")
                    })
                    .rounded_tr(px(0.))
                    .rounded_br(px(0.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !all.is_empty() {
                            this.review_updates(all.clone(), window, cx)
                        }
                    }))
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
                    // Never narrower than "Search" itself takes.
                    d.flex_1().min_w(rems(match lv { 0..=4 => 12., 5 => 7., _ => 5.5 })).max_w(rems(26.))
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
                        let n = inst.addons.iter().filter(|a| a.folder() == "mods" && hopper::packjar::is_unknown(inst.pack.as_ref(), a)).count()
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
                    // An hourglass while it checks, as Update all does.
                    .icon(if checking { IconName::Hourglass } else { IconName::RefreshCw })
                    .when(checking, |b| b.opacity(0.8))
                    .tooltip(recheck_tip)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if checking {
                            return;
                        }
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
    pub(super) fn links_menu(&self, cx: &App) -> bool {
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
    pub(super) fn add_content(&mut self, cx: &mut Context<Self>) {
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
}

#[cfg(test)]
mod tests {
    use super::{Rail, Show};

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
}
