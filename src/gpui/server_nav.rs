//! A server's pages as a grouped list down the side, on the Servers page and
//! in an instance. Icons only (named on hover) where the page is narrow.
//! Hopper Server's web panel has the same list (`ui/src/ServerPage.svelte`).

use crate::widgets::{self, Clickable as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, scroll::ScrollableElement as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use gpui_kit::assets::IconName;
use std::rc::Rc;

/// A page under this many rem shows the icons only.
const WORDS_MIN: f32 = 64.;

/// How wide the list is beside a page `room` rem wide, and whether it has
/// its words.
pub fn width(room: f32) -> (f32, bool) {
    if room >= WORDS_MIN { (12.5, true) } else { (3.25, false) }
}

pub struct Item {
    pub code: usize,
    /// The group's name, drawn over its first item. Empty: no group.
    pub group: &'static str,
    pub icon: IconName,
    pub label: SharedString,
    /// A number after the name: players online, mods.
    pub count: Option<usize>,
    /// Something in it that wasn't looked at yet, and why.
    pub dot: Option<SharedString>,
}

/// `dialog`: one is open, so nothing under it shows a tooltip.
pub fn render(items: Vec<Item>, open: usize, room: f32, dialog: bool, pick: impl Fn(usize, &mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (w, words) = width(room);
    let pick = Rc::new(pick);
    let mut list = v_flex().w_full().py_2().map(|l| if words { l.px_2p5() } else { l.px_2() });
    let mut group = "";
    for it in items {
        if it.group != group {
            group = it.group;
            list = list.child(if words {
                div().px_2p5().pt_3().pb_1().text_xs().font_semibold().text_color(theme.muted_foreground).child(group.to_uppercase()).into_any_element()
            } else {
                div().my_1p5().h(px(1.)).w_full().bg(theme.border).into_any_element()
            });
        }
        let on = it.code == open;
        let tip: Option<SharedString> = match (words, it.count, &it.dot) {
            (true, _, Some(why)) => Some(why.clone()),
            (true, _, None) => None,
            (false, _, Some(why)) => Some(format!("{}: {why}", it.label).into()),
            (false, Some(n), None) => Some(format!("{} ({n})", it.label).into()),
            (false, None, None) => Some(it.label.clone()),
        };
        let (pick, code) = (pick.clone(), it.code);
        let hover = theme.list_hover;
        list = list.child(
            h_flex()
                .id(ElementId::Name(format!("server-nav:{code}").into()))
                .aria_label(it.label.clone())
                .relative()
                .w_full()
                .h(rems(1.875))
                .gap_2p5()
                .rounded(theme.radius)
                .text_sm()
                .map(|r| if words { r.px_2p5() } else { r.justify_center() })
                .clickable(cx)
                .map(|r| {
                    if on {
                        widgets::row_selected(r, cx).text_color(theme.foreground).font_medium()
                    } else {
                        r.text_color(theme.foreground.opacity(0.85)).hover(move |s| s.bg(hover))
                    }
                })
                .child(Icon::new(it.icon).small().flex_none().text_color(if on { theme.primary } else { theme.muted_foreground }))
                .when(words, |r| {
                    r.child(div().flex_1().min_w_0().truncate().child(it.label.clone()))
                        .when_some(it.count, |r, n| r.child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(n.to_string())))
                })
                .when(it.dot.is_some(), |r| {
                    let dot = widgets::tab_dot(theme.danger);
                    r.child(if words { dot } else { dot.absolute().top(rems(0.3)).right(rems(0.3)) })
                })
                .when_some(tip.filter(|_| !dialog), |r, t| r.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(t.clone()).build(w, cx)))
                .on_click(move |_, window, cx| pick(code, window, cx)),
        );
    }
    div()
        .relative()
        .flex_none()
        .w(rems(w))
        .h_full()
        .border_r_1()
        .border_color(theme.border)
        .child(div().id("server-nav").size_full().child(list).overflow_y_scrollbar())
        .child(widgets::bounds_probe("server-nav"))
        .into_any_element()
}
