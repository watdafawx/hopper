//! Smooth scrolling (Settings › Appearance), for every scrollable list and
//! panel in the window at once.
//!
//! A mouse wheel arrives as notches (line deltas) that jump the list by a
//! few lines each. With smooth scrolling on, the window catches each notch
//! before any list sees it and plays its distance back as small pixel
//! steps over the next frames, easing out. Notches that come in quickly add
//! up, so a fast spin glides further instead of stuttering. Touchpads and
//! precise wheels already send pixels and smooth themselves, so they pass
//! straight through, as does Ctrl + wheel (zoom). Off, or when Windows asks
//! for less motion, every notch passes through as before.
//!
//! A glide moves one step per frame the window draws: each step scrolls a
//! list, which draws the next frame, whose paint asks for the next step.
//! GPUI's own next-frame callbacks would do too, but it holds those to 30
//! frames a second while the window isn't the focused one (a wheel scrolls
//! whatever window is under the pointer), which made the glide stutter
//! there. An idle window draws nothing.

use gpui_kit::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ON: AtomicBool = AtomicBool::new(true);

/// Settings › Appearance › Smooth scrolling.
pub fn set_enabled(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// How long a glide takes, from the last notch to standing still, whatever
/// the frame rate.
const GLIDE: Duration = Duration::from_millis(150);

struct Glide {
    /// The whole distance of this glide, in pixels (positive is up / left,
    /// as GPUI counts wheel deltas)...
    total: Point<f32>,
    /// ...and how much of it is scrolled so far.
    done: Point<f32>,
    start: Instant,
    modifiers: Modifiers,
    /// A glide is under way.
    pumping: bool,
    /// When the last step was scrolled.
    last: Instant,
}

thread_local! {
    static STATE: RefCell<Glide> = RefCell::new(Glide {
        total: Point::default(),
        done: Point::default(),
        start: Instant::now(),
        modifiers: Modifiers::default(),
        pumping: false,
        last: Instant::now(),
    });
}

/// A glide that went this long without a frame is dropped: its step
/// scrolled nothing (the pointer left the list), and finishing it later
/// would jump whatever is under the pointer then.
const STALL: Duration = Duration::from_millis(100);

/// A notch's distance on top of what's still left to scroll. A notch the
/// other way drops what's left of the old direction, so reversing feels
/// immediate.
fn add(left: f32, d: f32) -> f32 {
    if d != 0. && left != 0. && left.signum() != d.signum() { d } else { left + d }
}

/// How far along a glide is after `t` of its time (0 to 1): quick at
/// first, settling gently (ease-out cubic).
fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t).powi(3)
}

thread_local! {
    /// Areas painted this frame whose wheel handler counts notches (image
    /// viewer, ...). The window's catcher clears it before each paint.
    static STEPPED: RefCell<Vec<Bounds<Pixels>>> = RefCell::new(Vec::new());
}

/// An invisible element that fills its (relative) parent and marks it as a
/// control that steps once per wheel notch. Notches over it pass through
/// untouched, so a glide's many small pixel steps don't count as many
/// steps. Put it inside the element that has the `on_scroll_wheel`.
pub fn stepped_area() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |bounds, _, _, _| STEPPED.with(|s| s.borrow_mut().push(bounds)),
    )
    .absolute()
    .size_full()
}

/// An invisible element for the root view: while painted, it catches wheel
/// notches for the whole window, and moves a glide under way one step once
/// this frame is drawn.
pub fn catcher() -> impl IntoElement {
    canvas(
        |_, _, _| STEPPED.with(|s| s.borrow_mut().clear()),
        |_, _, window, cx| {
            if STATE.with(|g| g.borrow().pumping) {
                window.defer(cx, step);
            }
            // A notch is this many pixels per line, as the lists count it.
            let line = f32::from(window.line_height());
            window.on_mouse_event(move |e: &ScrollWheelEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture
                    || !ON.load(Ordering::Relaxed)
                    || cx.reduce_motion()
                    || e.modifiers.control
                    || e.modifiers.platform
                {
                    return;
                }
                let ScrollDelta::Lines(lines) = e.delta else { return };
                if STEPPED.with(|s| s.borrow().iter().any(|b| b.contains(&e.position))) {
                    return;
                }
                cx.stop_propagation();
                STATE.with(|g| {
                    let mut g = g.borrow_mut();
                    // A glide that stalled is over: nothing of it is left.
                    let going = g.pumping && g.last.elapsed() < STALL;
                    // Each notch starts a new glide over what's left plus it.
                    let left = if going { point(g.total.x - g.done.x, g.total.y - g.done.y) } else { Point::default() };
                    g.total = point(add(left.x, lines.x * line), add(left.y, lines.y * line));
                    g.done = Point::default();
                    g.start = Instant::now();
                    g.last = g.start;
                    g.modifiers = e.modifiers;
                    g.pumping = true;
                });
                // A step right after this event (also when a glide is under
                // way: its last step may have scrolled nothing, so no frame
                // is coming to ask for the next); the frame it draws asks for
                // the next.
                window.defer(cx, step);
            });
        },
    )
    .absolute()
    .size_0()
}

/// One step of a glide: scrolls the part due by now where the mouse is. The
/// frame that draws it asks for the next step until the glide's time is up.
fn step(window: &mut Window, cx: &mut App) {
    let Some((delta, modifiers)) = STATE.with(|g| {
        let mut g = g.borrow_mut();
        // Over already: the event and a frame both asked for this step.
        if !g.pumping {
            return None;
        }
        if g.last.elapsed() >= STALL {
            g.pumping = false;
            return None;
        }
        g.last = Instant::now();
        let t = g.start.elapsed().as_secs_f32() / GLIDE.as_secs_f32();
        let p = ease(t);
        let at = point(g.total.x * p, g.total.y * p);
        let d = point(at.x - g.done.x, at.y - g.done.y);
        g.done = at;
        g.pumping = t < 1.;
        Some((d, g.modifiers))
    }) else {
        return;
    };
    if delta.x != 0. || delta.y != 0. {
        window.dispatch_event(
            PlatformInput::ScrollWheel(ScrollWheelEvent {
                position: window.mouse_position(),
                delta: ScrollDelta::Pixels(point(px(delta.x), px(delta.y))),
                modifiers,
                touch_phase: TouchPhase::Moved,
            }),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{add, ease};

    #[test]
    fn notches_add_up_and_reversing_drops_the_rest() {
        assert_eq!(add(30., 60.), 90.);
        assert_eq!(add(-30., -60.), -90.);
        assert_eq!(add(30., -60.), -60.);
        assert_eq!(add(0., -60.), -60.);
    }

    #[test]
    fn a_glide_eases_out_and_lands_exactly() {
        assert_eq!(ease(0.), 0.);
        assert_eq!(ease(1.), 1.);
        assert_eq!(ease(2.), 1.);
        // Quick at first: a 60 fps frame (of 150 ms) already moves over a
        // quarter of the way, so there's no lag before it starts.
        assert!(ease(16. / 150.) > 0.25);
        // Always moving forward, slower towards the end.
        let steps: Vec<f32> = (0..=10).map(|i| ease(i as f32 / 10.)).collect();
        for w in steps.windows(3) {
            assert!(w[1] > w[0] && w[1] - w[0] > w[2] - w[1]);
        }
    }
}
