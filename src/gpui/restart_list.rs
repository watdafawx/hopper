//! The Restart chip's list: what changed while the game runs, one row per
//! mod or pack, so the popover says what the restart will load
//! (`hopper::restart_list` words and pairs the changes).

use crate::store::{Store, StoreEvent};
use crate::widgets;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::restart_list::{Kind, Row};
use std::path::Path;

/// The list scrolls inside the popover past this height (about eight rows),
/// so the buttons under it stay in view.
const LIST_MAX: f32 = 264.;

/// A detail longer than this many letters goes under the name instead of
/// beside it, so a long name and long versions both stay readable.
const INLINE_MAX: usize = 24;

/// The chip's colour for each kind, as History's.
fn color(kind: Kind, cx: &App) -> Hsla {
    let t = cx.theme();
    match kind {
        Kind::Added | Kind::TurnedOn => t.success,
        Kind::Updated => t.info,
        Kind::TurnedOff => t.muted_foreground,
        Kind::Removed => t.danger,
    }
}

/// The grey words after a name: an update's versions, then who did it.
fn detail(r: &Row) -> Option<String> {
    let versions = (!r.from.is_empty() && !r.to.is_empty()).then(|| format!("{} → {}", r.from, r.to));
    let by = r.by.as_ref().map(|n| format!("by {n}"));
    match (versions, by) {
        (Some(v), Some(b)) => Some(format!("{v} · {b}")),
        (v, b) => v.or(b),
    }
}

/// The rows, in a box that scrolls once there are many.
pub fn view(rows: Vec<Row>, store: &Entity<Store>, root: &Path, cx: &mut App) -> AnyElement {
    let (store, root) = (store.clone(), root.to_path_buf());
    v_flex()
        .id("restart-list")
        .w_full()
        .max_h(px(LIST_MAX))
        // A plain scroll: inside the popover's own scrolling body the scrollbar wrapper
        // took no wheel events (checked on screen).
        .overflow_y_scroll()
        .children(rows.iter().enumerate().map(|(i, r)| row(i, r, &store, &root, cx)))
        .into_any_element()
}

fn row(i: usize, r: &Row, store: &Entity<Store>, root: &Path, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let icon = (!r.icon.is_empty()).then(|| store.read(cx).image(&r.icon).map(Path::to_path_buf)).flatten();
    let (st, rt) = (store.clone(), root.to_path_buf());
    let peek = move |project: u64, _: &mut Window, cx: &mut App| {
        let root = rt.clone();
        st.update(cx, |_, cx| cx.emit(StoreEvent::Peek { root, project }));
    };
    let hover = cx.theme().list_hover;
    let detail = detail(r);
    let below = detail.as_ref().is_some_and(|d| d.chars().count() > INLINE_MAX);
    let muted = theme.muted_foreground;
    v_flex()
        .id(("restart-row", i))
        .w_full()
        .rounded(theme.radius)
        .hover(move |s| s.bg(hover))
        .child(
            h_flex()
                .w_full()
                .min_h(rems(1.875))
                .gap_2()
                .items_center()
                .child(widgets::mod_link(("restart-mod", i), r.name.clone(), icon.as_deref(), r.project, peek, cx).text_sm().text_color(theme.foreground))
                .child(div().flex_1().min_w_0())
                .when(!below, |d| d.when_some(detail.clone(), |d, text| d.child(div().flex_none().text_xs().text_color(muted).child(text))))
                .child(widgets::chip(color(r.kind, cx)).child(r.kind.label())),
        )
        .when(below, |d| d.when_some(detail, |d, text| d.child(div().pl(widgets::MOD_NAME_INDENT).pb_1().min_w_0().truncate().text_xs().text_color(muted).child(text))))
        .into_any_element()
}
