//! A server's two-line header, on the Servers page and under an instance's
//! tab row: its picture, name, state, chips and buttons, then a line of
//! facts. It is always the same height, and the buttons' room never depends
//! on what the server is doing, so nothing moves while it starts and stops.
//! Hopper Server's web panel has the same one (`ui/src/ServerPage.svelte`).

use crate::widgets;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The header's height in rem.
const HEIGHT: f32 = 4.875;
const THUMB: f32 = 2.75;
/// What the name, the widest state and the chips as icons keep (rem) before
/// the buttons get any room.
const LEFT_MIN: f32 = 15.;

pub struct Head {
    /// The picture, 2.75 rem.
    pub thumb: AnyElement,
    pub name: SharedString,
    /// The state pill, and its words.
    pub state: AnyElement,
    pub state_text: String,
    pub chips: Vec<crate::sync_chip::Chip>,
    pub actions: AnyElement,
    pub actions_max: usize,
    pub actions_key: u64,
    /// The second line (see [`facts`]).
    pub line: AnyElement,
    pub fit_name: widgets::Fit,
    pub fit_actions: widgets::Fit,
    pub view: EntityId,
}

pub fn render(h: Head, _cx: &App) -> AnyElement {
    use hopper::syncchip::Form;
    // The name's room is what the buttons leave it.
    h.fit_name.context(h.fit_actions.level() as u64);
    let form = match h.fit_name.level() {
        0 => Form::Full,
        1 => Form::Short,
        _ => Form::Icon,
    };
    let last = h.fit_name.level() >= 2;
    let key = widgets::fit_key(
        [h.name.as_ref(), h.state_text.as_str()].into_iter().chain(h.chips.iter().flat_map(|c| [c.look.label.as_str(), c.look.short.as_str()])),
    );
    let name = h_flex()
        .gap_2()
        .min_w_0()
        .child(
            div()
                .max_w(rems(22.))
                .map(|d| if last { d.flex_shrink(1.).min_w(rems(3.)) } else { d.flex_none() })
                .truncate()
                .text_lg()
                .font_semibold()
                .child(h.name),
        )
        .child(div().flex_none().child(h.state))
        .children(h.chips.iter().map(|c| div().flex_none().child(crate::sync_chip::render(c, form, _cx))));
    // The page's padding, the picture, and the gaps after it and the name.
    let minus = 2. * 1.5 + THUMB + 0.875 + 1. + LEFT_MIN;
    h_flex()
        .relative()
        .flex_none()
        .w_full()
        .h(rems(HEIGHT))
        .px_6()
        .gap(rems(0.875))
        .child(h.thumb)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .h(rems(1.75))
                        .gap_4()
                        .child(div().flex_1().min_w_0().child(h.fit_name.wrap("server-head-name", name, 2, key, h.view)))
                        .child(div().flex_none().child(h.fit_actions.wrap_end("server-head-actions", h.actions, h.actions_max, h.actions_key, h.view))),
                )
                .child(div().h(rems(1.5)).w_full().flex().items_center().child(h.line)),
        )
        .child(h.fit_actions.room_probe(minus, h.actions_max, h.view))
        .child(widgets::bounds_probe("server-head"))
        .into_any_element()
}

/// One fact of the second line. `rank`: 0 stays longest.
pub struct Fact {
    pub rank: u8,
    pub text: String,
    pub el: AnyElement,
}

/// The facts that fit a page `room` rem wide, in their order.
pub fn facts(facts: Vec<Fact>, room: f32, cx: &App) -> AnyElement {
    let keep = kept(&facts.iter().map(|f| (f.rank, f.text.chars().count())).collect::<Vec<_>>(), room - 2. * 1.5 - THUMB - 0.875);
    h_flex()
        .w_full()
        .min_w_0()
        .gap_4()
        .overflow_hidden()
        .text_sm()
        .text_color(cx.theme().foreground.opacity(0.8))
        .children(facts.into_iter().zip(keep).filter(|(_, k)| *k).map(|(f, _)| f.el))
        .into_any_element()
}

/// Which of `facts` (rank, characters) a line of `room` rem shows: whole
/// facts go, the highest rank first, never the last one left. Counted at the
/// text's widest letters, with each one's icon and gap.
fn kept(facts: &[(u8, usize)], room: f32) -> Vec<bool> {
    let w = |n: usize| n as f32 * 0.45 + 2.25;
    let mut keep = vec![true; facts.len()];
    loop {
        let need: f32 = facts.iter().zip(&keep).filter(|(_, k)| **k).map(|(f, _)| w(f.1)).sum();
        if need <= room || keep.iter().filter(|k| **k).count() <= 1 {
            return keep;
        }
        let worst = (0..facts.len()).filter(|i| keep[*i]).max_by_key(|i| facts[*i].0).unwrap_or(0);
        keep[worst] = false;
    }
}

#[cfg(test)]
mod tests {
    use super::kept;

    #[test]
    fn facts_go_whole_the_least_important_first() {
        // address, Minecraft, loader, pack version, memory, up time
        let f = [(0, 19), (3, 16), (2, 18), (4, 7), (5, 12), (1, 9)];
        assert_eq!(kept(&f, 90.), [true; 6]);
        assert_eq!(kept(&f, 44.), [true, true, true, true, false, true]);
        assert_eq!(kept(&f, 18.), [true, false, false, false, false, true]);
        // One always stays, cut short if it must be.
        assert_eq!(kept(&f, 2.), [true, false, false, false, false, false]);
        assert!(kept(&[], 10.).is_empty());
    }
}
