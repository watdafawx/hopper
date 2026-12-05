//! Rows of a long list inside a page or dialog that scrolls as a whole.
//!
//! GPUI builds, lays out and paints every element on every frame of a
//! scroll, so a list of a thousand rows (a pack update's files) made each
//! frame take ~100 ms. [`lazy_rows`] takes the list's full height but builds
//! only the rows the scroll area shows (plus one either side): the rest
//! cost nothing. Unlike `uniform_list` and `list`, it doesn't scroll by
//! itself; the area around it does, so the list stays part of the page.
//!
//! Rows must not wrap: each row's height comes from measuring one row of
//! its kind ([`kind`] groups rows of the same height; a row with something
//! open under it gets a kind of its own).
//!
//! # Tab and Shift+Tab
//!
//! Rows that aren't built can't take focus, so on their own Tab would skip
//! them. The list keeps the keyboard walk whole in three parts:
//!
//! 1. Every built row sits in a wrapper with a focus handle of its own, so
//!    the list knows which row has focus.
//! 2. A zero-size Tab stop sits before the first built row and another after
//!    the last (only when rows exist beyond them). Tab from the last built
//!    row, or Shift+Tab from the first, lands on one of them instead of
//!    leaving the list. Landing there asks for the next row (or, from
//!    outside the list, the first or last one): the list scrolls it into
//!    view, waits for it to be built, then moves focus into it.
//! 3. Whenever the keyboard moves focus into a row that is cut off by the
//!    scroll area, the list scrolls it into view. The page around the list
//!    does the scrolling and the list can't reach it, so it sends the page
//!    the same wheel event a mouse would (the pointer is put back after).
//!    That keeps this in one place: no list has to hand over a scroll handle.

use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// Rows of the same `kind` have the same height.
pub type Kind = u32;

/// A kind used by only one row (with something open under it, say), so it
/// is measured on its own.
pub fn kind(own: usize) -> Kind {
    1000 + own as Kind
}

/// Lists with fewer rows than this are built whole, as before: they cost
/// nothing and need no help to be reached with Tab (a [`lazy_rows`] list
/// scrolls to rows it hasn't built, see the module docs).
pub const LONG: usize = 60;

/// Whether a list of `n` rows is long enough to be worth [`lazy_rows`].
pub fn is_long(n: usize) -> bool {
    n >= LONG
}

/// Kinds for a list whose rows have a gap under each but the last: the
/// rows share `base(i)`, the last one has a height of its own.
pub fn gap_kinds(n: usize, base: impl Fn(usize) -> Kind) -> Vec<Kind> {
    (0..n).map(|i| if i + 1 == n { kind(i) } else { base(i) }).collect()
}

type RenderRows =Box<dyn Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement>>;

/// The list: `kinds[i]` is row i's kind, `render` builds the rows of a
/// range (in order, one element per row).
///
/// The list remembers where keyboard focus is between frames, under an id
/// made from the call site and the row count. Two lists made at one call
/// site (in a loop) with the same row count need [`LazyRows::keyed`].
#[track_caller]
pub fn lazy_rows(kinds: Rc<Vec<Kind>>, render: impl Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement> + 'static) -> LazyRows {
    let at = std::panic::Location::caller();
    let id = ElementId::NamedInteger(format!("lazy-rows@{}:{}:{}", at.file(), at.line(), at.column()).into(), kinds.len() as u64);
    LazyRows { kinds, render: Box::new(render), tops: Vec::new(), id }
}

pub struct LazyRows {
    kinds: Rc<Vec<Kind>>,
    render: RenderRows,
    /// Each row's top (from the list's top), and the bottom of the last
    /// one at the end: worked out while laying out.
    tops: Vec<Pixels>,
    id: ElementId,
}

impl LazyRows {
    /// Tells apart lists made at the same call site (one per folder, say).
    pub fn keyed(mut self, key: impl std::fmt::Display) -> Self {
        self.id = ElementId::NamedChild(std::sync::Arc::new(self.id), key.to_string().into());
        self
    }
}

/// What the list remembers between frames (kept by GPUI under the list's id).
struct Walk {
    /// A handle per built row, to tell which row has focus.
    rows: HashMap<usize, FocusHandle>,
    before: FocusHandle,
    after: FocusHandle,
    /// The row that had focus last frame; none once focus left the list.
    last_row: Option<usize>,
    /// A row to scroll to and focus, with the frames spent waiting for it.
    pending: Option<(Pending, u8)>,
    /// The rows built last frame (the Tab stops sit at its two ends).
    built: Range<usize>,
    /// Whether the last Tab key had Shift down. Read when focus lands on an
    /// end stop, so a burst of keys faster than frames still goes the right way.
    back: Rc<Cell<bool>>,
    _keys: Subscription,
}

type Shared = Rc<RefCell<Walk>>;

/// Where keyboard focus is, as far as the list can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    Outside,
    Row(usize),
    Before,
    After,
}

/// A row the keyboard is on its way to: `last_stop` when Shift+Tab is
/// walking up into it (the row's last Tab stop is the one wanted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    pub row: usize,
    pub last_stop: bool,
}

/// Frames to wait for a row to scroll in before giving up on it.
const WAIT_FRAMES: u8 = 8;

/// A row scrolled into view stops this far inside the clip, so its focus
/// ring and the list's frame line don't cover each other.
const REVEAL_MARGIN: f32 = 4.;

/// The row to go to when focus lands on a stop at the edge of the built
/// rows. `back` is whether the key was Shift+Tab. The stop after the rows is
/// reached by Tab from the last built row (go on to the next row) or by
/// Shift+Tab from outside, below the list (start at the last row); the stop
/// before them the other way round. `built` is the range of built rows, `n`
/// the row count.
pub fn entering(spot: Spot, back: bool, built: &Range<usize>, n: usize) -> Option<Pending> {
    match (spot, back) {
        (Spot::After, false) if built.end < n => Some(Pending { row: built.end, last_stop: false }),
        (Spot::After, true) if n > 0 => Some(Pending { row: n - 1, last_stop: true }),
        (Spot::Before, true) if built.start > 0 => Some(Pending { row: built.start - 1, last_stop: true }),
        (Spot::Before, false) if n > 0 => Some(Pending { row: 0, last_stop: false }),
        _ => None,
    }
}

/// How far to scroll (positive moves the content down) to bring a row at
/// `top..bottom` into the view `view_top..view_bottom`: the least that
/// shows it whole, or its top at the view's top when it's taller than the
/// view. Half a pixel counts as in view.
pub fn reveal_delta(top: Pixels, bottom: Pixels, view_top: Pixels, view_bottom: Pixels) -> Pixels {
    let dy = if bottom - top > view_bottom - view_top || top < view_top {
        view_top - top
    } else if bottom > view_bottom {
        view_bottom - bottom
    } else {
        px(0.)
    };
    if dy.abs() < px(0.5) { px(0.) } else { dy }
}

/// Scrolls the page under `at` by `dy`, as the mouse wheel would (it goes
/// to what's under the pointer). The pointer is put back after, so a hover
/// doesn't stay on a row the user isn't pointing at.
fn wheel(at: Point<Pixels>, dy: Pixels, window: &mut Window, cx: &mut App) {
    let home = window.mouse_position();
    let modifiers = window.modifiers();
    // A wheel event carries its own position and, unlike a mouse move,
    // leaves GPUI's "last input was the keyboard" alone: a mouse move here
    // would hide the focus ring of the row being scrolled to.
    let wheel_at = |position, dy| {
        PlatformInput::ScrollWheel(ScrollWheelEvent { position, delta: ScrollDelta::Pixels(point(px(0.), dy)), modifiers, ..Default::default() })
    };
    window.dispatch_event(wheel_at(at, dy), cx);
    // A wheel with no distance puts the pointer back where it was.
    window.dispatch_event(wheel_at(home, px(0.)), cx);
}

/// Moves focus into a row: its first Tab stop, or its last.
fn focus_in_row(row: &FocusHandle, last_stop: bool, window: &mut Window, cx: &mut App) {
    row.focus(window, cx);
    // The wrapper is a tab group, not a stop itself: Tab from it enters the row.
    window.focus_next(cx);
    if last_stop && row.contains_focused(window, cx) {
        // Walk to the end of the row, then back one.
        for _ in 0..64 {
            window.focus_next(cx);
            if !row.contains_focused(window, cx) {
                window.focus_prev(cx);
                break;
            }
        }
    }
}

/// Each row's top from its kind's height: `tops[i]` for row i and
/// `tops[n]` the total. Pure, so it is tested without a window.
pub fn tops(kinds: &[Kind], height: impl Fn(Kind) -> Pixels) -> Vec<Pixels> {
    let mut out = Vec::with_capacity(kinds.len() + 1);
    let mut y = px(0.);
    for k in kinds {
        out.push(y);
        y += height(*k);
    }
    out.push(y);
    out
}

/// Room kept above the first row and below the last, so a row's focus
/// ring (it reaches a few px past the row) is whole at both ends of the
/// list instead of sitting under the list's frame line.
pub const END_PAD: f32 = 4.;

/// Moves every top down by `pad`; the list is `pad` taller than its last
/// row's bottom. Row heights (differences between tops) don't change.
pub fn pad_tops(tops: &[Pixels], pad: Pixels) -> (Vec<Pixels>, Pixels) {
    let out: Vec<Pixels> = tops.iter().map(|t| *t + pad).collect();
    let total = out.last().map_or(px(0.), |t| *t + pad);
    (out, total)
}

/// The rows to build: those overlapping `from..to` (relative to the list's
/// top), plus one either side so a row's hover and focus survive a
/// pixel's rounding at the edge.
pub fn shown(tops: &[Pixels], from: Pixels, to: Pixels) -> Range<usize> {
    let n = tops.len().saturating_sub(1);
    if n == 0 || to <= from {
        return 0..0;
    }
    // The first row whose bottom is below `from`, the first whose top is at or below `to`.
    let first = tops[1..].partition_point(|b| *b <= from);
    let end = tops[..n].partition_point(|t| *t < to);
    if first >= end {
        return 0..0;
    }
    first.saturating_sub(1)..(end + 1).min(n)
}

impl IntoElement for LazyRows {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for LazyRows {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // One row of each kind is built and measured; its height stands for
        // all rows of that kind.
        let mut heights: Vec<(Kind, Pixels)> = Vec::new();
        for (i, k) in self.kinds.iter().enumerate() {
            if heights.iter().any(|(h, _)| h == k) {
                continue;
            }
            let h = (self.render)(i..i + 1, window, cx).pop().map_or(px(0.), |mut row| {
                row.layout_as_root(size(AvailableSpace::MaxContent, AvailableSpace::MinContent), window, cx).height
            });
            heights.push((*k, h));
        }
        let raw = tops(&self.kinds, |k| heights.iter().find(|(h, _)| *h == k).map_or(px(0.), |(_, h)| *h));
        // An empty list stays empty: no padding to show.
        let (padded, total) = if self.kinds.is_empty() { (raw, px(0.)) } else { pad_tops(&raw, px(END_PAD)) };
        self.tops = padded;
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = total.into();
        style.flex_shrink = 0.;
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let new_walk = |cx: &mut App| -> Shared {
            let back = Rc::new(Cell::new(false));
            let seen = back.clone();
            let keys = cx.observe_keystrokes(move |ev, _, _| {
                if ev.keystroke.key == "tab" {
                    seen.set(ev.keystroke.modifiers.shift);
                }
            });
            Rc::new(RefCell::new(Walk {
                rows: HashMap::new(),
                before: cx.focus_handle().tab_stop(true),
                after: cx.focus_handle().tab_stop(true),
                last_row: None,
                pending: None,
                built: 0..0,
                back,
                _keys: keys,
            }))
        };
        let walk: Shared = match global_id {
            Some(id) => window.with_element_state::<Shared, _>(id, |s, _| {
                let s = s.unwrap_or_else(|| new_walk(cx));
                (s.clone(), s)
            }),
            None => new_walk(cx),
        };
        let n = self.kinds.len();
        // The scroll area clips to what it shows: only rows in there are built.
        let mask = window.content_mask().bounds;
        let range = shown(&self.tops, mask.top() - bounds.top(), mask.bottom() - bounds.top());
        if range.is_empty() {
            let mut w = walk.borrow_mut();
            (w.last_row, w.pending, w.built) = (None, None, 0..0);
            w.rows.clear();
            return Vec::new();
        }

        // Where focus is now, from last frame's handles; what it means for
        // the walk (see the module docs).
        let mut reveal = None;
        {
            let mut w = walk.borrow_mut();
            let in_row = w.rows.iter().find(|(_, h)| h.contains_focused(window, cx)).map(|(i, _)| *i);
            let spot = if w.after.is_focused(window) {
                Spot::After
            } else if w.before.is_focused(window) {
                Spot::Before
            } else {
                in_row.map_or(Spot::Outside, Spot::Row)
            };
            match spot {
                Spot::Row(i) => {
                    if w.pending.is_some_and(|(p, _)| p.row == i) {
                        w.pending = None;
                    }
                    // Only the keyboard scrolls: a click on a cut-off row must not
                    // move it away under the pointer before the click lands.
                    if w.last_row != Some(i) && w.pending.is_none() && window.last_input_was_keyboard() {
                        reveal = Some(i);
                    }
                    w.last_row = Some(i);
                }
                Spot::Before | Spot::After => {
                    if w.pending.is_none() {
                        w.pending = entering(spot, w.back.get(), &w.built, n).map(|p| (p, 0));
                    }
                    w.last_row = None;
                }
                Spot::Outside => (w.last_row, w.pending) = (None, None),
            }
            w.built = range.clone();
            w.rows.retain(|i, _| range.contains(i));
            for i in range.clone() {
                w.rows.entry(i).or_insert_with(|| cx.focus_handle());
            }
        }

        // A row laid out on its own shrinks to its content: a column as wide
        // as the list stretches it, as the list's own column did.
        let handles: Vec<FocusHandle> = {
            let w = walk.borrow();
            range.clone().map(|i| w.rows[&i].clone()).collect()
        };
        let mut rows: Vec<AnyElement> = (self.render)(range.clone(), window, cx)
            .into_iter()
            .zip(&handles)
            .map(|(row, h)| div().flex().flex_col().w(bounds.size.width).track_focus(h).child(row).into_any_element())
            .collect();
        for (row, i) in rows.iter_mut().zip(range.clone()) {
            let h = self.tops[i + 1] - self.tops[i];
            row.layout_as_root(size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::Definite(h)), window, cx);
            row.prepaint_at(bounds.origin + point(px(0.), self.tops[i]), window, cx);
        }
        // The Tab stops either side of the built rows, in Tab order, with
        // nothing to see: Tab off the edge of the built rows lands on one.
        {
            let w = walk.borrow();
            let stop = |h: &FocusHandle, at: Pixels, window: &mut Window, cx: &mut App| {
                let mut el = div().flex_none().track_focus(h).into_any_element();
                el.layout_as_root(size(AvailableSpace::Definite(px(0.)), AvailableSpace::Definite(px(0.))), window, cx);
                el.prepaint_at(bounds.origin + point(px(0.), at), window, cx);
                el
            };
            let after = (range.end < n).then(|| stop(&w.after, self.tops[range.end], window, cx));
            let before = (range.start > 0).then(|| stop(&w.before, self.tops[range.start], window, cx));
            rows.splice(0..0, before);
            rows.extend(after);
        }

        // Scroll to the row asked for, and once it is in view and built,
        // move focus into it.
        let mut scroll = None;
        let mut enter = None;
        {
            let mut w = walk.borrow_mut();
            let delta = |row: usize| {
                reveal_delta(bounds.top() + self.tops[row], bounds.top() + self.tops[row + 1], mask.top() + px(REVEAL_MARGIN), mask.bottom() - px(REVEAL_MARGIN))
            };
            if let Some(i) = reveal {
                scroll = Some(delta(i));
            }
            if let Some((p, waited)) = w.pending {
                let dy = delta(p.row);
                if dy != px(0.) && waited < WAIT_FRAMES {
                    w.pending = Some((p, waited + 1));
                    scroll = Some(dy);
                } else if let Some(h) = w.rows.get(&p.row).cloned() {
                    w.pending = None;
                    enter = Some((h, p.last_stop));
                } else if waited < WAIT_FRAMES {
                    w.pending = Some((p, waited + 1));
                    window.defer(cx, |window, _| window.refresh());
                } else {
                    w.pending = None;
                }
            }
        }
        if let Some(dy) = scroll.filter(|dy| *dy != px(0.)) {
            let c = mask.center();
            let at = point(c.x.max(bounds.left()).min(bounds.right()), c.y);
            window.defer(cx, move |window, cx| wheel(at, dy, window, cx));
        }
        if let Some((h, last_stop)) = enter {
            window.defer(cx, move |window, cx| focus_in_row(&h, last_stop, window, cx));
        }
        rows
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        rows: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in rows {
            row.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, gap_kinds, is_long, kind, pad_tops, shown, tops};
    use gpui_kit::{Pixels, px};

    fn tops20(kinds: &[Kind]) -> Vec<Pixels> {
        tops(kinds, |k| if k == 0 { px(20.) } else { px(100.) })
    }

    #[test]
    fn tops_add_up_each_kinds_height() {
        let t = tops20(&[0, 0, kind(2), 0]);
        assert_eq!(t, vec![px(0.), px(20.), px(40.), px(140.), px(160.)]);
        assert_eq!(tops20(&[]), vec![px(0.)]);
    }

    #[test]
    fn shows_only_rows_in_view_and_one_either_side() {
        let t = tops20(&[0; 1000]);
        // Rows 50..55 are in view (1000..1100); 49 and 55 come along.
        assert_eq!(shown(&t, px(1000.), px(1100.)), 49..56);
        // A row cut at the top edge counts.
        assert_eq!(shown(&t, px(1010.), px(1100.)), 49..56);
        // The list's start and end clamp.
        assert_eq!(shown(&t, px(-300.), px(30.)), 0..3);
        assert_eq!(shown(&t, px(19_990.), px(25_000.)), 998..1000);
    }

    #[test]
    fn nothing_when_the_list_is_out_of_view() {
        let t = tops20(&[0; 10]);
        assert_eq!(shown(&t, px(-500.), px(-10.)), 0..0);
        assert_eq!(shown(&t, px(200.), px(900.)), 0..0);
        assert_eq!(shown(&t, px(50.), px(50.)), 0..0);
        assert_eq!(shown(&[px(0.)], px(0.), px(100.)), 0..0);
    }

    #[test]
    fn short_lists_are_built_whole() {
        assert!(!is_long(0));
        assert!(!is_long(59));
        assert!(is_long(60));
    }

    #[test]
    fn the_last_row_has_a_kind_of_its_own() {
        assert_eq!(gap_kinds(4, |i| (i % 2) as Kind), vec![0, 1, 0, kind(3)]);
        assert_eq!(gap_kinds(1, |_| 0), vec![kind(0)]);
        assert!(gap_kinds(0, |_| 0).is_empty());
        // The gap under every row but the last: tops add the gap into the
        // shared kind's height, the last is shorter by it.
        let t = tops(&gap_kinds(3, |_| 0), |k| if k == 0 { px(24.) } else { px(20.) });
        assert_eq!(t, vec![px(0.), px(24.), px(48.), px(68.)]);
    }

    #[test]
    fn padding_shifts_rows_and_grows_the_list_at_both_ends() {
        let t = tops20(&[0, 0, 0]);
        let (p, total) = pad_tops(&t, px(4.));
        assert_eq!(p, vec![px(4.), px(24.), px(44.), px(64.)]);
        // 4 above the first row, 4 under the last.
        assert_eq!(total, px(68.));
        // Row heights are unchanged.
        assert_eq!(p[1] - p[0], px(20.));
        // The last row's bottom is still in view with a view ending at it.
        assert_eq!(shown(&p, px(0.), px(64.)), 0..3);
    }

    #[test]
    fn a_tall_row_in_the_middle_moves_the_rest_down() {
        // Row 2 is 100 px: rows 3.. start at 140.
        let t = tops20(&[0, 0, kind(2), 0, 0, 0]);
        assert_eq!(shown(&t, px(150.), px(170.)), 2..6);
        assert_eq!(shown(&t, px(60.), px(80.)), 1..4);
    }
}

#[cfg(test)]
mod walk_tests {
    use super::{Pending, Spot, entering, reveal_delta};
    use gpui_kit::px;

    fn p(row: usize, last_stop: bool) -> Option<Pending> {
        Some(Pending { row, last_stop })
    }

    #[test]
    fn tab_off_the_last_built_row_goes_to_the_next_row() {
        // Rows 10..20 built out of 100: the stop after them asks for row 20.
        assert_eq!(entering(Spot::After, false, &(10..20), 100), p(20, false));
    }

    #[test]
    fn shift_tab_off_the_first_built_row_goes_to_the_row_above() {
        assert_eq!(entering(Spot::Before, true, &(10..20), 100), p(9, true));
    }

    #[test]
    fn tab_in_from_before_the_list_starts_at_row_zero() {
        // Scrolled down: the stop before the built rows is the first the Tab
        // order meets, and the walk starts at the top.
        assert_eq!(entering(Spot::Before, false, &(10..20), 100), p(0, false));
    }

    #[test]
    fn shift_tab_in_from_after_the_list_starts_at_the_last_row() {
        assert_eq!(entering(Spot::After, true, &(10..20), 100), p(99, true));
    }

    #[test]
    fn nothing_to_walk_to_past_the_ends() {
        assert_eq!(entering(Spot::After, false, &(90..100), 100), None);
        assert_eq!(entering(Spot::Before, true, &(0..10), 100), None);
        assert_eq!(entering(Spot::After, true, &(0..0), 0), None);
        assert_eq!(entering(Spot::Outside, true, &(10..20), 100), None);
        assert_eq!(entering(Spot::Row(12), false, &(10..20), 100), None);
    }

    #[test]
    fn a_row_in_view_needs_no_scroll() {
        assert_eq!(reveal_delta(px(100.), px(140.), px(0.), px(600.)), px(0.));
        // Touching the edges is in view, and so is half a pixel over.
        assert_eq!(reveal_delta(px(0.), px(40.), px(0.), px(600.)), px(0.));
        assert_eq!(reveal_delta(px(560.), px(600.4), px(0.), px(600.)), px(0.));
    }

    #[test]
    fn a_row_below_scrolls_up_just_enough() {
        // The row ends 30 px under the view: move the content up 30.
        assert_eq!(reveal_delta(px(630.), px(630.), px(0.), px(600.)), px(-30.));
        assert_eq!(reveal_delta(px(570.), px(630.), px(0.), px(600.)), px(-30.));
    }

    #[test]
    fn a_row_above_scrolls_down_just_enough() {
        assert_eq!(reveal_delta(px(-25.), px(15.), px(0.), px(600.)), px(25.));
    }

    #[test]
    fn a_row_taller_than_the_view_lines_up_with_its_top() {
        assert_eq!(reveal_delta(px(300.), px(1000.), px(50.), px(350.)), px(-250.));
        assert_eq!(reveal_delta(px(50.), px(750.), px(50.), px(350.)), px(0.));
    }
}
