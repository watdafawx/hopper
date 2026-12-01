//! The toast stack. The kit's own stack is a Sonner-style pile: cards behind
//! the front one peek out 14 px with a scaled-down copy of their top edge,
//! which reads as toasts overlapping each other, and it sits over whatever is
//! docked at the bottom of the window (the Mods selection bar, the notice
//! dock). Its layout is private to the kit, so Hopper keeps the kit's
//! notification *lifecycle* (push, auto-hide, Undo buttons, dismiss) and
//! draws the cards itself:
//!
//! - one column, a gap between cards, the newest nearest the corner;
//! - at most [`MAX_SHOWN`] cards, then a "N older" line instead of more;
//! - lifted above any bottom dock that is under the column (see [`dock`]).
//!
//! The kit's stack is parked at zero visible items (`theme::apply`), so it
//! only draws a card for the 200 ms it fades out.

use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::{Cell, RefCell};

/// More cards than this fold into one "older" line.
pub const MAX_SHOWN: usize = 4;
/// Between two cards.
const GAP: f32 = 8.;
/// Between the column and a dock under it.
const ABOVE_DOCK: f32 = 12.;

/// A strip docked at the bottom of the window that toasts must stay above,
/// in window pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Dock {
    pub key: &'static str,
    pub left: f32,
    pub right: f32,
    pub top: f32,
}

thread_local! {
    static DOCKS: RefCell<Vec<Dock>> = const { RefCell::new(Vec::new()) };
    static HOST: Cell<Option<EntityId>> = const { Cell::new(None) };
}

/// How many of `total` cards are folded away, with `max` shown.
pub fn folded(total: usize, max: usize) -> usize {
    total.saturating_sub(max)
}

/// The column's distance from the window's bottom edge: the margin, or
/// above every dock that sits under the column's horizontal span.
pub fn bottom_offset(view_w: f32, view_h: f32, col_w: f32, margin: f32, docks: &[Dock]) -> f32 {
    let (left, right) = (view_w - margin - col_w, view_w - margin);
    docks
        .iter()
        .filter(|d| d.right > left && d.left < right)
        .fold(margin, |off, d| off.max(view_h - d.top + ABOVE_DOCK))
}

fn notify_host(cx: &mut App) {
    if let Some(id) = HOST.with(|h| h.get()) {
        cx.defer(move |cx| cx.notify(id));
    }
}

/// Tells the stack where a bottom dock is drawn (call from a prepaint). The
/// dock counts for as long as the window keeps drawing it: the keyed state
/// below is dropped the first frame nobody asks for it, which removes it.
pub fn dock(key: &'static str, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    struct Guard;
    window.use_keyed_state(ElementId::Name(format!("toast-dock:{key}").into()), cx, move |_, cx| {
        cx.on_release(move |_: &mut Guard, cx| {
            DOCKS.with(|d| d.borrow_mut().retain(|d| d.key != key));
            notify_host(cx);
        })
        .detach();
        Guard
    });
    let now = Dock { key, left: f32::from(bounds.left()), right: f32::from(bounds.right()), top: f32::from(bounds.top()) };
    let changed = DOCKS.with(|d| {
        let mut d = d.borrow_mut();
        match d.iter_mut().find(|x| x.key == key) {
            Some(x) if *x == now => false,
            Some(x) => {
                *x = now;
                true
            }
            None => {
                d.push(now);
                true
            }
        }
    });
    if changed {
        notify_host(cx);
    }
}

/// Once at start-up: redraw the stack when a card comes or goes.
pub fn init(cx: &mut App) {
    cx.observe_new(|_: &mut Notification, _, cx: &mut Context<Notification>| {
        notify_host(cx);
        cx.subscribe(&cx.entity(), |_, _, _: &DismissEvent, cx| notify_host(cx)).detach();
        cx.on_release(|_, cx| notify_host(cx)).detach();
    })
    .detach();
}

/// The stack's element for the app's window: put it last in the window.
pub fn layer(window: &mut Window, cx: &mut App) -> Entity<Host> {
    let host = window.use_keyed_state("toast-host", cx, |_, _| Host);
    HOST.with(|h| h.set(Some(host.entity_id())));
    host
}

pub struct Host;

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cards = window.notifications(cx);
        if cards.is_empty() {
            return div().into_any_element();
        }
        let theme = cx.theme();
        let (width, margins, muted) = (theme.notification.width, theme.notification.margins.clone(), theme.muted_foreground);
        let (radius, border, bg) = (theme.radius, theme.border, theme.popover);
        let view = window.viewport_size();
        let off = DOCKS.with(|d| {
            bottom_offset(f32::from(view.width), f32::from(view.height), f32::from(width), f32::from(margins.bottom), &d.borrow())
        });
        let hidden = folded(cards.len(), MAX_SHOWN);
        // Drawn above dialogs and sheets, as the kit's own stack was.
        deferred(
            div().absolute().right(margins.right).bottom(px(off)).w(width).child(
                v_flex()
                    .gap(px(GAP))
                    .when(hidden > 0, |c| {
                        c.child(
                            div()
                                .self_end()
                                .px_2()
                                .py_0p5()
                                .rounded(radius)
                                .border_1()
                                .border_color(border)
                                .bg(bg)
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{hidden} older")),
                        )
                    })
                    .children(cards.iter().skip(hidden).cloned()),
            ),
        )
        .with_priority(10_000)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Dock, bottom_offset, folded};

    fn bar(left: f32, right: f32, top: f32) -> Dock {
        Dock { key: "bar", left, right, top }
    }

    #[test]
    fn older_cards_fold_past_the_limit() {
        assert_eq!(folded(3, 4), 0);
        assert_eq!(folded(4, 4), 0);
        assert_eq!(folded(7, 4), 3);
    }

    #[test]
    fn column_keeps_its_margin_with_no_dock() {
        assert_eq!(bottom_offset(1440., 900., 382., 16., &[]), 16.);
    }

    #[test]
    fn column_sits_above_a_dock_under_it() {
        // A bar from x 300 to 1180 whose top is 820: the column (1042-1424)
        // overlaps it, so it rises to 900 - 820 + 12.
        assert_eq!(bottom_offset(1440., 900., 382., 16., &[bar(300., 1180., 820.)]), 92.);
    }

    #[test]
    fn a_dock_beside_the_column_changes_nothing() {
        assert_eq!(bottom_offset(1440., 900., 382., 16., &[bar(100., 900., 820.)]), 16.);
    }

    #[test]
    fn the_highest_dock_wins() {
        let docks = [bar(300., 1300., 850.), Dock { key: "notice", left: 0., right: 1440., top: 780. }];
        assert_eq!(bottom_offset(1440., 900., 382., 16., &docks), 132.);
    }
}
