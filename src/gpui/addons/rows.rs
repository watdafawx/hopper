//! The table body: its empty states, the list, and the rows that aren't a tracked file's.

use super::{AddonsView, Show, Row, ROW_H};
use crate::drag_pick::{self, PickDrag};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::instances::Instance;
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use super::columns::{SLIM_MARGIN, col_trash_s};
use super::picking::{RowDown, RowFirst, RowLast, RowPageDown, RowPageUp, RowRemove, RowStretchDown, RowStretchUp, RowUp};
use super::row::Flags;
use super::updates::SLIDE;
use super::columns::{Col, col_action, col_author, col_check, col_date, col_env, in_col_order};
use super::model::Offers;
use super::picking::{RowPickAll, RowPickNone};

impl AddonsView {
    /// The column headings and the rows (or why there are none): a view of
    /// their own (see `table_part`), drawn from the table `render` keeps.
    pub(super) fn table_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(inst) = self.table.inst.clone() else {
            return div().into_any_element();
        };
        let rows = self.table.rows.clone();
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
            } else if up_to_date && hopper::install::unchecked_without_key(&inst.addons, hopper::cf::api_key().is_some()) {
                widgets::empty_state(
                    IconName::TriangleAlert,
                    "Not everything was checked",
                    Some("CurseForge mods need a CurseForge key to be checked.".into()),
                    cx,
                )
                .child(
                    Button::new("empty-show-all-unchecked")
                        .small()
                        .outline()
                        .label("Show all")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show = Show::All;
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
        v_flex().size_full().child(header).child(body).into_any_element()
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
                                    this.remove_picked(vec![file.clone()], w, cx)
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
                        let label = match (s.jar_shared_with(&a).is_empty(), s.jar_groups_open().as_slice()) {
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
                    .on_click(move |_, window, cx| v2.update(cx, |this, cx| this.remove_picked(vec![f2.clone()], window, cx))),
            )
        })
    }
}

impl AddonsView {
    /// The tab's empty state when it has nothing in it and no search or
    /// filter is on: the same block at the same height on every content
    /// tab, worded for the tab, with one button to add some.
    pub(super) fn bare_empty(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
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
