//! Small crash pieces shared by the crash card (`crash_card.rs`) and the
//! crash lists: certainty tags, sentences mixing words and mod links, the
//! note for a crash that names no mod. See design/crash-card.md.

use crate::widgets;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::*;
use hopper::crashdetect::{Certainty, Crash, Suspect};

/// Words and mod names in one line that wraps between them.
pub fn sentence(parts: Vec<AnyElement>) -> Div {
    h_flex().flex_wrap().items_center().gap_x_1().gap_y_0p5().children(parts)
}

pub fn words(t: impl Into<SharedString>) -> AnyElement {
    div().child(t.into()).into_any_element()
}

/// Small muted text that wraps (`widgets::caption` keeps to one line).
pub fn note_text(t: impl Into<SharedString>, cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).whitespace_normal().child(t.into())
}

/// How sure, in words a player reads: "Sure", "Probably", "Maybe", with a
/// three-dot meter. Sized as body text (14 px at the default zoom), not as
/// a small tag: it is the most important word on the card.
pub fn tag(c: Certainty, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let color = match c {
        Certainty::Certain => theme.success,
        Certainty::Likely => theme.warning,
        Certainty::Possible => theme.muted_foreground,
    };
    let ink = crate::theme::chip_ink(color);
    let dots = h_flex().gap(px(3.)).items_center().children((0..3).map(|i| {
        let d = div().size(rems(0.4)).rounded_full().border_1().border_color(ink);
        if i < c.dots() { d.bg(ink) } else { d }
    }));
    h_flex()
        .id(SharedString::from(format!("confidence-{}", c.word())))
        .flex_none()
        .gap_1p5()
        .items_center()
        .px_2p5()
        .py_1()
        .rounded(crate::theme::radius_sm())
        .bg(color.opacity(widgets::alpha::TINT))
        .text_sm()
        .font_semibold()
        .text_color(ink)
        .whitespace_nowrap()
        .child(dots)
        .child(c.word())
        .into_any_element()
}

/// A suspect's tag: how sure, or "Waiting on another mod" for an error that
/// only followed from another mod's failure (ignore it).
pub fn suspect_tag(s: &Suspect, cx: &App) -> AnyElement {
    if s.knock_on {
        return div()
            .flex_none()
            .px_2p5()
            .py_1()
            .rounded(crate::theme::radius_sm())
            .bg(cx.theme().muted_foreground.opacity(widgets::alpha::TINT))
            .text_sm()
            .text_color(crate::theme::chip_ink(cx.theme().muted_foreground))
            .whitespace_nowrap()
            .child(KNOCK_ON_WORDS)
            .into_any_element();
    }
    tag(s.certainty, cx)
}

/// What a knock-on error is called on a card.
pub const KNOCK_ON_WORDS: &str = "Waiting on another mod";
/// The tinted box the fixes sit in.
pub fn fix_box(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .p_3()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.primary.opacity(0.35))
        .bg(theme.primary.opacity(0.07))
}

/// The note for a crash that names no mod.
pub fn note(c: &Crash) -> Option<String> {
    use hopper::crashdetect::CrashKind;
    // A cause that isn't one mod, said by the crash itself, comes first.
    if !c.advice.is_empty() {
        return Some(c.advice.clone());
    }
    let n = match (c.kind, c.server) {
        (CrashKind::Mods, _) => None,
        (CrashKind::Memory, false) => Some("Java ran out of memory. Give this instance more in Settings › Memory."),
        (CrashKind::Memory, true) => Some("Java ran out of memory. Give the server more in its Java settings."),
        (CrashKind::Native, false) => Some("Java itself crashed. Try another Java in Settings › Java, or update your graphics driver."),
        (CrashKind::Native, true) => Some("Java itself crashed. Try another Java in the server's Java settings."),
        (CrashKind::Unknown, _) => Some("Hopper couldn't tell which mod. The crash report has the details."),
    };
    n.map(str::to_string)
}
