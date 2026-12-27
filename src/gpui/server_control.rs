//! Running a rig server from Hopper through its panel (Crafty, MCSS or
//! Pterodactyl):
//! live state and stats, start / stop / restart / kill, and the console.

use crate::notice_slot::{Notice, Tier};
use crate::store::Store;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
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
/// The same for only the instance header's dot.
const POLL_IDLE: Duration = Duration::from_secs(30);
/// After the panel couldn't be reached.
const POLL_BACKOFF: Duration = Duration::from_secs(60);

/// Samples kept for the sparklines (a minute and a half at [`POLL`]).
const HISTORY: usize = 45;

/// What the control asks its page to do.
pub enum ControlEvent {
    /// Open Settings to set up the panel.
    SetUp,
    /// Show the console (the compact controls' Console button).
    Console,
    /// Start or Restart pressed on the Server tab's card: the page asks in
    /// the card, if at all, then calls [`ServerControl::go`].
    Card(PanelAction),
}

impl EventEmitter<ControlEvent> for ServerControl {}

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
    /// When the panel last answered, for "last seen" when it stops.
    seen: Option<std::time::Instant>,
    /// Recent (CPU %, memory %) samples while running, oldest first, for
    /// the Overview's sparklines.
    history: std::collections::VecDeque<(f32, f32)>,
    /// Recent TPS readings while running, for the TPS card's sparkline.
    tps_history: std::collections::VecDeque<f32>,
    console: Vec<String>,
    /// Whether the console shows (it only polls then).
    console_open: bool,
    /// An action on its way.
    busy: Option<PanelAction>,
    /// When `busy` was sent, and whether a poll since showed the server
    /// running (or starting), to tell when it's over.
    busy_since: std::time::Instant,
    busy_seen_up: bool,
    /// The last finished start or stop seen, so its toast shows once.
    last_finished: Option<(hopper::hosting::progress::ProgressKind, u32)>,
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
    /// Commands sent from this console, newest first, for ↑ / ↓ in the
    /// command box (the web console keeps the same 50).
    sent: Vec<String>,
    /// Which of `sent` the command box shows while stepping through them.
    sent_at: Option<usize>,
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
    /// The Server tab card's button row: Stop and Restart with their words,
    /// or as icons when the side panel is too narrow for them.
    card_fit: widgets::Fit,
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
            seen: None,
            history: Default::default(),
            tps_history: Default::default(),
            console: Vec::new(),
            console_open: false,
            busy: None,
            busy_since: std::time::Instant::now(),
            busy_seen_up: false,
            last_finished: None,
            backups: None,
            mod_backups: None,
            mod_loading: false,
            mod_error: None,
            mod_remove_ok: true,
            command,
            sent: Vec::new(),
            sent_at: None,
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
            card_fit: widgets::Fit::default(),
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
        self.root = Some(root);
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
        self.id = None;
        self.stats = None;
        self.seen = None;
        self.history.clear();
        self.tps_history.clear();
        self.backups = None;
        self.mod_backups = None;
        self.mod_loading = false;
        self.mod_error = None;
        self.mod_remove_ok = true;
        self.log_shared = None;
        self.console.clear();
        self.console_base = 0;
        self.console_visible = None;
        self.lines.clear();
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
                let r = cx
                    .background_spawn(async move { p.servers().map_err(|e| format!("{e:#}")) })
                    .await;
                let ok = this
                    .update(cx, |this, cx| {
                        this.listed = Some(r);
                        cx.notify();
                    })
                    .is_ok();
                if !ok {
                    return;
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
            loop {
                let Ok(Some((id, console, full))) = this.update(cx, |this, _| {
                    this.id.clone().map(|id| (id, this.console_open, this.console_full))
                }) else {
                    return;
                };
                let p = panel.clone();
                let c = client.clone();
                this.update(cx, |this, _| this.polled = std::time::Instant::now()).ok();
                let (stats, lines, relay) = cx
                    .background_spawn(async move {
                        let stats = p.stats(&id).map_err(|e| format!("{e:#}"));
                        let lines = console.then(|| read_console(&*p, &id, full)).flatten();
                        let relay = c.and_then(|c| c.vps_relay(&id));
                        (stats, lines, relay)
                    })
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.relay = relay;
                        this.got(stats, lines, cx)
                    })
                    .is_err()
                {
                    return;
                }
                // Waits in short steps, so turning the page on (or off)
                // changes the rate at once.
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let Ok(due) = this.update(cx, |this, _| this.polled.elapsed() >= this.wait()) else {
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
        stats: Result<PanelStats, String>,
        lines: Option<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        // An action is done once the state moves past it; a start also
        // when the process ended before it came up.
        if let (Some(a), Ok(s)) = (self.busy, &stats) {
            self.busy_seen_up |= s.running;
            if a.settled(s, self.busy_seen_up, self.busy_since.elapsed()) {
                self.busy = None;
            }
        }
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
        let key = (f.kind, f.secs);
        if self.last_finished == Some(key) {
            return;
        }
        self.last_finished = Some(key);
        if f.ago_secs > 8 || f.restarting {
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
    fn wait(&self) -> Duration {
        if matches!(self.stats, Some(Err(_))) {
            return POLL_BACKOFF;
        }
        // A start or stop under way: its bar moves every second.
        let moving = self.busy.is_some() || matches!(&self.stats, Some(Ok(s)) if s.progress.is_some());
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

    /// The panel couldn't be reached for `root` (listing or polling).
    pub fn cant_reach(&self, root: &std::path::Path) -> bool {
        self.root.as_deref() == Some(root)
            && (matches!(self.listed, Some(Err(_))) || matches!(self.stats, Some(Err(_))))
    }

    /// One poll now, between the regular ones.
    fn poll_now(&mut self, cx: &mut Context<Self>) {
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        let (console, full) = (self.console_open, self.console_full);
        self.polled = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let (stats, lines) = cx
                .background_spawn(async move {
                    (
                        panel.stats(&id).map_err(|e| format!("{e:#}")),
                        console.then(|| read_console(&*panel, &id, full)).flatten(),
                    )
                })
                .await;
            this.update(cx, |this, cx| this.got(stats, lines, cx)).ok();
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
    pub(crate) fn question(&self, action: PanelAction, cx: &App) -> Option<String> {
        let name = self.server_name(cx);
        match &self.stats {
            Some(Ok(s)) => action.confirm_text(&name, Some(s.online), &s.players),
            _ => action.confirm_text(&name, None, &[]),
        }
    }

    /// Does `action` with no question: the page already asked, or needn't.
    pub(crate) fn go(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        crate::hero_drift::kick(1.6, 0.);
        self.run(action, window, cx);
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
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(format!("{} the server?", action.label()))
                .description(text.clone())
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
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            // Asked before the panel listed this server (or it can't).
            let pname = self.panel_name(cx);
            window.push_notification(
                Notification::error(format!("{pname} isn't connected to this server yet. Try again in a moment.")),
                cx,
            );
            return;
        };
        self.busy = Some(action);
        self.busy_since = std::time::Instant::now();
        self.busy_seen_up = false;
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
                        this.busy = None;
                        crate::server_power::failed(&e, &name, panel2, id2, window, cx);
                    }
                }
                this.poll_now(cx);
            })
            .ok();
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.command.read(cx).value().trim().to_string();
        let (Some(panel), Some(id)) = (self.the_panel(cx), self.id.clone()) else {
            return;
        };
        if line.is_empty() {
            return;
        }
        self.sent.retain(|s| *s != line);
        self.sent.insert(0, line.clone());
        self.sent.truncate(50);
        self.sent_at = None;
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

    /// The state and the buttons, for the server's header.
    pub fn controls(&self, cx: &mut Context<Self>) -> AnyElement {
        self.controls_in(false, false, false, cx)
    }

    /// For the Servers page's header: full-size buttons, Start green like
    /// Play, and no state chip (the header has the state pill).
    pub fn controls_hero(&self, cx: &mut Context<Self>) -> AnyElement {
        self.controls_in(false, true, false, cx)
    }

    /// The header's, for a narrow page: Stop and Restart as icons.
    pub fn controls_hero_compact(&self, cx: &mut Context<Self>) -> AnyElement {
        self.controls_in(false, true, true, cx)
    }

    /// The Server tab's card: Stop / Restart / Start with their words and
    /// Console and ⋯ as icons (see [`Self::card_controls`]); the card has
    /// its own state pill.
    pub fn controls_compact(&self, cx: &mut Context<Self>) -> AnyElement {
        self.controls_in(true, false, true, cx)
    }

    /// `icons`: Stop and Restart without their words (named on hover).
    fn controls_in(&self, compact: bool, hero: bool, icons: bool, cx: &mut Context<Self>) -> AnyElement {
        let size = move |b: Button| if hero { b } else { b.small() };
        let theme = cx.theme().clone();
        let pname = self.panel_name(cx);
        if !self.configured(cx) {
            // flex_none: a squeezed header must not shrink it over its neighbour.
            return div()
                .flex_none()
                .child(
                    size(Button::new("panel-set-up"))
                        .outline()
                        .icon(IconName::Settings)
                        .when(!icons, |b| b.label("Control from Hopper…"))
                        .tooltip("Start, stop and see the console from Hopper")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::SetUp))),
                )
                .into_any_element();
        }
        // One line, cut short in a narrow header (beside a mod's page); the
        // whole of it on hover.
        let note = |t: String| {
            let tip: SharedString = t.clone().into();
            div()
                .id("server-note")
                .min_w_0()
                .child(widgets::caption(t, &*cx).text_xs().truncate())
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                .into_any_element()
        };
        match (&self.listed, &self.id) {
            (None, _) => return note(format!("Asking {pname}…")),
            (Some(Err(e)), _) => return self.unreachable(e, compact, cx),
            (Some(Ok(_)), None) => {
                // The panel has no server with this folder, port or name:
                // the way out is its settings (which panel, which address).
                let tip: SharedString = format!("{pname} has no server with this folder, port or name. Check which panel this server uses.").into();
                // Icon-only header: no room for the note (the tooltip says
                // it), and a squeezed button would draw over Folder/History.
                let button = div().flex_none().child(
                    size(Button::new("panel-unmatched"))
                        .outline()
                        .icon(IconName::Settings)
                        .when(!icons, |b| b.label("Panel settings"))
                        .tooltip(tip)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::SetUp))),
                );
                if icons {
                    return button.into_any_element();
                }
                return h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(note(format!("{pname} doesn't have this server")))
                    .child(button)
                    .into_any_element();
            }
            _ => {}
        }
        // Listed once, but the polls fail now: the panel went away.
        if let Some(Err(e)) = &self.stats {
            return self.unreachable(e, compact, cx);
        }
        let stats = match &self.stats {
            Some(Ok(s)) => Some(s.clone()),
            _ => None,
        };
        let busy = self.busy;
        let running = stats.as_ref().is_some_and(|s| s.running);
        if let Some(p) = stats.as_ref().and_then(|s| s.progress.clone()) {
            return self.progress_controls(&p, compact, hero, running, cx);
        }
        // The Server tab's card names the state in its own pill.
        if compact {
            return self.card_controls(busy, running, cx);
        }
        let (tag, state) = match (&stats, busy) {
            (_, Some(a)) => (
                widgets::chip(cx.theme().warning),
                match a {
                    PanelAction::Start => "Starting",
                    PanelAction::Stop => "Stopping",
                    PanelAction::Restart => "Restarting",
                    PanelAction::Kill => "Killing",
                    PanelAction::Backup => "Backing up",
                },
            ),
            (Some(s), None) if s.crashed => (widgets::chip(cx.theme().danger), "Crashed"),
            (Some(s), None) if s.starting => (widgets::chip(cx.theme().warning), "Starting"),
            (Some(s), None) if s.running => (widgets::chip(cx.theme().success), "Running"),
            (Some(s), None) if s.wake_failed => (widgets::chip(cx.theme().danger), "Couldn't wake"),
            (Some(s), None) if s.sleeping() => (widgets::chip(cx.theme().warning), "Sleeping"),
            (Some(_), None) => (widgets::chip(cx.theme().muted_foreground), "Stopped"),
            (None, None) => (widgets::chip(cx.theme().muted_foreground), "…"),
        };
        let success = theme.success;
        let blocked = stats.as_ref().and_then(|s| s.start_blocked.clone());
        h_flex()
            .gap_2()
            // The hero (its page's pill names the state): only a transition
            // shows.
            .when(!hero || busy.is_some(), |r| {
                r.child(
                    h_flex()
                        .gap_1p5()
                        .when(busy.is_some(), |r| r.child(Spinner::new().xsmall()))
                        .child(tag.small().child(state)),
                )
            })
            .when(!hero, |r| r.child(div().w_px().h_5().bg(theme.border)))
            .map(|r| {
                if running {
                    r.child(
                        size(Button::new("panel-stop"))
                            .outline()
                            .icon(IconName::Square)
                            .map(|b| if icons { b.tooltip("Stop") } else { b.label("Stop") })
                            .disabled(busy.is_some())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.request(PanelAction::Stop, window, cx)
                            })),
                    )
                    .child(
                        size(Button::new("panel-restart"))
                            .outline()
                            .icon(IconName::RotateCcw)
                            .map(|b| if icons { b.tooltip("Restart") } else { b.label("Restart") })
                            .disabled(busy.is_some())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.request(PanelAction::Restart, window, cx)
                            })),
                    )
                } else if hero {
                    // The page's main action, green like Play.
                    r.child(widgets::glow(
                        Button::new("panel-start")
                            .success()
                            .icon(IconName::Play)
                            .label("Start")
                            .min_w_24()
                            .disabled(busy.is_some() || blocked.is_some())
                            .when_some(blocked.clone(), |b, why| b.tooltip(why))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.request(PanelAction::Start, window, cx)
                            })),
                        success,
                        cx,
                    ))
                } else {
                    // Outline: Play is the only green button. The icon
                    // keeps the color.
                    r.child(
                        Button::new("panel-start")
                            .small()
                            .outline()
                            .icon(gpui_kit::component::Icon::new(IconName::Play).text_color(success))
                            .label("Start")
                            .disabled(busy.is_some() || blocked.is_some())
                            .when_some(blocked.clone(), |b, why| b.tooltip(why))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.request(PanelAction::Start, window, cx)
                            })),
                    )
                }
            })
            // The header puts ⋯ last, after its own buttons.
            .when(!hero, |r| r.child(self.more_menu(Button::new("panel-more").small().ghost(), running, cx)))
            .into_any_element()
    }

    /// Console as a ghost icon (the Server tab card's end of the row).
    fn console_icon(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::new("panel-console")
            .small()
            .ghost()
            .icon(IconName::SquareTerminal)
            .tooltip("Console")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::Console)))
            .into_any_element()
    }

    /// ⋯ as a ghost icon (the Server tab card's end of the row).
    fn more_icon(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        self.more_menu(Button::new("panel-more").small().ghost().tooltip("More"), running, cx)
    }

    /// The Server tab card's buttons: Stop and Restart with their words
    /// (Start when it's down), room, then Console and ⋯ as ghost icons. In a
    /// narrow side panel Stop and Restart give up their words (named on
    /// hover) instead of wrapping or being cut. The card's pill says the
    /// state, so there is no chip here.
    fn card_controls(&self, busy: Option<PanelAction>, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let success = cx.theme().success;
        let words = self.card_fit.level() == 0;
        let blocked = self.stats.as_ref().and_then(|s| s.as_ref().ok()).and_then(|s| s.start_blocked.clone());
        let row = h_flex()
            .w_full()
            .gap_2()
            .map(|r| {
                if running {
                    r.child(
                        Button::new("panel-stop")
                            .small()
                            .outline()
                            .icon(IconName::Square)
                            .map(|b| if words { b.label("Stop") } else { b.tooltip("Stop") })
                            .disabled(busy.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.request(PanelAction::Stop, window, cx))),
                    )
                    .child(
                        Button::new("panel-restart")
                            .small()
                            .outline()
                            .icon(IconName::RotateCcw)
                            .map(|b| if words { b.label("Restart") } else { b.tooltip("Restart") })
                            .disabled(busy.is_some())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::Card(PanelAction::Restart)))),
                    )
                } else {
                    // Outline: Play is the only green button. The icon keeps
                    // the color.
                    r.child(
                        Button::new("panel-start")
                            .small()
                            .outline()
                            .icon(gpui_kit::component::Icon::new(IconName::Play).text_color(success))
                            .label("Start")
                            .disabled(busy.is_some() || blocked.is_some())
                            .when_some(blocked, |b, why| b.tooltip(why))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::Card(PanelAction::Start)))),
                    )
                }
            })
            .child(div().flex_1())
            .child(self.console_icon(cx))
            .child(self.more_icon(running, cx));
        let key = widgets::fit_key([if running { "up" } else { "down" }]);
        self.card_fit.wrap("server-card-fit", row, 1, key, cx.entity_id()).into_any_element()
    }

    /// The panel is set up but can't be asked: the list or the stats failed
    /// (what [`Self::controls_compact`] shows as "Can't reach …").
    pub fn is_unreachable(&self) -> bool {
        match (&self.listed, &self.id) {
            (Some(Err(_)), _) => true,
            (Some(Ok(_)), Some(_)) => matches!(self.stats, Some(Err(_))),
            _ => false,
        }
    }

    /// A start or stop under way, in place of the buttons: the step, a bar
    /// and the time, beside Stop (while starting) or Kill… (a stop that
    /// has gone quiet; it still asks first). Console and ⋯ stay.
    fn progress_controls(
        &self,
        p: &hopper::hosting::progress::Progress,
        compact: bool,
        hero: bool,
        running: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use hopper::hosting::progress::ProgressKind;
        let size = move |b: Button| if hero { b } else { b.small() };
        let button = if p.stuck {
            Some(
                size(Button::new("panel-kill"))
                    .outline()
                    .text_color(cx.theme().danger)
                    .label("Kill…")
                    .tooltip("End Java now. Changes since the last save are lost.")
                    .on_click(cx.listener(|this, _, window, cx| this.request(PanelAction::Kill, window, cx)))
                    .into_any_element(),
            )
        } else if p.kind == ProgressKind::Start {
            Some(
                size(Button::new("panel-stop"))
                    .outline()
                    .icon(IconName::Square)
                    .label("Stop")
                    .on_click(cx.listener(|this, _, window, cx| this.request(PanelAction::Stop, window, cx)))
                    .into_any_element(),
            )
        } else {
            None
        };
        if compact {
            // A narrow card: the bar gets the whole width, the buttons
            // their usual row under it (Stop or Kill… with its word, room,
            // then Console and ⋯ as icons).
            return v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(crate::server_progress::block("srv-progress", p, true, cx))
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .children(button)
                        .child(div().flex_1())
                        .child(self.console_icon(cx))
                        .child(self.more_icon(running, cx)),
                )
                .into_any_element();
        }
        // The header keeps its buttons' width, so nothing jumps.
        let block = crate::server_progress::row("srv-progress", p, false, button, cx).w(px(if hero { 340. } else { 300. }));
        h_flex()
            .gap_2()
            .min_w_0()
            .child(block)
            .when(!hero, |r| r.child(self.more_menu(Button::new("panel-more").small().ghost(), running, cx)))
            .into_any_element()
    }

    /// ⋯ with Back up now and Kill, for the header's end (see
    /// [`Self::controls_hero`]); None until the panel lists the server.
    pub fn more_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.configured(cx) || self.id.is_none() || !matches!(self.stats, Some(Ok(_))) {
            return None;
        }
        let running = matches!(&self.stats, Some(Ok(s)) if s.running);
        Some(self.more_menu(Button::new("panel-more").outline().icon(IconName::Ellipsis).tooltip("More"), running, cx))
    }

    fn more_menu(&self, b: Button, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let menu_view = cx.entity();
        // Servers Hopper hosts here or a Hopper Server runs can be deleted.
        let delete = self
            .root
            .clone()
            .filter(|r| crate::server_delete::can_delete(self.store.read(cx), r))
            .map(|r| (self.store.clone(), r));
        // "Relay through a VPS…" like the web's More menu: only for a PC that
        // may manage the panel, and for the panel's own servers (not a node's).
        let relay = self
            .remote(cx)
            .filter(|r| self.may_manage && hopper::hopperd::node_of(&r.id).is_none())
            .map(|r| {
                let name = self.root.as_ref().and_then(|root| self.store.read(cx).server(root)).map(|s| s.name.clone()).unwrap_or_default();
                (self.store.clone(), r, name)
            });
        let icon = self
            .root
            .clone()
            .filter(|r| crate::icon_pick::server_can_change(self.store.read(cx), r))
            .map(|r| (self.store.clone(), r));
        b.icon(IconName::Ellipsis).dropdown_menu(move |menu, _, _| {
            let (v1, v2) = (menu_view.clone(), menu_view.clone());
            menu.item(PopupMenuItem::new("Back up now").on_click(move |_, window, cx| {
                v1.update(cx, |this, cx| this.request(PanelAction::Backup, window, cx))
            }))
            .when_some(icon.clone(), |m, (store, root)| {
                m.item(PopupMenuItem::new("Change icon…").icon(IconName::Image).on_click(move |_, window, cx| {
                    crate::icon_pick::open_server_of(store.clone(), root.clone(), window, cx)
                }))
            })
            .when_some(relay.clone(), |m, (store, remote, name)| {
                m.item(PopupMenuItem::new("Relay through a VPS…").icon(IconName::Globe).on_click(move |_, window, cx| {
                    crate::relay_setup::open(store.clone(), remote.clone(), name.clone(), window, cx)
                }))
            })
            .separator()
            .item(PopupMenuItem::new("Kill (no save)").disabled(!running).on_click(move |_, window, cx| {
                v2.update(cx, |this, cx| this.request(PanelAction::Kill, window, cx))
            }))
            .when_some(delete.clone(), |m, (store, root)| {
                m.separator().item(PopupMenuItem::new("Delete server…").icon(IconName::Trash).on_click(move |_, window, cx| {
                    crate::server_delete::open(store.clone(), root.clone(), running, window, cx)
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

    /// The action on its way, if any.
    pub fn busy(&self) -> Option<PanelAction> {
        self.busy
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

    /// "Can't reach <panel>": what failed, when it last answered, a Retry
    /// and the way to the panel's settings.
    fn unreachable(&self, err: &str, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let pname = self.panel_name(cx);
        let last = self.seen.map(|t| {
            let m = t.elapsed().as_secs() / 60;
            match m {
                0 => "just now".to_string(),
                1..=59 => format!("{m} min ago"),
                _ => format!("{} h ago", m / 60),
            }
        });
        v_flex()
            .id("panel-error")
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.warning)
                            .child(gpui_kit::component::Icon::new(IconName::TriangleAlert).small())
                            .child(format!("Can't reach {pname}")),
                    )
                    .child(
                        Button::new("panel-retry")
                            .small()
                            .outline()
                            .icon(IconName::RefreshCw)
                            .label("Retry")
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    )
                    .child(
                        Button::new("panel-settings")
                            .small()
                            .ghost()
                            .label("Settings → Servers")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::SetUp))),
                    ),
            )
            .child(
                widgets::caption(
                    match (last, hopper::plain_error::plain(err.to_string())) {
                        (Some(t), err) => format!("Last seen {t}. {err}"),
                        (None, err) => err,
                    },
                    &*cx,
                )
                .text_xs()
                .max_w(rems(if compact { 16. } else { 32. }))
                .truncate(),
            )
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
    /// minute or so, players and world size.
    pub fn stat_cards(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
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
        let players: Vec<String> = s.players.iter().take(5).cloned().collect();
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
                widgets::caption(state, app).text_xs().into_any_element()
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
                        .when(live, |c| {
                            let text = match &heap {
                                Some(h) => format!("Process · heap limit {}", heap_text(h)),
                                None => "Whole Java process".to_string(),
                            };
                            c.child(widgets::caption(text, cx).text_xs())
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
                .child(
                    card("card-players", IconName::Users, "Players")
                        .child(value(
                            if live { s.online.to_string() } else { dash() },
                            if live { format!("/ {}", s.max) } else { String::new() },
                        ))
                        .child(
                            h_flex()
                                .gap_1()
                                .pt_1()
                                .flex_wrap()
                                .children(players.into_iter().map(|p| {
                                    div()
                                        .px_1p5()
                                        .rounded(crate::theme::radius_sm())
                                        .bg(theme.foreground.opacity(0.06))
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(p)
                                })),
                        ),
                )
                .child(
                    card("card-world", IconName::HardDrive, "World")
                        .child(value(
                            if s.world_size.is_empty() { dash() } else { s.world_size.clone() },
                            String::new(),
                        ))
                        .when(live && !s.started.is_empty(), |c| {
                            c.child(widgets::caption(s.up_text(), cx).text_xs())
                        }),
                )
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

    /// Online players, each with a menu of moderator commands.
    pub fn players_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Ok(s)) = &self.stats else { return None };
        if !s.running || s.players.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let chips = s.players.iter().enumerate().map(|(i, p)| {
            let (view, name) = (cx.entity(), p.clone());
            Button::new(("player", i))
                .small()
                .outline()
                .label(p.clone())
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    let item = |label: &str, cmd: String| {
                        let view = view.clone();
                        PopupMenuItem::new(label.to_string()).on_click(move |_, window, cx| {
                            let cmd = cmd.clone();
                            view.update(cx, |this, cx| this.run_command(cmd, window, cx))
                        })
                    };
                    menu.item(item("Kick", format!("kick {name}")))
                        .item(item("Make operator", format!("op {name}")))
                        .item(item("Remove operator", format!("deop {name}")))
                        .separator()
                        .item(item("Add to whitelist", format!("whitelist add {name}")))
                        .item(item("Remove from whitelist", format!("whitelist remove {name}")))
                })
        });
        Some(
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("Players online ({}/{})", s.online, s.max)),
                )
                .child(h_flex().flex_wrap().gap_2().children(chips))
                .into_any_element(),
        )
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
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { panel.backups(&id).map_err(|e| format!("{e:#}")) })
                .await;
            this.update(cx, |this, cx| {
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
                widgets::caption("No backups are set up for this server in the panel.", cx).into_any_element()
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
        if !self.configured(cx) || self.id.is_none() {
            return v_flex()
                .gap_3()
                .items_start()
                .child(widgets::caption(
                    "The console comes from the server panel. Set one up in Settings → Servers.",
                    cx,
                ))
                .child(
                    Button::new("console-set-up")
                        .small()
                        .outline()
                        .label("Open Settings")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ControlEvent::SetUp))),
                )
                .into_any_element();
        }
        let running = matches!(&self.stats, Some(Ok(s)) if s.running);
        let empty = widgets::caption("No console output yet.", cx).into_any_element();
        let has_file = self.panel.as_ref().is_some_and(|(_, p)| p.has_log_file());
        // Sharing reads the server's own files: Hopper Server and this PC.
        let share = self
            .panel
            .as_ref()
            .is_some_and(|(_, p)| matches!(p.name(), "Hopper" | "Hopper Server"))
            .then(|| self.share_log(cx));
        let live = if self.hosted(cx) { "The latest lines, live." } else { "The panel's latest lines, live." };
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
                            if full { "This run's latest.log from the start, read every few seconds." } else { live },
                            cx,
                        ))
                        .child(div().flex_1())
                        .children(share),
                )
            })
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
        self.console.clear();
        self.console_base = 0;
        self.console_visible = None;
        self.lines.clear();
        self.poll_now(cx);
        cx.notify();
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
        if self.sent.is_empty() {
            return;
        }
        self.sent_at = match (self.sent_at, back) {
            (None, true) => Some(0),
            (None, false) => return,
            (Some(i), true) => Some((i + 1).min(self.sent.len() - 1)),
            (Some(0), false) => None,
            (Some(i), false) => Some(i - 1),
        };
        let text = self.sent_at.and_then(|i| self.sent.get(i)).cloned().unwrap_or_default();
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
                        window.push_notification(Notification::success("Saved to the panel."), cx);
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
                                    .description("The panel notices a crash and starts the server again.")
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
                                    .description("What the panel types in the console to stop the server.")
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
                                        .description("How the panel starts the server. Change it in the panel.")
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
fn read_console(p: &dyn ServerPanel, id: &str, full: bool) -> Option<Vec<String>> {
    if full { p.log_file(id) } else { p.console(id) }.ok()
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

/// A server's state for its status dot: the dot's color and a word
/// (`pinged`: whether it answered a ping, when one was tried).
/// Green running, grey stopped, red when the panel or its last start's
/// crash report says it crashed; amber while something changes.
pub fn state_of(
    stats: Option<&PanelStats>,
    pinged: Option<bool>,
    crashed_start: bool,
    busy: Option<PanelAction>,
    cx: &App,
) -> (Hsla, &'static str) {
    let theme = cx.theme();
    match (busy, stats) {
        (_, Some(s)) if s.progress.as_ref().is_some_and(|p| p.stuck) => (theme.danger, "not stopping"),
        (Some(PanelAction::Start), _) => (theme.warning, "starting"),
        (Some(PanelAction::Stop | PanelAction::Kill), _) => (theme.warning, "stopping"),
        (Some(PanelAction::Restart), _) => (theme.warning, "restarting"),
        (_, Some(s)) if s.progress.as_ref().is_some_and(|p| p.restarting) => (theme.warning, "restarting"),
        (_, Some(s)) if s.stopping => (theme.warning, "stopping"),
        (_, Some(s)) if s.starting => (theme.warning, "starting"),
        (_, Some(s)) if s.running => (theme.success, "running"),
        (_, None) if pinged == Some(true) => (theme.success, "running"),
        (_, Some(s)) if s.crashed => (theme.danger, "crashed"),
        _ if crashed_start => (theme.danger, "crashed at start"),
        (_, Some(_)) => (theme.muted_foreground, "stopped"),
        _ if pinged == Some(false) => (theme.muted_foreground, "stopped"),
        // No panel and no ping yet: nothing to say.
        _ => (theme.muted_foreground, ""),
    }
}

/// How loudly a state pill speaks: the colour family of its words.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PillTone {
    Quiet,
    Ok,
    Wait,
    Bad,
}

/// The state pill of the Server tab's card: the words [`state_of`] gives
/// (capitalised), plus the states only a panel can tell (asleep, wouldn't
/// wake), a backup under way, and a panel that can't be reached. An empty
/// label means nothing is known yet (no pill).
pub fn pill_label(
    word: &str,
    stats: Option<&PanelStats>,
    busy: Option<PanelAction>,
    unreachable: bool,
) -> (PillTone, &'static str) {
    if unreachable {
        return (PillTone::Wait, "Unreachable");
    }
    match busy {
        Some(PanelAction::Backup) => return (PillTone::Wait, "Backing up"),
        Some(PanelAction::Kill) => return (PillTone::Wait, "Killing"),
        _ => {}
    }
    match word {
        "not stopping" => (PillTone::Bad, "Not stopping"),
        "starting" => (PillTone::Wait, "Starting"),
        "stopping" => (PillTone::Wait, "Stopping"),
        "restarting" => (PillTone::Wait, "Restarting"),
        "running" => (PillTone::Ok, "Running"),
        "crashed" | "crashed at start" => (PillTone::Bad, "Crashed"),
        "stopped" => match stats {
            Some(s) if s.wake_failed && !s.running => (PillTone::Bad, "Couldn't wake"),
            Some(s) if s.sleeping() => (PillTone::Wait, "Sleeping"),
            _ => (PillTone::Quiet, "Stopped"),
        },
        _ => (PillTone::Quiet, ""),
    }
}

/// [`pill_label`] with its colour from the theme.
pub fn pill_of(
    word: &str,
    stats: Option<&PanelStats>,
    busy: Option<PanelAction>,
    unreachable: bool,
    cx: &App,
) -> (Hsla, &'static str) {
    let theme = cx.theme();
    let (tone, label) = pill_label(word, stats, busy, unreachable);
    let color = match tone {
        PillTone::Quiet => theme.muted_foreground,
        PillTone::Ok => theme.success,
        PillTone::Wait => theme.warning,
        PillTone::Bad => theme.danger,
    };
    (color, label)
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
mod pill_tests {
    use super::{PillTone, pill_label};
    use hopper::panel::{PanelAction, PanelStats};

    #[test]
    fn the_pill_says_what_state_of_says() {
        let words = [
            ("running", PillTone::Ok, "Running"),
            ("stopped", PillTone::Quiet, "Stopped"),
            ("starting", PillTone::Wait, "Starting"),
            ("stopping", PillTone::Wait, "Stopping"),
            ("restarting", PillTone::Wait, "Restarting"),
            ("crashed", PillTone::Bad, "Crashed"),
            ("crashed at start", PillTone::Bad, "Crashed"),
            ("not stopping", PillTone::Bad, "Not stopping"),
            ("", PillTone::Quiet, ""),
        ];
        for (word, tone, label) in words {
            assert_eq!(pill_label(word, None, None, false), (tone, label), "{word}");
        }
    }

    #[test]
    fn a_panel_only_states_show_on_a_stopped_server() {
        let asleep = PanelStats { sleep_minutes: 10, ..Default::default() };
        assert_eq!(pill_label("stopped", Some(&asleep), None, false), (PillTone::Wait, "Sleeping"));
        let failed = PanelStats { wake_failed: true, sleep_minutes: 10, ..Default::default() };
        assert_eq!(pill_label("stopped", Some(&failed), None, false), (PillTone::Bad, "Couldn't wake"));
        // Running (or crashed) is not asleep, whatever the sleep timer says.
        let up = PanelStats { running: true, sleep_minutes: 10, ..Default::default() };
        assert_eq!(pill_label("running", Some(&up), None, false), (PillTone::Ok, "Running"));
    }

    #[test]
    fn unreachable_and_backups_override_the_state() {
        assert_eq!(pill_label("running", None, None, true), (PillTone::Wait, "Unreachable"));
        assert_eq!(pill_label("running", None, Some(PanelAction::Backup), false), (PillTone::Wait, "Backing up"));
        assert_eq!(pill_label("stopping", None, Some(PanelAction::Kill), false), (PillTone::Wait, "Killing"));
    }
}

/// "8G" / "8192M" (as -Xmx writes it) as "8 GB" / "8192 MB".
fn heap_text(xmx: &str) -> String {
    let x = xmx.trim();
    match x.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => format!("{} {}B", &x[..i], c.to_ascii_uppercase()),
        _ => x.to_string(),
    }
}
