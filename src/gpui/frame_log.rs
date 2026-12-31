//! A frame-time log for measuring how smooth the window is (scrolling in
//! particular); the performance readout ([`crate::perf`]) times frames
//! through it too. The log is off unless `HOPPER_FRAME_LOG=<file>` is set: then each
//! frame the app view draws appends one line to that file: when it was
//! drawn (ms since the first logged frame), then the milliseconds from the
//! start of its render to the end of its paint (building, laying out and
//! painting every page under it). After those two numbers come the
//! [`span`]s timed during that frame (`name=ms/count`), and `gap=`, the
//! milliseconds since the last frame ended: while something animates, a
//! gap over a frame is the UI thread stuck in work between frames. An MCP
//! navigate, click, key, type, scroll or drag writes a line of its own
//! (`# click ...`) with what it ran, and a span over [`SLOW_MS`] writes
//! `# slow <name> <ms>` at once.

use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::sync::OnceLock;
use std::time::Instant;

static BOOT: OnceLock<Instant> = OnceLock::new();

/// A span longer than this (one frame at 60 Hz) is a stall worth a line.
pub const SLOW_MS: f64 = 16.;

thread_local! {
    static START: Cell<Option<Instant>> = const { Cell::new(None) };
    /// When the last frame's paint ended, and the gap from it to this render.
    static LAST_END: Cell<Option<Instant>> = const { Cell::new(None) };
    static GAP: Cell<f64> = const { Cell::new(0.) };
    /// Milliseconds from START to the end of layout and to the start of paint.
    static PHASES: Cell<(f64, f64)> = const { Cell::new((0., 0.)) };
    /// Time and count per span name since the last line was written.
    static SPANS: RefCell<Vec<(&'static str, f64, u32)>> = const { RefCell::new(Vec::new()) };
}

/// Times its own life under a name when the log is on; free when it's off.
pub struct Span(Option<(&'static str, Instant)>);

/// Times the rest of the scope it is bound in (`let _t = span("x");`).
pub fn span(name: &'static str) -> Span {
    Span((file().is_some() || crate::perf::on()).then(|| (name, Instant::now())))
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some((name, t)) = self.0 else { return };
        let ms = t.elapsed().as_secs_f64() * 1000.;
        if ms > SLOW_MS && crate::perf::on() {
            crate::perf::slow(name, ms);
        }
        if file().is_none() {
            return;
        }
        if ms > SLOW_MS
            && let Some(Ok(mut f)) = file().map(|f| f.lock())
        {
            let _ = writeln!(f, "# slow {name} {ms:.1}");
        }
        SPANS.with(|s| {
            let mut s = s.borrow_mut();
            match s.iter_mut().find(|x| x.0 == name) {
                Some(x) => {
                    x.1 += ms;
                    x.2 += 1;
                }
                None => s.push((name, ms, 1)),
            }
        });
    }
}

/// The spans since the last line, as ` name=ms/count`; forgets them.
fn take_spans() -> String {
    SPANS.with(|s| s.borrow_mut().drain(..).map(|(n, ms, k)| format!(" {n}={ms:.2}/{k}")).collect())
}

/// A line for work done outside a frame (an MCP navigate or click), with
/// its spans.
pub fn note(what: &str, ms: f64) {
    if let Some(Ok(mut f)) = file().map(|f| f.lock()) {
        let _ = writeln!(f, "# {what} {ms:.3}{}", take_spans());
    }
}

fn file() -> Option<&'static std::sync::Mutex<std::fs::File>> {
    static F: OnceLock<Option<std::sync::Mutex<std::fs::File>>> = OnceLock::new();
    F.get_or_init(|| {
        let path = std::env::var_os("HOPPER_FRAME_LOG")?;
        let f = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(std::sync::Mutex::new(f))
    })
    .as_ref()
}

/// Called first thing in the app view's render.
pub fn start() {
    if file().is_some() || crate::perf::on() {
        let now = Instant::now();
        GAP.with(|g| g.set(LAST_END.with(|e| e.get()).map_or(0., |e| (now - e).as_secs_f64() * 1000.)));
        START.with(|s| s.set(Some(now)));
    }
}

/// Milliseconds since the render began, 0 when no frame is being timed.
fn since_start() -> f64 {
    START.with(|s| s.get()).map_or(0., |t| t.elapsed().as_secs_f64() * 1000.)
}

/// The app view's first child: its prepaint marks the end of layout, its
/// paint the start of paint (rows of a list are built in between).
pub fn first() -> Option<AnyElement> {
    file()?;
    Some(
        canvas(
            |_, _, _| PHASES.with(|p| p.set((since_start(), 0.))),
            |_, _, _, _| PHASES.with(|p| p.set((p.get().0, since_start()))),
        )
        .absolute()
        .size_0()
        .into_any_element(),
    )
}

/// The app view's last child: its paint ends the frame's measure.
pub fn end() -> Option<AnyElement> {
    if file().is_none() && !crate::perf::on() {
        return None;
    }
    Some(
        canvas(
            |_, _, _| {},
            |_, _, _, _| {
                let Some(t) = START.with(|s| s.take()) else { return };
                if crate::perf::on() {
                    crate::perf::frame(t.elapsed().as_secs_f64() * 1000.);
                }
                if let Some(Ok(mut f)) = file().map(|f| f.lock()) {
                    let since = BOOT.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.;
                    let ms = t.elapsed().as_secs_f64() * 1000.;
                    let (lay, paint) = PHASES.with(|p| p.take());
                    let gap = GAP.with(|g| g.get());
                    let _ = writeln!(f, "{since:.1} {ms:.3}{} @layout={lay:.2} @paint={paint:.2} gap={gap:.1}", take_spans());
                }
                LAST_END.with(|e| e.set(Some(Instant::now())));
            },
        )
        .absolute()
        .size_0()
        .into_any_element(),
    )
}
