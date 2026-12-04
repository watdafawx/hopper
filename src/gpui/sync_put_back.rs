//! "Put back…" on a friend's note: undo what that friend changed, for
//! everyone (design/sync-rewrite-ui.md, back-from-away). The dialog offers
//! three spans, lists what each would do and what it leaves alone, and asks
//! for a tick only when it would take more than a few mods away.

use crate::store::Store;
use crate::widgets::{self, SegItem, Segmented};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use hopper::synccore::cards::{UndoPlan, undo_button};
use std::path::PathBuf;
use std::rc::Rc;

/// How far back "Put back" can reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Today,
    Away,
    Week,
}

impl Span {
    pub const ALL: [Span; 3] = [Span::Today, Span::Away, Span::Week];

    pub fn label(self) -> &'static str {
        match self {
            Span::Today => "Today",
            Span::Away => "Since you were away",
            Span::Week => "This week",
        }
    }

    /// Relay time the span starts at.
    pub fn since(self, now: u64, away_since: u64) -> u64 {
        match self {
            Span::Today => now.saturating_sub(86_400),
            Span::Away => away_since,
            Span::Week => now.saturating_sub(7 * 86_400),
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The dialog's rows, from a plan: what each change does, and what stays.
/// A friend's week can be hundreds of rows, so a long list builds only the
/// rows in view.
pub fn plan_view(plan: &UndoPlan, env: &crate::sync_cards::Env, cx: &App) -> AnyElement {
    if !crate::lazy_rows::is_long(plan.rows.len()) {
        return v_flex().w_full().gap_1().children(plan.rows.iter().enumerate().map(|(ix, r)| plan_row(ix, r, env, cx))).into_any_element();
    }
    let (rows, env) = (Rc::new(plan.rows.clone()), env.clone());
    let last = rows.len() - 1;
    crate::lazy_rows::lazy_rows(Rc::new(crate::lazy_rows::gap_kinds(rows.len(), |_| 0)), move |range, _, cx| {
        range
            .map(|ix| {
                // The list's gap, as room under each row.
                let row = plan_row(ix, &rows[ix], &env, cx);
                if ix < last { div().pb_1().child(row).into_any_element() } else { row }
            })
            .collect()
    })
    .into_any_element()
}

/// One row of [`plan_view`].
fn plan_row(ix: usize, r: &hopper::synccore::cards::UndoRow, env: &crate::sync_cards::Env, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let info = (env.info)(&r.file, cx);
    let peek = env.peek.clone();
    let name = if info.name.is_empty() { crate::sync_cards::name_of_file(&r.file) } else { info.name.clone() };
    h_flex()
        .id(("undo-row", ix))
        .w_full()
        .gap_2()
        .p_1()
        .items_center()
        .text_sm()
        .rounded(theme.radius)
        .hover(|d| widgets::row_hover(d, cx))
        .child(h_flex().flex_none().max_w(rems(14.)).overflow_hidden().child(widgets::mod_link(format!("undo-mod:{ix}"), name, info.icon.as_deref(), info.project, move |p, w, cx| peek(p, w, cx), cx).font_semibold()))
        .child(div().min_w_0().flex_1().truncate().text_color(theme.muted_foreground).child(r.says.clone()))
        .into_any_element()
}

/// What the plan leaves alone, in grey; outside the scrolling rows so it is
/// always in sight.
pub fn left_note(plan: &UndoPlan, cx: &App) -> Option<AnyElement> {
    if plan.left.is_empty() {
        return None;
    }
    let n = plan.left.len();
    Some(
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(format!("{} left alone: someone changed {} after them.", if n == 1 { "1 mod".to_string() } else { format!("{n} mods") }, if n == 1 { "it" } else { "them" }))
            .into_any_element(),
    )
}

/// Opens the dialog for `member`'s changes (`since`: when this PC last had
/// contact before them, for "Since you were away").
pub fn open(store: Entity<Store>, root: PathBuf, member: String, name: String, away_since: u64, window: &mut Window, cx: &mut App) {
    let (s1, r1, m1) = (store.clone(), root.clone(), member.clone());
    let plan_of: Rc<dyn Fn(Span, &App) -> UndoPlan> = Rc::new(move |span, cx| s1.read(cx).sync_undo_plan(&r1, &m1, span.since(unix_now(), away_since)));
    let (s2, r2) = (store.clone(), root.clone());
    let env_of: Rc<dyn Fn() -> crate::sync_cards::Env> = Rc::new(move || crate::group_pack::sync_env(&s2, &r2));
    let (s3, r3, m3) = (store, root, member.clone());
    let go: Rc<dyn Fn(Span, &mut App)> = Rc::new(move |span, cx| {
        s3.update(cx, |s, cx| s.sync_undo_member(&r3, &m3, span.since(unix_now(), away_since), cx));
    });
    open_with(member, name, plan_of, env_of, go, window, cx);
}

/// The dialog itself: `plan_of` says what a span would do, `go` does it. The
/// preview (`--dialog put-back`) feeds it made-up plans.
pub fn open_with(
    member: String,
    name: String,
    plan_of: Rc<dyn Fn(Span, &App) -> UndoPlan>,
    env_of: Rc<dyn Fn() -> crate::sync_cards::Env>,
    go: Rc<dyn Fn(Span, &mut App)>,
    window: &mut Window,
    cx: &mut App,
) {
    let many = hopper::synccore::Limits::default().many_removals;
    window.open_dialog(cx, move |dialog, window, cx| {
        let span_state = window.use_keyed_state(ElementId::Name(format!("put-back-span:{member}").into()), cx, |_, _| 1usize);
        let tick_state = window.use_keyed_state(ElementId::Name(format!("put-back-tick:{member}").into()), cx, |_, _| false);
        let (span_ix, ticked) = (*span_state.read(cx), *tick_state.read(cx));
        let span = Span::ALL[span_ix.min(2)];
        let plan = plan_of(span, cx);
        let (label, tick) = undo_button(plan.rows.len(), plan.removes, many);
        let ready = !plan.rows.is_empty() && (tick.is_none() || ticked);
        let env = env_of();
        let theme = cx.theme().clone();

        let seg = Segmented::new("put-back-span")
            .children(Span::ALL.iter().map(|s| SegItem::new().label(s.label())))
            .selected_index(span_ix)
            .on_click({
                let (s, t) = (span_state.clone(), tick_state.clone());
                move |ix: &usize, _, cx| {
                    let ix = *ix;
                    s.update(cx, |v, cx| {
                        *v = ix;
                        cx.notify();
                    });
                    t.update(cx, |v, cx| {
                        *v = false;
                        cx.notify();
                    });
                }
            });
        let mut body = v_flex().w_full().gap_3().child(div().text_sm().child(format!("Everyone gets what {name} changed put back, as your changes. History keeps both.")));
        body = body.child(seg);
        body = body.child(if plan.rows.is_empty() {
            div().text_sm().text_color(theme.muted_foreground).child(format!("{name} changed nothing in this time that can be put back.")).into_any_element()
        } else {
            div().w_full().max_h(rems(18.)).id("put-back-rows").overflow_y_scrollbar().child(plan_view(&plan, &env, cx)).into_any_element()
        });
        if let Some(n) = left_note(&plan, cx) {
            body = body.child(n);
        }
        if let Some(text) = tick {
            let t = tick_state.clone();
            body = body.child(Checkbox::new("put-back-tick-box").label(text).checked(ticked).on_click(move |v: &bool, _, cx| {
                let v = *v;
                t.update(cx, |s, cx| {
                    *s = v;
                    cx.notify();
                });
            }));
        }
        let run = go.clone();
        let go = Button::new("put-back-go").primary().label(label).disabled(!ready);
        dialog
            .title(format!("Put back {name}'s changes"))
            .w(rems(34.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(body)
            .footer(DialogFooter::new().child(DialogClose::new().child(Button::new("put-back-cancel").outline().label("Cancel"))).child(DialogAction::new().child(go)))
            .on_ok(move |_, window, cx| {
                if !ready {
                    return false;
                }
                run(span, cx);
                window.close_dialog(cx);
                true
            })
    });
}
