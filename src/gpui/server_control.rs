//! Running a rig server from Hopper through its panel (Crafty, MCSS or
//! Pterodactyl):
//! live state and stats, start / stop / restart / kill, and the console.

use crate::notice_slot::{Notice, Tier};
use crate::server_state;
use crate::store::Store;
use crate::widgets;
use crate::panel_tabs::players;
use std::rc::Rc;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::form::Field;
use gpui_kit::component::spinner::Spinner;
use crate::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::panel::{BackupSet, PanelAction, PanelOptions, PanelServer, PanelStats, ServerPanel};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How often the stats (and the console, while it shows) refresh while a
/// page about the server shows.
const POLL: Duration = Duration::from_secs(2);
/// How often the relay card's numbers are asked for beside the stats.
const RELAY_POLL: Duration = Duration::from_secs(15);
/// The same for only the instance header's dot.
const POLL_IDLE: Duration = Duration::from_secs(30);
/// Pauses after a poll the panel didn't answer: the 1st, 2nd, ... in a row
/// (the last one from there on).
const RETRY_AFTER: [u64; 4] = [2, 5, 10, 30];

/// Samples kept for the sparklines (a minute and a half at [`POLL`]).
const HISTORY: usize = 45;

/// What the control asks its page to do.
pub enum ControlEvent {
    /// Open Settings to set up the panel.
    SetUp,
}

/// How a server's header draws the control's buttons.
#[derive(Default)]
pub struct Buttons {
    /// Restart and Stop without their words (named on hover).
    pub icons: bool,
    /// Another way to start, behind the Start button's ▾.
    pub start: Option<MenuAction>,
}

/// One entry a page adds to one of the control's menus.
#[derive(Clone)]
pub struct MenuAction {
    pub icon: IconName,
    pub label: SharedString,
    pub run: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
}

impl MenuAction {
    fn item(self) -> PopupMenuItem {
        PopupMenuItem::new(self.label).icon(self.icon).on_click(move |_, window, cx| (self.run)(window, cx))
    }
}
impl EventEmitter<ControlEvent> for ServerControl {}

/// Up to this many online players get a card with its buttons.
const FEW_PLAYERS: usize = 4;
const TILE_ROWS: usize = 4;

/// How many player tiles fit side by side in `room` rem.
fn tile_columns(room: f32) -> usize {
    (((room + 0.5) / (12.4 + 0.5)) as usize).max(1)
}

/// Operators first, then by name whatever its capitals.
fn order_players(names: &mut [String], is_op: impl Fn(&str) -> bool) {
    names.sort_by_cached_key(|n| (!is_op(n), n.to_lowercase()));
}

type PlayerCommand = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Kick and ban ask first, with a reason the player is shown.
fn ask(action: &'static str, who: &str, command: &PlayerCommand, window: &mut Window, cx: &mut App) {
    let (command, name) = (command.clone(), who.to_string());
    let go = Rc::new(move |reason: String, window: &mut Window, cx: &mut App| {
        let line = format!("{action} {name} {}", reason.replace(['\n', '\r'], " "));
        command(line.trim().to_string(), window, cx)
    });
    players::ask_removal(action, who.to_string(), go, window, cx)
}

fn removal_item(action: &'static str, label: &str, who: &str, command: &PlayerCommand) -> PopupMenuItem {
    let (who, command) = (who.to_string(), command.clone());
    PopupMenuItem::new(label.to_string()).on_click(move |_, window, cx| ask(action, &who, &command, window, cx))
}

/// The operator (when `rank`) and whitelist entries of a player's menu.
fn player_items(mut menu: PopupMenu, who: &str, op: Option<bool>, rank: bool, command: &PlayerCommand) -> PopupMenu {
    let item = |label: &str, line: String| {
        let command = command.clone();
        PopupMenuItem::new(label.to_string()).on_click(move |_, window, cx| command(line.clone(), window, cx))
    };
    // Who is an operator isn't known on every panel: offer both then.
    if rank && op != Some(true) {
        menu = menu.item(item("Make operator", format!("op {who}")));
    }
    if rank && op != Some(false) {
        menu = menu.item(item("Remove operator", format!("deop {who}")));
    }
    if rank {
        menu = menu.separator();
    }
    menu.item(item("Add to whitelist", format!("whitelist add {who}"))).item(item("Remove from whitelist", format!("whitelist remove {who}")))
}

pub struct ServerControl {
    store: Entity<Store>,
    root: Option<PathBuf>,
    /// The panel, and the settings it was made from.
    panel: Option<(String, Arc<dyn ServerPanel>)>,
    /// The panel's servers, once listed.
    listed: Option<Result<Vec<PanelServer>, String>>,
    /// This server in the panel.
    id: Option<String>,
    stats: Option<Result<PanelStats, String>>,
    /// The polls that failed since the panel last answered.
    misses: Misses,
    /// When the panel last answered, for "last seen" when it stops.
    seen: Option<std::time::Instant>,
    /// Recent (CPU %, memory %) samples while running, oldest first, for
    /// the Overview's sparklines.
    history: std::collections::VecDeque<(f32, f32)>,
    /// Recent TPS readings while running, for the TPS card's sparkline.
    tps_history: std::collections::VecDeque<f32>,
    console: Vec<String>,
    /// The console was read for this server and feed; until then an empty
    /// one only means "not read yet".
    console_read: bool,
    /// Why the last console read failed. The lines before it stay.
    console_error: Option<String>,
    /// Tells a late answer (another server's, another feed's, or one
    /// overtaken by a newer read) from one to show.
    reads: Reads,
    /// Whether the console shows (it only polls then).
    console_open: bool,
    /// The server's backup setups and files, once asked for.
    backups: Option<Result<Vec<BackupSet>, String>>,
    /// Backups a backup mod in the server made, once looked for.
    mod_backups: Option<Vec<hopper::backupmods::ModBackups>>,
    mod_loading: bool,
    /// Why a Hopper Server's list didn't come.
    mod_error: Option<String>,
    /// Whether these may be deleted (on a Hopper Server, owners only).
    mod_remove_ok: bool,
    command: Entity<InputState>,
    /// What each server's command box holds and was sent. A line typed for
    /// one server must never reach another.
    typed: Typed,
    /// The console's search box and line filter (the web console's chips).
    console_query: Entity<InputState>,
    console_filter: ConsoleFilter,
    /// The lines shown while filtered, as indexes into `console`; None
    /// shows them all.
    console_visible: Option<Vec<usize>>,
    /// The console's lines on screen, with text picking.
    lines: crate::line_select::LineSelect,
    /// Console lines that scrolled off the panel's window so far, so a
    /// line keeps its key (and a pick stays put) as new ones arrive.
    console_base: usize,
    /// The console shows the whole log file of the run, not just the
    /// panel's latest lines.
    console_full: bool,
    /// The console's "Share on mclo.gs": None before, `Some(None)` while
    /// uploading, then the link or why it failed.
    log_shared: Option<Option<Result<String, String>>>,
    /// Share with user and folder names left in.
    log_keep_names: bool,
    /// How the panel runs the server, once read (`None` inside when the
    /// panel has no such settings).
    options: Option<Result<Option<PanelOptions>, String>>,
    /// Those settings as edited.
    opts: PanelOptions,
    opts_loading: bool,
    opts_saving: bool,
    stop_input: Entity<InputState>,
    delay_input: Entity<InputState>,
    log_days_input: Entity<InputState>,
    /// The server's relay status, from the panel it runs on (None: no relay).
    relay: Option<hopper::relay_view::RelayView>,
    /// This PC may manage the server's Hopper Server (the relay card's Test
    /// again and setup, Keep using this copy); read once per server.
    may_manage: bool,
    /// "Test again" is running.
    relay_testing: bool,
    _poll: Option<Task<()>>,
    /// A page about the server shows: poll at [`POLL`], else [`POLL_IDLE`].
    active: bool,
    /// When the last poll was sent.
    polled: std::time::Instant,
    /// Turning RCON on: waiting for it, or done for this server id (it then
    /// starts with the next restart).
    rcon_turning: bool,
    rcon_done: Option<String>,
    rcon_error: Option<String>,

    _subscriptions: Vec<Subscription>,
}

impl ServerControl {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let command = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Console command, e.g. say Restarting soon")
        });
        let console_query = cx.new(|cx| InputState::new(window, cx).placeholder("Search this log"));
        let stop_input = cx.new(|cx| InputState::new(window, cx).placeholder("stop"));
        let delay_input = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        let log_days_input = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        let mut subs = vec![
            cx.subscribe_in(&command, window, |this, _, e: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.send(window, cx);
                }
            }),
            cx.subscribe(&console_query, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.refilter(cx);
                    cx.notify();
                }
            }),
            // Settings may have set the panel up (or changed it).
            cx.observe(&store, |this, _, cx| {
                if this.panel_key(cx) != this.panel.as_ref().map(|(k, _)| k.clone()) {
                    this.panel = None;
                    this.listed = None;
                    this.reload(cx);
                }
                server_state::follow_store(&this.store, cx);
            }),
        ];
        for i in [&stop_input, &delay_input, &log_days_input] {
            subs.push(cx.subscribe(i, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.read_option_inputs(cx);
                    cx.notify();
                }
            }));
        }
        Self {
            store,
            root: None,
            panel: None,
            listed: None,
            id: None,
            stats: None,
            misses: Misses::default(),
            seen: None,
            history: Default::default(),
            tps_history: Default::default(),
            console: Vec::new(),
            console_read: false,
            console_error: None,
            reads: Reads::default(),
            console_open: false,
            backups: None,
            mod_backups: None,
            mod_loading: false,
            mod_error: None,
            mod_remove_ok: true,
            command,
            typed: Typed::default(),
            console_query,
            console_filter: ConsoleFilter::All,
            console_visible: None,
            lines: crate::line_select::LineSelect::new(cx),
            console_base: 0,
            console_full: false,
            log_shared: None,
            log_keep_names: false,
            options: None,
            opts: PanelOptions::default(),
            opts_loading: false,
            opts_saving: false,
            stop_input,
            delay_input,
            log_days_input,
            relay: None,
            may_manage: false,
            relay_testing: false,
            _poll: None,
            active: false,
            polled: std::time::Instant::now(),
            rcon_turning: false,
            rcon_done: None,
            rcon_error: None,

            _subscriptions: subs,
        }
    }

    /// The settings a panel is made from; None when there is none to make.
    /// Whether the shown server is one Hopper hosts (its own panel).
    fn hosted(&self, cx: &App) -> bool {
        self.root.as_ref().is_some_and(|r| self.store.read(cx).is_hosted(r))
    }

    /// The shown server's Hopper Server, when it's on one.
    fn remote(&self, cx: &App) -> Option<hopper::hopperd::Remote> {
        let root = self.root.as_ref()?;
        self.store.read(cx).server(root)?.remote.clone()
    }

    fn panel_key(&self, cx: &App) -> Option<String> {
        if self.hosted(cx) {
            return Some("local".into());
        }
        if let Some(r) = self.remote(cx) {
            hopper::panel::hopperd_token_for(&r.panel)?;
            return Some(format!("hopperd|{}|{}", r.panel, r.base));
        }
        let p = hopper::panel::known_panel(self.store.read(cx).settings(), self.root.as_ref()?)?;
        hopper::panel::token_for(&p.id)?;
        Some(hopper::panel::setup_key(&p))
    }

    fn the_panel(&mut self, cx: &App) -> Option<Arc<dyn ServerPanel>> {
        if self.panel.is_none() {
            let key = self.panel_key(cx)?;
            let p: Arc<dyn ServerPanel> = if self.hosted(cx) {
                self.store.read(cx).local_panel()
            } else if let Some(r) = self.remote(cx) {
                Arc::new(hopper::panel::HopperServer::from_client(hopper::hopperd::Client::for_remote(&r).ok()?))
            } else {
                let p = hopper::panel::known_panel(self.store.read(cx).settings(), self.root.as_ref()?)?;
                hopper::panel::open(&p)?.into()
            };
            self.panel = Some((key, p));
        }
        self.panel.as_ref().map(|(_, p)| p.clone())
    }

    /// The panel's short name ("Crafty").
    pub fn panel_name(&self, cx: &App) -> &'static str {
        if self.hosted(cx) {
            return "Hopper";
        }
        if self.remote(cx).is_some() {
            return "Hopper Server";
        }
        let s = self.store.read(cx).settings();
        let kind = self
            .root
            .as_ref()
            .and_then(|r| hopper::panel::known_panel(s, r))
            .map_or_else(|| s.panels.first().map_or(String::new(), |p| p.kind.clone()), |p| p.kind);
        hopper::panel::short_name(&kind)
    }

    pub fn configured(&self, cx: &App) -> bool {
        self.panel_key(cx).is_some()
    }

    /// Whether Start can be offered for the shown server (None: Hopper
    /// can't start it), and why it's off for now.
    pub fn start_offer(&self, cx: &App) -> Option<Option<String>> {
        self.configured(cx).then(|| self.stats.as_ref().and_then(|s| s.as_ref().ok()).and_then(|s| s.start_blocked.clone()))
    }

    /// Shows the server in `root`.
    pub fn show(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.root.as_ref() == Some(&root) {
            return;
        }
        // Hosted and rig servers have different panels.
        self.panel = None;
        self.listed = None;
        // Nobody asks the old one's panel any more.
        if let Some(old) = self.root.replace(root) {
            server_state::note_unreachable(&old, false, cx);
        }
        self.reload(cx);
    }

    pub fn set_console_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.console_open != open {
            self.console_open = open;
            if open {
                self.poll_now(cx);
            }
        }
    }

    /// Finds the server in the panel, then polls it.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(root) = &self.root {
            server_state::note_unreachable(root, false, cx);
        }
        self.id = None;
        self.stats = None;
        self.misses = Misses::default();
        self.seen = None;
        self.history.clear();
        self.tps_history.clear();
        self.backups = None;
        self.mod_backups = None;
        self.mod_loading = false;
        self.mod_error = None;
        self.mod_remove_ok = true;
        self.log_shared = None;
        self.clear_console();
        self.options = None;
        self.opts_loading = false;
        self.relay = None;
        self.may_manage = false;
        self.relay_testing = false;
        self._poll = None;
        let Some(panel) = self.the_panel(cx) else {
            cx.notify();
            return;
        };
        let need_list = !matches!(self.listed, Some(Ok(_)));
        let p = panel.clone();
        self._poll = Some(cx.spawn(async move |this, cx| {
            if need_list {
                loop {
                    let p = p.clone();
                    let Ok(asked) = this.update(cx, |this, _| this.reads.ask()) else { return };
                    let r = cx
                        .background_spawn(async move { p.servers().map_err(|e| format!("{e:#}")) })
                        .await;
                    let Ok(again) = this.update(cx, |this, cx| {
                        let again = r.is_err().then(|| this.misses.missed(asked, this.reads.asked));
                        if again.is_none() {
                            this.misses = Misses::default();
                        }
                        // One lost answer says nothing yet: it's asked again first.
                        if again.is_none() || this.misses.shown() {
                            if let Some(root) = &this.root {
                                server_state::note_unreachable(root, again.is_some(), cx);
                            }
                            this.listed = Some(r);
                            cx.notify();
                        }
                        again
                    }) else {
                        return;
                    };
                    let Some(wait) = again else { break };
                    cx.background_executor().timer(wait).await;
                }
            }
            let found = this
                .update(cx, |this, cx| {
                    let server = this
                        .root
                        .as_ref()
                        .and_then(|r| this.store.read(cx).server(r))
                        .cloned();
                    this.id = match (&this.listed, server) {
                        // A Hopper Server says which of its servers it is.
                        (_, Some(server)) if server.remote.is_some() => server.remote.map(|r| r.id),
                        (Some(Ok(list)), Some(server)) => {
                            hopper::panel::match_server(list, &server).map(|s| s.id.clone())
                        }
                        _ => None,
                    };
                    cx.notify();
                    this.id.is_some()
                })
                .unwrap_or(false);
            if !found {
                return;
            }
            // A Hopper Server also says whether the server uses its relay.
            let client = this
                .update(cx, |this, cx| this.remote(cx).and_then(|r| hopper::hopperd::Client::for_remote(&r).ok()).map(Arc::new))
                .ok()
                .flatten();
            // Who this PC is there decides whether the relay card offers
            // Test again and the setup (one call, not every poll).
            if let Some(c) = client.clone() {
                let may = cx.background_spawn(async move { c.get("/auth/me").ok().map(|v| hopper::hopperd::may_manage(&v)) }).await;
                this.update(cx, |this, _| this.may_manage = may.unwrap_or(false)).ok();
            }
            let mut relay_at: Option<std::time::Instant> = None;
            loop {
                let Ok(Some((id, console, full, ticket))) = this.update(cx, |this, _| {
                    let ticket = this.reads.ask();
                    this.id.clone().map(|id| (id, this.console_open, this.console_full, ticket))
                }) else {
                    return;
                };
                let p = panel.clone();
                let c = client.clone().filter(|_| relay_at.is_none_or(|t| t.elapsed() >= RELAY_POLL));
                let ask_relay = c.is_some();
                if ask_relay {
                    relay_at = Some(std::time::Instant::now());
                }
                this.update(cx, |this, _| this.polled = std::time::Instant::now()).ok();
                let (stats, lines, relay) = cx
                    .background_spawn(async move {
                        let stats = p.stats(&id).map_err(|e| format!("{e:#}"));
                        let lines = console.then(|| read_console(&*p, &id, full));
                        // Not when the panel didn't answer just now.
                        let relay = c.filter(|_| stats.is_ok()).and_then(|c| c.vps_relay(&id));
                        (stats, lines, relay)
                    })
                    .await;
                let Ok(again) = this.update(cx, |this, cx| {
                    let mut again = ask_relay && stats.is_err();
                    if ask_relay && stats.is_ok() {
                        // Gone, or only a lost answer: the next poll tells.
                        again = relay.is_none() && this.relay.is_some();
                        this.relay = relay;
                    }
                    this.got(ticket, stats, lines, cx);
                    again
                }) else {
                    return;
                };
                if again {
                    relay_at = None;
                }
                // Waits in short steps, so turning the page on (or off)
                // changes the rate at once.
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let Ok(due) = this.update(cx, |this, cx| this.polled.elapsed() >= this.wait(cx)) else {
                        return;
                    };
                    if due {
                        break;
                    }
                }
            }
        }));
        cx.notify();
    }

    fn got(
        &mut self,
        ticket: Ticket,
        stats: Result<PanelStats, String>,
        lines: Option<Result<Vec<String>, String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone().filter(|_| self.reads.take(ticket)) else { return };
        // The store's copy catches up later; every view asks for this one.
        match &stats {
            Ok(s) => {
                self.misses = Misses::default();
                server_state::note_sample(&root, s, cx)
            }
            Err(_) => {
                self.misses.missed(ticket, self.reads.asked);
                // The pause counts from here, not from when it was asked: a
                // poll that ran out of time took longer than the pause.
                self.polled = std::time::Instant::now();
                // One lost answer: what showed stays, and it's asked again soon.
                if !self.misses.shown() {
                    return;
                }
                server_state::note_unreachable(&root, true, cx)
            }
        }
        // A start just finished: the last ping is from before it.
        let up = |s: &PanelStats| s.running && !s.starting;
        if let (Some(Ok(was)), Ok(now)) = (&self.stats, &stats)
            && !up(was)
            && up(now)
            && let Some(server) = self.store.read(cx).server(&root).cloned()
        {
            self.store.update(cx, |s, _| s.ping(&server));
        }
        let lines = match lines {
            Some(Ok(l)) => {
                (self.console_read, self.console_error) = (true, None);
                Some(l)
            }
            Some(Err(e)) => {
                self.console_error = Some(e);
                None
            }
            None => None,
        };
        if let Some(lines) = lines
            && lines != self.console
        {
            // Follows new lines while at the bottom and nothing is picked.
            let follow = !self.lines.is_active() && self.lines.at_end();
            self.console_base += crate::line_select::shift(&self.console, &lines);
            self.console = lines;
            self.refilter(cx);
            if follow {
                self.lines.scroll_to_end();
            }
        }
        match &stats {
            Ok(s) if s.running && !s.starting => {
                if self.history.len() >= HISTORY {
                    self.history.pop_front();
                }
                self.history.push_back((s.cpu, s.mem_percent));
                if let Some(t) = s.tps {
                    if self.tps_history.len() >= HISTORY {
                        self.tps_history.pop_front();
                    }
                    self.tps_history.push_back(t.tps);
                }
            }
            Ok(_) => {
                self.history.clear();
                self.tps_history.clear();
            }
            Err(_) => {}
        }
        if let Ok(s) = &stats {
            self.seen = Some(std::time::Instant::now());
            self.toast_finished(s, cx);
        }
        self.stats = Some(stats);
        cx.notify();
    }

    /// "TNP-LL8 started in 1m 32s.", once, when a start or stop ends. The
    /// stop half of a restart stays quiet: its start says it. One that
    /// ended a while before Hopper looked is old news.
    fn toast_finished(&mut self, s: &PanelStats, cx: &mut Context<Self>) {
        let Some(f) = &s.finished else { return };
        let Some(root) = self.root.clone() else { return };
        // The instance's page follows the same server: one of the two says it.
        if !server_state::first_to_say(&root, f, cx) || f.ago_secs > 8 || f.restarting {
            return;
        }
        let text = format!("{} {}.", self.server_name(cx), f.text().to_lowercase());
        let Some(win) = cx.active_window().or_else(|| cx.windows().into_iter().next()) else {
            return;
        };
        cx.defer(move |cx| {
            let _ = win.update(cx, |_, window, cx| window.push_notification(Notification::success(text), cx));
        });
    }

    /// How long until the next poll: faster while the console shows (the
    /// whole log file less often), slow for only the header's dot, slower
    /// still when the panel didn't answer.
    fn wait(&self, cx: &App) -> Duration {
        if let Some(wait) = self.misses.wait() {
            return wait;
        }
        // A start or stop under way: its bar moves every second.
        let moving = self.busy(cx).is_some() || matches!(&self.stats, Some(Ok(s)) if s.progress.is_some());
        match (self.active && (self.console_open || moving), self.console_full && !moving) {
            (true, false) => Duration::from_secs(1),
            (true, true) => Duration::from_secs(5),
            _ if self.active => POLL,
            _ => POLL_IDLE,
        }
    }

    /// A page about the server shows (fast polls) or went away (slow).
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active != active {
            self.active = active;
            if active {
                self.poll_now(cx);
            }
        }
    }

    /// One poll now (an instance picked, the window focused).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.poll_now(cx);
    }

    /// One poll now, between the regular ones.
    fn poll_now(&mut self, cx: &mut Context<Self>) {
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        let (console, full) = (self.console_open, self.console_full);
        self.polled = std::time::Instant::now();
        let ticket = self.reads.ask();
        cx.spawn(async move |this, cx| {
            let (stats, lines) = cx
                .background_spawn(async move {
                    (
                        panel.stats(&id).map_err(|e| format!("{e:#}")),
                        console.then(|| read_console(&*panel, &id, full)),
                    )
                })
                .await;
            this.update(cx, |this, cx| this.got(ticket, stats, lines, cx)).ok();
        })
        .detach();
    }

    fn server_name(&self, cx: &App) -> String {
        self.root
            .as_ref()
            .and_then(|r| self.store.read(cx).server(r))
            .map(|s| s.name.clone())
            .unwrap_or_default()
    }

    /// What to ask before `action`, or None to just do it.
    fn question(&self, action: PanelAction, cx: &App) -> Option<String> {
        let name = self.server_name(cx);
        match &self.stats {
            Some(Ok(s)) => action.confirm_text(&name, Some(s.online), &s.players),
            _ => action.confirm_text(&name, None, &[]),
        }
    }


    /// Asks first where [`PanelAction::confirm_text`] has a question.
    pub(crate) fn request(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        crate::hero_drift::kick(1.6, 0.);
        let Some(text) = self.question(action, cx) else {
            self.run(action, window, cx);
            return;
        };
        let view = cx.entity();
        let danger = action == PanelAction::Kill;
        let (title, body) = question_parts(action, &self.server_name(cx), &text);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(title.clone())
                .description(body.clone())
                .button_props(
                    gpui_kit::component::dialog::DialogButtonProps::default()
                        .ok_text(action.label())
                        .ok_variant(if danger {
                            gpui_kit::component::button::ButtonVariant::Danger
                        } else {
                            gpui_kit::component::button::ButtonVariant::Primary
                        })
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| this.run(action, window, cx));
                    true
                })
        });
    }

    fn run(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panel), Some(id), Some(root)) = (self.the_panel(cx), self.id.clone(), self.root.clone()) else {
            // Asked before the panel listed this server (or it can't).
            let pname = self.panel_name(cx);
            window.push_notification(
                Notification::error(format!("{pname} isn't connected to this server yet. Try again in a moment.")),
                cx,
            );
            return;
        };
        // Kept with the server: another one may be picked before it's over.
        let sent = server_state::begin(&root, action, cx);
        // A read asked before the click would say the action is over.
        self.reads.outdate();
        cx.notify();
        let name = self.server_name(cx);
        let pname = self.panel_name(cx);
        // The toast for a failed Start can accept the EULA and start again.
        let (panel2, id2) = (panel.clone(), id.clone());
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_spawn(async move { panel.act(&id, action) })
                .await;
            this.update_in(cx, |this, window, cx| {
                match r {
                    Ok(()) => {
                        if action == PanelAction::Backup {
                            window.push_notification(
                                Notification::success(format!("Backing up {name} in {pname}.")),
                                cx,
                            );
                        } else if matches!(action, PanelAction::Stop | PanelAction::Restart) {
                            let doing = if action == PanelAction::Stop { "Stopping" } else { "Restarting" };
                            window.push_notification(Notification::info(format!("{doing} {name}.")), cx);
                        }
                    }
                    Err(e) => {
                        server_state::failed(&root, sent, cx);
                        crate::server_power::failed(&e, &name, panel2, id2, window, cx);
                    }
                }
                this.poll_now(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Puts the shown server's own draft in the command box when another
    /// server's is still there. False: nothing to swap.
    fn swap_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(root) = self.root.clone() else { return false };
        let now = self.command.read(cx).value().to_string();
        let Some(text) = self.typed.switch(&root, now) else { return false };
        self.command.update(cx, |s, cx| s.set_value(text, window, cx));
        true
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Enter landed before the box showed this server's draft.
        if self.swap_draft(window, cx) {
            return;
        }
        let line = self.command.read(cx).value().trim().to_string();
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        if line.is_empty() {
            return;
        }
        self.typed.sent(&line);
        self.command
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_spawn(async move { panel.command(&id, &line) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let Err(e) = r {
                    window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
                }
                this.poll_now(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Why the panel can't be asked about this server, if it can't.
    fn cant(&self, cx: &App) -> Option<String> {
        let pname = self.panel_name(cx);
        match (&self.listed, &self.id) {
            _ if !self.configured(cx) => Some("Set up a server panel in Settings → Servers first".into()),
            (None, _) => Some(format!("Asking {pname}…")),
            (Some(Err(_)), _) => Some(format!("Can't reach {pname}")),
            (Some(Ok(_)), None) => Some(format!("{pname} doesn't have this server")),
            // Listed once, but the polls fail now: the panel went away.
            _ => matches!(&self.stats, Some(Err(_))).then(|| format!("Can't reach {pname}")),
        }
    }

    /// The header's second line while there is something to say instead of
    /// the facts: a start or stop under way (with its colour, for the state
    /// pill), or what is wrong with the panel and the way out.
    pub fn head_line(&self, cx: &mut Context<Self>) -> Option<(AnyElement, Option<Hsla>)> {
        if let Some(cant) = self.cant(cx).filter(|_| self.configured(cx)) {
            let err = match (&self.listed, &self.stats) {
                (Some(Err(e)), _) | (_, Some(Err(e))) => Some(e.clone()),
                _ => None,
            };
            let line = match (err, &self.listed) {
                (Some(e), _) => self.unreachable(&e, cx),
                (None, None) => widgets::caption(cant, &*cx).into_any_element(),
                // The panel has no server with this folder, port or name: the
                // way out is its settings (which panel, which address).
                (None, Some(_)) => {
                    let tip: SharedString =
                        format!("{} has no server with this folder, port or name. Check which panel this server uses.", self.panel_name(cx)).into();
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .child(div().min_w_0().truncate().text_sm().text_color(cx.theme().muted_foreground).child(cant))
                        .child(
                            Button::new("panel-unmatched")
                                .xsmall()
                                .outline()
                                .flex_none()
                                .icon(IconName::Settings)
                                .label("Panel settings")
                                .tooltip(tip)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::SetUp))),
                        )
                        .into_any_element()
                }
            };
            return Some((line, None));
        }
        let stats = self.stats.as_ref().and_then(|s| s.as_ref().ok());
        let (line, p) = match stats.and_then(|s| s.progress.as_ref()) {
            Some(p) => {
                let quiet = stats.filter(|s| s.starting).and_then(|s| s.stuck.as_ref()).map(|r| r.headline.as_str());
                (p.line(quiet), Some(p))
            }
            // Just clicked, or a panel that doesn't say how far it is.
            None => (server_state::waiting_line(self.busy(cx), stats)?, None),
        };
        let color = crate::server_progress::color(line.tone, cx);
        Some((crate::server_progress::line(line, p, cx), Some(color)))
    }

    /// Kill, Restart and Start or Stop, for a server's header: always all
    /// three, the main one last at the far right, as an instance has Play, and
    /// each as wide whatever the server does. One that can't act now is off
    /// and says why ([`server_state::Power`]). What it is doing is on the
    /// header's second line ([`Self::head_line`]).
    pub fn controls(&self, how: Buttons, cx: &mut Context<Self>) -> AnyElement {
        let Buttons { icons, start } = how;
        let stats = self.stats.as_ref().and_then(|s| s.as_ref().ok());
        let mut power = server_state::Power::of(stats, self.busy(cx), self.cant(cx));
        // The slot still says what the server last was.
        power.stops |= stats.is_none() && self.root.as_ref().is_some_and(|r| server_state::was_up(r, cx));

        let kill_tip = "End Java now. Changes since the last save are lost.";
        let button = |id: &'static str, icon: IconName, action: PanelAction, off: &Option<String>, cx: &mut Context<Self>| {
            let danger = action == PanelAction::Kill && off.is_none();
            let tip: Option<SharedString> = match off {
                Some(why) => Some(format!("{}: {why}", action.label()).into()),
                None if action == PanelAction::Kill => Some(kill_tip.into()),
                None => icons.then(|| action.label().into()),
            };
            Button::new(id)
                .small()
                .outline()
                .icon(icon)
                .when(!icons, |b| b.label(action.label()))
                .when(danger, |b| b.text_color(cx.theme().danger))
                .when_some(tip, |b, t| b.tooltip(t))
                .disabled(off.is_some())
                .on_click(cx.listener(move |this, _, window, cx| this.request(action, window, cx)))
        };
        let kill = button("panel-kill", IconName::Skull, PanelAction::Kill, &power.kill, cx);
        let restart = button("panel-restart", IconName::RotateCcw, PanelAction::Restart, &power.restart, cx);
        // Start and Stop share one slot of a set width, so nothing moves as
        // the server goes up and down (the ▾ has its room either way).
        let tail = 1.5;
        let slot = if icons { tail } else { 5. } + if start.is_some() { tail } else { 0. };
        let main: AnyElement = if power.stops {
            button("panel-stop", IconName::Square, PanelAction::Stop, &power.main, cx).w_full().into_any_element()
        } else {
            // The page's main action, green like Play. It never asks: what
            // else could be done first is behind its ▾.
            let off = power.main.clone();
            let lead = Button::new("panel-start")
                .small()
                .success()
                .icon(IconName::Play)
                .when(!icons, |b| b.label("Start"))
                .when(icons && off.is_none(), |b| b.tooltip("Start"))
                .when_some(off.clone(), |b, why| b.tooltip(format!("Start: {why}")))
                .disabled(off.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.request(PanelAction::Start, window, cx)));
            let el = match start.filter(|_| off.is_none()) {
                Some(more) => {
                    widgets::split_menu(widgets::split_lead(lead).w(rems(slot - tail)), "panel-start-more", gpui_kit::component::Size::Small, "Other ways to start", move |menu, _, _| {
                        menu.item(more.clone().item())
                    })
                    .into_any_element()
                }
                None => lead.w_full().into_any_element(),
            };
            if off.is_none() { widgets::glow(el, cx.theme().success, cx).w_full().into_any_element() } else { el }
        };
        h_flex()
            .flex_none()
            .gap_2()
            .child(div().flex_none().child(kill))
            .child(div().flex_none().child(restart))
            .child(div().flex_none().w(rems(slot)).child(main))
            .into_any_element()
    }

    /// ⋯ for a server's header. `first`: what the header has no room for.
    pub fn more_button(&self, first: Vec<MenuAction>, cx: &mut Context<Self>) -> AnyElement {
        let menu_view = cx.entity();
        // Only once the panel lists the server can it be asked anything.
        let ready = self.configured(cx) && self.id.is_some() && matches!(self.stats, Some(Ok(_)));
        let up = self.running().unwrap_or(false);
        let store = self.store.read(cx);
        let root = self.root.clone();
        let server = root.as_ref().and_then(|r| store.server(r));
        let name = server.map(|s| s.name.clone()).unwrap_or_default();
        let remote = server.and_then(|s| s.remote.clone());
        // A folder of its own here: not a Hopper Server's, nor Hopper's copy
        // of a server on another site.
        let folder = root.clone().filter(|r| remote.is_none() && store.site_of(r).is_none());
        // Servers Hopper hosts here or a Hopper Server runs can be deleted.
        let delete = root.clone().filter(|r| crate::server_delete::can_delete(store, r));
        // "Relay through a VPS…" like the web's More menu: only for a PC that
        // may manage the panel, and for the panel's own servers (not a node's).
        let relay = remote.clone().filter(|r| self.may_manage && hopper::hopperd::node_of(&r.id).is_none());
        let icon = root.filter(|r| crate::icon_pick::server_can_change(store, r));
        let store = self.store.clone();
        Button::new("panel-more")
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .tooltip("More")
            .dropdown_menu(move |menu, _, _| {
                let store = store.clone();
                let folded = !first.is_empty();
                let menu = first.iter().cloned().fold(menu, |m, a| m.item(a.item())).when(folded, |m| m.separator());
                let act = |label: &'static str, icon: IconName, action: PanelAction| {
                    let view = menu_view.clone();
                    PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| view.update(cx, |this, cx| this.request(action, window, cx)))
                };
                let (gone, remove) = (delete.clone(), remote.clone());
                menu.when(ready, |m| m.item(act("Back up now", IconName::Archive, PanelAction::Backup)))
                    .when_some(icon.clone(), |m, root| {
                        let store = store.clone();
                        m.item(PopupMenuItem::new("Change icon…").icon(IconName::Image).on_click(move |_, window, cx| {
                            crate::icon_pick::open_server_of(store.clone(), root.clone(), window, cx)
                        }))
                    })
                    .when_some(folder.clone(), |m, root| {
                        m.item(PopupMenuItem::new("Copy folder path").icon(IconName::Copy).on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(root.display().to_string()))
                        }))
                    })
                    .when_some(relay.clone(), |m, remote| {
                        let (store, name) = (store.clone(), name.clone());
                        m.item(PopupMenuItem::new("Relay through a VPS…").icon(IconName::Globe).on_click(move |_, window, cx| {
                            crate::relay_setup::open(store.clone(), remote.clone(), name.clone(), window, cx)
                        }))
                    })
                    .when(remove.is_some() || gone.is_some(), |m| m.separator())
                    .when_some(remove, |m, remote| {
                        let (store, name) = (store.clone(), name.clone());
                        m.item(PopupMenuItem::new("Remove from Hopper Server…").icon(IconName::EyeOff).disabled(up).on_click(move |_, window, cx| {
                            if let Ok(t) = crate::panel_tabs::Target::new(remote.clone()) {
                                crate::panel_tabs::copy_remove::ask_remove(t, store.clone(), name.clone(), window, cx)
                            }
                        }))
                    })
                    .when_some(gone, |m, root| {
                        let store = store.clone();
                        m.item(PopupMenuItem::new("Delete server…").icon(IconName::Trash).on_click(move |_, window, cx| {
                            crate::server_delete::open(store.clone(), root.clone(), up, window, cx)
                        }))
                    })
            })
            .into_any_element()
    }
    /// The panel's last stats for `root`, when this control shows it.
    pub fn stats_of(&self, root: &std::path::Path) -> Option<&PanelStats> {
        match &self.stats {
            Some(Ok(s)) if self.id.is_some() && self.root.as_deref() == Some(root) => Some(s),
            _ => None,
        }
    }

    /// The notice on a server that was moved away, as the web panel words it:
    /// the copy stays, stopped, until someone keeps using it.
    pub fn moved_notice(&self, root: &std::path::Path, cx: &mut Context<Self>) -> Option<Notice> {
        let mark = self.stats_of(root)?.moved.clone()?;
        let mut n = Notice::new("srv-moved", Tier::Choice, mark.title())
            .icon(IconName::ArrowRightLeft)
            .subject("This copy is stopped and kept")
            .since(mark.at as i64);
        // Only the owner or a manager decides what happens to the old copy.
        if self.hosted(cx) || self.may_manage {
            let view = cx.entity();
            n = n.primary(move |fit| {
                crate::notice_slot::main_button(Button::new("srv-keep-copy").small(), fit)
                    .label(crate::server_power::KEEP_COPY)
                    .on_click(move |_, window, cx| view.update(cx, |this, cx| this.keep_copy(window, cx)))
            });
        }
        Some(n)
    }

    fn keep_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        let kept = crate::server_power::keep_copy(panel, id, self.server_name(cx), window, cx);
        cx.spawn(async move |this, cx| {
            kept.await;
            // Start comes back without waiting for the next poll.
            this.update(cx, |this, cx| this.poll_now(cx)).ok();
        })
        .detach();
    }

    /// World damage found (or repaired) after a power cut.
    pub fn world_notice(&self, root: &std::path::Path, cx: &mut Context<Self>) -> Option<Notice> {
        let stats = self.stats_of(root)?;
        let status = stats.world_check.clone()?;
        let stopped = !stats.running && !stats.starting;
        let may = self.hosted(cx) || self.may_manage;
        let view = cx.entity();
        let pick: crate::world_notice::Pick = std::rc::Rc::new(move |choice, start, window, cx| view.update(cx, |this, cx| this.world_choice(choice, start, window, cx)));
        crate::world_notice::notice(&status, stopped, may, pick, cx)
    }

    fn world_choice(&mut self, choice: hopper::worldcheck::Choice, start: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        let done = cx.background_spawn(async move { panel.world_check(&id, choice) });
        cx.spawn_in(window, async move |this, cx| {
            let r = done.await;
            this.update_in(cx, |this, window, cx| {
                match r {
                    Ok(()) if start => this.request(PanelAction::Start, window, cx),
                    Ok(()) => {}
                    Err(e) => window.push_notification(gpui_kit::component::notification::Notification::error(format!("{e:#}")), cx),
                }
                this.poll_now(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The shown server's action on its way, if any (from any page).
    pub fn busy(&self, cx: &App) -> Option<PanelAction> {
        server_state::pending(self.root.as_ref()?, cx)
    }

    /// The panel lists this server, so Start / Stop can be sent.
    pub fn ready(&self) -> bool {
        self.id.is_some()
    }

    /// Up or starting, by the panel's last poll; None before one came back.
    pub fn running(&self) -> Option<bool> {
        match &self.stats {
            Some(Ok(s)) if self.id.is_some() => Some(s.running || s.starting),
            _ => None,
        }
    }

    /// When the server started, as the panel says it (to notice a restart).
    pub fn started(&self) -> Option<&str> {
        match &self.stats {
            Some(Ok(s)) if self.id.is_some() && !s.started.is_empty() => Some(&s.started),
            _ => None,
        }
    }

    /// Asks the panel again after it couldn't be reached.
    fn retry(&mut self, cx: &mut Context<Self>) {
        self.listed = None;
        self.reload(cx);
    }

    /// "Can't reach <panel>", a Retry and the way to the panel's settings;
    /// what failed and when it last answered on hover.
    fn unreachable(&self, err: &str, cx: &mut Context<Self>) -> AnyElement {
        let pname = self.panel_name(cx);
        let last = self.seen.map(|t| {
            let m = t.elapsed().as_secs() / 60;
            match m {
                0 => "just now".to_string(),
                1..=59 => format!("{m} min ago"),
                _ => format!("{} h ago", m / 60),
            }
        });
        let why = match (last, hopper::plain_error::plain(err.to_string())) {
            (Some(t), err) => format!("Last seen {t}. {err}"),
            (None, err) => err,
        };
        let tip: SharedString = format!("Can't reach {pname}. {why}").into();
        h_flex()
            .id("panel-error")
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1p5()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().warning)
                    .child(gpui_kit::component::Icon::new(IconName::TriangleAlert).small().flex_none())
                    .child(div().min_w_0().truncate().child(format!("Can't reach {pname}"))),
            )
            .child(
                Button::new("panel-retry")
                    .xsmall()
                    .outline()
                    .flex_none()
                    .icon(IconName::RefreshCw)
                    .label("Retry")
                    .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
            )
            .child(
                Button::new("panel-settings")
                    .xsmall()
                    .ghost()
                    .flex_none()
                    .label("Settings → Servers")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::SetUp))),
            )
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
            .into_any_element()
    }
    /// "Console commands and live player info need RCON · Turn on", for a
    /// server of Hopper's own or on a Hopper Server that has it off. Never
    /// restarts the server: RCON starts with its next start.
    pub fn rcon_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Ok(s)) = &self.stats else { return None };
        let theme = cx.theme();
        let done = self.rcon_done.is_some() && self.rcon_done == self.id;
        if !s.rcon_off && !done {
            return None;
        }
        let bar = widgets::notice_bar(theme.info, IconName::Info, cx);
        if done {
            let when = if s.running { "It starts with the server's next restart." } else { "It starts with the server." };
            return Some(bar.id("rcon-notice").child(div().flex_1().min_w_0().text_sm().child(format!("RCON is on. {when}"))).into_any_element());
        }
        Some(
            bar.id("rcon-notice")
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .flex_wrap()
                        .text_sm()
                        .child("Console commands and live player info need RCON")
                        .child(div().text_color(theme.muted_foreground).child("·"))
                        .child(
                            Button::new("rcon-on")
                                .link()
                                .small()
                                .label(if self.rcon_turning { "Turning on…" } else { "Turn on" })
                                .disabled(self.rcon_turning)
                                .on_click(cx.listener(|t, _, _, cx| t.turn_on_rcon(cx))),
                        )
                        .child(div().text_color(theme.muted_foreground).child("(applies on restart)"))
                        .children(self.rcon_error.clone().map(|e| div().text_color(theme.danger).child(e))),
                )
                .into_any_element(),
        )
    }

    /// Turns RCON on with its own port and a random password: on this PC
    /// for a server Hopper hosts, else through its Hopper Server.
    fn turn_on_rcon(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let hosted = self.hosted(cx);
        let remote = self.remote(cx);
        let others: Vec<PathBuf> = self.store.read(cx).servers().iter().map(|s| s.root.clone()).filter(|r| *r != root).collect();
        let id = self.id.clone();
        self.rcon_turning = true;
        self.rcon_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    if hosted {
                        hopper::hosting::rcon::enable_in(&root, &others, hopper::hosting::rcon::new_password).map(|_| ())
                    } else if let Some(r) = remote {
                        let c = hopper::hopperd::Client::for_remote(&r)?;
                        c.post(&hopper::hopperd::Client::server_path(&r.id, "/rcon"), serde_json::json!({})).map(|_| ())
                    } else {
                        anyhow::bail!("This server's panel can't turn RCON on.")
                    }
                })
                .await;
            this.update(cx, |t, cx| {
                t.rcon_turning = false;
                match r {
                    Ok(()) => t.rcon_done = id,
                    Err(e) => t.rcon_error = Some(format!("{e:#}")),
                }
                t.poll_now(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The Overview's cards: CPU and memory with sparklines of the last
    /// minute or so, TPS and disk space.
    pub fn stat_cards(&self, disk: Option<crate::server_overview::Disk>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Ok(s)) = &self.stats else { return None };
        let theme = cx.theme();
        let live = s.running && !s.starting;
        let card = |id: &'static str, icon: IconName, label: &str| widgets::stat_card(id, icon, label, cx);
        let value = |v: String, unit: String| {
            h_flex()
                .items_baseline()
                .gap_1()
                .child(div().text_2xl().font_weight(FontWeight::BOLD).child(v))
                .when(!unit.is_empty(), |r| {
                    r.child(div().text_sm().text_color(theme.muted_foreground).child(unit))
                })
        };
        let cpu: Vec<f32> = self.history.iter().map(|h| h.0).collect();
        let mem: Vec<f32> = self.history.iter().map(|h| h.1).collect();
        let cpu_top = cpu.iter().cloned().fold(100.0, f32::max);
        let dash = || "—".to_string();
        let mem_value = if !live {
            (dash(), String::new())
        } else if s.mem.is_empty() {
            (format!("{:.0}", s.mem_percent), "%".to_string())
        } else {
            // "6.1GB" → ("6.1", "GB")
            let split = s.mem.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.mem.len());
            (s.mem[..split].trim().to_string(), s.mem[split..].trim().to_string())
        };
        // The figure is the whole Java process; -Xmx only caps its heap, so
        // it's named as a limit, never as the total the figure is out of.
        let heap = self
            .root
            .as_ref()
            .and_then(|r| self.store.read(cx).server(r))
            .and_then(|i| i.max_memory.clone())
            .filter(|m| !m.trim().is_empty());
        // A sparkline once there are two samples; a note while stopped.
        let (app, state): (&App, &str) = (cx, s.state());
        let trend = |v: Vec<f32>, top: f32, color: Hsla| -> AnyElement {
            if live && v.len() >= 2 {
                widgets::sparkline(v, top, color).into_any_element()
            } else {
                // As tall as the line, so the page under the cards stays put.
                div().h(rems(widgets::SPARK_H)).child(widgets::caption(state, app).text_xs()).into_any_element()
            }
        };
        Some(
            h_flex()
                .gap_3()
                .items_stretch()
                .child(
                    card("card-cpu", IconName::Cpu, "CPU")
                        .child(value(
                            if live { format!("{:.0}", s.cpu) } else { dash() },
                            if live { "%".into() } else { String::new() },
                        ))
                        .child(trend(cpu, cpu_top, theme.success)),
                )
                .child(
                    card("card-mem", IconName::MemoryStick, "Memory")
                        .child(value(mem_value.0, mem_value.1))
                        .child({
                            let text = match &heap {
                                Some(h) => format!("Process · heap limit {}", heap_text(h)),
                                None => "Whole Java process".to_string(),
                            };
                            // Wraps: cut short, it lost the figure.
                            widgets::fine_print(text, cx)
                        })
                        .child(trend(mem, 100.0, theme.primary)),
                )
                // Only panels that read TPS (Hopper Server) get the card.
                .when(live && (s.tps.is_some() || s.no_tps.as_deref() == Some("rcon_off")), |r| {
                    let c = card("card-tps", IconName::Gauge, "TPS");
                    r.child(match s.tps {
                        Some(t) => {
                            let color = widgets::tps_color(&t, cx);
                            let from = t.source.text();
                            c.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(from).build(w, cx)).child(
                                h_flex()
                                    .items_baseline()
                                    .gap_1()
                                    .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(color).child(t.text()))
                                    .when_some(t.mspt_text(), |r, m| {
                                        r.child(div().text_sm().text_color(theme.muted_foreground).child(format!("· {m}")))
                                    }),
                            )
                            .child(trend(self.tps_history.iter().cloned().collect(), 20.0, color))
                        }
                        None => c
                            .child(value(dash(), String::new()))
                            .child(widgets::caption("Turn on RCON in Hopper Server to see it", cx).text_xs()),
                    })
                })
                .when_some(disk, |r, d| {
                    let color = if d.low() { theme.warning } else { theme.primary };
                    let free = crate::panel_tabs::bytes(d.free);
                    // "312 GB" → ("312", "GB free")
                    let (n, unit) = free.split_once(' ').unwrap_or((&free, ""));
                    r.child(
                        card("card-disk", IconName::HardDrive, "Disk")
                            .child(
                                h_flex()
                                    .items_baseline()
                                    .gap_1()
                                    .child(div().text_2xl().font_weight(FontWeight::BOLD).when(d.low(), |x| x.text_color(theme.warning)).child(n.to_string()))
                                    .child(div().text_sm().text_color(theme.muted_foreground).child(format!("{unit} free"))),
                            )
                            .child(widgets::fine_print(d.uses(), cx))
                            // How full the drive is.
                            .children(d.total.map(|t| {
                                div().mt_2().h(rems(0.375)).w_full().rounded_full().bg(theme.foreground.opacity(0.15)).child(
                                    div().h_full().rounded_full().bg(color).w(relative((t - d.free) as f32 / t as f32)),
                                )
                            })),
                    )
                })
                // Only panels that measure the world (Crafty) get the card.
                .when(!s.world_size.is_empty(), |r| {
                    r.child(card("card-world", IconName::HardDrive, "World").child(value(s.world_size.clone(), String::new())))
                })
                .into_any_element(),
        )
    }

    /// Whether players' accounts on the server in `root` are checked by the
    /// relay (its server.properties says online-mode=false then).
    pub fn relay_checks(&self, root: &std::path::Path) -> bool {
        self.root.as_deref() == Some(root) && self.relay.as_ref().is_some_and(|r| r.mode == "relay")
    }

    /// The relay card, for a server that uses its Hopper Server's "Relay
    /// through a VPS".
    pub fn relay_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let r = self.relay.as_ref()?;
        let (this, this2) = (cx.entity(), cx.entity());
        let (store, remote, name) = (
            self.store.clone(),
            self.remote(cx)?,
            self.root.as_ref().and_then(|root| self.store.read(cx).server(root)).map(|s| s.name.clone()).unwrap_or_default(),
        );
        let actions = crate::relay_card::CardActions {
            may: self.may_manage,
            testing: self.relay_testing,
            on_test: std::rc::Rc::new(move |_, cx| this.update(cx, |ctl, cx| ctl.test_relay(cx))),
            on_setup: std::rc::Rc::new(move |window, cx| {
                let _ = &this2;
                crate::relay_setup::open(store.clone(), remote.clone(), name.clone(), window, cx)
            }),
        };
        Some(crate::relay_card::relay_card(r, &actions, hopper::relay_view::unix_now(), cx))
    }

    /// "Test again": the panel tries the relay as a player would, keeps the
    /// answer, and the card shows it.
    fn test_relay(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Some(remote)) = (self.id.clone(), self.remote(cx)) else { return };
        if self.relay_testing {
            return;
        }
        self.relay_testing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let c = hopper::hopperd::Client::for_remote(&remote)?;
                    c.post_wait(&hopper::hopperd::Client::server_path(&id, "/vps-relay/test"), serde_json::json!({}), Duration::from_secs(60))?;
                    Ok::<_, anyhow::Error>(c.vps_relay(&id))
                })
                .await;
            this.update(cx, |this, cx| {
                this.relay_testing = false;
                match r {
                    Ok(Some(v)) => this.relay = Some(v),
                    Ok(None) => {}
                    Err(e) => this.rcon_error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The players online, each with their head and what can be done to
    /// them: a few as cards with their buttons, more as small tiles that open
    /// a menu, four rows at most. `room` is the page's width in rem; `all`
    /// opens the Players page, when this server has one.
    pub fn players_view(&self, overview: &Entity<crate::server_overview::OverviewData>, room: f32, all: Option<Rc<dyn Fn(&mut Window, &mut App)>>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Ok(s)) = &self.stats else { return None };
        if !s.running || s.starting {
            return None;
        }
        let theme = cx.theme().clone();
        if s.players.is_empty() {
            return Some(div().text_sm().text_color(theme.muted_foreground).child("Nobody online").into_any_element());
        }
        let (online, max, mut players) = (s.online, s.max, s.players.clone());
        overview.update(cx, |o, cx| o.watch(&players, cx));
        order_players(&mut players, |n| overview.read(cx).is_op(n) == Some(true));
        let few = players.len() <= FEW_PLAYERS;
        let columns = tile_columns(room);
        let total = players.len();
        // Without a Players page everyone has to be here.
        let all = all.filter(|_| !few && total > columns * TILE_ROWS);
        if all.is_some() {
            players.truncate(columns * TILE_ROWS);
        }
        self.store.update(cx, |st, _| {
            for name in &players {
                st.want_image(&players::head_url(name));
                st.want_image(&players::head_before(name));
            }
        });
        let list: AnyElement = if few {
            let cards: Vec<AnyElement> = players.iter().enumerate().map(|(i, name)| self.player_card(i, name, overview, cx)).collect();
            h_flex().flex_wrap().items_stretch().gap_3().children(cards).into_any_element()
        } else {
            let mut rows = v_flex().gap_2();
            for (r, names) in players.chunks(columns).enumerate() {
                let mut row = h_flex().gap_2();
                for (c, name) in names.iter().enumerate() {
                    row = row.child(div().flex_1().min_w_0().child(self.player_tile(r * columns + c, name, overview, cx)));
                }
                // A short last row keeps the tiles' width.
                for _ in names.len()..columns {
                    row = row.child(div().flex_1().min_w_0());
                }
                rows = rows.child(row);
            }
            rows.into_any_element()
        };
        Some(
            v_flex()
                .gap_2()
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(format!("Players online ({online}/{max})")))
                .child(list)
                .children(all.map(|go| {
                    h_flex().child(
                        Button::new("players-all")
                            .link()
                            .small()
                            .label(format!("Show all {total} on the Players page"))
                            .on_click(move |_, window, cx| go(window, cx)),
                    )
                }))
                .into_any_element(),
        )
    }

    /// Runs a player command from the Overview, then reads the operators again.
    fn player_command(&self, overview: &Entity<crate::server_overview::OverviewData>, cx: &mut Context<Self>) -> Rc<dyn Fn(String, &mut Window, &mut App)> {
        let (view, overview) = (cx.entity(), overview.clone());
        Rc::new(move |line, window, cx| {
            view.update(cx, |this, cx| this.run_command(line, window, cx));
            overview.update(cx, |o, cx| o.players_changed(cx));
        })
    }

    fn player_head(&self, name: &str, size: f32, cx: &App) -> Div {
        let store = self.store.read(cx);
        let head = store.image(&players::head_url(name)).or_else(|| store.image(&players::head_before(name)));
        div()
            .size(rems(size))
            .flex_none()
            .rounded(crate::theme::radius_sm())
            .overflow_hidden()
            .bg(cx.theme().muted)
            .children(head.map(|p| img(p.to_path_buf()).size_full().rounded(crate::theme::radius_sm())))
    }

    /// A busy server's player: head and name, the actions in a menu.
    fn player_tile(&self, i: usize, name: &str, overview: &Entity<crate::server_overview::OverviewData>, cx: &mut Context<Self>) -> AnyElement {
        let op = overview.read(cx).is_op(name);
        let command = self.player_command(overview, cx);
        let head = self.player_head(name, 1.5, cx);
        let muted = cx.theme().muted_foreground;
        let chip = (op == Some(true)).then(|| widgets::chip(cx.theme().primary).child("OP"));
        let who = name.to_string();
        let (border, fg) = (cx.theme().border, cx.theme().foreground);
        // Quiet like the cards, not a button's strong outline; grey under the
        // pointer.
        let look = ButtonCustomVariant::new(cx).color(fg.opacity(0.03)).foreground(fg).hover(fg.opacity(0.09)).active(fg.opacity(0.12));
        Button::new(("player-tile", i))
            .custom(look)
            .border_1()
            .border_color(border)
            // The cards' fill at rest (the custom color alone comes out fainter).
            .bg(fg.opacity(0.03))
            .w_full()
            .h(rems(2.5))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(head)
                    .child(div().min_w_0().truncate().text_sm().child(name.to_string()))
                    .children(chip)
                    .child(div().flex_1())
                    .child(gpui_kit::component::Icon::new(IconName::Ellipsis).small().flex_none().text_color(muted)),
            )
            .dropdown_menu(move |menu, _, _| {
                // Which player: the menu can cover the tile it came from.
                let menu = menu.label(who.clone()).item(removal_item("kick", "Kick", &who, &command)).item(removal_item("ban", "Ban", &who, &command)).separator();
                player_items(menu, &who, op, true, &command)
            })
            .into_any_element()
    }

    fn player_card(&self, i: usize, name: &str, overview: &Entity<crate::server_overview::OverviewData>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let head = self.player_head(name, 2.5, cx);
        let op = overview.read(cx).is_op(name);
        let command = self.player_command(overview, cx);
        let removal = |action: &'static str, label: &'static str| {
            let (command, who) = (command.clone(), name.to_string());
            Button::new((action, i)).small().outline().label(label).on_click(move |_, window, cx| ask(action, &who, &command, window, cx))
        };
        let rank = op.map(|op| {
            let (command, line) = (command.clone(), format!("{} {name}", if op { "deop" } else { "op" }));
            Button::new(("player-op", i))
                .small()
                .outline()
                .label(if op { "Remove op" } else { "Make op" })
                .on_click(move |_, window, cx| command(line.clone(), window, cx))
        });
        let (who, items) = (name.to_string(), command.clone());
        // The card has its own op button when the panel says who is one.
        let more = Button::new(("player-more", i))
            .small()
            .outline()
            .icon(IconName::Ellipsis)
            .tooltip("More")
            .dropdown_menu(move |menu, _, _| player_items(menu, &who, op, op.is_none(), &items));
        v_flex()
            .w(rems(18.))
            .max_w_full()
            .gap_3()
            .p_3()
            .rounded(theme.radius_lg)
            .bg(theme.foreground.opacity(0.03))
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex().gap_3().child(head).child(
                    v_flex()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(name.to_string()))
                        .children(op.map(|op| div().text_xs().text_color(theme.muted_foreground).child(if op { "Operator" } else { "Player" }))),
                ),
            )
            .child(h_flex().flex_wrap().gap_2().child(removal("kick", "Kick")).child(removal("ban", "Ban").text_color(theme.danger)).children(rank).child(more))
            .into_any_element()
    }

    /// Lists the backups (again).
    pub fn load_backups(&mut self, cx: &mut Context<Self>) {
        self.load_mod_backups(cx);
        if self.hosted(cx) {
            self.backups = Some(Ok(Vec::new()));
            return;
        }
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        self.backups = None;
        cx.notify();
        let asked = (self.root.clone(), self.id.clone());
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { panel.backups(&id).map_err(|e| format!("{e:#}")) })
                .await;
            this.update(cx, |this, cx| {
                // Another server may be picked by now: these aren't its.
                if !still_about(&asked, &this.root, &this.id) {
                    return;
                }
                this.backups = Some(r);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Looks for a backup mod's backups in the server's folder, or asks the
    /// Hopper Server it's on.
    pub fn load_mod_backups(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let remote = self.remote(cx);
        self.mod_backups = None;
        self.mod_error = None;
        self.mod_loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let dir = root.clone();
            let found = cx
                .background_spawn(async move {
                    let Some(r) = remote else {
                        return Ok((hopper::backupmods::detect(&dir), true));
                    };
                    let path = hopper::hopperd::Client::server_path(&r.id, "/backupmods");
                    let v = hopper::hopperd::Client::for_remote(&r)?.get(&path)?;
                    anyhow::Ok((hopper::backupmods::from_reply(&v), v["can_remove"].as_bool().unwrap_or(false)))
                })
                .await;
            this.update(cx, |this, cx| {
                // Another server may be picked by now.
                if this.root.as_ref() != Some(&root) {
                    return;
                }
                this.mod_loading = false;
                match found {
                    Ok((mods, may_remove)) => {
                        this.mod_backups = Some(mods);
                        this.mod_remove_ok = may_remove;
                    }
                    Err(e) => {
                        this.mod_backups = Some(Vec::new());
                        this.mod_error = Some(hopper::plain_error::plain(format!("{e:#}")));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Restores or removes (`what`) a backup on the Hopper Server, by the
    /// mod's name and the file's: the panel looks both up again.
    fn remote_mod_backup(&mut self, r: hopper::hopperd::Remote, what: &'static str, module: String, name: String, done: String, window: &mut Window, cx: &mut Context<Self>) {
        let job = self.store.read(cx).start_job(format!("{} {name}", if what == "restore" { "Restoring" } else { "Deleting" }));
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let res = (|| {
                        let c = hopper::hopperd::Client::for_remote(&r)?;
                        let path = hopper::hopperd::Client::server_path(&r.id, &format!("/backupmods/{what}"));
                        let body = serde_json::json!({ "mod": module, "name": name });
                        if what == "restore" { c.run_job(&path, body, &job) } else { c.post(&path, body) }
                    })();
                    job.finish(&res);
                    res
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                let n = match res {
                    Ok(_) => Notification::success(done),
                    Err(e) => Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                };
                window.push_notification(n, cx);
                this.load_mod_backups(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Saves a Hopper Server's mod backup where the player picks.
    fn download_mod_backup(&mut self, r: hopper::hopperd::Remote, module: String, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let dir = directories::UserDirs::new().and_then(|u| u.download_dir().map(|d| d.to_path_buf())).unwrap_or_default();
        let file = name.rsplit('/').next().unwrap_or(&name).to_string();
        let rx = cx.prompt_for_new_path(&dir, Some(&file));
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(local))) = rx.await else { return };
            let job = this.update(cx, |_, cx| store.read(cx).start_job(format!("Downloading {file}")));
            let Ok(job) = job else { return };
            let res = cx
                .background_spawn(async move {
                    let res = (|| {
                        let q = format!("/backupmods/download?mod={}&name={}", hopper::hopperd::enc(&module), hopper::hopperd::enc(&name));
                        let path = hopper::hopperd::Client::server_path(&r.id, &q);
                        hopper::hopperd::Client::for_remote(&r)?.save_to(&path, &local)
                    })();
                    job.finish(&res);
                    res
                })
                .await;
            if let Err(e) = res {
                this.update_in(cx, |_, window, cx| {
                    window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// Asks, then restores a backup mod's backup over the world it was taken
    /// of, on the (stopped) server.
    fn ask_restore_mod(&mut self, module: String, file: hopper::backupmods::BackupFile, window: &mut Window, cx: &mut Context<Self>) {
        let remote = self.remote(cx);
        let Some(root) = self.root.clone() else { return };
        let (Some(folder), Some(world)) = (hopper::backupmods::world_of(&file).map(str::to_string), hopper::backupmods::world_dir(&root, &file)) else {
            return;
        };
        let name = self.server_name(cx);
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, root, world, file) = (view.clone(), root.clone(), world.clone(), file.clone());
            let folder = folder.clone();
            let (remote, module) = (remote.clone(), module.clone());
            alert
                .title(format!("Restore {name}'s world?"))
                .description(format!(
                    "The {folder} world is replaced with {}. The world you have now is kept first, so you can go back.",
                    file.name
                ))
                .button_props(
                    gpui_kit::component::dialog::DialogButtonProps::default()
                        .ok_text("Restore")
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let (root, world, file) = (root.clone(), world.clone(), file.clone());
                    if let Some(r) = remote.clone() {
                        let done = format!("Restored the world from {}.", file.name);
                        view.update(cx, |this, cx| this.remote_mod_backup(r, "restore", module.clone(), file.name, done, window, cx));
                        return true;
                    }
                    view.update(cx, |_, cx| {
                        cx.spawn_in(window, async move |this, cx| {
                            let shown = file.name.clone();
                            let r = cx
                                .background_spawn(async move {
                                    hopper::backupmods::restore(&root, &world, &file)
                                })
                                .await;
                            this.update_in(cx, |this, window, cx| {
                                let n = match r {
                                    Ok(_) => Notification::success(format!("Restored the world from {shown}.")),
                                    Err(e) => Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                                };
                                window.push_notification(n, cx);
                                this.load_mod_backups(cx);
                            })
                            .ok();
                        })
                        .detach();
                    });
                    true
                })
        });
    }

    /// One backup mod's backups, with what can be done with them.
    fn mod_backups_section(
        &self,
        mi: usize,
        m: &hopper::backupmods::ModBackups,
        running: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let dir = m.dir.clone();
        let command = m.command.clone();
        // On a Hopper Server its folder isn't here to open; files download.
        let remote = self.remote(cx);
        let may_remove = self.mod_remove_ok;
        // One heading per world folder the backups hold, as the mod lays them
        // out (`simplebackups/world/…`): the world is what a restore replaces.
        let worlds: Vec<(String, Vec<AnyElement>)> = m
            .by_world()
            .into_iter()
            .enumerate()
            .map(|(wi, (world, files))| {
                let rows: Vec<AnyElement> = files
                    .iter()
                    .take(50)
                    .enumerate()
                    .map(|(fi, f)| {
                        let file = (*f).clone();
                        let module = m.mod_name.clone();
                        let id = 500_000 + mi * 10_000 + wi * 1_000 + fi;
                        let why_not = if running {
                            Some("Stop the server first")
                        } else if world.is_empty() {
                            Some("Not in a world folder: restore it with the mod")
                        } else if f.partial() {
                            Some("Only the files changed since an earlier backup: restore it with the mod")
                        } else if !f.restorable() {
                            Some("Hopper restores zips; restore this one with the mod")
                        } else {
                            None
                        };
                        // The heading names the world; the row names the file.
                        let shown = f.name.rsplit('/').next().unwrap_or(&f.name).to_string();
                        h_flex()
                            .id(("mod-backup", id))
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .rounded(theme.radius)
                            .hover(|s| s.bg(theme.list_hover))
                            .child(div().flex_1().min_w_0().text_sm().truncate().child(shown))
                            .child(
                                widgets::caption(
                                    format!(
                                        "{} · {}",
                                        hopper::hosting::local_panel::format_bytes(f.size),
                                        hopper::time::relative_secs(f.modified)
                                    ),
                                    cx,
                                )
                                .text_xs()
                                .flex_none(),
                            )
                            .child(
                                Button::new(("mod-restore", id))
                                    .xsmall()
                                    .outline()
                                    .label("Restore")
                                    .disabled(why_not.is_some())
                                    .tooltip(why_not.unwrap_or("Replace the world with this backup"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.ask_restore_mod(module.clone(), file.clone(), window, cx)
                                    })),
                            )
                            .children(remote.clone().map(|r| {
                                let (module, name) = (m.mod_name.clone(), f.name.clone());
                                Button::new(("mod-download", id))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Download)
                                    .tooltip("Download")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.download_mod_backup(r.clone(), module.clone(), name.clone(), window, cx)
                                    }))
                            }))
                            .children(may_remove.then(|| {
                                let file = (*f).clone();
                                let module = m.mod_name.clone();
                                Button::new(("mod-remove", id))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Trash)
                                    .disabled(running)
                                    .tooltip(if running {
                                        "Stop the server first"
                                    } else {
                                        "Delete this backup (a copy is set aside)"
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.ask_remove_mod(module.clone(), file.clone(), window, cx)
                                    }))
                            }))
                            .into_any_element()
                    })
                    .collect();
                (world, rows)
            })
            .collect();
        let total: u64 = m.files.iter().map(|f| f.size).sum();
        let mod_name = m.mod_name.clone();
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(m.mod_name.clone()))
                    .child(
                        widgets::caption(
                            format!(
                                "{} {} · {}",
                                m.files.len(),
                                if m.files.len() == 1 { "backup" } else { "backups" },
                                hopper::hosting::local_panel::format_bytes(total)
                            ),
                            cx,
                        )
                        .text_xs(),
                    )
                    .child(div().flex_1())
                    .when(remote.is_none(), |row| {
                        row.child(
                            Button::new(("mod-backup-folder", mi))
                                .small()
                                .ghost()
                                .icon(IconName::FolderOpen)
                                .tooltip(format!("Open {}", dir.display()))
                                .on_click(move |_, _, _| crate::store::open_path(&dir)),
                        )
                    })
                    .when_some(command, |row, line| {
                        row.child(
                            Button::new(("mod-backup-now", mi))
                                .small()
                                .outline()
                                .icon(IconName::Archive)
                                .label("Back up now")
                                .disabled(!running)
                                .tooltip(if running {
                                    format!("Runs /{line}")
                                } else {
                                    format!("{mod_name} backs up while the server runs")
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.run_command(line.clone(), window, cx);
                                    // The mod writes its zip over the next moments.
                                    cx.spawn(async move |this, cx| {
                                        cx.background_executor().timer(Duration::from_secs(15)).await;
                                        this.update(cx, |this, cx| this.load_mod_backups(cx)).ok();
                                    })
                                    .detach();
                                })),
                        )
                    }),
            )
            .when(m.files.is_empty(), |c| {
                c.child(widgets::caption("No backups yet.", cx).px_3())
            })
            .children(worlds.into_iter().flat_map(|(world, rows)| {
                let head = (!world.is_empty()).then(|| {
                    div()
                        .px_3()
                        .pt_2()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(world.clone())
                        .into_any_element()
                });
                head.into_iter().chain(rows)
            }))
            .into_any_element()
    }

    /// Asks, then deletes a backup mod's backup (it is moved under
    /// `.hopper-backups/removed`, so it can still be found by hand).
    fn ask_remove_mod(&mut self, module: String, file: hopper::backupmods::BackupFile, window: &mut Window, cx: &mut Context<Self>) {
        let remote = self.remote(cx);
        let Some(root) = self.root.clone() else { return };
        let name = self.server_name(cx);
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, root, file) = (view.clone(), root.clone(), file.clone());
            let (remote, module) = (remote.clone(), module.clone());
            alert
                .title(format!("Delete {name}'s backup?"))
                .description(format!(
                    "{} is set aside rather than erased, so it can still be found in the server's folder.",
                    file.name
                ))
                .button_props(
                    gpui_kit::component::dialog::DialogButtonProps::default()
                        .ok_text("Delete")
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let (root, file) = (root.clone(), file.clone());
                    if let Some(r) = remote.clone() {
                        let done = format!("Deleted {}.", file.name);
                        view.update(cx, |this, cx| this.remote_mod_backup(r, "remove", module.clone(), file.name, done, window, cx));
                        return true;
                    }
                    view.update(cx, |_, cx| {
                        cx.spawn_in(window, async move |this, cx| {
                            let shown = file.name.clone();
                            let r = cx
                                .background_spawn(async move { hopper::backupmods::remove(&root, &file) })
                                .await;
                            this.update_in(cx, |this, window, cx| {
                                let n = match r {
                                    Ok(_) => Notification::success(format!("Deleted {shown}.")),
                                    Err(e) => Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                                };
                                window.push_notification(n, cx);
                                this.load_mod_backups(cx);
                            })
                            .ok();
                        })
                        .detach();
                    });
                    true
                })
        });
    }

    fn backup_now(&mut self, set: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        let pname = self.panel_name(cx);
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_spawn(async move { panel.backup_now(&id, &set) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let n = match r {
                    Ok(()) => Notification::success(format!("{pname} is backing it up.")),
                    Err(e) => Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                };
                window.push_notification(n, cx);
                this.load_backups(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Asks, then restores `file` over the (stopped) server.
    fn ask_restore(&mut self, set: String, file: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.server_name(cx);
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, set, file) = (view.clone(), set.clone(), file.clone());
            alert
                .title(format!("Restore {name}?"))
                .description(format!(
                    "The server's files are replaced with {file}. Anything since that backup is lost."
                ))
                .button_props(
                    gpui_kit::component::dialog::DialogButtonProps::default()
                        .ok_text("Restore")
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let (set, file) = (set.clone(), file.clone());
                    view.update(cx, |this, cx| this.restore(set, file, window, cx));
                    true
                })
        });
    }

    fn restore(&mut self, set: String, file: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let shown = file.clone();
            let r = cx
                .background_spawn(async move { panel.restore(&id, &set, &file) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let n = match r {
                    Ok(()) => Notification::success(format!("Restoring {shown}.")),
                    Err(e) => Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                };
                window.push_notification(n, cx);
                this.poll_now(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The Backups tab.
    pub fn backups_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let hosted = self.hosted(cx);
        // Its panel backups are the other sub-tab's: only the mod's here.
        let remote = self.remote(cx).is_some();
        let running = matches!(&self.stats, Some(Ok(s)) if s.running);
        if self.mod_backups.is_none() && !self.mod_loading && self.root.is_some() {
            self.load_mod_backups(cx);
        }
        // What a backup mod in the server keeps, listed first: it's what most
        // packs back up with.
        let mods = self.mod_backups.clone();
        let mod_body: Option<AnyElement> = match &mods {
            None => Some(
                h_flex()
                    .gap_2()
                    .child(Spinner::new().small())
                    .child(widgets::caption("Looking for a backup mod", cx))
                    .into_any_element(),
            ),
            Some(found) if found.is_empty() => None,
            Some(found) => Some(
                v_flex()
                    .gap_4()
                    .when(running, |c| {
                        c.child(div().text_sm().text_color(crate::theme::ink(theme.warning)).child(crate::panel_tabs::backups::RESTORE_WAITS))
                    })
                    .children(
                        found
                            .iter()
                            .enumerate()
                            .map(|(mi, m)| self.mod_backups_section(mi, m, running, cx))
                            .collect::<Vec<_>>(),
                    )
                    .into_any_element(),
            ),
        };
        if let Some(e) = &self.mod_error {
            return div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element();
        }
        let no_mod = matches!(&mods, Some(f) if f.is_empty());
        if remote || hosted || !self.configured(cx) || self.id.is_none() {
            let hint = if remote || hosted {
                "No backup mod in this server. Most packs have one (SimpleBackups, FTB Backups, Advanced Backups…); add one in Content and its backups show here."
            } else {
                "No backups found in this server: neither a backup mod (SimpleBackups, FTB Backups…) nor a `backups` or `simplebackups` folder."
            };
            return v_flex()
                .gap_3()
                .children(mod_body)
                .when(no_mod, |c| c.child(widgets::caption(hint, cx)))
                .into_any_element();
        }
        if self.backups.is_none() {
            self.load_backups(cx);
        }
        let body: AnyElement = match &self.backups {
            None => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Reading backups", cx))
                .into_any_element(),
            // A panel that doesn't list backups is fine when a mod does.
            Some(Err(_)) if !no_mod && mods.is_some() => div().into_any_element(),
            Some(Err(e)) => div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element(),
            Some(Ok(sets)) if sets.is_empty() => {
                widgets::caption(format!("No backups are set up for this server in {}.", self.panel_name(cx)), cx).into_any_element()
            }
            Some(Ok(sets)) => v_flex()
                .gap_4()
                .children(sets.iter().enumerate().map(|(si, set)| {
                    let set_id = set.id.clone();
                    v_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_3()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(set.name.clone()))
                                .child(widgets::caption(format!("{} files", set.files.len()), cx).text_xs())
                                .child(div().flex_1())
                                .child(
                                    Button::new(("backup-now", si))
                                        .small()
                                        .outline()
                                        .icon(IconName::Archive)
                                        .label("Back up now")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.backup_now(set_id.clone(), window, cx)
                                        })),
                                ),
                        )
                        .child(self.panel_backup_files(si, set.files.len(), running, cx))
                }))
                .into_any_element(),
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(widgets::caption(
                        if running {
                            "Restoring needs the server stopped."
                        } else {
                            "Restoring replaces the server's files with the backup."
                        },
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("backups-refresh")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .tooltip("List the backups again")
                            .on_click(cx.listener(|this, _, _, cx| this.load_backups(cx))),
                    ),
            )
            .children(mod_body)
            .child(body)
            .into_any_element()
    }

    /// One backup file of panel backup set `si` (row `fi`), with its Restore button.
    fn panel_backup_file(&self, si: usize, fi: usize, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some((set_id, f)) = self.backups.as_ref().and_then(|b| b.as_ref().ok()).and_then(|sets| sets.get(si)).and_then(|set| Some((set.id.clone(), set.files.get(fi)?.clone()))) else {
            return div().into_any_element();
        };
        let file = f.clone();
        h_flex()
            .id(("backup-file", si * 10_000 + fi))
            .gap_2()
            .px_3()
            .py_1p5()
            .rounded(theme.radius)
            .hover(|s| s.bg(theme.list_hover))
            .child(div().flex_1().min_w_0().text_sm().truncate().child(f.clone()))
            .child(
                Button::new(("restore", si * 10_000 + fi))
                    .xsmall()
                    .outline()
                    .label("Restore")
                    .disabled(running)
                    .tooltip(if running {
                        "Stop the server first"
                    } else {
                        "Replace the server's files with this backup"
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_restore(set_id.clone(), file.clone(), window, cx)
                    })),
            )
            .into_any_element()
    }

    /// The files of panel backup set `si`, one under another with a gap
    /// between. A schedule makes hundreds, so a long list builds only the rows in view.
    fn panel_backup_files(&self, si: usize, n: usize, running: bool, cx: &mut Context<Self>) -> AnyElement {
        if !crate::lazy_rows::is_long(n) {
            return v_flex().gap_1().children((0..n).map(|fi| self.panel_backup_file(si, fi, running, cx))).into_any_element();
        }
        let last = n - 1;
        crate::lazy_rows::lazy_rows(
            std::rc::Rc::new(crate::lazy_rows::gap_kinds(n, |_| 0)),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                // The list's gap, as room under each row.
                range
                    .map(|fi| {
                        let row = this.panel_backup_file(si, fi, running, cx);
                        if fi < last { div().pb_1().child(row).into_any_element() } else { row }
                    })
                    .collect()
            }),
        )
        .into_any_element()
    }

    /// Sends one console command and refreshes.
    fn run_command(&mut self, line: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let shown = line.clone();
            let r = cx
                .background_spawn(async move { panel.command(&id, &line) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let n = match r {
                    Ok(()) => Notification::success(format!("Sent: {shown}")),
                    Err(e) => Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                };
                window.push_notification(n, cx);
                this.poll_now(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The Console tab.
    pub fn console_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.swap_draft(window, cx);
        if !self.configured(cx) {
            return widgets::empty_state(
                IconName::SquareTerminal,
                "No console yet",
                Some("Tell Hopper which panel runs this server to start and stop it and see its console here.".into()),
                cx,
            )
            .child(
                Button::new("console-set-up")
                    .small()
                    .primary()
                    .label("Control from Hopper…")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::SetUp))),
            )
            .into_any_element();
        }
        if self.id.is_none() {
            let text = match &self.listed {
                None => format!("Asking {}…", self.panel_name(cx)),
                Some(Err(_)) => format!("Can't reach {}.", self.panel_name(cx)),
                Some(Ok(_)) => format!("{} doesn't have this server.", self.panel_name(cx)),
            };
            return widgets::caption(text, cx).into_any_element();
        }
        let running = matches!(&self.stats, Some(Ok(s)) if s.running);
        // A panel may refuse its live lines while the server is down: only a
        // running server's, or the log file's, are missed.
        let failed = self.console_error.clone().filter(|_| running || self.console_full);
        let empty = match (&failed, self.console_read) {
            // The line above the console says why.
            (Some(_), _) => "Nothing to show.",
            (None, false) if self.console_error.is_none() => "Reading the console…",
            _ => "No console output yet.",
        };
        let empty = widgets::caption(empty, cx).into_any_element();
        let failed = failed.map(|e| {
            let what = if self.console_full { "Couldn't read the log file." } else { "Couldn't read the console." };
            let old = if self.console.is_empty() { "" } else { " These lines may be old." };
            div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(format!("{what}{old} {}", hopper::plain_error::plain(e)))
        });
        let has_file = self.panel.as_ref().is_some_and(|(_, p)| p.has_log_file());
        // Sharing reads the server's own files: Hopper Server and this PC.
        let share = self
            .panel
            .as_ref()
            .is_some_and(|(_, p)| matches!(p.name(), "Hopper" | "Hopper Server"))
            .then(|| self.share_log(cx));
        let live = if self.hosted(cx) { "The latest lines, live.".to_string() } else { format!("{}'s latest lines, live.", self.panel_name(cx)) };
        let full = self.console_full;
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .when(has_file, |c| {
                c.child(
                    h_flex()
                        .flex_wrap()
                        .gap_3()
                        .child(
                            widgets::Segmented::new("console-source")
                                .selected_index(usize::from(full))
                                .child(widgets::SegItem::new().label("Live"))
                                .child(widgets::SegItem::new().label("Whole log file"))
                                .on_click(cx.listener(|this, ix: &usize, _, cx| this.set_console_full(*ix == 1, cx))),
                        )
                        .child(widgets::caption(
                            if full { "This run's latest.log from the start, read every few seconds.".to_string() } else { live },
                            cx,
                        ))
                        .child(div().flex_1())
                        .children(share),
                )
            })
            .children(failed)
            .when(!self.console.is_empty(), |c| c.child(self.console_toolbar(cx)))
            .child(crate::line_select::view(self, "console", Some(empty), window, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            // ↑ / ↓ step through the commands sent before.
                            .capture_action(cx.listener(|this, _: &gpui_kit::component::input::MoveUp, w, cx| {
                                this.step_sent(true, w, cx);
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &gpui_kit::component::input::MoveDown, w, cx| {
                                this.step_sent(false, w, cx);
                                cx.stop_propagation();
                            }))
                            .child(
                                Input::new(&self.command)
                                    .small()
                                    .disabled(!running)
                                    .prefix(widgets::caption("/", cx)),
                            ),
                    )
                    .child(
                        Button::new("console-send")
                            .small()
                            .primary()
                            .label("Send")
                            .disabled(!running)
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
            .when(!running, |c| {
                c.child(widgets::caption("Start the server to send commands.", cx).text_xs())
            })
            .into_any_element()
    }
}

impl ServerControl {
    fn set_console_full(&mut self, full: bool, cx: &mut Context<Self>) {
        if self.console_full == full {
            return;
        }
        self.console_full = full;
        self.clear_console();
        self.poll_now(cx);
        cx.notify();
    }

    /// Empties the console for another server or feed; reads still on their
    /// way for the old one are dropped when they land.
    fn clear_console(&mut self) {
        self.reads.reset();
        self.console.clear();
        self.console_base = 0;
        self.console_visible = None;
        self.console_read = false;
        self.console_error = None;
        self.lines.clear();
    }

    /// Uploads this run's latest.log to mclo.gs, cleaned first.
    fn upload_log(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let keep = self.log_keep_names;
        self.log_shared = Some(None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = root.clone();
            let got = cx
                .background_spawn(async move {
                    crate::crash_list::share_file(&r, "logs/latest.log", keep, None).map_err(|e| hopper::plain_error::plain(format!("{e:#}")))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.root.as_ref() == Some(&root) {
                    this.log_shared = Some(Some(got));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The console's "Share on mclo.gs" with its outcome, as Logs & crashes.
    fn share_log(&self, cx: &mut Context<Self>) -> AnyElement {
        let status = crate::crash_list::share_status(self.log_shared.as_ref(), cx);
        let (view, keep) = (cx.entity(), self.log_keep_names);
        let button = Button::new("console-share")
            .small()
            .outline()
            .icon(IconName::Share2)
            .label("Share on mclo.gs")
            .tooltip("Upload this run's latest.log and get a link for Discord or a bug report. The log becomes public.")
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let (v1, v2) = (view.clone(), view.clone());
                crate::crash_list::share_items(
                    menu,
                    keep,
                    "Keep user and folder names",
                    move |cx| v1.update(cx, |this, cx| this.upload_log(cx)),
                    move |keep, cx| {
                        v2.update(cx, |this, cx| {
                            this.log_keep_names = keep;
                            cx.notify();
                        })
                    },
                )
            });
        h_flex().gap_2().min_w_0().items_center().children(status).child(button).into_any_element()
    }

    /// The rows the console shows (all its lines, or the filtered ones).
    fn console_rows(&self) -> usize {
        self.console_visible.as_ref().map_or(self.console.len(), Vec::len)
    }

    /// Picks the lines that pass the filter chip and the search.
    fn refilter(&mut self, cx: &App) {
        let q = self.console_query.read(cx).value().trim().to_lowercase();
        let f = self.console_filter;
        self.console_visible = (f != ConsoleFilter::All || !q.is_empty()).then(|| {
            self.console
                .iter()
                .enumerate()
                .filter(|(_, l)| f.fits(line_kind(l)) && (q.is_empty() || l.to_lowercase().contains(&q)))
                .map(|(i, _)| i)
                .collect()
        });
    }

    /// Puts an older (`back`) or newer command sent before in the box; past
    /// the newest it empties, like a shell.
    fn step_sent(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.typed.step(back) else { return };
        self.command.update(cx, |s, cx| s.set_value(text, window, cx));
    }

    /// Filter chips (All / Errors / Warnings / Joins / Chat) and the search
    /// above the console, as the web console has them.
    fn console_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let kinds: Vec<LineKind> = self.console.iter().map(|l| line_kind(l)).collect();
        let errors = kinds.iter().filter(|k| **k == LineKind::Error).count();
        let warnings = kinds.iter().filter(|k| **k == LineKind::Warn).count();
        let label = |f: ConsoleFilter| match f {
            ConsoleFilter::Errors => format!("Errors {errors}"),
            ConsoleFilter::Warnings => format!("Warnings {warnings}"),
            _ => f.label().to_string(),
        };
        let picked = CONSOLE_FILTERS.iter().position(|f| *f == self.console_filter).unwrap_or(0);
        h_flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                widgets::Segmented::new("console-filter")
                    .selected_index(picked)
                    .children(CONSOLE_FILTERS.iter().map(|f| widgets::SegItem::new().label(label(*f))))
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        if let Some(f) = CONSOLE_FILTERS.get(*ix) {
                            this.console_filter = *f;
                            this.refilter(cx);
                            this.lines.scroll_to_end();
                            cx.notify();
                        }
                    })),
            )
            .when_some(self.console_visible.as_ref(), |r, v| {
                r.child(widgets::caption(format!("{} of {} lines", v.len(), self.console.len()), cx).text_xs())
            })
            .child(div().flex_1())
            .child(div().w(rems(16.)).child(widgets::search_input(&self.console_query).small().cleanable(true)))
            .into_any_element()
    }

    /// Reads how the panel runs the server, and fills the form.
    fn load_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        self.opts_loading = true;
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_spawn(async move { panel.options(&id).map_err(|e| format!("{e:#}")) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.opts_loading = false;
                if let Ok(Some(o)) = &r {
                    this.opts = o.clone();
                    this.fill_option_inputs(window, cx);
                }
                this.options = Some(r);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fill_option_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let o = self.opts.clone();
        let num = |n: u32| if n == 0 { String::new() } else { n.to_string() };
        self.stop_input.update(cx, |s, cx| s.set_value(o.stop_command.clone(), window, cx));
        self.delay_input.update(cx, |s, cx| s.set_value(num(o.auto_start_delay), window, cx));
        self.log_days_input.update(cx, |s, cx| s.set_value(num(o.logs_delete_after), window, cx));
    }

    fn read_option_inputs(&mut self, cx: &App) {
        let text = |i: &Entity<InputState>| i.read(cx).value().trim().to_string();
        let stop = text(&self.stop_input);
        self.opts.stop_command = if stop.is_empty() { "stop".into() } else { stop };
        self.opts.auto_start_delay = text(&self.delay_input).parse().unwrap_or(0);
        self.opts.logs_delete_after = text(&self.log_days_input).parse().unwrap_or(0);
    }

    /// The settings as last read from the panel.
    fn saved_options(&self) -> Option<&PanelOptions> {
        match &self.options {
            Some(Ok(Some(o))) => Some(o),
            _ => None,
        }
    }

    fn save_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panel), Some(id), Some(old)) =
            (self.the_panel(cx), self.id.clone(), self.saved_options().cloned())
        else {
            return;
        };
        let new = self.opts.clone();
        self.opts_saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let n = new.clone();
            let r = cx
                .background_spawn(async move { panel.set_options(&id, &old, &n).map_err(|e| format!("{e:#}")) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.opts_saving = false;
                match r {
                    Ok(()) => {
                        this.options = Some(Ok(Some(new)));
                        window.push_notification(Notification::success(format!("Saved to {}.", this.panel_name(cx))), cx);
                    }
                    Err(e) => window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The panel's own settings for the server (Crafty's crash restart,
    /// auto start, stop command and log cleanup), for the Settings tab.
    /// The panel's name and the form. Nothing for panels without them and
    /// servers Hopper hosts.
    pub fn options_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(&'static str, AnyElement)> {
        if self.hosted(cx) || self.id.is_none() || !self.configured(cx) {
            return None;
        }
        if self.options.is_none() && !self.opts_loading {
            self.load_options(window, cx);
        }
        let theme = cx.theme().clone();
        let panel = self.panel.as_ref().map(|(_, p)| p.name()).unwrap_or("Panel");
        let body: AnyElement = match &self.options {
            None => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption(format!("Reading {panel} settings for this server"), cx))
                .into_any_element(),
            Some(Ok(None)) => return None,
            Some(Err(e)) => div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element(),
            Some(Ok(Some(saved))) => {
                let changed = *saved != self.opts;
                let o = self.opts.clone();
                let rem = window.rem_size();
                v_flex()
                    .gap_3()
                    .child(
                        crate::java_form::settings_form(rem)
                            .child(
                                Field::new()
                                    .label("After a crash")
                                    .description(format!("{panel} notices a crash and starts the server again."))
                                    .child(
                                        Switch::new("panel-crash")
                                            .label("Start it again")
                                            .checked(o.crash_detection)
                                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                this.opts.crash_detection = *v;
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(
                                Field::new().label(format!("With {panel}")).child(
                                    h_flex()
                                        .gap_3()
                                        .child(
                                            Switch::new("panel-auto-start")
                                                .label(format!("Start when {panel} starts, after"))
                                                .checked(o.auto_start)
                                                .on_change(cx.listener(|this, v: &bool, _, cx| {
                                                    this.opts.auto_start = *v;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(widgets::wheel_number(&self.delay_input, Some(0.), Some(3600.), 1., true, Input::new(&self.delay_input).small()).w_16())
                                        .child(div().text_sm().child("seconds")),
                                ),
                            )
                            .child(
                                Field::new()
                                    .label("Stop command")
                                    .description(format!("What {panel} types in the console to stop the server."))
                                    .child(div().w_48().child(Input::new(&self.stop_input).small())),
                            )
                            .child(
                                Field::new().label("Old logs").child(
                                    h_flex()
                                        .gap_3()
                                        .child(div().text_sm().child("Delete after"))
                                        .child(widgets::wheel_number(&self.log_days_input, Some(0.), Some(3650.), 1., true, Input::new(&self.log_days_input).small()).w_16())
                                        .child(div().text_sm().child("days (empty keeps them all)")),
                                ),
                            )
                            .when(!o.execution_command.is_empty(), |f| {
                                f.child(
                                    Field::new()
                                        .label("Launch command")
                                        .description(format!("How {panel} starts the server. Change it in {panel}."))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_color(theme.muted_foreground)
                                                .child(o.execution_command.clone()),
                                        ),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                Button::new("panel-options-save")
                                    .primary()
                                    .label(format!("Save to {panel}"))
                                    .loading(self.opts_saving)
                                    .disabled(!changed || self.opts_saving)
                                    .on_click(cx.listener(|this, _, window, cx| this.save_options(window, cx))),
                            )
                            .child(
                                Button::new("panel-options-undo")
                                    .ghost()
                                    .icon(IconName::RotateCcw)
                                    .label("Discard")
                                    .disabled(!changed)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(o) = this.saved_options().cloned() {
                                            this.opts = o;
                                            this.fill_option_inputs(window, cx);
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .into_any_element()
            }
        };
        Some((panel, body))
    }
}

/// The console's lines: the panel's latest, or the run's whole log file.
fn read_console(p: &dyn ServerPanel, id: &str, full: bool) -> Result<Vec<String>, String> {
    if full { p.log_file(id) } else { p.console(id) }.map_err(|e| format!("{e:#}"))
}

/// Which read an answer belongs to.
#[derive(Clone, Copy, Debug)]
struct Ticket {
    epoch: u64,
    n: u64,
}

/// The reads of one server and console feed. Two run at once (the regular
/// poll and one asked for now), so answers can land in any order.
#[derive(Default)]
struct Reads {
    epoch: u64,
    asked: u64,
    shown: u64,
}

impl Reads {
    fn ask(&mut self) -> Ticket {
        self.asked += 1;
        Ticket { epoch: self.epoch, n: self.asked }
    }

    /// Another server or feed: nothing asked so far counts.
    fn reset(&mut self) {
        self.epoch += 1;
    }

    /// What was asked so far is old news.
    fn outdate(&mut self) {
        self.shown = self.asked;
    }

    /// Whether to show this answer: false for another server's or feed's,
    /// and for one older than what shows.
    fn take(&mut self, t: Ticket) -> bool {
        let ok = t.epoch == self.epoch && t.n > self.shown;
        if ok {
            self.shown = t.n;
        }
        ok
    }
}

/// Polls in a row that the panel didn't answer.
#[derive(Default)]
struct Misses {
    n: usize,
    /// How many reads were asked for when the last one failed.
    asked: u64,
}

impl Misses {
    /// The read `t` failed, with `asked` reads sent so far. Gives how long to
    /// wait before the next. One sent before the last failure came back
    /// belongs to the same moment and doesn't count again.
    fn missed(&mut self, t: Ticket, asked: u64) -> Duration {
        if self.n == 0 || t.n > self.asked {
            self.n += 1;
            self.asked = asked;
        }
        self.wait().unwrap_or_default()
    }

    /// Whether to say the panel can't be reached: from the second one on.
    fn shown(&self) -> bool {
        self.n >= 2
    }

    /// How long until the next poll; None while the panel answers.
    fn wait(&self) -> Option<Duration> {
        let i = self.n.checked_sub(1)?.min(RETRY_AFTER.len() - 1);
        Some(Duration::from_secs(RETRY_AFTER[i]))
    }
}

/// One server's command box: the line being typed, and the ones sent.
#[derive(Default)]
struct Draft {
    text: String,
    /// Newest first, for ↑ / ↓ (the web console keeps the same 50).
    sent: Vec<String>,
    /// Which of `sent` the box shows while stepping through them.
    at: Option<usize>,
}

/// Every server's command box.
#[derive(Default)]
struct Typed {
    /// Whose text the box holds.
    root: Option<PathBuf>,
    drafts: std::collections::HashMap<PathBuf, Draft>,
}

impl Typed {
    /// The box is for `root` now and held `text`: keeps that for the server
    /// it was typed for and gives `root`'s own. None: already `root`'s.
    fn switch(&mut self, root: &std::path::Path, text: String) -> Option<String> {
        if self.root.as_deref() == Some(root) {
            return None;
        }
        if let Some(old) = self.root.replace(root.to_path_buf()) {
            self.drafts.entry(old).or_default().text = text;
        }
        Some(self.drafts.get(root).map(|d| d.text.clone()).unwrap_or_default())
    }

    fn sent(&mut self, line: &str) {
        let Some(root) = self.root.clone() else { return };
        let d = self.drafts.entry(root).or_default();
        d.sent.retain(|s| s != line);
        d.sent.insert(0, line.to_string());
        d.sent.truncate(50);
        d.at = None;
    }

    /// The command to show after stepping, or None when there's none to
    /// step to.
    fn step(&mut self, back: bool) -> Option<String> {
        let d = self.drafts.get_mut(self.root.as_ref()?)?;
        if d.sent.is_empty() {
            return None;
        }
        d.at = match (d.at, back) {
            (None, true) => Some(0),
            (None, false) => return None,
            (Some(i), true) => Some((i + 1).min(d.sent.len() - 1)),
            (Some(0), false) => None,
            (Some(i), false) => Some(i - 1),
        };
        Some(d.at.and_then(|i| d.sent.get(i)).cloned().unwrap_or_default())
    }
}

/// [`PanelAction::confirm_text`] as a dialog's title and text, so the
/// question is asked once: "Stop Survival?" / "Nobody is online."
pub(crate) fn question_parts(action: PanelAction, name: &str, text: &str) -> (String, String) {
    let title = format!("{} {name}?", action.label());
    let body = text.strip_prefix(&title).unwrap_or(text).trim_start().to_string();
    (title, body)
}

impl crate::line_select::Lines for ServerControl {
    fn line_select(&self) -> &crate::line_select::LineSelect {
        &self.lines
    }

    fn line_select_mut(&mut self) -> &mut crate::line_select::LineSelect {
        &mut self.lines
    }

    fn row_count(&self) -> usize {
        self.console_rows()
    }

    fn row_key(&self, row: usize) -> Option<usize> {
        let i = match &self.console_visible {
            Some(v) => *v.get(row)?,
            None => row,
        };
        (i < self.console.len()).then_some(self.console_base + i)
    }

    fn key_text(&self, key: usize) -> Option<String> {
        let line = self.console.get(key.checked_sub(self.console_base)?)?;
        Some(line.replace('\t', "    "))
    }

    fn row_color(&self, row: usize, cx: &App) -> Hsla {
        let theme = cx.theme();
        let i = self.row_key(row).map_or(usize::MAX, |k| k - self.console_base);
        let l = self.console.get(i).map(String::as_str).unwrap_or("");
        if l.contains("ERROR") || l.contains("FATAL") {
            theme.danger
        } else if l.contains("WARN") {
            theme.warning
        } else {
            theme.foreground
        }
    }
}

impl Render for ServerControl {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Its parts render inside the Servers page.
        div()
    }
}

/// How a console line reads, as the web console sorts it
/// (hopperd ui/src/lib/consoleKit.js `kind`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LineKind {
    /// Hopper's own notes.
    Hopper,
    Error,
    Warn,
    /// A stack trace line, shown with the errors.
    Frame,
    /// Someone joined or left.
    Join,
    Chat,
    Plain,
}

fn line_kind(line: &str) -> LineKind {
    let t = line.trim_start();
    if line.contains("[Hopper]") {
        LineKind::Hopper
    } else if line.contains("ERROR") || line.contains("FATAL") || line.contains("Exception") {
        LineKind::Error
    } else if line.contains("WARN") {
        LineKind::Warn
    } else if line.starts_with(char::is_whitespace) && t.starts_with("at ")
        || t.starts_with("Caused by:")
        || t.starts_with("... ") && t.ends_with(" more")
    {
        LineKind::Frame
    } else if line.contains(" joined the game") || line.contains(" left the game") {
        LineKind::Join
    } else if line.find('<').is_some_and(|a| line[a..].find("> ").is_some_and(|b| b > 1)) {
        LineKind::Chat
    } else {
        LineKind::Plain
    }
}

/// The console's filter chips.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ConsoleFilter {
    All,
    Errors,
    Warnings,
    Joins,
    Chat,
}

const CONSOLE_FILTERS: [ConsoleFilter; 5] =
    [ConsoleFilter::All, ConsoleFilter::Errors, ConsoleFilter::Warnings, ConsoleFilter::Joins, ConsoleFilter::Chat];

impl ConsoleFilter {
    fn label(self) -> &'static str {
        match self {
            ConsoleFilter::All => "All",
            ConsoleFilter::Errors => "Errors",
            ConsoleFilter::Warnings => "Warnings",
            ConsoleFilter::Joins => "Joins",
            ConsoleFilter::Chat => "Chat",
        }
    }

    /// Errors bring their stack traces; Warnings shows errors too, like the
    /// logs' "Errors and warnings only".
    fn fits(self, k: LineKind) -> bool {
        match self {
            ConsoleFilter::All => true,
            ConsoleFilter::Errors => matches!(k, LineKind::Error | LineKind::Frame),
            ConsoleFilter::Warnings => matches!(k, LineKind::Error | LineKind::Frame | LineKind::Warn),
            ConsoleFilter::Joins => k == LineKind::Join,
            ConsoleFilter::Chat => k == LineKind::Chat,
        }
    }
}

#[cfg(test)]
mod console_tests {
    use super::{ConsoleFilter, LineKind, line_kind};

    #[test]
    fn console_lines_sort_like_the_web_console() {
        assert_eq!(line_kind("[18:04:07] [Server thread/ERROR]: Exception ticking"), LineKind::Error);
        assert_eq!(line_kind("[18:02:14] [Server thread/WARN]: Can't keep up!"), LineKind::Warn);
        assert_eq!(line_kind("\tat net.minecraft.server.Main.main(Main.java:1)"), LineKind::Frame);
        assert_eq!(line_kind("Caused by: java.lang.NullPointerException"), LineKind::Error);
        assert_eq!(line_kind("\t... 12 more"), LineKind::Frame);
        assert_eq!(line_kind("[18:03:40] [Server thread/INFO]: Steve joined the game"), LineKind::Join);
        assert_eq!(line_kind("[18:03:52] [Server thread/INFO]: <Steve> anyone on?"), LineKind::Chat);
        assert_eq!(line_kind("[18:02:11] [Server thread/INFO]: Done (41.2s)!"), LineKind::Plain);
        assert_eq!(line_kind("[Hopper] Starting the server"), LineKind::Hopper);
    }

    #[test]
    fn warnings_filter_keeps_errors() {
        assert!(ConsoleFilter::Warnings.fits(LineKind::Error));
        assert!(ConsoleFilter::Errors.fits(LineKind::Frame));
        assert!(!ConsoleFilter::Errors.fits(LineKind::Warn));
        assert!(!ConsoleFilter::Chat.fits(LineKind::Join));
    }
}

#[cfg(test)]
mod control_tests {
    use super::{Misses, Reads, Typed, question_parts, still_about};
    use hopper::panel::PanelAction;
    use std::path::Path;

    #[test]
    fn a_draft_stays_with_its_server() {
        let (a, b) = (Path::new("a"), Path::new("b"));
        let mut t = Typed::default();
        assert_eq!(t.switch(a, String::new()).as_deref(), Some(""));
        t.sent("say hi");
        // "stop" typed on A, then B is picked: B's box is empty and recalls
        // nothing of A's.
        assert_eq!(t.switch(b, "stop".into()).as_deref(), Some(""));
        assert_eq!(t.step(true), None);
        assert_eq!(t.switch(b, "list".into()), None);
        assert_eq!(t.switch(a, "list".into()).as_deref(), Some("stop"));
        assert_eq!(t.step(true).as_deref(), Some("say hi"));
        assert_eq!(t.step(false).as_deref(), Some(""));
        assert_eq!(t.switch(b, "stop".into()).as_deref(), Some("list"));
    }

    #[test]
    fn late_answers_are_dropped() {
        let mut r = Reads::default();
        let (first, second) = (r.ask(), r.ask());
        assert!(r.take(second));
        // Overtaken by a newer read of the same server.
        assert!(!r.take(first));
        // Asked for A; B is shown when it lands, before or after B's own.
        let a = r.ask();
        r.reset();
        let b = r.ask();
        assert!(!r.take(a));
        assert!(r.take(b));
        assert!(!r.take(a));
        // Asked before Start was pressed.
        let before = r.ask();
        r.outdate();
        assert!(!r.take(before));
        let after = r.ask();
        assert!(r.take(after));
    }

    #[test]
    fn one_missed_poll_is_asked_again_before_it_shows() {
        let (mut r, mut m) = (Reads::default(), Misses::default());
        assert_eq!((m.shown(), m.wait()), (false, None));
        let mut waits = Vec::new();
        for i in 0..6 {
            let t = r.ask();
            waits.push(m.missed(t, r.asked).as_secs());
            assert_eq!(m.shown(), i > 0);
        }
        assert_eq!(waits, [2, 5, 10, 30, 30, 30]);
        // Two reads on their way at once fail together: one miss.
        let mut m = Misses::default();
        let (a, b) = (r.ask(), r.ask());
        m.missed(a, r.asked);
        m.missed(b, r.asked);
        assert!(!m.shown());
        let c = r.ask();
        m.missed(c, r.asked);
        assert!(m.shown());
    }

    #[test]
    fn another_servers_backups_are_dropped() {
        let at = |root: &str, id: &str| (Some(Path::new(root).to_path_buf()), Some(id.to_string()));
        let asked = at("a", "1");
        let same = at("a", "1");
        assert!(still_about(&asked, &same.0, &same.1));
        let other = at("b", "1");
        assert!(!still_about(&asked, &other.0, &other.1));
        let again = at("a", "2");
        assert!(!still_about(&asked, &again.0, &again.1));
        assert!(!still_about(&asked, &same.0, &None));
    }

    #[test]
    fn a_dialog_asks_once() {
        let ask = |a: PanelAction, name: &str, on| question_parts(a, name, &a.confirm_text(name, on, &[]).unwrap());
        assert_eq!(ask(PanelAction::Stop, "Survival", Some(0)), ("Stop Survival?".into(), "Nobody is online.".into()));
        // A name with a question mark of its own.
        assert_eq!(ask(PanelAction::Restart, "Why? Not", Some(2)), ("Restart Why? Not?".into(), "2 players are online.".into()));
        assert!(ask(PanelAction::Kill, "Survival", None).1.starts_with("The process ends at once"));
    }
}

/// Whether an answer asked for (server folder, id) is about the server the
/// control shows now.
fn still_about(asked: &(Option<PathBuf>, Option<String>), root: &Option<PathBuf>, id: &Option<String>) -> bool {
    asked.0 == *root && asked.1 == *id
}

/// "8G" / "8192M" (as -Xmx writes it) as "8 GB" / "8192 MB".
pub(crate) fn heap_text(xmx: &str) -> String {
    let x = xmx.trim();
    match x.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => format!("{} {}B", &x[..i], c.to_ascii_uppercase()),
        _ => x.to_string(),
    }
}

#[cfg(test)]
mod player_list_tests {
    use super::{order_players, tile_columns};

    #[test]
    fn operators_lead_then_names_whatever_their_capitals() {
        let mut n: Vec<String> = ["zed", "Bob", "alex", "Mona"].map(String::from).into();
        order_players(&mut n, |n| n == "Mona");
        assert_eq!(n, ["Mona", "alex", "Bob", "zed"]);
    }

    #[test]
    fn tiles_fill_the_room() {
        assert_eq!(tile_columns(88.), 6);
        assert_eq!(tile_columns(38.6), 3);
        assert_eq!(tile_columns(5.), 1);
    }
}
