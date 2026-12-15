//! Animated project logos (GIF, animated WebP) in lists and headers.
//!
//! A list of results is a cached view: redrawing it builds every card
//! again, so it can't redraw for each frame of a logo. Instead a logo marks
//! where it sits as the list lays out ([`thumb`] records its bounds and
//! clip in [`Slots`]), and one small view over the page ([`LogoLayer`])
//! paints the frame for "now" on top of each mark that is on screen. Only
//! that view redraws as logos move on: the list underneath is reused.
//!
//! Like description GIFs (`widgets::DescView`), logos play at their own
//! pace, at most 25 redraws a second in all, and only while the window is
//! focused. Logos off screen (scrolled away) aren't marked, so they neither
//! decode nor redraw anything.
//!
//! A running job's progress on a button (an update's fill and its
//! "Updating 42%") is painted the same way ([`progress_fill`],
//! [`live_text`]): the button is drawn once, and the layer reads how far
//! the job got each time it paints, ten times a second while any shows.

use crate::store::Store;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// Logos are decoded this wide: sharp at 2x in the 4rem panel header, and
/// small enough that a list's worth of them stays a few MB.
pub const WIDTH: u32 = 128;

/// At most 25 redraws a second, however many logos are out of step.
const MIN_WAIT: Duration = Duration::from_millis(40);

/// How often the layer looks again while a logo it marked is decoding.
const PENDING_WAIT: Duration = Duration::from_millis(250);

/// How often a running job's progress is painted again.
const LIVE_WAIT: Duration = Duration::from_millis(100);

/// The image key a logo animates under, when its URL may be animated.
fn key(url: &str) -> Option<String> {
    hopper::imgcache::path_for(url)
        .filter(|p| hopper::imgcache::maybe_animated(p))
        .map(|_| hopper::imgcache::width_key(url, Some(WIDTH)))
}

/// Where a logo was laid out, in window coordinates.
#[derive(Clone)]
struct Slot {
    key: String,
    bounds: Bounds<Pixels>,
    /// The clip it was drawn under (the scrolling list's edges).
    mask: ContentMask<Pixels>,
    bg: Hsla,
    radius: Pixels,
}

/// Where a running job's look goes, and how to read it now.
#[derive(Clone)]
struct Live {
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    what: LiveWhat,
}

#[derive(Clone)]
enum LiveWhat {
    /// A fill from the left, as far as the job got (none when it's unknown).
    Fill { read: Rc<dyn Fn(&App) -> Option<f32>>, color: Hsla, radius: Pixels },
    /// Words centered in their place, in the text style they sit in.
    Text { read: Rc<dyn Fn(&App) -> SharedString>, style: TextStyle },
}

#[derive(Default)]
struct Inner {
    /// Each view's marks, from its last draw.
    by_view: HashMap<EntityId, Vec<Slot>>,
    /// Each view's running jobs, from its last draw.
    live_by_view: HashMap<EntityId, Vec<Live>>,
    /// The views drawn this frame (see [`Slots::show`]).
    live: Vec<EntityId>,
}

/// The logos a page drew, by the view that drew them. A view's marks are
/// replaced each time it draws; a cached view reused as it was keeps its
/// marks, which are still where it put them.
#[derive(Clone, Default)]
pub struct Slots(Rc<RefCell<Inner>>);

impl Slots {
    /// Forgets view `view`'s marks: called as it draws again.
    pub fn clear(&self, view: EntityId) {
        let mut inner = self.0.borrow_mut();
        if let Some(v) = inner.by_view.get_mut(&view) {
            v.clear();
        }
        if let Some(v) = inner.live_by_view.get_mut(&view) {
            v.clear();
        }
    }

    /// The views on screen this frame, whose marks the layer paints. A
    /// cached column that isn't drawn (a closed panel) keeps old marks.
    pub fn show(&self, views: impl IntoIterator<Item = EntityId>) {
        self.0.borrow_mut().live = views.into_iter().collect();
    }

    fn add(&self, view: EntityId, slot: Slot) {
        self.0.borrow_mut().by_view.entry(view).or_default().push(slot);
    }

    fn live(&self) -> Vec<Slot> {
        let inner = self.0.borrow();
        inner
            .live
            .iter()
            .filter_map(|v| inner.by_view.get(v))
            .flatten()
            .cloned()
            .collect()
    }

    fn add_live(&self, view: EntityId, live: Live) {
        self.0.borrow_mut().live_by_view.entry(view).or_default().push(live);
    }

    /// The running jobs on screen, words before fills (a fill tints the
    /// words under it, as `widgets::progress_fill` does).
    fn jobs(&self) -> Vec<Live> {
        let inner = self.0.borrow();
        let mut all: Vec<Live> = inner
            .live
            .iter()
            .filter_map(|v| inner.live_by_view.get(v))
            .flatten()
            .cloned()
            .collect();
        all.sort_by_key(|l| matches!(l.what, LiveWhat::Fill { .. }));
        all
    }

    /// Marks `bounds` (where `window` lays out now) for the layer.
    fn mark_live(&self, bounds: Bounds<Pixels>, window: &mut Window, what: LiveWhat) {
        let mask = window.content_mask();
        // Scrolled out of sight: nothing to paint.
        if mask.bounds.intersects(&bounds) {
            self.add_live(window.current_view(), Live { bounds, mask, what });
        }
    }
}

/// `el` with a running job's progress over it from the left, as
/// `widgets::progress_fill` draws it, but read by `read` each time the
/// page's layer paints: the page isn't drawn again for each step.
pub fn progress_fill(slots: &Slots, el: impl IntoElement, read: impl Fn(&App) -> Option<f32> + 'static, cx: &App) -> Div {
    let (slots, read) = (slots.clone(), Rc::new(read) as Rc<dyn Fn(&App) -> Option<f32>>);
    let color = cx.theme().primary.opacity(0.28);
    div().relative().child(el).child(
        canvas(
            move |bounds, window, _| {
                let what = LiveWhat::Fill { read: read.clone(), color, radius: px(crate::theme::RADIUS) };
                slots.mark_live(bounds, window, what);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

/// Words that change as a job runs ("Updating 42%"), read by `read` each
/// time the page's layer paints, centered in a place as wide as `widest`.
pub fn live_text(slots: &Slots, widest: &'static str, read: impl Fn(&App) -> SharedString + 'static) -> Div {
    let (slots, read) = (slots.clone(), Rc::new(read) as Rc<dyn Fn(&App) -> SharedString>);
    div().relative().flex_none().whitespace_nowrap().child(div().invisible().child(widest)).child(
        canvas(
            move |bounds, window, _| {
                let what = LiveWhat::Text { read: read.clone(), style: window.text_style() };
                slots.mark_live(bounds, window, what);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

/// Paints a running job's look where it was marked.
fn paint_live(live: &Live, window: &mut Window, cx: &mut App) {
    window.with_content_mask(Some(live.mask.clone()), |window| match &live.what {
        LiveWhat::Fill { read, color, radius } => {
            if let Some(p) = read(cx) {
                let mut b = live.bounds;
                b.size.width = b.size.width * p.clamp(0.0, 1.0);
                window.paint_quad(fill(b, *color).corner_radii(*radius));
            }
        }
        LiveWhat::Text { read, style } => {
            let text = read(cx);
            let rem = window.rem_size();
            let run = style.to_run(text.len());
            let line = window.text_system().shape_line(text, style.font_size.to_pixels(rem), &[run], None);
            let h = style.line_height_in_pixels(rem);
            let origin = point(live.bounds.left(), live.bounds.top() + (live.bounds.size.height - h) / 2.);
            line.paint(origin, h, TextAlign::Center, Some(live.bounds.size.width), window, cx).ok();
        }
    });
}

/// A project logo like `widgets::thumb` (`still` is its first frame); when
/// `url` may be animated it also marks itself in `slots`, so the page's
/// [`LogoLayer`] plays it on top.
pub fn thumb(slots: &Slots, url: Option<&str>, still: Option<&Path>, size: Rems, cx: &App) -> AnyElement {
    let thumb = crate::widgets::thumb_in(crate::thumbs::Cat::Browse, still, size, cx);
    let Some(key) = url.and_then(key) else {
        return thumb;
    };
    let theme = cx.theme();
    let (bg, radius, slots) = (theme.muted, theme.radius, slots.clone());
    div()
        .relative()
        .flex_none()
        .size(size)
        .child(thumb)
        .child(
            canvas(
                move |bounds, window, _| {
                    let mask = window.content_mask();
                    // Scrolled out of sight: nothing to play.
                    if mask.bounds.intersects(&bounds) {
                        slots.add(window.current_view(), Slot { key, bounds, mask, bg, radius });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .into_any_element()
}

/// The size `image` takes to cover `bounds`, centered (like
/// `ObjectFit::Cover`).
fn cover(bounds: Bounds<Pixels>, image: Size<DevicePixels>) -> Bounds<Pixels> {
    let (iw, ih) = (image.width.0.max(1) as f32, image.height.0.max(1) as f32);
    let scale = (bounds.size.width / px(iw)).max(bounds.size.height / px(ih));
    let size = size(px(iw * scale), px(ih * scale));
    Bounds::centered_at(bounds.center(), size)
}

/// Plays the animated logos a page marked (see [`thumb`]), drawn over the
/// page. Its redraws leave the page's cached columns alone.
pub struct LogoLayer {
    store: Entity<Store>,
    slots: Slots,
    /// A redraw is set for the next frame change.
    due: Rc<Cell<bool>>,
    _focus: Subscription,
}

impl LogoLayer {
    pub fn new(store: Entity<Store>, slots: Slots, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            store,
            slots,
            due: Rc::default(),
            // Paused logos pick up again when the window is focused.
            _focus: cx.observe_window_activation(window, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for LogoLayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (store, slots, due) = (self.store.clone(), self.slots.clone(), self.due.clone());
        let view = cx.entity().downgrade();
        // Painted after the page has laid out (and marked) its logos.
        canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                let mut wait: Option<Duration> = None;
                let mut want = Vec::new();
                for slot in slots.live() {
                    let s = store.read(cx);
                    let Some(clip) = s.anim(&slot.key).cloned() else {
                        if s.anim_known(&slot.key) {
                            if s.anim_pending(&slot.key) {
                                wait = Some(wait.map_or(PENDING_WAIT, |w| w.min(PENDING_WAIT)));
                            }
                        } else {
                            want.push(slot.key);
                        }
                        continue;
                    };
                    let frame = clip.frame_now();
                    let fit = cover(slot.bounds, frame.size(0));
                    window.with_content_mask(Some(slot.mask), |window| {
                        // Over the first frame, which the list drew.
                        window.paint_quad(fill(slot.bounds, slot.bg).corner_radii(slot.radius));
                        window
                            .paint_image(slot.bounds, fit, Corners::all(slot.radius), frame, 0, false)
                            .ok();
                    });
                    let w = clip.wait_now();
                    wait = Some(wait.map_or(w, |o| o.min(w)));
                }
                if !want.is_empty() {
                    let store = store.clone();
                    cx.defer(move |cx| store.update(cx, |s, _| want.iter().for_each(|k| s.want_anim(k))));
                    wait = Some(wait.map_or(PENDING_WAIT, |w| w.min(PENDING_WAIT)));
                }
                // Frames of streamed clips replaced since: off screen now.
                for f in store.read(cx).take_shown_frames() {
                    window.drop_image(f).ok();
                }
                // Logos pause while the window is in the background; a
                // job's progress goes on.
                let wait = wait.filter(|_| window.is_window_active());
                let jobs = slots.jobs();
                for live in &jobs {
                    paint_live(live, window, cx);
                }
                let wait = if jobs.is_empty() { wait } else { Some(wait.map_or(LIVE_WAIT, |w| w.min(LIVE_WAIT))) };
                let Some(wait) = wait.filter(|_| !due.get()) else {
                    return;
                };
                due.set(true);
                let due = due.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(wait.max(MIN_WAIT)).await;
                    due.set(false);
                    view.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
            },
        )
        .absolute()
        .inset_0()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's own `test` attribute would shadow the std one.
    use super::{WIDTH, cover, key};
    use gpui_kit::{Bounds, DevicePixels, point, px, size};

    #[test]
    fn only_gifs_and_webps_animate_and_at_logo_width() {
        let gif = "https://media.forgecdn.net/avatars/thumbnails/1/2/256/256/x_animated.gif";
        assert_eq!(key(gif), Some(format!("{gif}#w={WIDTH}")));
        assert!(key("https://cdn.modrinth.com/data/x/icon.webp").is_some());
        assert_eq!(key("https://media.forgecdn.net/avatars/1/2/x.png"), None);
        assert_eq!(key(""), None);
    }

    #[test]
    fn frames_cover_their_box_centered() {
        let b = Bounds::new(point(px(10.), px(20.)), size(px(56.), px(56.)));
        // Square: fills the box exactly.
        assert_eq!(cover(b, size(DevicePixels(128), DevicePixels(128))), b);
        // Wide: as tall as the box, overflowing both sides equally.
        let w = cover(b, size(DevicePixels(256), DevicePixels(128)));
        assert_eq!(w.size, size(px(112.), px(56.)));
        assert_eq!(w.center(), b.center());
    }
}
