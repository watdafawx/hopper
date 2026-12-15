//! The Java arguments' side: the problems card and the Generator. Beside the
//! editor when the form is wide, under it when it isn't (a side panel is
//! open, or the window is small), so what's wrong and the switches that fix
//! it are on screen while the arguments are read.

use super::*;
use gpui_kit::component::scroll::ScrollableElement as _;
use hopper::jvm_editor::{Level, Problem};

/// The form is wide enough for the Generator beside the editor from this
/// width of the arguments field, in rems.
pub const WIDE_AT: f32 = 50.;
/// The Generator's column beside the editor, in rems (the most, and the least).
pub const SIDE_MAX: f32 = 28.;
pub const SIDE_MIN: f32 = 22.;
/// Problems listed before the rest hide behind "Show more".
const PROBLEMS_SHOWN: usize = 3;

impl JavaForm {
    /// Whether the Generator shows: as the player left it, else open while
    /// there's room beside the editor.
    pub(super) fn generator_open(&self, rem: Pixels) -> bool {
        self.generator.unwrap_or_else(|| self.is_wide(rem))
    }

    /// The arguments field (as of the last frame) is wide enough for two columns.
    pub(super) fn is_wide(&self, rem: Pixels) -> bool {
        self.region_w.get() >= f32::from(rems(WIDE_AT).to_pixels(rem))
    }

    /// Every error and warning in the arguments, each once with the lines it
    /// is about: errors first, so the worst is in view. Shows the first few;
    /// the rest open with a button.
    pub(super) fn problems_card(&self, problems: &[Problem], cx: &mut Context<Self>) -> Option<AnyElement> {
        if problems.is_empty() {
            return None;
        }
        let shown = if self.problems_open { problems.len() } else { problems.len().min(PROBLEMS_SHOWN) };
        let more = problems.len() - shown;
        let open = self.problems_open;
        let on_toggle = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.problems_open = !this.problems_open;
            cx.notify();
        });
        let theme = cx.theme();
        let errors = problems.iter().filter(|p| p.level == Level::Error).count();
        let warnings = problems.len() - errors;
        let count = |n: usize, word: &str, color: Hsla| {
            (n > 0).then(|| {
                div()
                    .flex_none()
                    .px_2()
                    .rounded(crate::theme::radius_sm())
                    .text_xs()
                    .text_color(color)
                    .bg(color.opacity(0.12))
                    .child(format!("{n} {word}{}", if n == 1 { "" } else { "s" }))
            })
        };
        let rows = problems.iter().take(shown).map(|p| {
            let color = if p.level == Level::Error { theme.danger } else { theme.warning };
            // A few line numbers, then how many more (a chip stays short).
            let mut lines = p.lines.iter().take(3).map(|l| format!("L{l}")).collect::<Vec<_>>().join(" ");
            if p.lines.len() > 3 {
                lines.push_str(&format!(" +{}", p.lines.len() - 3));
            }
            v_flex()
                .px_1()
                .py_0p5()
                .rounded(theme.radius)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_family(theme.mono_font_family.clone())
                                .truncate()
                                .child(p.flag.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px_1p5()
                                .rounded(crate::theme::radius_sm())
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(color)
                                .bg(color.opacity(0.12))
                                .child(lines),
                        ),
                )
                .child(div().text_xs().text_color(theme.muted_foreground).child(p.text.clone()))
                .hover(|s| widgets::row_hover(s, cx))
        });
        Some(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .p_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .px_1()
                        .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child("Problems"))
                        .children(count(errors, "error", theme.danger))
                        .children(count(warnings, "warning", theme.warning)),
                )
                .child(v_flex().gap_0p5().children(rows))
                .when(problems.len() > PROBLEMS_SHOWN, |c| {
                    c.child(
                        Button::new("java-problems-more")
                            .xsmall()
                            .ghost()
                            .label(if open { "Show fewer".to_string() } else { format!("Show {more} more") })
                            .on_click(on_toggle),
                    )
                })
                .into_any_element(),
        )
    }

    /// The generator: options with a sentence each. Every change rewrites
    /// the arguments at once; flags it doesn't cover stay after its own.
    /// The rows come from hopper-core, shared with Hopper Server's panel.
    /// `scroll`: it fills the height it's given and scrolls inside it (the
    /// side column) instead of growing with its rows.
    pub(super) fn generator_panel(&self, target: Target, scroll: bool, cx: &mut Context<Self>) -> AnyElement {
        let o = Options::parse(&self.args_text);
        let mut section = None;
        let mut rows: Vec<AnyElement> = Vec::new();
        for row in o.rows(target) {
            if row.section != section {
                section = row.section;
                if let Some(head) = section {
                    rows.push(
                        div()
                            .pt_2()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().muted_foreground)
                            .child(head.to_uppercase())
                            .into_any_element(),
                    );
                }
            }
            let id = row.id;
            let control = match row.control {
                Control::Switch { on } => Switch::new(SharedString::from(format!("gen-{id}")))
                    .checked(on)
                    .on_click(cx.listener(move |this, v: &bool, w, cx| this.edit(target, id, Pick::On(*v), w, cx)))
                    .into_any_element(),
                Control::Choice { labels, selected } => segmented(
                    SharedString::from(format!("gen-{id}")),
                    labels,
                    selected,
                    cx.listener(move |this, ix: &usize, w, cx| this.edit(target, id, Pick::Index(*ix), w, cx)),
                )
                .into_any_element(),
            };
            rows.push(gen_row(row.label, row.note, control, cx));
        }
        let kept = o.extra.len();
        let java = match (target.major, target.graalvm) {
            (Some(m), true) => format!("Java {m} · GraalVM"),
            (Some(m), false) => format!("Java {m}"),
            (None, _) => "Java version unknown".to_string(),
        };
        let head = h_flex()
            .gap_2()
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Generator"))
            .child(widgets::caption(java, cx).text_xs());
        let body = v_flex().w_full().min_w_0().gap_2().children(rows).when(kept > 0, |r| {
            r.child(
                widgets::caption(
                    format!(
                        "{kept} other flag{} kept as {}: {}",
                        if kept == 1 { "" } else { "s" },
                        if kept == 1 { "it is" } else { "they are" },
                        o.extra.join(" ")
                    ),
                    cx,
                )
                .text_xs(),
            )
        });
        let theme = cx.theme();
        v_flex()
            .w_full()
            .min_w_0()
            .when(scroll, |d| d.flex_1().min_h(rems(14.)))
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(head)
            .child(if scroll {
                div().id("java-generator").flex_1().min_h_0().pr_2().overflow_y_scrollbar().child(body).into_any_element()
            } else {
                body.into_any_element()
            })
            .into_any_element()
    }
}
