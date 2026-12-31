//! The performance readout in the title bar and its health log, off unless
//! Settings > Advanced turns it on. While off, nothing is sampled, timed or
//! written.
//!
//! Three sources: the frames the app view draws and the slow steps inside
//! them (through [`crate::frame_log`]), how late a timer on the UI thread
//! comes back (a stall), and the process's processor, graphics and memory
//! use, read once a second on its own thread.

use crate::store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::VecDeque;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the UI thread is asked for, to see whether it was busy.
const BEAT: Duration = Duration::from_millis(100);
/// A frame or a stall this long (ms) can be felt: it turns amber and gets a
/// line of its own in the log.
const SLOW_FRAME: f64 = 33.;
const STALL: f64 = 50.;
/// Seconds an amber value stays up, so it can be read.
const HOLD: usize = 3;
/// Seconds of history the details show.
const HISTORY: usize = 60;
/// Seconds between the log's regular lines.
const LOG_EVERY: u64 = 10;
/// Days of logs kept, and the most one day can grow to.
const DAYS: usize = 7;
const DAY_BYTES: u64 = 5 << 20;

static ON: AtomicBool = AtomicBool::new(false);
/// The next frame is only the readout changing: not counted.
static OWN_FRAME: AtomicBool = AtomicBool::new(false);
/// Frames and the slowest step since the last second ended.
static FRAMES: Mutex<(Vec<f64>, Option<(&'static str, f64)>)> = Mutex::new((Vec::new(), None));

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// A frame the app view drew, in ms.
pub fn frame(ms: f64) {
    if OWN_FRAME.swap(false, Ordering::Relaxed) {
        FRAMES.lock().unwrap_or_else(|e| e.into_inner()).1 = None;
        return;
    }
    FRAMES.lock().unwrap_or_else(|e| e.into_inner()).0.push(ms);
}

/// A timed step that took over a frame.
pub fn slow(name: &'static str, ms: f64) {
    // The outer spans hold all the others: they'd always be the answer.
    if matches!(name, "app.render" | "lib.render") {
        return;
    }
    let mut f = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    if f.1.is_none_or(|(_, worst)| ms > worst) {
        f.1 = Some((name, ms));
    }
}

/// Processor and graphics in percent of the whole PC, memory in bytes
/// (what Task Manager shows).
#[derive(Clone, Copy, Default)]
struct Usage {
    cpu: Option<f64>,
    gpu: Option<f64>,
    ram: Option<u64>,
}

/// One second of Hopper.
#[derive(Clone, Default)]
struct Second {
    screen: String,
    frames: usize,
    usual: f64,
    worst: f64,
    stall: f64,
    usage: Usage,
    step: Option<(&'static str, f64)>,
}

impl Second {
    fn slow(&self) -> bool {
        self.worst >= SLOW_FRAME || self.stall >= STALL
    }
}

/// Several seconds as one.
struct Summary {
    fps: f64,
    usual: f64,
    worst: f64,
    stall: f64,
    cpu: Option<f64>,
    gpu: Option<f64>,
    ram: Option<u64>,
    step: Option<(&'static str, f64)>,
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.)
}

fn mean(v: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, n) = v.fold((0., 0), |(s, n), x| (s + x, n + 1));
    (n > 0).then(|| sum / n as f64)
}

fn summary<'a>(seconds: impl Iterator<Item = &'a Second>) -> Summary {
    let s: Vec<&Second> = seconds.collect();
    let drew = || s.iter().filter(|x| x.frames > 0);
    Summary {
        fps: mean(drew().map(|x| x.frames as f64)).unwrap_or(0.),
        usual: median(drew().map(|x| x.usual).collect()),
        worst: s.iter().map(|x| x.worst).fold(0., f64::max),
        stall: s.iter().map(|x| x.stall).fold(0., f64::max),
        cpu: mean(s.iter().filter_map(|x| x.usage.cpu)),
        gpu: mean(s.iter().filter_map(|x| x.usage.gpu)),
        ram: s.iter().rev().find_map(|x| x.usage.ram),
        step: s.iter().filter_map(|x| x.step).max_by(|a, b| a.1.total_cmp(&b.1)),
    }
}

fn percent(v: Option<f64>) -> String {
    v.map_or("–".into(), |v| format!("{v:.0}%"))
}

fn memory(v: Option<u64>) -> String {
    v.map_or("–".into(), |v| format!("{} MB", v >> 20))
}

fn millis(v: f64) -> String {
    format!("{v:.0} ms")
}

/// A regular line of the health log.
fn log_line(time: &str, screen: &str, s: &Summary) -> String {
    let stall = if s.stall > 0. { millis(s.stall) } else { "-".into() };
    format!(
        "{time}  {screen}  fps {:.0}  frame {:.0}/{:.0} ms  stall {stall}  cpu {}  gpu {}  ram {}",
        s.fps,
        s.usual,
        s.worst,
        percent(s.cpu),
        percent(s.gpu),
        memory(s.ram),
    )
}

/// Where the health logs are.
pub fn dir() -> Option<PathBuf> {
    hopper::paths::dirs().map(|d| d.data_dir().join("health"))
}

/// Appends to today's file, keeping the last [`DAYS`] days.
fn append(dir: &std::path::Path, day: &str, lines: &str) {
    let path = dir.join(format!("health-{day}.log"));
    let size = std::fs::metadata(&path).map(|m| m.len()).ok();
    if size.is_some_and(|n| n > DAY_BYTES) {
        return;
    }
    if size.is_none() {
        let _ = std::fs::create_dir_all(dir);
        let mut old: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("health-") && n.ends_with(".log")))
            .collect();
        old.sort();
        for p in old.iter().take((old.len() + 1).saturating_sub(DAYS)) {
            let _ = std::fs::remove_file(p);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        if size.is_none() {
            let _ = writeln!(f, "Hopper {} · times are UTC · frame is usual/worst", hopper::selfupdate::CURRENT);
        }
        let _ = f.write_all(lines.as_bytes());
    }
}

/// What the title bar shows.
#[derive(Clone, PartialEq, Default)]
struct Shown {
    fps: String,
    frame: String,
    stall: String,
    cpu: String,
    gpu: String,
    ram: String,
    slow_frame: bool,
    slow_stall: bool,
}

fn shown(ring: &VecDeque<Second>) -> Shown {
    let now = ring.back().cloned().unwrap_or_default();
    let held = summary(ring.iter().rev().take(HOLD));
    let (slow_frame, slow_stall) = (held.worst >= SLOW_FRAME, held.stall >= STALL);
    // A still screen draws nothing: the last frame it did draw stays up.
    let drawn = ring.iter().rev().find(|x| x.frames > 0).map_or(0., |x| x.worst);
    let frame = if slow_frame { held.worst } else { drawn };
    Shown {
        // Hopper only draws when something changes.
        fps: if now.frames == 0 { "idle".into() } else { now.frames.to_string() },
        frame: if frame > 0. { millis(frame) } else { "–".into() },
        stall: if slow_stall { millis(held.stall) } else { "none".into() },
        cpu: percent(now.usage.cpu),
        gpu: percent(now.usage.gpu),
        ram: memory(now.usage.ram),
        slow_frame,
        slow_stall,
    }
}

pub struct Perf {
    ring: VecDeque<Second>,
    shown: Shown,
    screen: String,
    task: Option<Task<()>>,
    /// Ends the sampling thread when it changes.
    run: Arc<AtomicU64>,
}

impl Perf {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&store, window, |this, store, window, cx| {
            let on = store.read(cx).settings().perf_readout;
            this.follow(on, window, cx);
        })
        .detach();
        let mut this = Self { ring: VecDeque::new(), shown: Shown::default(), screen: String::new(), task: None, run: Arc::default() };
        let on = store.read(cx).settings().perf_readout;
        this.follow(on, window, cx);
        this
    }

    /// The screen being looked at, for the log and the details.
    pub fn set_screen(&mut self, screen: String) {
        self.screen = screen;
    }

    fn follow(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on == self.task.is_some() {
            return;
        }
        ON.store(on, Ordering::Relaxed);
        let run = self.run.fetch_add(1, Ordering::Relaxed) + 1;
        self.task = None;
        self.ring.clear();
        self.shown = Shown::default();
        *FRAMES.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
        cx.notify();
        if !on {
            return;
        }
        let usage = Arc::new(Mutex::new(Usage::default()));
        let (out, current) = (usage.clone(), self.run.clone());
        std::thread::spawn(move || {
            let mut sampler = os::Sampler::new();
            while current.load(Ordering::Relaxed) == run {
                std::thread::sleep(Duration::from_secs(1));
                let u = sampler.read();
                *out.lock().unwrap_or_else(|e| e.into_inner()) = u;
            }
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let (mut since, mut stall, mut seconds) = (Instant::now(), 0f64, 0u64);
            loop {
                let asked = Instant::now();
                cx.background_executor().timer(BEAT).await;
                let late = asked.elapsed().saturating_sub(BEAT).as_secs_f64() * 1000.;
                if late >= STALL {
                    stall = stall.max(late);
                }
                if since.elapsed() < Duration::from_secs(1) {
                    continue;
                }
                since = Instant::now();
                seconds += 1;
                let u = *usage.lock().unwrap_or_else(|e| e.into_inner());
                let s = std::mem::take(&mut stall);
                if this.update_in(cx, |this, window, cx| this.second(seconds, s, u, window, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn second(&mut self, seconds: u64, stall: f64, usage: Usage, window: &mut Window, cx: &mut Context<Self>) {
        let (frames, step) = std::mem::take(&mut *FRAMES.lock().unwrap_or_else(|e| e.into_inner()));
        let second = Second {
            screen: self.screen.clone(),
            frames: frames.len(),
            worst: frames.iter().copied().fold(0., f64::max),
            usual: median(frames),
            stall,
            usage,
            step,
        };
        let mut lines = String::new();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let time = hopper::time::iso_from_secs(now as i64);
        if second.slow() {
            let step = second.step.map(|(n, ms)| format!("  {n} {ms:.0} ms")).unwrap_or_default();
            lines.push_str(&format!("{time}  {}  slow: frame {:.0} ms, stall {:.0} ms{step}\n", second.screen, second.worst, second.stall));
        }
        self.ring.push_back(second);
        while self.ring.len() > HISTORY {
            self.ring.pop_front();
        }
        if seconds % LOG_EVERY == 0 {
            let last = summary(self.ring.iter().rev().take(LOG_EVERY as usize));
            lines.push_str(&log_line(&time, &self.screen, &last));
            lines.push('\n');
        }
        // Off the UI thread: a slow disk must not be the stall it records.
        if !lines.is_empty()
            && let Some(dir) = dir()
        {
            let day = time.chars().take(10).collect::<String>();
            cx.background_spawn(async move { append(&dir, &day, &lines) }).detach();
        }
        // Behind another window it changes every 5 s: redrawing costs too.
        let next = shown(&self.ring);
        if next != self.shown && (window.is_window_active() || seconds % 5 == 0) {
            self.shown = next;
            OWN_FRAME.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    fn details(&self, cx: &App) -> Div {
        let s = summary(self.ring.iter().filter(|x| x.screen == self.screen));
        let theme = cx.theme();
        let (muted, line, warn) = (theme.muted_foreground, theme.border, theme.warning);
        let dark = theme.mode.is_dark();
        let row = |label: &'static str, value: String, slow: bool| {
            h_flex()
                .justify_between()
                .gap_4()
                .py_1()
                .border_b_1()
                .border_color(line)
                .child(div().text_color(muted).child(label))
                .child(div().font_semibold().when(slow, |d| amber(d, dark, warn)).child(value))
        };
        v_flex()
            .w(rems(20.))
            .text_xs()
            .child(div().text_sm().font_semibold().pb_1().child(format!("{}, last minute", self.screen)))
            .child(row("Frames per second", if s.fps > 0. { format!("{:.0}", s.fps) } else { "idle".into() }, false))
            .child(row("Frame time (usual / worst)", format!("{:.0} / {:.0} ms", s.usual, s.worst), s.worst >= SLOW_FRAME))
            .child(row("Longest stall", if s.stall > 0. { millis(s.stall) } else { "none".into() }, s.stall >= STALL))
            .child(row("Processor", percent(s.cpu), false))
            .child(row("Graphics", percent(s.gpu), false))
            .child(row("Memory", memory(s.ram), false))
            .child(row("Slowest step", s.step.map_or("none".into(), |(n, ms)| format!("{n} {ms:.0} ms")), s.step.is_some()))
            .child(
                div().pt_2().child(
                    Button::new("perf-log-folder")
                        .small()
                        .outline()
                        .icon(IconName::FolderOpen)
                        .label("Open health log folder")
                        .on_click(|_, _, _| open_log_folder()),
                ),
            )
    }
}

pub fn open_log_folder() {
    if let Some(d) = dir() {
        let _ = std::fs::create_dir_all(&d);
        crate::store::open_folder(&d);
    }
}

/// A value that was slow. Amber text is too faint on light themes: there it
/// sits on an amber tint instead.
fn amber<E: Styled>(el: E, dark: bool, warn: Hsla) -> E {
    if dark { el.text_color(warn) } else { el.bg(warn.opacity(0.28)).rounded(px(4.)).px_1() }
}

impl Render for Perf {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Takes the title bar's free room; the drag area stays draggable
        // around the readout.
        let root = h_flex().flex_1().min_w_0().justify_center().overflow_hidden();
        // The title bar's own measure (see `AppView::title_bar`): the pages,
        // search and account come first, so the readout shrinks, then goes.
        let rem: f32 = cx.theme().font_size.into();
        let vw: f32 = window.viewport_size().width.into();
        let units = (vw - 3. * 34. - 12.).max(0.) / rem.max(1.);
        if self.task.is_none() || units < 72. {
            return root;
        }
        let full = units >= 86.;
        let theme = cx.theme();
        let (muted, fg, warn) = (theme.muted_foreground, theme.foreground, theme.warning);
        let dark = theme.mode.is_dark();
        let s = &self.shown;
        // Fixed widths, so changing numbers don't shuffle their neighbours.
        let cell = |label: &'static str, value: &str, width: f32, slow: bool| {
            h_flex()
                .flex_none()
                .gap_1()
                .w(rems(width))
                .child(div().text_color(muted).child(label))
                .child(div().font_semibold().text_color(fg).when(slow, |d| amber(d, dark, warn)).child(value.to_string()))
        };
        let strip = h_flex()
            .gap_1p5()
            .text_xs()
            .whitespace_nowrap()
            .when(full, |r| r.child(cell("FPS", &s.fps, 3.6, false)))
            .child(cell("Frame", &s.frame, 5.4, s.slow_frame))
            .child(cell("Stall", &s.stall, 5.6, s.slow_stall))
            .when(full, |r| r.child(cell("CPU", &s.cpu, 3.8, false)).child(cell("GPU", &s.gpu, 3.8, false)))
            .child(cell("RAM", &s.ram, 5.6, false));
        let details = self.details(cx);
        root.child(
            div().occlude().child(
                Popover::new("perf-details")
                    .anchor(Anchor::TopRight)
                    .trigger(Button::new("perf-readout").ghost().small().child(strip))
                    .child(details),
            ),
        )
    }
}

#[cfg(windows)]
mod os {
    use super::Usage;
    use std::time::Instant;
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Performance::*;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    use windows::core::{HSTRING, PCWSTR};

    pub struct Sampler {
        cpu: Option<(u64, Instant)>,
        cpus: f64,
        /// Windows' graphics counters, the ones Task Manager reads.
        gpu: Option<(PDH_HQUERY, PDH_HCOUNTER)>,
    }

    impl Sampler {
        pub fn new() -> Self {
            let cpus = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
            let path = HSTRING::from(format!("\\GPU Engine(pid_{}_*)\\Utilization Percentage", std::process::id()));
            let (mut query, mut counter) = (PDH_HQUERY::default(), PDH_HCOUNTER::default());
            // SAFETY: the out pointers live for the calls.
            let gpu = unsafe {
                (PdhOpenQueryW(PCWSTR::null(), 0, &mut query) == 0
                    && PdhAddEnglishCounterW(query, &path, 0, &mut counter) == 0)
                    .then_some((query, counter))
            };
            if let Some((q, _)) = gpu {
                // A rate needs two readings: this is the first.
                unsafe { PdhCollectQueryData(q) };
            }
            Self { cpu: cpu_time().map(|t| (t, Instant::now())), cpus, gpu }
        }

        pub fn read(&mut self) -> Usage {
            let now = cpu_time().map(|t| (t, Instant::now()));
            let cpu = self.cpu.zip(now).map(|((a, at), (b, bt))| {
                // Process time comes in 100 ns units.
                let wall = (bt - at).as_secs_f64() * 1e7;
                (b.saturating_sub(a) as f64 / (wall.max(1.) * self.cpus) * 100.).min(100.)
            });
            self.cpu = now;
            Usage { cpu, gpu: self.gpu.and_then(|(q, c)| gpu_use(q, c)), ram: memory() }
        }
    }

    impl Drop for Sampler {
        fn drop(&mut self) {
            if let Some((q, _)) = self.gpu {
                // SAFETY: the query this sampler opened.
                unsafe { PdhCloseQuery(q) };
            }
        }
    }

    fn cpu_time() -> Option<u64> {
        let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        // SAFETY: this process's own handle and four out pointers.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
        let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        Some(n(kernel) + n(user))
    }

    /// The busiest kind of engine, as Task Manager counts it.
    fn gpu_use(query: PDH_HQUERY, counter: PDH_HCOUNTER) -> Option<f64> {
        // SAFETY: the buffer is as large as PDH asked for, and aligned for
        // its items by being a buffer of u64.
        unsafe {
            if PdhCollectQueryData(query) != 0 {
                return None;
            }
            let (mut bytes, mut count) = (0u32, 0u32);
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None) != PDH_MORE_DATA {
                return None;
            }
            let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, Some(items)) != 0 {
                return None;
            }
            let mut kinds = std::collections::HashMap::<String, f64>::new();
            for item in std::slice::from_raw_parts(items, count as usize) {
                let name = item.szName.to_string().unwrap_or_default();
                let kind = name.rsplit_once("engtype_").map_or("", |(_, k)| k).to_string();
                *kinds.entry(kind).or_default() += item.FmtValue.Anonymous.doubleValue;
            }
            Some(kinds.values().copied().fold(0., f64::max).min(100.))
        }
    }

    /// Private working set; the whole working set before Windows 11.
    fn memory() -> Option<u64> {
        let mut c = PROCESS_MEMORY_COUNTERS_EX2 { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32, ..Default::default() };
        // SAFETY: cb says which of the structs this is.
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb) };
        match ok {
            Ok(()) => Some(c.PrivateWorkingSetSize as u64),
            Err(_) => crate::memlog::process_bytes().map(|(ws, _)| ws),
        }
    }
}

#[cfg(not(windows))]
mod os {
    use super::Usage;

    pub struct Sampler;

    impl Sampler {
        pub fn new() -> Self {
            Sampler
        }

        pub fn read(&mut self) -> Usage {
            Usage::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Second, append, shown};
    use std::collections::VecDeque;

    fn second(frames: usize, worst: f64, stall: f64) -> Second {
        Second { frames, usual: 7., worst, stall, ..Default::default() }
    }

    #[test]
    fn a_slow_moment_stays_up_for_a_few_seconds() {
        let mut ring: VecDeque<Second> = [second(60, 84., 210.)].into();
        ring.push_back(second(0, 0., 0.));
        let s = shown(&ring);
        assert_eq!((s.fps.as_str(), s.frame.as_str(), s.stall.as_str()), ("idle", "84 ms", "210 ms"));
        ring.extend([second(0, 0., 0.), second(0, 0., 0.)]);
        let s = shown(&ring);
        // The last frame drawn stays, no longer amber.
        assert_eq!((s.frame.as_str(), s.stall.as_str(), s.slow_frame), ("84 ms", "none", false));
    }

    #[test]
    fn the_log_keeps_a_week() {
        let dir = std::env::temp_dir().join(format!("hopper-health-{}", std::process::id()));
        for day in 1..=9 {
            append(&dir, &format!("2026-01-0{day}"), "x\n");
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!((names.len(), names[0].as_str()), (7, "health-2026-01-03.log"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
