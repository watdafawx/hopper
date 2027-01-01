//! A server's start or stop under way: the second line of its header, in
//! place of the facts, so it has the whole width and nothing moves when it
//! comes and goes. Hopper Server's web panel shows the same
//! (`ui/src/Progress.svelte`).

use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::hosting::progress::{Line, LineTone, Progress};

/// Blue while starting, amber while stopping (or a start that is slow or
/// stuck), red for a stop that has gone quiet.
pub fn color(tone: LineTone, cx: &App) -> Hsla {
    let theme = cx.theme();
    match tone {
        LineTone::Start => theme.info,
        LineTone::Wait => theme.warning,
        LineTone::Bad => theme.danger,
    }
}

/// What it is doing, a bar over the rest of the line, and the time. Hovering
/// lists the steps. `p`: None while only Hopper's own click is known.
pub fn line(l: Line, p: Option<&Progress>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let steps = p.map(Progress::steps_text).unwrap_or_default();
    let fill = color(l.tone, cx);
    let share = p.map_or(0., |p| p.percent as f32 / 100.);
    h_flex()
        .id("server-progress")
        .w_full()
        .min_w_0()
        .gap_3()
        .text_sm()
        .child(div().flex_shrink(1.).min_w(rems(6.)).truncate().text_color(theme.foreground).child(l.text))
        .child(
            div()
                .relative()
                .flex_1()
                .min_w(rems(5.))
                .h(rems(0.5))
                .rounded(rems(0.25))
                .bg(theme.foreground.opacity(0.14))
                .overflow_hidden()
                .child(div().h_full().rounded(rems(0.25)).w(relative(share)).bg(fill))
                .child(crate::widgets::bounds_probe("server-progress-bar")),
        )
        .when(!l.time.is_empty(), |r| r.child(div().flex_none().text_color(theme.muted_foreground).child(l.time)))
        .when(!steps.is_empty(), |r| r.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(steps.clone()).build(w, cx)))
        .into_any_element()
}
