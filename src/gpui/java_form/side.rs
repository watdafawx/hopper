//! The Java arguments' Problems and Suggestions (tabs under the editor) and
//! the Generator: a column of its own beside the editor when the form is
//! wide, in the editor's place behind a tab when it isn't (a side panel is
//! open, or the window is small).

use super::*;
use hopper::jvm_editor::{Level, Problem};

/// The form is wide enough for the Generator beside the editor from this
/// width of the arguments field, in rems.
pub const WIDE_AT: f32 = 50.;
/// The Generator's column beside the editor, in rems (the most, and the least).
pub const SIDE_MAX: f32 = 28.;
pub const SIDE_MIN: f32 = 22.;
/// From this width (narrow, the Generator in the editor's place) its
/// switches go two to a line, so it stays about as tall as the editor.
pub const TWO_COLS_AT: f32 = 36.;
/// Problems listed before the rest hide behind "Show more".
const PROBLEMS_SHOWN: usize = 3;

impl JavaForm {
    /// The arguments field (as of the last frame) is wide enough for two columns.
    pub fn is_wide(&self, rem: Pixels) -> bool {
        self.region_w.get() >= f32::from(rems(WIDE_AT).to_pixels(rem))
    }

    /// The Generator's column beside the editor (and Memory above it).
    pub(super) fn side_w(&self, rem: Pixels) -> Pixels {
        px((self.region_w.get() * 0.34).clamp(
            f32::from(rems(SIDE_MIN).to_pixels(rem)),
            f32::from(rems(SIDE_MAX).to_pixels(rem)),
        ))
    }

    /// Problems and Suggestions as tabs over one list: every error and
    /// warning in the arguments, or the flags that can slow the game or do
    /// nothing, each with its fix. None while there's neither.
    pub(super) fn below_tabs(&self, problems: &[Problem], target: Target, rem: Pixels, cx: &mut Context<Self>) -> Option<AnyElement> {
        let advice = self.advice_list(target, cx);
        let n_advice = jvm_advice::advice(&self.args_text, target, self.side).len();
        if problems.is_empty() && advice.is_none() {
            return None;
        }
        // Problems first while there are any, unless the player picked.
        let suggestions = self.below.unwrap_or(problems.is_empty());
        let theme = cx.theme().clone();
        let errors = problems.iter().filter(|p| p.level == Level::Error).count();
        let warnings = problems.len() - errors;
        let count = |n: usize, word: &str, color: Hsla| {
            (n > 0).then(|| {
                div()
                    .flex_none()
                    .px_1p5()
                    .rounded(crate::theme::radius_sm())
                    .text_xs()
                    .text_color(color)
                    .bg(color.opacity(0.12))
                    .child(format!("{n} {word}{}", if n == 1 { "" } else { "s" }))
            })
        };
        let pick = |on: bool| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                this.below = Some(on);
                cx.notify();
            })
        };
        let tabs = h_flex()
            .gap_1()
            .child(
                widgets::underline_tab("java-below:0".into(), !suggestions, cx)
                    .child("Problems")
                    .children(count(errors, "error", theme.danger))
                    .children(count(warnings, "warning", theme.warning))
                    .when(problems.is_empty(), |t| t.child(div().text_xs().text_color(theme.muted_foreground).child("0")))
                    .on_click(pick(false)),
            )
            .child(
                widgets::underline_tab("java-below:1".into(), suggestions, cx)
                    .child("Suggestions")
                    .child(div().text_xs().text_color(theme.muted_foreground).child(n_advice.to_string()))
                    .on_click(pick(true)),
            );
        let list = if suggestions {
            advice.unwrap_or_else(|| widgets::caption("Nothing to improve.", cx).text_sm().px_2().into_any_element())
        } else if problems.is_empty() {
            widgets::caption("No problems.", cx).text_sm().px_2().into_any_element()
        } else {
            self.problems_list(problems, self.is_wide(rem), cx)
        };
        Some(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(div().w_full().border_b_1().border_color(theme.border).child(tabs))
                .child(list)
                .into_any_element(),
        )
    }

    /// Every error and warning, each once with the lines it is about: errors
    /// first, so the worst is in view. The first few; the rest open with a button.
    fn problems_list(&self, problems: &[Problem], wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let shown = if self.problems_open { problems.len() } else { problems.len().min(PROBLEMS_SHOWN) };
        let more = problems.len() - shown;
        let open = self.problems_open;
        let on_toggle = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.problems_open = !this.problems_open;
            cx.notify();
        });
        let theme = cx.theme();
        let rows = problems.iter().take(shown).map(|p| {
            let (color, icon) = if p.level == Level::Error {
                (theme.danger, IconName::CircleAlert)
            } else {
                (theme.warning, IconName::TriangleAlert)
            };
            // A few line numbers, then how many more (it stays short).
            let mut lines = p.lines.iter().take(3).map(|l| format!("L{l}")).collect::<Vec<_>>().join(" ");
            if p.lines.len() > 3 {
                lines.push_str(&format!(" +{}", p.lines.len() - 3));
            }
            h_flex()
                .w_full()
                .min_w_0()
                .gap_3()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .items_start()
                .child(Icon::new(icon).small().text_color(color).flex_none().mt_0p5())
                .child(
                    div()
                        .flex_none()
                        .min_w(rems(2.5))
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .mt_0p5()
                        .child(lines),
                )
                .child(div().flex_1().min_w_0().text_sm().child(p.text.clone()))
                // Narrow, the line number and the sentence say it; the flag needs the room.
                .when(wide, |r| r.child(
                    div()
                        .flex_shrink_1()
                        // A share of the row, so the sentence keeps most of a narrow column.
                        .max_w(relative(0.3))
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .mt_0p5()
                        .child(p.flag.clone()),
                ))
                .hover(|s| widgets::row_hover(s, cx))
        });
        v_flex()
            .w_full()
            .min_w_0()
            .gap_0p5()
            .children(rows)
            .when(problems.len() > PROBLEMS_SHOWN, |c| {
                c.child(
                    h_flex().child(
                        Button::new("java-problems-more")
                            .xsmall()
                            .ghost()
                            .label(if open { "Show fewer".to_string() } else { format!("Show {more} more") })
                            .on_click(on_toggle),
                    ),
                )
            })
            .into_any_element()
    }

    /// The generator: options with a sentence each. Every change rewrites
    /// the arguments at once; flags it doesn't cover stay after its own.
    /// The rows come from hopper-core, shared with Hopper Server's panel.
    /// It is as tall as its rows: never cut off, never scrolling inside.
    pub(super) fn generator_panel(&self, target: Target, rem: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let two = !self.is_wide(rem) && self.region_w.get() >= f32::from(rems(TWO_COLS_AT).to_pixels(rem));
        let theme = cx.theme().clone();
        let o = Options::parse(&self.args_text);
        let mut section = None;
        let mut rows: Vec<AnyElement> = Vec::new();
        // Switches waiting to go two to a line.
        let mut pair: Vec<AnyElement> = Vec::new();
        let flush = |pair: &mut Vec<AnyElement>, rows: &mut Vec<AnyElement>| {
            if pair.is_empty() {
                return;
            }
            rows.push(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_start()
                    .gap_y_2()
                    .children(pair.drain(..).enumerate().map(|(i, r)| div().w(relative(0.5)).map(|d| if i % 2 == 0 { d.pr_3() } else { d.pl_3() }).child(r)))
                    .into_any_element(),
            );
        };
        for row in o.rows(target) {
            if row.section != section {
                flush(&mut pair, &mut rows);
                section = row.section;
                if let Some(head) = section {
                    rows.push(
                        div()
                            .mt_1()
                            .pt_3()
                            .border_t_1()
                            .border_color(theme.border)
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(head.to_uppercase())
                            .into_any_element(),
                    );
                }
            }
            let id = row.id;
            let switch = matches!(row.control, Control::Switch { .. });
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
            let el = gen_row(row.label, row.note, control, cx);
            if two && switch {
                pair.push(el);
            } else {
                flush(&mut pair, &mut rows);
                rows.push(el);
            }
        }
        flush(&mut pair, &mut rows);
        let kept = o.extra.len();
        let java = match (target.major, target.graalvm) {
            (Some(m), true) => format!("Java {m} · GraalVM"),
            (Some(m), false) => format!("Java {m}"),
            (None, _) => "Java version unknown".to_string(),
        };
        // Narrow, the tabs above already say it's the Generator.
        let head = self.is_wide(rem).then(|| {
            h_flex()
                .gap_2()
                .child(Icon::new(IconName::SlidersHorizontal).small().text_color(theme.primary))
                .child(div().flex_1().text_base().font_weight(FontWeight::SEMIBOLD).child("Generator"))
                .child(widgets::caption(java.clone(), cx).text_xs())
        });
        let narrow_java = (!self.is_wide(rem)).then(|| widgets::caption(format!("For {java}"), cx).text_xs());
        v_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .children(head)
            .children(narrow_java)
            .children(rows)
            .when(kept > 0, |r| {
                r.child(
                    div().pt_3().border_t_1().border_color(theme.border).child(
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
                    ),
                )
            })
            .into_any_element()
    }
}
