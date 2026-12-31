//! Lets go of memory while Hopper isn't used.
//!
//! What only speeds up the next search, scan or crash reading goes a couple
//! of minutes after it was last asked for, whether or not Hopper is in
//! front. Once the window was minimized or behind another app for a while,
//! that goes at once, and all pictures but the last screenful. Windows then
//! takes back every memory page nothing touches: they stay around as spare
//! ones, so coming back is quick unless another app needed the room.

use gpui_kit::*;
use std::time::{Duration, Instant};

/// How often it looks.
const TICK: Duration = Duration::from_secs(10);
/// What nothing asked for this long is let go of.
const UNUSED: Duration = Duration::from_secs(120);
/// How long away before the rest goes: a quick look at another window isn't.
const AWAY: Duration = Duration::from_secs(30);
/// How often again while still away: timers bring some of it back.
const AGAIN: Duration = Duration::from_secs(120);

/// Since when nobody looks at the window, and when memory was last let go of
/// for it.
#[derive(Default)]
struct Away {
    since: Option<Instant>,
    done: Option<Instant>,
}

impl Away {
    fn set(&mut self, away: bool, now: Instant) {
        if !away {
            *self = Away::default();
        } else if self.since.is_none() {
            self.since = Some(now);
        }
    }

    /// Whether it's time to let go of memory (again).
    fn due(&mut self, now: Instant) -> bool {
        let due = self.since.is_some_and(|t| now.saturating_duration_since(t) >= AWAY)
            && self.done.is_none_or(|t| now.saturating_duration_since(t) >= AGAIN);
        if due {
            self.done = Some(now);
        }
        due
    }
}

/// Watches the window for as long as the app runs.
pub fn start(window: &mut Window, cx: &mut App) {
    let away = cx.new(|_| Away::default());
    away.update(cx, |_, cx| {
        cx.observe_window_activation(window, |a, window, _| a.set(!window.is_window_active(), Instant::now())).detach();
        // Minimized counts on its own: a window that was never in front
        // doesn't say it lost its place.
        cx.observe_window_visibility(window, |a, v, _, _| a.set(v == WindowVisibility::Hidden, Instant::now())).detach();
    });
    cx.spawn(async move |cx| {
        let mut patterns = Instant::now();
        loop {
            cx.background_executor().timer(TICK).await;
            let due = cx.update(|cx| {
                let due = away.update(cx, |a, _| a.due(Instant::now()));
                if due {
                    crate::thumbs::shrink(cx);
                }
                due
            });
            let patterns_due = patterns.elapsed() >= UNUSED;
            if patterns_due {
                patterns = Instant::now();
            }
            let unused = if due { Duration::ZERO } else { UNUSED };
            cx.background_spawn(async move {
                let mut freed = hopper::configindex::unload_idle(unused);
                freed |= hopper::deps::unload_idle(unused);
                freed |= hopper::scan::unload_idle(unused);
                freed |= (patterns_due || due) && hopper::pattern::unload_unused();
                if due {
                    hopper::heap::trim_now();
                    empty_working_set();
                } else if freed {
                    hopper::heap::trim_soon();
                }
            })
            .await;
        }
    })
    .detach();
}

/// Has Windows take back every page of this process; one that is touched
/// again comes straight back.
fn empty_working_set() {
    #[cfg(windows)]
    {
        use windows::Win32::System::{ProcessStatus::EmptyWorkingSet, Threading::GetCurrentProcess};
        // SAFETY: a plain call on this process's own handle.
        let _ = unsafe { EmptyWorkingSet(GetCurrentProcess()) };
    }
}

#[cfg(test)]
mod tests {
    use super::{AGAIN, AWAY, Away};
    use std::time::{Duration, Instant};

    #[test]
    fn memory_goes_after_a_while_away_and_again_later() {
        let (t, s) = (Instant::now(), Duration::from_secs(1));
        let mut a = Away::default();
        assert!(!a.due(t + AWAY));
        a.set(true, t);
        // Minimizing also says it lost its place: the first one counts.
        a.set(true, t + s);
        assert!(!a.due(t + AWAY - s));
        assert!(a.due(t + AWAY));
        assert!(!a.due(t + AWAY + s));
        assert!(a.due(t + AWAY + AGAIN));
        a.set(false, t);
        assert!(!a.due(t + AWAY + AGAIN * 2));
    }
}
