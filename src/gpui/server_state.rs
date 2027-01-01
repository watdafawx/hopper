//! What every view says about a server: one word, one colour. The servers
//! list, the server's header (on both pages) and the instance's tab's dot
//! all ask [`look`], so they can't disagree. What Hopper learned about a
//! server between the store's polls (a control's newer sample, an action on
//! its way, its last start's crash) is kept here per server, not per page.

use crate::store::Store;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Global, Hsla};
use hopper::hosting::progress::{Finished, Line, LineTone, ProgressKind};
use hopper::panel::{PanelAction, PanelStats};
use hopper::server::Status;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The store asks every panel this often (and a bit): a control's sample
/// newer than this beats the store's.
const STORE_ROUND: Duration = Duration::from_secs(6);
/// Past a control's slowest poll its sample says nothing any more.
const SAMPLE_KEEP: Duration = Duration::from_secs(65);

/// Where a server is, as the views tell it apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// No panel and no ping yet.
    Unknown,
    Stopped,
    Sleeping,
    /// No panel: it didn't answer a ping.
    Offline,
    Starting,
    Restarting,
    Stopping,
    Updating,
    Running,
    /// No panel: it answers pings.
    Online,
    /// A stop that has gone quiet.
    NotStopping,
    /// A join woke it but it didn't come up.
    CouldntWake,
    Crashed,
    /// Its panel can't be asked.
    Unreachable,
}

impl Kind {

    /// Coming up: a start or a restart is under way.
    pub fn booting(self) -> bool {
        matches!(self, Kind::Starting | Kind::Restarting)
    }

    /// Something is under way.
    pub fn moving(self) -> bool {
        matches!(self, Kind::Starting | Kind::Restarting | Kind::Stopping | Kind::Updating | Kind::NotStopping)
    }

    /// Whether a ping says anything about it: not while it starts or stops,
    /// and not when its panel says it is down.
    pub fn worth_a_ping(self, has_panel: bool) -> bool {
        !self.moving() && (!has_panel || matches!(self, Kind::Running | Kind::Unreachable))
    }

    /// The word inside a sentence ("Survival is running").
    pub fn word(self) -> &'static str {
        match self {
            Kind::Unknown => "",
            Kind::Stopped => "stopped",
            Kind::Sleeping => "sleeping",
            Kind::Offline => "offline",
            Kind::Starting => "starting",
            Kind::Restarting => "restarting",
            Kind::Stopping => "stopping",
            Kind::Updating => "updating",
            Kind::Running => "running",
            Kind::Online => "online",
            Kind::NotStopping => "not stopping",
            Kind::CouldntWake => "not waking up",
            Kind::Crashed => "crashed",
            Kind::Unreachable => "unreachable",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Unknown => "",
            Kind::Stopped => "Stopped",
            Kind::Sleeping => "Sleeping",
            Kind::Offline => "Offline",
            Kind::Starting => "Starting",
            Kind::Restarting => "Restarting",
            Kind::Stopping => "Stopping",
            Kind::Updating => "Updating",
            Kind::Running => "Running",
            Kind::Online => "Online",
            Kind::NotStopping => "Not stopping",
            Kind::CouldntWake => "Couldn't wake",
            Kind::Crashed => "Crashed",
            Kind::Unreachable => "Unreachable",
        }
    }

    fn tone(self) -> Tone {
        match self {
            Kind::Unknown | Kind::Stopped | Kind::Offline => Tone::Quiet,
            Kind::Running | Kind::Online => Tone::Ok,
            Kind::Sleeping | Kind::Starting | Kind::Restarting | Kind::Stopping | Kind::Updating | Kind::Unreachable => Tone::Wait,
            Kind::NotStopping | Kind::CouldntWake | Kind::Crashed => Tone::Bad,
        }
    }
}

/// How loudly a state speaks: the colour family of its dot and pill.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Quiet,
    Ok,
    Wait,
    Bad,
}

/// A server's state as every view shows it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Look {
    pub kind: Kind,
    pub tone: Tone,
    /// The pill: "Running", "Starting 45%". Empty when nothing is known.
    pub label: String,
    /// More for a pill with room: "2h 10m" up, "wakes on join".
    pub detail: Option<String>,
}

impl Look {
    pub fn color(&self, cx: &App) -> Hsla {
        let theme = cx.theme();
        match self.tone {
            Tone::Quiet => theme.muted_foreground,
            Tone::Ok => theme.success,
            Tone::Wait => theme.warning,
            Tone::Bad => theme.danger,
        }
    }

    /// The header's pill. How far a start is and how long it has been up
    /// are on the header's second line.
    pub fn word(&self) -> String {
        match self.kind {
            Kind::Unknown => "Checking".into(),
            k if k.booting() => k.label().into(),
            _ => self.label.clone(),
        }
    }
}

/// The one set of rules. `pinged`: whether it answered its last ping;
/// `crashed`: its last start left a crash; `pending`: an action on its way.
pub fn look_of(stats: Option<&PanelStats>, pinged: Option<bool>, crashed: bool, pending: Option<PanelAction>, unreachable: bool) -> Look {
    let progress = stats.and_then(|s| s.progress.as_ref());
    let kind = match (pending, stats) {
        _ if unreachable => Kind::Unreachable,
        _ if progress.is_some_and(|p| p.stuck) => Kind::NotStopping,
        (Some(PanelAction::Start), _) => Kind::Starting,
        (Some(PanelAction::Stop | PanelAction::Kill), _) => Kind::Stopping,
        (Some(PanelAction::Restart), _) => Kind::Restarting,
        _ if progress.is_some_and(|p| p.restarting) => Kind::Restarting,
        (_, Some(s)) if s.stopping || progress.is_some_and(|p| p.kind == ProgressKind::Stop) => Kind::Stopping,
        (_, Some(s)) if s.starting || progress.is_some() => Kind::Starting,
        (_, Some(s)) if s.updating => Kind::Updating,
        (_, Some(s)) if s.running => Kind::Running,
        (_, None) if pinged == Some(true) => Kind::Online,
        (_, Some(s)) if s.wake_failed => Kind::CouldntWake,
        (_, Some(s)) if s.crashed => Kind::Crashed,
        _ if crashed => Kind::Crashed,
        (_, Some(s)) if s.sleeping() => Kind::Sleeping,
        (_, Some(_)) => Kind::Stopped,
        (_, None) if pinged == Some(false) => Kind::Offline,
        _ => Kind::Unknown,
    };
    let (mut tone, mut label) = (kind.tone(), kind.label().to_string());
    match (kind, pending, progress) {
        (_, Some(PanelAction::Kill), _) if kind == Kind::Stopping => label = "Killing".into(),
        // How far it is, once the panel's progress is about the same thing.
        (Kind::Starting, _, Some(p)) if p.kind == ProgressKind::Start => label = p.pill(),
        (Kind::Restarting, _, Some(p)) if p.restarting => label = p.pill(),
        (_, Some(PanelAction::Backup), _) if !unreachable && !kind.moving() => (tone, label) = (Tone::Wait, "Backing up".into()),
        _ => {}
    }
    let detail = match (kind, stats) {
        (Kind::Running, Some(s)) => {
            let up = s.up_text();
            let up = up.strip_prefix("Up ").unwrap_or(&up);
            (!up.is_empty()).then(|| up.to_string())
        }
        (Kind::Sleeping, Some(s)) if s.wakes_on_join => Some("wakes on join".into()),
        _ => None,
    };
    Look { kind, tone, label, detail }
}

/// The header's line for an action just sent, or a start or stop whose panel
/// doesn't say how far it is. None: nothing under way.
pub fn waiting_line(pending: Option<PanelAction>, stats: Option<&PanelStats>) -> Option<Line> {
    let (text, tone) = match (pending, stats) {
        (Some(PanelAction::Start), _) => ("Starting…", LineTone::Start),
        (Some(PanelAction::Restart), _) => ("Restarting…", LineTone::Wait),
        (Some(PanelAction::Kill), _) => ("Ending Java…", LineTone::Wait),
        (Some(PanelAction::Stop), _) => ("Stopping…", LineTone::Wait),
        (_, Some(s)) if s.stopping => ("Stopping…", LineTone::Wait),
        (_, Some(s)) if s.starting => ("Starting…", LineTone::Start),
        _ => return None,
    };
    Some(Line { text: text.into(), time: String::new(), tone })
}

/// The header's three power controls. None: it works now; else why not (its
/// tooltip). They always show. Hopper Server's web panel decides the same way
/// (`ui/src/lib/powerButtons.js`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Power {
    /// The first slot says Stop (it is up), not Start.
    pub stops: bool,
    pub main: Option<String>,
    pub restart: Option<String>,
    pub kill: Option<String>,
}

impl Power {
    /// `cant`: why the panel can't be asked at all.
    pub fn of(stats: Option<&PanelStats>, pending: Option<PanelAction>, cant: Option<String>) -> Power {
        let s = match (cant, stats) {
            (None, Some(s)) => s,
            (cant, _) => {
                let why = Some(cant.unwrap_or_else(|| "Checking the server\u{2026}".into()));
                return Power { stops: false, main: why.clone(), restart: why.clone(), kill: why };
            }
        };
        let progress = s.progress.as_ref();
        let up = s.running || s.starting;
        let asked_stop = matches!(pending, Some(PanelAction::Stop | PanelAction::Kill));
        let stopping = s.stopping || asked_stop || progress.is_some_and(|p| p.kind == ProgressKind::Stop);
        let restarting = pending == Some(PanelAction::Restart);
        let main = if up && stopping {
            Some("Already stopping")
        } else if up {
            restarting.then_some("Restarting")
        } else if restarting || pending == Some(PanelAction::Start) {
            Some("Already starting")
        } else if asked_stop {
            Some("Stopping")
        } else {
            s.start_blocked.as_deref()
        };
        let restart = if !up {
            Some("The server isn't running")
        } else if stopping {
            Some("It's stopping")
        } else if restarting {
            Some("Already restarting")
        } else if s.starting || progress.is_some() || pending == Some(PanelAction::Start) {
            Some("Wait until it has started")
        } else {
            None
        };
        let kill = if pending == Some(PanelAction::Kill) {
            Some("Already killing it")
        } else {
            (!up).then_some("The server isn't running")
        };
        let own = |w: Option<&str>| w.map(str::to_string);
        Power { stops: up, main: own(main), restart: own(restart), kill: own(kill) }
    }
}

/// An action sent to a server and not over yet.
#[derive(Clone, Copy, Debug)]
struct Pending {
    id: u64,
    action: PanelAction,
    since: Instant,
    /// A sample since showed it running (or starting).
    seen_up: bool,
}

/// What Hopper knows of one server, whichever page learned it.
#[derive(Default)]
struct Live {
    /// The newest sample a control got, and when.
    stats: Option<(Instant, PanelStats)>,
    unreachable: bool,
    pending: Option<Pending>,
    crashed: bool,
    alive: Option<bool>,
    /// Goes up when an action is sent and when the server goes up or down.
    turn: u64,
    /// The last finished start or stop a message was shown for.
    said: Option<(ProgressKind, u32)>,
}

impl Live {
    /// Takes in a sample. `after`: the action must be at least this old for
    /// the sample to say it's over (the store's may be from before it).
    fn meet(&mut self, s: &PanelStats, after: Duration) {
        let alive = s.running || s.starting;
        if self.alive.is_some_and(|a| a != alive) {
            self.turn += 1;
        }
        self.alive = Some(alive);
        if alive {
            // A new start: the last one's crash is over.
            self.crashed = false;
        }
        if let Some(p) = self.pending.as_mut().filter(|p| p.since.elapsed() >= after) {
            p.seen_up |= s.running;
            if p.action.settled(s, p.seen_up, p.since.elapsed()) {
                self.pending = None;
            }
        }
    }

    fn begin(&mut self, action: PanelAction) -> u64 {
        self.turn += 1;
        // Every action bumps the turn, so it names the action too.
        let id = self.turn;
        self.pending = Some(Pending { id, action, since: Instant::now(), seen_up: false });
        id
    }

    fn failed(&mut self, id: u64) {
        if self.pending.is_some_and(|p| p.id == id) {
            self.pending = None;
        }
    }

    fn first_to_say(&mut self, f: &Finished) -> bool {
        let key = (f.kind, f.secs);
        self.said.replace(key) != Some(key)
    }

    /// The control's sample when it is the newest one there is.
    fn sample(&self, store_has: bool) -> Option<&PanelStats> {
        let keep = if store_has { STORE_ROUND } else { SAMPLE_KEEP };
        self.stats.as_ref().filter(|(at, _)| at.elapsed() < keep).map(|(_, s)| s)
    }
}

#[derive(Default)]
struct Servers(HashMap<PathBuf, Live>);

impl Global for Servers {}

fn live<'a>(root: &Path, cx: &'a App) -> Option<&'a Live> {
    cx.try_global::<Servers>()?.0.get(root)
}

fn live_mut<'a>(root: &Path, cx: &'a mut App) -> &'a mut Live {
    cx.default_global::<Servers>().0.entry(root.to_path_buf()).or_default()
}

/// The server's newest stats: a control's, else the store's.
pub fn stats_now<'a>(store: &'a Store, root: &Path, cx: &'a App) -> Option<&'a PanelStats> {
    let kept = store.panel_stats(root);
    live(root, cx).and_then(|l| l.sample(kept.is_some())).or(kept)
}

/// The server's state, for any view.
pub fn look(store: &Store, root: &Path, cx: &App) -> Look {
    let l = live(root, cx);
    look_of(
        stats_now(store, root, cx),
        store.status(root).map(|s| matches!(s, Status::Online { .. })),
        l.is_some_and(|l| l.crashed),
        pending(root, cx),
        l.is_some_and(|l| l.unreachable),
    )
}

/// The action on its way to the server, if any.
pub fn pending(root: &Path, cx: &App) -> Option<PanelAction> {
    live(root, cx)?.pending.map(|p| p.action)
}


/// Whether it was up at the last sample, for when it can't be asked now.
pub fn was_up(root: &Path, cx: &App) -> bool {
    live(root, cx).is_some_and(|l| l.alive == Some(true))
}

/// A control's fresh sample.
pub fn note_sample(root: &Path, stats: &PanelStats, cx: &mut App) {
    let l = live_mut(root, cx);
    l.unreachable = false;
    l.meet(stats, Duration::ZERO);
    l.stats = Some((Instant::now(), stats.clone()));
}

pub fn note_unreachable(root: &Path, unreachable: bool, cx: &mut App) {
    live_mut(root, cx).unreachable = unreachable;
}

/// Whether the server's last start left a crash, once read.
pub fn note_crash(root: &Path, crashed: bool, cx: &mut App) {
    let l = live_mut(root, cx);
    l.crashed = crashed && l.alive != Some(true);
}

/// An action was sent; the number tells it from a later one.
pub fn begin(root: &Path, action: PanelAction, cx: &mut App) -> u64 {
    live_mut(root, cx).begin(action)
}

/// Action `id` didn't go through (a newer one stays).
pub fn failed(root: &Path, id: u64, cx: &mut App) {
    live_mut(root, cx).failed(id);
}

/// Whether nobody has announced this finished start or stop yet: two pages
/// can follow one server.
pub fn first_to_say(root: &Path, f: &Finished, cx: &mut App) -> bool {
    live_mut(root, cx).first_to_say(f)
}

/// The store's samples, for servers no control follows any more: their
/// actions finish and their old crashes go too.
pub fn follow_store(store: &gpui_kit::Entity<Store>, cx: &mut App) {
    let Some(known) = cx.try_global::<Servers>() else { return };
    let kept = store.read(cx);
    let seen: Vec<(PathBuf, PanelStats)> = known
        .0
        .iter()
        .filter(|(_, l)| l.sample(true).is_none())
        .filter_map(|(r, _)| Some((r.clone(), kept.panel_stats(r)?.clone())))
        .collect();
    for (root, s) in seen {
        live_mut(&root, cx).meet(&s, STORE_ROUND);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_click_shows_at_once_what_it_does() {
        let up = PanelStats { running: true, ..Default::default() };
        let said = |p, s: Option<&PanelStats>| waiting_line(p, s).map(|l| (l.text, l.tone));
        assert_eq!(said(Some(PanelAction::Stop), Some(&up)), Some(("Stopping…".into(), LineTone::Wait)));
        assert_eq!(said(Some(PanelAction::Start), None), Some(("Starting…".into(), LineTone::Start)));
        assert_eq!(said(None, Some(&PanelStats { starting: true, ..Default::default() })), Some(("Starting…".into(), LineTone::Start)));
        // A backup isn't a start or stop, and a running server shows its facts.
        assert_eq!(said(Some(PanelAction::Backup), Some(&up)), None);
        assert_eq!(said(None, Some(&up)), None);
    }

    #[test]
    fn a_start_and_a_restart_are_coming_up() {
        use super::Kind;
        assert!(Kind::Starting.booting() && Kind::Restarting.booting());
        assert!(!Kind::Running.booting() && !Kind::Stopping.booting() && !Kind::Stopped.booting());
    }

    use super::*;
    use hopper::hosting::progress::Progress;

    fn st(f: impl FnOnce(&mut PanelStats)) -> PanelStats {
        let mut s = PanelStats::default();
        f(&mut s);
        s
    }

    fn kind(s: &PanelStats, crashed: bool, pending: Option<PanelAction>) -> Kind {
        look_of(Some(s), None, crashed, pending, false).kind
    }

    #[test]
    fn one_word_and_colour_per_state() {
        let up = st(|s| s.running = true);
        // Running but not answering pings is still running.
        let l = look_of(Some(&up), Some(false), false, None, false);
        assert_eq!((l.kind, l.tone, l.label.as_str()), (Kind::Running, Tone::Ok, "Running"));
        // Off after a crashed start: crashed, also when the panel says stopped.
        let l = look_of(Some(&st(|_| {})), None, true, None, false);
        assert_eq!((l.kind, l.tone, l.label.as_str()), (Kind::Crashed, Tone::Bad, "Crashed"));
        assert_eq!(kind(&st(|s| s.crashed = true), false, None), Kind::Crashed);
        // An old crash says nothing about a server that is up.
        assert_eq!(kind(&up, true, None), Kind::Running);
        assert_eq!(kind(&st(|_| {}), false, None), Kind::Stopped);
        assert_eq!(kind(&st(|s| s.sleep_minutes = 10), false, None), Kind::Sleeping);
        assert_eq!(kind(&st(|s| (s.sleep_minutes, s.wake_failed) = (10, true)), false, None), Kind::CouldntWake);
    }

    #[test]
    fn a_folder_without_a_panel_goes_by_its_ping() {
        let k = |ping, crashed| look_of(None, ping, crashed, None, false).kind;
        assert_eq!(k(Some(true), true), Kind::Online);
        assert_eq!(k(Some(false), false), Kind::Offline);
        assert_eq!(k(Some(false), true), Kind::Crashed);
        assert_eq!(k(None, false), Kind::Unknown);
        assert_eq!(look_of(None, None, false, None, false).word(), "Checking");
    }

    #[test]
    fn crash_then_retry_then_running() {
        let crashed = st(|s| s.crashed = true);
        assert_eq!(kind(&crashed, true, None), Kind::Crashed);
        // Start pressed; the panel still says crashed.
        assert_eq!(kind(&crashed, true, Some(PanelAction::Start)), Kind::Starting);
        let p = Progress { percent: 45, ..Default::default() };
        let starting = st(|s| (s.running, s.starting, s.progress) = (true, true, Some(p)));
        let l = look_of(Some(&starting), Some(false), true, None, false);
        assert_eq!((l.kind, l.label.as_str()), (Kind::Starting, "Starting 45%"));
    }

    #[test]
    fn stopping_with_or_without_progress() {
        let quiet = st(|s| (s.running, s.stopping) = (true, true));
        assert_eq!(kind(&quiet, false, None), Kind::Stopping);
        let p = Progress { kind: ProgressKind::Stop, ..Default::default() };
        let told = st(|s| (s.running, s.stopping, s.progress) = (true, true, Some(p.clone())));
        assert_eq!(kind(&told, false, None), Kind::Stopping);
        let stuck = st(|s| (s.running, s.stopping, s.progress) = (true, true, Some(Progress { stuck: true, ..p })));
        assert_eq!(kind(&stuck, false, Some(PanelAction::Stop)), Kind::NotStopping);
        assert_eq!(look_of(Some(&quiet), None, false, Some(PanelAction::Kill), false).label, "Killing");
    }

    #[test]
    fn the_three_controls_say_why_they_are_off() {
        let on = |p: &Power| (p.stops, p.main.is_none(), p.restart.is_none(), p.kill.is_none());
        let of = |s: &PanelStats, pending| Power::of(Some(s), pending, None);
        let down = st(|_| {});
        let up = st(|s| s.running = true);
        assert_eq!(on(&of(&down, None)), (false, true, false, false));
        assert_eq!(on(&of(&up, None)), (true, true, true, true));
        // Starting: Stop and Kill work, Restart waits.
        let starting = st(|s| (s.running, s.starting) = (true, true));
        assert_eq!(on(&of(&starting, Some(PanelAction::Start))), (true, true, false, true));
        // Start sent, not up yet.
        assert_eq!(on(&of(&down, Some(PanelAction::Start))), (false, false, false, false));
        // Stopping or stuck: only Kill.
        let stopping = st(|s| (s.running, s.stopping) = (true, true));
        assert_eq!(on(&of(&stopping, Some(PanelAction::Stop))), (true, false, false, true));
        assert_eq!(on(&of(&up, Some(PanelAction::Kill))), (true, false, false, false));
        let blocked = st(|s| s.start_blocked = Some("Moved away".into()));
        assert_eq!(of(&blocked, None).main.as_deref(), Some("Moved away"));
        let cant = Power::of(Some(&up), None, Some("Can't reach Rig".into()));
        assert_eq!(on(&cant), (false, false, false, false));
        assert_eq!(cant.kill.as_deref(), Some("Can't reach Rig"));
        assert!(Power::of(None, None, None).main.is_some());
    }

    #[test]
    fn details_stay_out_of_the_word() {
        let up = st(|s| (s.running, s.started) = (true, "up 2h 10m".into()));
        let l = look_of(Some(&up), None, false, None, false);
        assert_eq!((l.word().as_str(), l.detail.as_deref()), ("Running", Some("2h 10m")));
        let asleep = st(|s| (s.sleep_minutes, s.wakes_on_join) = (10, true));
        assert_eq!(look_of(Some(&asleep), None, false, None, false).detail.as_deref(), Some("wakes on join"));
        assert_eq!(look_of(Some(&up), None, false, None, true).word(), "Unreachable");
        assert_eq!(look_of(Some(&up), None, false, Some(PanelAction::Backup), false).label, "Backing up");
    }

    #[test]
    fn a_failed_ping_is_no_news_while_it_starts() {
        assert!(!Kind::Starting.worth_a_ping(true));
        assert!(!Kind::Stopped.worth_a_ping(true));
        assert!(!Kind::Crashed.worth_a_ping(true));
        assert!(Kind::Running.worth_a_ping(true));
        assert!(Kind::Offline.worth_a_ping(false));
    }

    #[test]
    fn a_late_failure_leaves_the_newer_action() {
        let mut l = Live::default();
        let first = l.begin(PanelAction::Start);
        let second = l.begin(PanelAction::Stop);
        l.failed(first);
        assert_eq!(l.pending.map(|p| p.action), Some(PanelAction::Stop));
        l.failed(second);
        assert!(l.pending.is_none());
    }

    #[test]
    fn each_server_settles_its_own_action() {
        let (mut a, b) = (Live::default(), Live::default());
        a.begin(PanelAction::Start);
        assert!(b.pending.is_none());
        // The store's copy may be from before the click.
        a.meet(&st(|s| s.crashed = true), STORE_ROUND);
        assert!(a.pending.is_some());
        a.meet(&st(|s| (s.running, s.starting) = (true, true)), Duration::ZERO);
        assert!(a.pending.is_some());
        a.meet(&st(|s| s.running = true), Duration::ZERO);
        assert!(a.pending.is_none());
    }

    #[test]
    fn a_new_start_drops_the_crash_and_the_question() {
        let mut l = Live::default();
        l.meet(&st(|_| {}), Duration::ZERO);
        l.crashed = true;
        let asked = l.turn;
        l.meet(&st(|_| {}), Duration::ZERO);
        assert_eq!((l.turn, l.crashed), (asked, true));
        l.meet(&st(|s| s.running = true), Duration::ZERO);
        l.meet(&st(|_| {}), Duration::ZERO);
        assert!(l.turn > asked && !l.crashed);
    }

    #[test]
    fn one_finished_start_is_said_once() {
        let mut l = Live::default();
        let f = |kind, secs, ago_secs| Finished { kind, secs, ago_secs, restarting: false };
        assert!(l.first_to_say(&f(ProgressKind::Start, 9, 1)));
        assert!(!l.first_to_say(&f(ProgressKind::Start, 9, 3)));
        assert!(l.first_to_say(&f(ProgressKind::Stop, 4, 0)));
        assert!(l.first_to_say(&f(ProgressKind::Start, 9, 0)));
    }
}
