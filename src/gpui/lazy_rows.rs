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

use gpui_kit::*;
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
/// nothing, and every row stays reachable with Tab (rows out of view in a
/// [`lazy_rows`] list aren't built, so they can't take focus).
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
pub fn lazy_rows(kinds: Rc<Vec<Kind>>, render: impl Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement> + 'static) -> LazyRows {
    LazyRows { kinds, render: Box::new(render), tops: Vec::new() }
}

pub struct LazyRows {
    kinds: Rc<Vec<Kind>>,
    render: RenderRows,
    /// Each row's top (from the list's top), and the bottom of the last
    /// one at the end: worked out while laying out.
    tops: Vec<Pixels>,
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
        None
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
        self.tops = tops(&self.kinds, |k| heights.iter().find(|(h, _)| *h == k).map_or(px(0.), |(_, h)| *h));
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (*self.tops.last().unwrap_or(&px(0.))).into();
        style.flex_shrink = 0.;
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        // The scroll area clips to what it shows: only rows in there are built.
        let mask = window.content_mask().bounds;
        let range = shown(&self.tops, mask.top() - bounds.top(), mask.bottom() - bounds.top());
        if range.is_empty() {
            return Vec::new();
        }
        // A row laid out on its own shrinks to its content: a column as wide
        // as the list stretches it, as the list's own column did.
        let mut rows: Vec<AnyElement> = (self.render)(range.clone(), window, cx)
            .into_iter()
            .map(|row| div().flex().flex_col().w(bounds.size.width).child(row).into_any_element())
            .collect();
        for (row, i) in rows.iter_mut().zip(range) {
            let h = self.tops[i + 1] - self.tops[i];
            row.layout_as_root(size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::Definite(h)), window, cx);
            row.prepaint_at(bounds.origin + point(px(0.), self.tops[i]), window, cx);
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
    use super::{Kind, gap_kinds, is_long, kind, shown, tops};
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
    fn a_tall_row_in_the_middle_moves_the_rest_down() {
        // Row 2 is 100 px: rows 3.. start at 140.
        let t = tops20(&[0, 0, kind(2), 0, 0, 0]);
        assert_eq!(shown(&t, px(150.), px(170.)), 2..6);
        assert_eq!(shown(&t, px(60.), px(80.)), 1..4);
    }
}
