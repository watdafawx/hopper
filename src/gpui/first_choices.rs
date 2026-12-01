//! The two ways to start, shown wherever a player has nothing to play yet:
//! the empty Library (two big cards) and the first-run setup's footer (two
//! buttons). One place for the wording and the two choices, so both say the
//! same thing. What a choice does is `AppView::start_first`.

use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FirstChoice {
    /// Browse modpacks.
    Pack,
    /// Make an empty instance, then Browse mods into it.
    Own,
}

impl FirstChoice {
    /// The choice's name, on its card and its button in the setup.
    pub fn title(self) -> &'static str {
        match self {
            FirstChoice::Pack => "Install a pack",
            FirstChoice::Own => "Make my own and add mods",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            FirstChoice::Pack => "A ready-made modpack with its mods already picked. Most people start here.",
            FirstChoice::Own => "Start with an empty instance, then pick the mods you want.",
        }
    }

    /// The card's button.
    fn action(self) -> &'static str {
        match self {
            FirstChoice::Pack => "Find a pack",
            FirstChoice::Own => "Make my own",
        }
    }

    fn icon(self) -> IconName {
        match self {
            FirstChoice::Pack => IconName::Package,
            FirstChoice::Own => IconName::Plus,
        }
    }
}

/// What picking a choice does.
pub type Pick = Rc<dyn Fn(FirstChoice, &mut Window, &mut App)>;

/// A card is this wide, and no wider than the room it has, so two sit side
/// by side in a wide pane and stack in a narrow one (a side panel open).
const CARD_W: f32 = 20.6;

fn card(choice: FirstChoice, pick: &Pick, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let easiest = choice == FirstChoice::Pack;
    let pick = pick.clone();
    // Both cards have a row for the chip, so their titles line up.
    let top = div().h(rems(1.2)).flex().items_center().when(easiest, |d| d.child(widgets::chip(theme.primary).child("Easiest")));
    let button = div()
        .flex()
        .items_center()
        .justify_center()
        .h(rems(2.75))
        .mt_2()
        .rounded(theme.radius)
        .border_1()
        .whitespace_nowrap()
        .font_semibold()
        .map(|d| {
            if easiest {
                d.bg(theme.primary).border_color(theme.primary).text_color(theme.primary_foreground)
            } else {
                d.border_color(theme.border).text_color(theme.foreground)
            }
        })
        .child(choice.action());
    v_flex()
        .id(if easiest { "first-pack" } else { "first-own" })
        .clickable(cx)
        .w(rems(CARD_W))
        .max_w_full()
        .min_w_0()
        .gap_2p5()
        .px_6()
        .py_6()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if easiest { theme.primary } else { theme.border })
        .when(easiest, |d| d.bg(theme.primary.opacity(widgets::alpha::TINT)))
        .hover(|s| widgets::row_hover(s, cx))
        .child(top)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(rems(2.75))
                .rounded(theme.radius_lg)
                .bg(theme.foreground.opacity(widgets::alpha::HOVER))
                .child(Icon::new(choice.icon()).size_6().text_color(crate::theme::ink(theme.primary))),
        )
        .child(div().text_lg().font_semibold().child(choice.title()))
        .child(div().min_h(rems(3.)).text_sm().text_color(theme.muted_foreground).child(choice.blurb()))
        .child(button)
        .on_click(move |_, window, cx| pick(choice, window, cx))
}

/// The empty Library's two big choices: "Let's get you playing", two cards
/// side by side (stacked when the pane is narrow), and a way to bring in
/// instances from another launcher (`bring_in`).
pub fn cards(pick: Pick, bring_in: Rc<dyn Fn(&mut Window, &mut App)>, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .id("first-choices")
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .min_h_full()
                .w_full()
                .items_center()
                .justify_center()
                .gap_6()
                .p_8()
                .child(
                    v_flex()
                        .items_center()
                        .gap_2()
                        .child(div().text_2xl().font_semibold().text_center().child("Let's get you playing"))
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .text_center()
                                .child("Pick one. You can do the other any time."),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .justify_center()
                        .gap_5()
                        .child(card(FirstChoice::Pack, &pick, cx))
                        .child(card(FirstChoice::Own, &pick, cx)),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .justify_center()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Already have instances in another launcher?")
                        .child(
                            Button::new("first-bring-in")
                                .link()
                                .small()
                                .label("Bring them in")
                                .on_click(move |_, window, cx| bring_in(window, cx)),
                        ),
                ),
        )
}

/// The setup's footer: the same two choices as buttons, the quieter one
/// first and the main one last, as everywhere else. `off` greys them while
/// the setup is busy.
pub fn buttons(pick: Pick, off: bool, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let p = pick.clone();
    h_flex()
        .flex_none()
        .gap_2()
        .child(
            Button::new("setup-own")
                .outline()
                .label(FirstChoice::Own.title())
                .disabled(off)
                .on_click(move |_, window, cx| pick(FirstChoice::Own, window, cx)),
        )
        .child(widgets::glow(
            Button::new("setup-pack")
                .primary()
                .label(FirstChoice::Pack.title())
                .disabled(off)
                .on_click(move |_, window, cx| p(FirstChoice::Pack, window, cx)),
            theme.primary,
            cx,
        ))
}
