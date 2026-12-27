//! Server panels: the software that runs the rig's servers. Hopper lists a
//! panel's servers, shows their live stats and console, and starts, stops,
//! restarts or kills them. Crafty Controller 4 is the first; others plug in
//! through [`ServerPanel`].

mod hopperd;
mod mcss;
mod pterodactyl;
mod pterodactyl_ws;

pub use hopperd::HopperServer;
pub use mcss::Mcss;
pub use pterodactyl::Pterodactyl;

use anyhow::{Context as _, bail};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// What a panel can be asked to do to a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction {
    Start,
    Stop,
    Restart,
    /// End the process at once, without saving the world.
    Kill,
    Backup,
}

impl PanelAction {
    pub fn label(self) -> &'static str {
        match self {
            PanelAction::Start => "Start",
            PanelAction::Stop => "Stop",
            PanelAction::Restart => "Restart",
            PanelAction::Kill => "Kill",
            PanelAction::Backup => "Back up",
        }
    }

    /// Whether a poll's `s` shows this action finished, so the app stops
    /// showing it as under way. `seen_up`: a poll since the action was
    /// sent showed the process running (starting counts); `waited`: time
    /// since it was sent.
    ///
    /// A start is over once the server is up, or once its process ended:
    /// a server that dies while loading mods goes starting → stopped (or
    /// crashed) and never reaches running, and waiting for running would
    /// keep it "starting" with Start greyed out for good. A panel can
    /// still say stopped for a moment right after taking the request, so
    /// a stopped server it never saw up only counts after a short grace.
    pub fn settled(self, s: &PanelStats, seen_up: bool, waited: std::time::Duration) -> bool {
        match self {
            PanelAction::Start => {
                s.crashed || (s.running && !s.starting) || (!s.running && (seen_up || waited >= START_GRACE))
            }
            PanelAction::Stop | PanelAction::Kill => !s.running,
            PanelAction::Restart | PanelAction::Backup => true,
        }
    }

    /// What to ask before doing this to the server called `name`, or None
    /// to go ahead at once. Stop and kill ask; restart asks unless it's known
    /// that nobody is online; start never does. The question names the players
    /// who are on, or says that Hopper can't tell who is (`online` is None). Hopper Server's panel
    /// words it the same way
    /// (`ui/src/lib/consoleKit.js`).
    pub fn confirm_text(self, name: &str, online: Option<u32>, players: &[String]) -> Option<String> {
        match self {
            PanelAction::Restart if online == Some(0) => None,
            PanelAction::Kill => Some(format!(
                "Kill {name}? The process ends at once: the world isn't saved, so anything since the last autosave is lost."
            )),
            PanelAction::Stop | PanelAction::Restart => match online {
                None => Some(format!(
                    "{} {name}? Hopper can't read its state right now, so it can't tell who is online.",
                    self.label()
                )),
                Some(0) => Some(format!("{} {name}? Nobody is online.", self.label())),
                Some(n) => Some(format!("{} {name}? {}", self.label(), who_online(n, players))),
            },
            PanelAction::Start | PanelAction::Backup => None,
        }
    }
}

/// "Steve is online.", "Steve and Alex are online.", "Steve, Alex and 3
/// others are online.", or just the count when the names aren't known.
pub fn who_online(n: u32, players: &[String]) -> String {
    let names: Vec<&str> = players.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if names.is_empty() || names.len() as u32 != n {
        return format!("{n} player{} online.", if n == 1 { " is" } else { "s are" });
    }
    match names.as_slice() {
        [one] => format!("{one} is online."),
        [a, b] => format!("{a} and {b} are online."),
        [a, b, c] => format!("{a}, {b} and {c} are online."),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others are online.", rest.len()),
        [] => unreachable!(),
    }
}

/// How long a panel may keep saying "stopped" after a start request
/// before Hopper believes it (see [`PanelAction::settled`]).
pub const START_GRACE: std::time::Duration = std::time::Duration::from_secs(20);

/// A server as the panel knows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelServer {
    pub id: String,
    pub name: String,
    /// The server's folder on the machine the panel runs on.
    pub path: String,
    pub port: u16,
}

/// A server's latest stats.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelStats {
    pub running: bool,
    pub crashed: bool,
    /// Starting up (waiting for the server to come up).
    pub starting: bool,
    pub updating: bool,
    pub cpu: f32,
    pub mem: String,
    pub mem_percent: f32,
    pub online: u32,
    pub max: u32,
    pub players: Vec<String>,
    pub version: String,
    pub world_size: String,
    /// When it started, as the panel writes it.
    pub started: String,
    /// Seconds it has been up, from panels that count them.
    pub uptime: Option<u64>,
    /// Mods or packs changed since it started, so they need a restart to
    /// load; `None` from panels that don't say.
    pub changed: Option<bool>,
    /// Addresses players join it by (Hopper Server's router).
    pub addresses: Vec<String>,
    /// Sleeps after this many minutes with nobody on (Hopper Server); 0: never.
    pub sleep_minutes: u32,
    /// Joining starts it while it sleeps (Hopper Server).
    pub wakes_on_join: bool,
    /// A join woke it but it didn't come up; joins don't start it again
    /// until it's started from the panel (Hopper Server).
    pub wake_failed: bool,
    /// Ticks per second, from panels that read it (Hopper Server).
    pub tps: Option<Tps>,
    /// Why such a panel has no TPS for it: "rcon_off" or "unsupported".
    pub no_tps: Option<String>,
    /// How this PC reaches the panel, as Hopper Server sees it: "LAN",
    /// "Tailscale", "Internet" or "Local". The panel decides from the real
    /// client address, so a public name that points home still says LAN.
    pub via: Option<&'static str>,
    /// Hopper Server: `server-icon.png`'s modified time, when it has one
    /// (fetch it with [`crate::hopperd::Client::icon`]).
    pub icon: Option<u64>,
    /// Stopping (asked to, waiting for Java to end).
    pub stopping: bool,
    /// Why Start is off: the server's files are being sent to another panel,
    /// or it was moved away (Hopper Server, Hopper's own servers).
    pub start_blocked: Option<String>,
    /// The server was moved away and this copy is kept stopped (Hopper
    /// Server, Hopper's own servers).
    pub moved: Option<Moved>,
    /// World damage found (or repaired) after a power cut.
    pub world_check: Option<crate::worldcheck::Status>,
    /// The mods folder's fingerprint ([`crate::server::mods_stamp`]), from
    /// panels that send it (Hopper Server, Hopper's own servers): mods
    /// changed there show up without a manual refresh.
    pub mods_stamp: Option<u64>,
    /// Hopper's own servers and Hopper Server: RCON is off, so console
    /// commands and live player info (TPS, ping) can't work. The server
    /// page offers to turn it on.
    pub rcon_off: bool,
    /// A start or stop under way, from panels that read the console
    /// (Hopper's own servers, Hopper Server).
    pub progress: Option<crate::hosting::progress::Progress>,
    /// A start or stop that just ended ("Started in 1m 32s").
    pub finished: Option<crate::hosting::progress::Finished>,
    /// The start looks stuck (Hopper's own servers, Hopper Server).
    pub stuck: Option<crate::stuckstart::StuckReport>,
}

/// The mark on a server that was moved to another panel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moved {
    pub to: String,
    /// Unix seconds; 0 when unknown.
    pub at: u64,
}

impl Moved {
    pub fn read(v: &serde_json::Value) -> Self {
        let to = v["to"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("another panel").to_string();
        Moved { to, at: v["at"].as_u64().unwrap_or(0) }
    }

    /// The notice's title, as the web panel words it.
    pub fn title(&self) -> String {
        if self.at == 0 {
            return format!("Moved to {}", self.to);
        }
        let at = self.at as i64 + crate::time::utc_offset_secs();
        format!("Moved to {} on {}", self.to, crate::time::date(at))
    }
}

/// Hopper Server's `via` (from /hello) in words, as the web panel shows it.
pub fn route_label(via: &str) -> Option<&'static str> {
    match via {
        "local" => Some("Local"),
        "lan" => Some("LAN"),
        "tailscale" => Some("Tailscale"),
        "internet" => Some("Internet"),
        _ => None,
    }
}

/// A TPS reading, with the time a tick takes when the loader says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tps {
    pub tps: f32,
    pub mspt: Option<f32>,
    /// Where Hopper Server read it, for a tooltip.
    pub source: TpsSource,
}

/// Where a TPS reading came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TpsSource {
    /// spark's report in the server's console.
    Console,
    /// A TPS command over RCON.
    #[default]
    Rcon,
}

impl TpsSource {
    pub fn text(self) -> &'static str {
        match self {
            TpsSource::Console => "From spark's report in the console",
            TpsSource::Rcon => "From the server's TPS command (RCON)",
        }
    }
}

/// How healthy a TPS reading is: 20 is full speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TpsLevel {
    Good,
    Slow,
    Bad,
}

impl Tps {
    /// Yellow below 18, red below 15 (Hopper Server's default alert).
    pub fn level(&self) -> TpsLevel {
        if self.tps >= 18.0 {
            TpsLevel::Good
        } else if self.tps >= 15.0 {
            TpsLevel::Slow
        } else {
            TpsLevel::Bad
        }
    }

    /// "19.9", one decimal like the panel.
    pub fn text(&self) -> String {
        format!("{:.1}", self.tps)
    }

    /// "12.4 ms a tick", when known.
    pub fn mspt_text(&self) -> Option<String> {
        self.mspt.map(|m| format!("{m:.1} ms a tick"))
    }
}

impl PanelStats {
    /// "Up 3h 30m" from a panel that gives the uptime, "Up since …" from one
    /// that gives the start time; empty when it gives neither.
    pub fn up_text(&self) -> String {
        let s = self.started.trim();
        if s.is_empty() {
            String::new()
        } else if let Some(rest) = s.strip_prefix("up ") {
            format!("Up {rest}")
        } else {
            format!("Up since {s}")
        }
    }

    /// (online, max) players while the server runs and its panel reports a
    /// limit; None while it starts, stops or is down, when a count would
    /// say nothing (Crafty and others send 0/0 then).
    pub fn players_shown(&self) -> Option<(u32, u32)> {
        (self.running && !self.starting && self.max > 0).then_some((self.online, self.max))
    }

    pub fn state(&self) -> &'static str {
        if self.wake_failed && !self.running {
            "Couldn't wake"
        } else if self.crashed {
            "Crashed"
        } else if self.updating {
            "Updating"
        } else if self.starting {
            "Starting"
        } else if self.stopping {
            "Stopping"
        } else if self.running {
            "Running"
        } else if self.sleeping() {
            "Sleeping"
        } else {
            "Stopped"
        }
    }

    /// Stopped by its sleep time (Hopper Server): the router answers for
    /// it, and joining may start it.
    pub fn sleeping(&self) -> bool {
        self.sleep_minutes > 0 && !self.running && !self.crashed
    }
}

/// How the panel runs a server, where the panel has such settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelOptions {
    /// Start the server again when it crashes.
    pub crash_detection: bool,
    /// Start the server when the panel starts.
    pub auto_start: bool,
    /// Seconds to wait before that start.
    pub auto_start_delay: u32,
    /// The console command that stops the server.
    pub stop_command: String,
    /// Days to keep old logs; 0 keeps them all.
    pub logs_delete_after: u32,
    /// The command the panel starts the server with (shown, not edited).
    pub execution_command: String,
}

/// One of a server's backup setups in the panel, with its backup files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BackupSet {
    pub id: String,
    pub name: String,
    /// Backup files, newest first (as the panel names them).
    pub files: Vec<String>,
}

/// A server panel Hopper can drive.
pub trait ServerPanel: Send + Sync {
    /// "Crafty", for messages.
    fn name(&self) -> &'static str;
    fn servers(&self) -> anyhow::Result<Vec<PanelServer>>;
    fn stats(&self, id: &str) -> anyhow::Result<PanelStats>;
    fn act(&self, id: &str, action: PanelAction) -> anyhow::Result<()>;
    /// Accepts the Minecraft EULA for the server (what its Start asked for).
    /// Only panels that can write the server's files do it.
    fn accept_eula(&self, _id: &str) -> anyhow::Result<()> {
        bail!("Accept the EULA in the panel itself.")
    }
    /// "Keep using this copy" of a server that was moved away: it can start
    /// here again.
    fn keep_copy(&self, _id: &str) -> anyhow::Result<()> {
        bail!("Do this in the panel itself.")
    }
    /// What was picked on the power-cut notice.
    fn world_check(&self, _id: &str, _choice: crate::worldcheck::Choice) -> anyhow::Result<()> {
        bail!("Do this in the panel itself.")
    }
    /// The console's latest lines, oldest first.
    fn console(&self, id: &str) -> anyhow::Result<Vec<String>>;
    /// Sends a console command (without the leading slash).
    fn command(&self, id: &str, line: &str) -> anyhow::Result<()>;
    /// Whether [`ServerPanel::log_file`] reads the run's whole log file.
    fn has_log_file(&self) -> bool {
        false
    }
    /// The whole log file of the current run, where the panel reads it;
    /// else the console's latest lines.
    fn log_file(&self, id: &str) -> anyhow::Result<Vec<String>> {
        self.console(id)
    }
    /// How the panel runs the server, where it has such settings.
    fn options(&self, _id: &str) -> anyhow::Result<Option<PanelOptions>> {
        Ok(None)
    }
    /// Changes how the panel runs the server (only the fields that differ
    /// from `old`).
    fn set_options(&self, _id: &str, _old: &PanelOptions, _new: &PanelOptions) -> anyhow::Result<()> {
        bail!("Change this in the panel itself.")
    }
    /// The server's backup setups and files, where the panel lists them.
    fn backups(&self, _id: &str) -> anyhow::Result<Vec<BackupSet>> {
        bail!("Backups for this panel are in the panel itself.")
    }
    /// Runs one backup setup now.
    fn backup_now(&self, id: &str, _set: &str) -> anyhow::Result<()> {
        self.act(id, PanelAction::Backup)
    }
    /// Points the panel's own launch command at NeoForge `version`, for a
    /// panel that keeps one apart from run.bat. Says what changed, if
    /// anything.
    fn use_neoforge(&self, _id: &str, _version: &str) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
    /// Restores a backup file over the server (it must be stopped).
    fn restore(&self, _id: &str, _set: &str, _file: &str) -> anyhow::Result<()> {
        bail!("Restore from the panel itself.")
    }
}

/// The panels Hopper knows: (settings value, name shown).
pub const KINDS: [(&str, &str); 4] = [
    ("hopperd", "Hopper Server"),
    ("crafty", "Crafty Controller 4"),
    ("mcss", "MCSS (MC Server Soft)"),
    ("pterodactyl", "Pterodactyl"),
];

/// The short name of the panel kind in settings ("Crafty").
pub fn short_name(kind: &str) -> &'static str {
    match kind {
        "mcss" => "MCSS",
        "pterodactyl" => "Pterodactyl",
        "hopperd" => "Hopper Server",
        _ => "Crafty",
    }
}

/// Where each panel answers by default, as a hint.
pub fn address_hint(kind: &str) -> &'static str {
    match kind {
        "mcss" => "https://rig:25560",
        "hopperd" => "rig (or http://192.168.50.3:8790)",
        "pterodactyl" => "https://panel.example.com",
        _ => "https://rig:8443",
    }
}

/// Panels turned off in Settings, as "hopperd:<id>" and "other:<id>" (the
/// two kinds' ids may both be "", for the panel of an older build). Kept
/// here as well as in the settings so every way of reaching a panel, even
/// from a server remembered without the settings at hand, can refuse.
static OFF: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

/// Notes which panels `s` turns off. Call whenever the settings change.
pub fn set_off(s: &crate::settings::Settings) {
    let ids = s
        .hopper_panels
        .iter()
        .filter(|p| p.off)
        .map(|p| format!("hopperd:{}", p.id))
        .chain(s.panels.iter().filter(|p| p.off).map(|p| format!("other:{}", p.id)))
        .collect();
    *OFF.write().unwrap_or_else(|e| e.into_inner()) = ids;
}

/// Whether the Hopper Server with this id is turned off.
pub fn hopperd_off(id: &str) -> bool {
    OFF.read().unwrap_or_else(|e| e.into_inner()).iter().any(|k| k.strip_prefix("hopperd:") == Some(id))
}

/// Whether the Crafty / MCSS / Pterodactyl panel with this id is turned off.
pub fn other_off(id: &str) -> bool {
    OFF.read().unwrap_or_else(|e| e.into_inner()).iter().any(|k| k.strip_prefix("other:") == Some(id))
}

/// The Crafty / MCSS / Pterodactyl panels set up in Settings and turned
/// on, in order, with an address. Settings lists them all
/// ([`panels_all`]); everything else asks only these.
pub fn panels(s: &crate::settings::Settings) -> Vec<crate::settings::OtherPanel> {
    let mut out = panels_all(s);
    out.retain(|p| !p.off);
    out
}

/// Every Crafty / MCSS / Pterodactyl panel set up in Settings, off ones
/// too, with an address. `HOPPER_PANEL_URL` (and `HOPPER_PANEL_TOKEN`) in
/// .env replace the first one's, or make one, for tests.
pub fn panels_all(s: &crate::settings::Settings) -> Vec<crate::settings::OtherPanel> {
    let mut out = s.panels.clone();
    if let Some(url) = env("HOPPER_PANEL_URL") {
        match out.iter_mut().find(|p| p.id.is_empty()) {
            Some(p) => p.url = url,
            None => out.insert(
                0,
                crate::settings::OtherPanel {
                    kind: env("HOPPER_PANEL_KIND").unwrap_or_else(|| s.panel_kind.clone()),
                    url,
                    self_signed: s.panel_self_signed,
                    ..Default::default()
                },
            ),
        }
    }
    out.retain(|p| !p.url.trim().is_empty());
    out
}

/// A client for panel `p`, when its API key is saved.
pub fn open(p: &crate::settings::OtherPanel) -> Option<Box<dyn ServerPanel>> {
    if p.off || other_off(&p.id) {
        return None;
    }
    let token = token_for(&p.id)?;
    let url = p.url.trim();
    if url.is_empty() {
        return None;
    }
    let tls = PanelTls::of(p);
    Some(match p.kind.as_str() {
        "mcss" => Box::new(Mcss::new(url, &token, tls)),
        "pterodactyl" => Box::new(Pterodactyl::new(url, &token, tls)),
        _ => Box::new(Crafty::new(url, &token, tls)),
    })
}

/// What a panel's client is made from, to tell when it must be made again
/// (the key's length stands in for the key).
pub fn setup_key(p: &crate::settings::OtherPanel) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        p.id,
        p.kind,
        p.url.trim(),
        p.self_signed,
        p.cert_pin,
        p.cert_ask,
        token_for(&p.id).map_or(0, |t| t.len())
    )
}

// ---- Certificates of panels that make their own -----------------------------

/// How a panel's connections check its certificate.
#[derive(Clone)]
pub struct PanelTls(Option<std::sync::Arc<rustls::ClientConfig>>);

impl PanelTls {
    /// The usual check against the web's authorities.
    pub fn web() -> Self {
        PanelTls(None)
    }

    /// For panel `p`: the usual check, or (when it makes its own
    /// certificate) only the certificate the user trusted. A panel saved
    /// before pinning trusts the first one it's shown, like SFTP sites.
    pub fn of(p: &crate::settings::OtherPanel) -> Self {
        if !p.self_signed {
            return Self::web();
        }
        let (id, pin, ask) = (p.id.clone(), p.cert_pin.trim().to_string(), p.cert_ask);
        PanelTls(Some(crate::tls::pinned_config(std::sync::Arc::new(move |fp: &str, vouched| crate::certpin::check(crate::certpin::Subject::Panel, &id, &pin, ask, fp, vouched)))))
    }

    /// The same check for a socket opened outside ureq (Pterodactyl's
    /// console).
    pub(crate) fn rustls(&self) -> std::sync::Arc<rustls::ClientConfig> {
        self.0.clone().unwrap_or_else(|| crate::tls::client_config())
    }
}

/// The certificate `url` answers with, found without sending anything (the
/// handshake stops at the certificate). None: an authority signs it for
/// that address, or it's plain http, so there's nothing to trust.
pub fn probe_cert(url: &str) -> anyhow::Result<Option<String>> {
    let base = base_url(url);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen2 = seen.clone();
    let tls = crate::tls::pinned_config(std::sync::Arc::new(move |fp: &str, vouched| {
        if vouched {
            return Ok(());
        }
        *seen2.lock().unwrap_or_else(|e| e.into_inner()) = fp.to_string();
        Err("only looking at the certificate".to_string())
    }));
    let r = crate::tls::pinned_agent(agent_config(), tls).head(&base).call();
    let fp = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if !fp.is_empty() {
        return Ok(Some(fp));
    }
    r.with_context(|| format!("Couldn't reach {base}"))?;
    Ok(None)
}

/// The first panel set up in Settings, if any (for code with no server
/// in mind).
pub fn from_settings(s: &crate::settings::Settings) -> Option<Box<dyn ServerPanel>> {
    panels(s).iter().find_map(open)
}

/// Which panel each server folder was found on (folder → panel id), as
/// the app's poll last saw it.
static PANEL_OF: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, String>>> =
    std::sync::LazyLock::new(Default::default);

/// Notes that the server in `root` is on panel `id`.
pub fn remember(root: &std::path::Path, id: &str) {
    PANEL_OF.lock().unwrap_or_else(|e| e.into_inner()).insert(root.to_path_buf(), id.to_string());
}

/// The panel the server in `root` was last found on, or the only panel;
/// None while that's unknown. No network: fine on the UI thread.
pub fn known_panel(s: &crate::settings::Settings, root: &std::path::Path) -> Option<crate::settings::OtherPanel> {
    let all = panels(s);
    let known = PANEL_OF.lock().unwrap_or_else(|e| e.into_inner()).get(root).cloned();
    match known.and_then(|id| all.iter().find(|p| p.id == id).cloned()) {
        Some(p) => Some(p),
        None if all.len() == 1 => all.into_iter().next(),
        None => None,
    }
}

/// The panel that runs the server in `server.root`: the one it was last
/// found on; else the only panel; else the first whose list has it.
pub fn panel_of(
    s: &crate::settings::Settings,
    server: &crate::server::ServerInfo,
) -> Option<(crate::settings::OtherPanel, Box<dyn ServerPanel>)> {
    let all = panels(s);
    let known = PANEL_OF.lock().unwrap_or_else(|e| e.into_inner()).get(&server.root).cloned();
    if let Some(p) = known.and_then(|id| all.iter().find(|p| p.id == id)) {
        return Some((p.clone(), open(p)?));
    }
    if let [p] = &all[..] {
        return Some((p.clone(), open(p)?));
    }
    for p in &all {
        let Some(panel) = open(p) else { continue };
        let Ok(list) = panel.servers() else { continue };
        if match_server(&list, server).is_some() {
            remember(&server.root, &p.id);
            return Some((p.clone(), panel));
        }
    }
    None
}

/// `url` with a scheme and no trailing slash.
pub fn base_url(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{url}")
    }
}

fn agent_config() -> ureq::config::Config {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
}

/// An HTTP client for a panel: short timeouts, HTTP errors as replies (the
/// panels explain them in JSON), and its certificate checked by `tls`.
pub(crate) fn agent(tls: &PanelTls) -> ureq::Agent {
    match &tls.0 {
        None => agent_config().into(),
        Some(c) => crate::tls::pinned_agent(agent_config(), c.clone()),
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The panel's server for one of Hopper's servers: the same folder name
/// (the panel sees the rig's own drive, Hopper a mapped one); else the one
/// panel server on its game port (Crafty keeps servers in id-named folders,
/// often junctions to the real ones); else the same name.
pub fn match_server<'a>(
    servers: &'a [PanelServer],
    server: &crate::server::ServerInfo,
) -> Option<&'a PanelServer> {
    let folder = server.root.file_name()?.to_string_lossy().to_lowercase();
    let port = server.port();
    let last = |p: &str| {
        p.trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_lowercase()
    };
    let on_port: Vec<&PanelServer> = servers.iter().filter(|s| s.port == port).collect();
    servers
        .iter()
        .find(|s| last(&s.path) == folder)
        .or(match on_port[..] {
            [one] if port != 0 => Some(one),
            _ => None,
        })
        .or_else(|| {
            servers
                .iter()
                .find(|s| s.name.trim().to_lowercase() == folder)
        })
}

// ---- the API key, kept in Credential Manager --------------------------------

/// Where earlier builds kept the key, moved into Credential Manager once.
fn old_token_path() -> Option<PathBuf> {
    crate::paths::dirs().map(|d| d.data_dir().join("panel-token"))
}

/// The panel's API key, when one is saved (HOPPER_PANEL_TOKEN wins).
pub fn token() -> Option<String> {
    if let Some(t) = env("HOPPER_PANEL_TOKEN") {
        return Some(t);
    }
    if let Some(t) = crate::secrets::get(crate::secrets::PANEL_KEY) {
        return Some(t);
    }
    let path = old_token_path()?;
    let t = std::fs::read_to_string(&path).ok()?.trim().to_string();
    if t.is_empty() {
        return None;
    }
    if crate::secrets::set(crate::secrets::PANEL_KEY, &t).is_ok() {
        let _ = std::fs::remove_file(path);
    }
    Some(t)
}

/// Saves the API key (empty removes it).
pub fn set_token(token: &str) -> anyhow::Result<()> {
    crate::secrets::set(crate::secrets::PANEL_KEY, token)
}

/// The API key of panel `id` ("" is the first; see [`token`]).
pub fn token_for(id: &str) -> Option<String> {
    if id.is_empty() {
        return token();
    }
    crate::secrets::get(&crate::secrets::panel_key(id))
}

/// Saves panel `id`'s API key (empty removes it).
pub fn set_token_for(id: &str, token: &str) -> anyhow::Result<()> {
    crate::secrets::set(&crate::secrets::panel_key(id), token)
}

/// The token from pairing with a Hopper Server, kept apart from other
/// panels' API keys (HOPPER_PANEL_TOKEN wins, for tests).
pub fn hopperd_token() -> Option<String> {
    env("HOPPER_PANEL_TOKEN").or_else(|| crate::secrets::get(crate::secrets::HOPPERD_KEY))
}

pub fn set_hopperd_token(token: &str) -> anyhow::Result<()> {
    crate::secrets::set(crate::secrets::HOPPERD_KEY, token)
}

/// The token of paired panel `id` ("" is the first; HOPPER_PANEL_TOKEN wins
/// for it, for tests).
pub fn hopperd_token_for(id: &str) -> Option<String> {
    if id.is_empty() {
        return hopperd_token();
    }
    crate::secrets::get(&crate::secrets::hopperd_key(id))
}

pub fn set_hopperd_token_for(id: &str, token: &str) -> anyhow::Result<()> {
    crate::secrets::set(&crate::secrets::hopperd_key(id), token)
}

/// The panel that runs `server`: its Hopper Server when it's on one, else
/// the panel it was found on ([`panel_of`]).
pub fn for_server(s: &crate::settings::Settings, server: &crate::server::ServerInfo) -> Option<Box<dyn ServerPanel>> {
    match &server.remote {
        Some(r) => Some(Box::new(HopperServer::from_client(crate::hopperd::Client::for_remote(r).ok()?))),
        None => panel_of(s, server).map(|(_, p)| p),
    }
}

// ---- Crafty Controller 4 ---------------------------------------------------

/// Crafty Controller 4's API (v2), with an API key from Crafty's user
/// settings (API Keys).
pub struct Crafty {
    base: String,
    token: String,
    agent: ureq::Agent,
}

impl Crafty {
    /// `tls`: how to check its certificate (Crafty makes its own, which no
    /// authority signs).
    pub fn new(url: &str, token: &str, tls: PanelTls) -> Self {
        Crafty {
            base: base_url(url),
            token: token.to_string(),
            agent: agent(&tls),
        }
    }

    fn call(&self, method: &str, path: &str, body: Option<&str>) -> anyhow::Result<Value> {
        let url = format!("{}/api/v2{path}", self.base);
        let auth = format!("Bearer {}", self.token);
        let resp = match (method, body) {
            ("GET", _) => self.agent.get(&url).header("Authorization", &auth).call(),
            (_, Some(b)) => self
                .agent
                .post(&url)
                .header("Authorization", &auth)
                .content_type("text/plain")
                .send(b),
            (_, None) => self
                .agent
                .post(&url)
                .header("Authorization", &auth)
                .send_empty(),
        };
        let mut resp = resp.with_context(|| format!("Crafty at {}", self.base))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        unwrap(status, &text)
    }

    fn call_json(&self, path: &str, body: &str) -> anyhow::Result<Value> {
        self.send_json("POST", path, body)
    }

    fn send_json(&self, method: &str, path: &str, body: &str) -> anyhow::Result<Value> {
        let url = format!("{}/api/v2{path}", self.base);
        let req = match method {
            "PATCH" => self.agent.patch(&url),
            _ => self.agent.post(&url),
        };
        let mut resp = req
            .header("Authorization", &format!("Bearer {}", self.token))
            .content_type("application/json")
            .send(body)
            .with_context(|| format!("Crafty at {}", self.base))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        unwrap(status, &text)
    }
}

/// Crafty's `{status, data, error, error_data}` reply, as its data or an
/// error that says what went wrong.
fn unwrap(status: u16, text: &str) -> anyhow::Result<Value> {
    let v: Value = serde_json::from_str(text)
        .with_context(|| format!("Crafty answered {status} with something that isn't JSON"))?;
    if v["status"] == "ok" && status < 400 {
        return Ok(v["data"].clone());
    }
    let error = v["error"].as_str().unwrap_or("error");
    let detail = v["error_data"].as_str().unwrap_or("");
    match (status, error) {
        (401 | 403, _) | (_, "ACCESS_DENIED") => {
            bail!("Crafty refused the API key. Make a new one in Crafty (your user → API Keys).")
        }
        (_, "NOT_AUTHORIZED") => {
            bail!("The API key can't do that on this server. Give it the Commands permission in Crafty.")
        }
        (_, "SERVER_NOT_RUNNING") => bail!("The server isn't running."),
        _ if detail.is_empty() => bail!("Crafty: {error} ({status})"),
        _ => bail!("Crafty: {error}: {detail}"),
    }
}

fn parse_servers(data: &Value) -> Vec<PanelServer> {
    data.as_array()
        .into_iter()
        .flatten()
        .map(|s| PanelServer {
            id: match &s["server_id"] {
                Value::String(x) => x.clone(),
                other => other.to_string(),
            },
            name: s["server_name"].as_str().unwrap_or("").to_string(),
            path: s["path"].as_str().unwrap_or("").to_string(),
            port: s["server_port"].as_u64().unwrap_or(0) as u16,
        })
        .collect()
}

/// Crafty sends memory as "4.1GB" or, on newer versions, as plain bytes
/// ("17668972544.0"); bytes read as "16.5 GB".
fn memory(raw: &str) -> String {
    match raw.trim().parse::<f64>() {
        Ok(b) if b >= 1024.0 => crate::instance_ops::human_bytes(b as u64),
        _ => raw.to_string(),
    }
}

fn parse_stats(d: &Value) -> PanelStats {
    let num = |k: &str| match &d[k] {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim_end_matches('%').parse().unwrap_or(0.0),
        _ => 0.0,
    };
    let text = |k: &str| match &d[k] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    // Players come as a JSON list, or as that list in a string.
    let players = match &d["players"] {
        Value::Array(a) => a.iter().filter_map(|p| p.as_str().map(String::from)).collect(),
        Value::String(s) => serde_json::from_str::<Vec<String>>(&s.replace('\'', "\""))
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    PanelStats {
        running: d["running"].as_bool().unwrap_or(false),
        crashed: d["crashed"].as_bool().unwrap_or(false),
        starting: d["waiting_start"].as_bool().unwrap_or(false),
        updating: d["updating"].as_bool().unwrap_or(false),
        cpu: num("cpu") as f32,
        mem: memory(&text("mem")),
        mem_percent: num("mem_percent") as f32,
        online: num("online") as u32,
        max: num("max") as u32,
        players,
        version: text("version"),
        world_size: text("world_size"),
        started: text("started"),
        ..Default::default()
    }
}

fn parse_backup_sets(data: &Value) -> Vec<BackupSet> {
    let text = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    data.as_array()
        .into_iter()
        .flatten()
        .map(|b| BackupSet {
            id: text(&b["backup_id"]),
            name: Some(text(&b["backup_name"]))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Backup".into()),
            files: Vec::new(),
        })
        .filter(|b| !b.id.is_empty())
        .collect()
}

/// Backup file paths as just their names, newest (by name, which Crafty
/// stamps with the date) first.
fn backup_files(data: &Value) -> Vec<String> {
    let mut files: Vec<String> = data["backups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str())
        .map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_string())
        .collect();
    files.sort();
    files.reverse();
    files
}

/// The fields of a Crafty server record to change so it starts NeoForge
/// `version`: its execution command and executable, where they name
/// another NeoForge.
fn crafty_neoforge_patch(d: &Value, version: &str) -> serde_json::Map<String, Value> {
    let mut patch = serde_json::Map::new();
    for key in ["execution_command", "executable"] {
        let Some(text) = d[key].as_str() else { continue };
        if let Some(old) = crate::server_update::version_in(text)
            && old != version
        {
            let new = crate::server_update::swap_neoforge(text, &old, version);
            patch.insert(key.into(), Value::String(new));
        }
    }
    patch
}

/// Crafty's log lines, which it escapes for its web page (&quot; and so on).
fn log_lines(data: &Value) -> Vec<String> {
    data.as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l.as_str().map(unescape_html))
        .collect()
}

/// A Crafty server record's run settings.
fn parse_options(d: &Value) -> PanelOptions {
    let num = |k: &str| match &d[k] {
        Value::Number(n) => n.as_u64().unwrap_or(0) as u32,
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    };
    PanelOptions {
        crash_detection: d["crash_detection"].as_bool().unwrap_or(false),
        auto_start: d["auto_start"].as_bool().unwrap_or(false),
        auto_start_delay: num("auto_start_delay"),
        stop_command: d["stop_command"].as_str().unwrap_or("stop").to_string(),
        logs_delete_after: num("logs_delete_after"),
        execution_command: d["execution_command"].as_str().unwrap_or_default().to_string(),
    }
}

/// The fields of a Crafty server record that changed from `old` to `new`.
fn options_patch(old: &PanelOptions, new: &PanelOptions) -> serde_json::Map<String, Value> {
    let mut p = serde_json::Map::new();
    if old.crash_detection != new.crash_detection {
        p.insert("crash_detection".into(), new.crash_detection.into());
    }
    if old.auto_start != new.auto_start {
        p.insert("auto_start".into(), new.auto_start.into());
    }
    if old.auto_start_delay != new.auto_start_delay {
        p.insert("auto_start_delay".into(), new.auto_start_delay.into());
    }
    if old.stop_command != new.stop_command {
        p.insert("stop_command".into(), new.stop_command.trim().into());
    }
    if old.logs_delete_after != new.logs_delete_after {
        p.insert("logs_delete_after".into(), new.logs_delete_after.into());
    }
    p
}

/// Undoes HTML escaping: `&quot;`, `&amp;`, `&lt;`, `&gt;`, `&#39;`, `&#x27;`
/// and other numeric references. Anything else stays as it is.
fn unescape_html(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..].find(';').map(|e| e + 1).filter(|&e| e <= 10);
        let decoded = end.and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "quot" => Some('"'),
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => {
                    let n = name.strip_prefix('#')?;
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(code)
                }
            }?;
            Some((c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn crafty_action(a: PanelAction) -> &'static str {
    match a {
        PanelAction::Start => "start_server",
        PanelAction::Stop => "stop_server",
        PanelAction::Restart => "restart_server",
        PanelAction::Kill => "kill_server",
        PanelAction::Backup => "backup_server",
    }
}

impl ServerPanel for Crafty {
    fn name(&self) -> &'static str {
        "Crafty"
    }

    fn servers(&self) -> anyhow::Result<Vec<PanelServer>> {
        Ok(parse_servers(&self.call("GET", "/servers", None)?))
    }

    fn stats(&self, id: &str) -> anyhow::Result<PanelStats> {
        Ok(parse_stats(&self.call("GET", &format!("/servers/{id}/stats"), None)?))
    }

    fn act(&self, id: &str, action: PanelAction) -> anyhow::Result<()> {
        let path = format!("/servers/{id}/action/{}", crafty_action(action));
        self.call("POST", &path, None).map(|_| ())
    }

    fn console(&self, id: &str) -> anyhow::Result<Vec<String>> {
        Ok(log_lines(&self.call("GET", &format!("/servers/{id}/logs"), None)?))
    }

    fn has_log_file(&self) -> bool {
        true
    }

    fn log_file(&self, id: &str) -> anyhow::Result<Vec<String>> {
        Ok(log_lines(&self.call("GET", &format!("/servers/{id}/logs?file=true"), None)?))
    }

    fn options(&self, id: &str) -> anyhow::Result<Option<PanelOptions>> {
        Ok(Some(parse_options(&self.call("GET", &format!("/servers/{id}"), None)?)))
    }

    fn set_options(&self, id: &str, old: &PanelOptions, new: &PanelOptions) -> anyhow::Result<()> {
        let patch = options_patch(old, new);
        if patch.is_empty() {
            return Ok(());
        }
        let body = Value::Object(patch).to_string();
        self.send_json("PATCH", &format!("/servers/{id}"), &body)
            .map(|_| ())
            .map_err(|e| {
                if e.to_string().contains("Commands permission") {
                    anyhow::anyhow!("the API key needs the Config permission on this server")
                } else {
                    e
                }
            })
    }

    fn command(&self, id: &str, line: &str) -> anyhow::Result<()> {
        let line = line.trim().trim_start_matches('/');
        if line.is_empty() {
            return Ok(());
        }
        self.call("POST", &format!("/servers/{id}/stdin"), Some(line))
            .map(|_| ())
    }

    fn backups(&self, id: &str) -> anyhow::Result<Vec<BackupSet>> {
        let mut sets = parse_backup_sets(&self.call("GET", &format!("/servers/{id}/backups"), None)?);
        for set in &mut sets {
            let files = self.call("GET", &format!("/servers/{id}/backups/backup/{}/files", set.id), None);
            set.files = files.map(|f| backup_files(&f)).unwrap_or_default();
        }
        Ok(sets)
    }

    fn backup_now(&self, id: &str, set: &str) -> anyhow::Result<()> {
        self.call("POST", &format!("/servers/{id}/action/backup_server/{set}"), None)
            .map(|_| ())
    }

    /// Crafty starts a server with its own Server Execution Command (and
    /// keeps the loader jar as its executable), not run.bat.
    fn use_neoforge(&self, id: &str, version: &str) -> anyhow::Result<Option<String>> {
        let d = self.call("GET", &format!("/servers/{id}"), None)?;
        let patch = crafty_neoforge_patch(&d, version);
        if patch.is_empty() {
            return Ok(None);
        }
        let body = Value::Object(patch).to_string();
        self.send_json("PATCH", &format!("/servers/{id}"), &body).map_err(|e| {
            if e.to_string().contains("Commands permission") {
                anyhow::anyhow!("the API key needs the Config permission on this server")
            } else {
                e
            }
        })?;
        Ok(Some(format!("Crafty's launch command now uses NeoForge {version}")))
    }

    fn restore(&self, id: &str, set: &str, file: &str) -> anyhow::Result<()> {
        let body = serde_json::json!({ "filename": file, "inPlace": true }).to_string();
        self.call_json(&format!("/servers/{id}/backups/backup/{set}"), &body)
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn confirm_asks_even_for_an_empty_server() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = PanelAction::Restart;
        assert_eq!(r.confirm_text("TNP", Some(0), &[]), None);
        assert_eq!(PanelAction::Stop.confirm_text("TNP", Some(0), &[]).unwrap(), "Stop TNP? Nobody is online.");
        assert!(r.confirm_text("TNP", None, &[]).unwrap().contains("can't tell who is online"));
        assert_eq!(r.confirm_text("TNP", Some(1), &p(&["Steve"])).unwrap(), "Restart TNP? Steve is online.");
        assert_eq!(
            PanelAction::Stop.confirm_text("TNP", Some(2), &p(&["Steve", "Alex"])).unwrap(),
            "Stop TNP? Steve and Alex are online."
        );
        assert_eq!(
            r.confirm_text("TNP", Some(5), &p(&["a", "b", "c", "d", "e"])).unwrap(),
            "Restart TNP? a, b and 3 others are online."
        );
        // Names that don't match the count: fall back to the number.
        assert_eq!(r.confirm_text("TNP", Some(3), &p(&["a"])).unwrap(), "Restart TNP? 3 players are online.");
        assert!(PanelAction::Kill.confirm_text("TNP", Some(0), &[]).is_some());
        assert_eq!(PanelAction::Start.confirm_text("TNP", None, &[]), None);
        assert_eq!(PanelAction::Backup.confirm_text("TNP", None, &[]), None);
    }

    fn st(running: bool, starting: bool, crashed: bool) -> PanelStats {
        PanelStats { running, starting, crashed, ..Default::default() }
    }

    #[test]
    fn up_text_reads_both_kinds() {
        let up = |s: &str| PanelStats { started: s.into(), ..Default::default() }.up_text();
        assert_eq!(up("up 3h 30m"), "Up 3h 30m");
        assert_eq!(up("2026-10-12 10:00:00"), "Up since 2026-10-12 10:00:00");
        assert_eq!(up(""), "");
    }

    #[test]
    fn tps_levels_and_text() {
        let t = |tps: f32| Tps { tps, mspt: None, source: TpsSource::Rcon };
        assert_eq!(t(20.0).level(), TpsLevel::Good);
        assert_eq!(t(18.0).level(), TpsLevel::Good);
        assert_eq!(t(17.9).level(), TpsLevel::Slow);
        assert_eq!(t(15.0).level(), TpsLevel::Slow);
        assert_eq!(t(14.9).level(), TpsLevel::Bad);
        assert_eq!(t(19.94).text(), "19.9");
        assert_eq!(t(20.0).mspt_text(), None);
        assert_eq!(Tps { tps: 20.0, mspt: Some(12.44), source: TpsSource::Rcon }.mspt_text().as_deref(), Some("12.4 ms a tick"));
    }

    #[test]
    fn start_settles_when_the_process_ends() {
        use std::time::Duration;
        let now = Duration::ZERO;
        let start = PanelAction::Start;
        // Still loading: under way.
        assert!(!start.settled(&st(true, true, false), true, now));
        // Up: done.
        assert!(start.settled(&st(true, false, false), true, now));
        // Died while loading mods, exit code 0 (hopperd says stopped): done.
        assert!(start.settled(&st(false, false, false), true, now));
        // The same with a non-zero exit (crashed): done, even unseen.
        assert!(start.settled(&st(false, false, true), false, now));
        // Stopped before the panel ever showed it starting: a panel that
        // hasn't caught up yet, until the grace runs out.
        assert!(!start.settled(&st(false, false, false), false, Duration::from_secs(3)));
        assert!(start.settled(&st(false, false, false), false, START_GRACE));
    }

    #[test]
    fn other_actions_settle() {
        use std::time::Duration;
        let z = Duration::ZERO;
        assert!(!PanelAction::Stop.settled(&st(true, false, false), true, z));
        assert!(PanelAction::Stop.settled(&st(false, false, false), true, z));
        assert!(PanelAction::Kill.settled(&st(false, false, true), true, z));
        assert!(PanelAction::Restart.settled(&st(true, true, false), true, z));
    }

    fn server(root: &str, port: u16) -> crate::server::ServerInfo {
        crate::server::ServerInfo {
            name: String::new(),
            root: root.into(),
            manager: crate::server::Manager::Crafty,
            properties: [("server-port".to_string(), port.to_string())].into(),
            loader: None,
            java: None,
            max_memory: None,
            remote: None,
        }
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses Windows paths and tools")]
    fn reads_servers_and_matches_folders() {
        let list = parse_servers(&json!([
            { "server_id": "a1-b2", "server_name": "TNP", "path": "G:\\Minecraft\\packs\\TNP-LL8\\", "server_port": 25565 },
            { "server_id": "c3", "server_name": "val ", "path": "/srv/other", "server_port": 25570 },
            { "server_id": "d4", "server_name": "TNP-LL ", "path": "G:/crafty/servers/051e6fc7", "server_port": 25567 }
        ]));
        assert_eq!(list[0].id, "a1-b2");
        assert_eq!(list[0].port, 25565);
        let hit = match_server(&list, &server(r"Q:\Minecraft\packs\TNP-LL8", 1)).unwrap();
        assert_eq!(hit.id, "a1-b2");
        // Crafty's id-named folder: the game port finds it.
        assert_eq!(match_server(&list, &server(r"Q:\packs\Mine", 25567)).unwrap().id, "d4");
        // Falls back to the panel's name for the server (trimmed).
        assert_eq!(match_server(&list, &server(r"Q:\packs\Val", 1)).unwrap().id, "c3");
        assert!(match_server(&list, &server(r"Q:\packs\none", 1)).is_none());
    }

    #[test]
    fn options_read_and_patch_only_what_changed() {
        let o = parse_options(&json!({
            "crash_detection": true, "auto_start": false, "auto_start_delay": "10",
            "stop_command": "stop", "logs_delete_after": 7, "execution_command": "java -jar x.jar"
        }));
        assert!(o.crash_detection && !o.auto_start);
        assert_eq!((o.auto_start_delay, o.logs_delete_after), (10, 7));
        let mut n = o.clone();
        n.auto_start = true;
        n.stop_command = " end ".into();
        let p = options_patch(&o, &n);
        assert_eq!(p.len(), 2);
        assert_eq!(p["auto_start"], json!(true));
        assert_eq!(p["stop_command"], json!("end"));
        assert!(options_patch(&o, &o).is_empty());
    }

    #[test]
    fn console_lines_are_unescaped() {
        assert_eq!(
            unescape_html("Stuck Thread: &quot;DH-IO Thread[4]&quot; Id=1457"),
            "Stuck Thread: \"DH-IO Thread[4]\" Id=1457"
        );
        assert_eq!(unescape_html("a &lt;b&gt; &amp; c&#39;s &#x27;d&#x27;"), "a <b> & c's 'd'");
        assert_eq!(unescape_html("R&D & co &unknown; &"), "R&D & co &unknown; &");
    }

    #[test]
    fn reads_stats() {
        let s = parse_stats(&json!({
            "running": true, "crashed": false, "waiting_start": false, "updating": false,
            "cpu": 12.5, "mem": "4.1GB", "mem_percent": 25.0, "online": 2, "max": 20,
            "players": "['Alex', 'Steve']", "version": "1.21.1", "world_size": "1.2GB",
            "started": "2026-10-12 10:00:00"
        }));
        assert!(s.running);
        assert_eq!(s.state(), "Running");
        assert_eq!(s.players, vec!["Alex", "Steve"]);
        assert_eq!((s.online, s.max), (2, 20));
        assert_eq!(s.players_shown(), Some((2, 20)));
        let down = PanelStats { running: false, ..s.clone() };
        assert_eq!(down.players_shown(), None);
        assert_eq!(PanelStats { starting: true, ..s.clone() }.players_shown(), None);
        assert_eq!(PanelStats { max: 0, ..s.clone() }.players_shown(), None);
        assert_eq!(parse_stats(&json!({ "crashed": true })).state(), "Crashed");
        assert_eq!(s.mem, "4.1GB");
        assert_eq!(parse_stats(&json!({ "mem": "17668972544.0" })).mem, "16.5 GB");
        assert_eq!(parse_stats(&json!({ "mem": 17668972544.0 })).mem, "16.5 GB");
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(unwrap(200, r#"{"status":"ok","data":[1]}"#).unwrap().is_array());
        let e = unwrap(400, r#"{"status":"error","error":"NOT_AUTHORIZED"}"#).unwrap_err();
        assert!(e.to_string().contains("Commands permission"));
        let e = unwrap(200, r#"{"status":"error","error":"SERVER_NOT_RUNNING"}"#).unwrap_err();
        assert!(e.to_string().contains("isn't running"));
        let e = unwrap(403, r#"{"status":"error","error":"ACCESS_DENIED"}"#).unwrap_err();
        assert!(e.to_string().contains("API key"));
    }

    #[test]
    fn reads_backups() {
        let sets = parse_backup_sets(&json!([
            { "backup_id": "b-1", "backup_name": "Nightly" },
            { "backup_id": 7, "backup_name": "" }
        ]));
        assert_eq!(sets.len(), 2);
        assert_eq!(sets[1].id, "7");
        assert_eq!(sets[1].name, "Backup");
        let files = backup_files(&json!({ "total": 2, "backups": [
            "G:/crafty/backups/x/2026-10-01_03-00-00.zip",
            "G:\\crafty\\backups\\x\\2026-10-12_03-00-00.zip" ] }));
        assert_eq!(files, vec!["2026-10-12_03-00-00.zip", "2026-10-01_03-00-00.zip"]);
    }

    #[test]
    fn crafty_launch_follows_neoforge() {
        let d = json!({
            "executable": "libraries/net/neoforged/neoforge/21.1.230/neoforge-21.1.230-server.jar",
            "execution_command": r#""G:\jdk\bin\java.exe" @user_jvm_args.txt @libraries/net/neoforged/neoforge/21.1.256/win_args.txt nogui  %*"#,
        });
        let p = crafty_neoforge_patch(&d, "21.1.260");
        assert_eq!(p["executable"], "libraries/net/neoforged/neoforge/21.1.260/neoforge-21.1.260-server.jar");
        assert_eq!(
            p["execution_command"],
            r#""G:\jdk\bin\java.exe" @user_jvm_args.txt @libraries/net/neoforged/neoforge/21.1.260/win_args.txt nogui  %*"#
        );
        // Already right, or not NeoForge: nothing to change.
        assert!(crafty_neoforge_patch(&d, "21.1.256").get("execution_command").is_none());
        assert!(crafty_neoforge_patch(&json!({"execution_command": "java -jar fabric.jar"}), "21.1.260").is_empty());
    }

    #[test]
    fn actions_map_to_crafty() {
        assert_eq!(crafty_action(PanelAction::Kill), "kill_server");
        assert_eq!(crafty_action(PanelAction::Start), "start_server");
    }

    /// A fake panel that counts the connections it gets and drops each.
    fn counting_panel() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                h.fetch_add(1, Ordering::SeqCst);
                drop(c);
            }
        });
        (url, hits)
    }

    #[test]
    fn a_panel_turned_off_gets_no_calls() {
        use crate::settings::{HopperPanel, OtherPanel, Settings};
        use std::sync::atomic::Ordering;
        let (url, hits) = counting_panel();
        // The counter works: a client made by hand reaches it.
        let _ = crate::hopperd::Client::new(&url, "t", "").server_infos();
        // The listener counts on its own thread, so wait until the count
        // shows (and stops moving: the client may retry a dropped connection)
        // before taking it as the baseline. Resetting it to 0 instead would
        // lose a late count and fail the check at the end.
        let t0 = std::time::Instant::now();
        let mut seen = 0;
        let mut still = 0;
        while t0.elapsed() < std::time::Duration::from_secs(10) {
            let now = hits.load(Ordering::SeqCst);
            still = if now == seen && now >= 1 { still + 1 } else { 0 };
            seen = now;
            if still >= 5 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(seen >= 1, "the counting panel never saw the hand-made client");
        let baseline = seen;

        let hp = HopperPanel { id: "test-off-hd".into(), name: "vm".into(), url: url.clone(), off: true, ..Default::default() };
        let op = OtherPanel { id: "test-off-cr".into(), url: url.clone(), off: true, ..Default::default() };
        let mut s = Settings::default();
        s.hopper_panels = vec![hp.clone()];
        s.panels = vec![op.clone()];
        set_off(&s);

        assert!(crate::hopperd::Client::for_panel(&hp).is_none());
        assert!(crate::hopperd::Client::from_settings(&s).is_none());
        assert_eq!(s.hopper_panels_on().count(), 0);
        let remote = crate::hopperd::Remote { base: url.clone(), id: "a".into(), ca: String::new(), panel: hp.id.clone() };
        let e = crate::hopperd::Client::for_remote(&remote).err().unwrap();
        assert!(e.to_string().contains("turned off"), "{e}");
        assert!(open(&op).is_none());
        assert!(panels(&s).is_empty());
        assert_eq!(panels_all(&s).len(), 1, "Settings still lists it");
        assert!(from_settings(&s).is_none());
        // A copy that still says on (a server remembered before the switch)
        // is refused by the id alone.
        assert!(crate::hopperd::Client::for_panel(&HopperPanel { off: false, ..hp.clone() }).is_none());
        assert!(open(&OtherPanel { off: false, ..op.clone() }).is_none());
        // Nothing to wait on for "no call ever came": a short settle for a
        // stray connection to be counted.
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(hits.load(Ordering::SeqCst), baseline);

        // On again: nothing else to do before it can be asked.
        s.hopper_panels[0].off = false;
        s.panels[0].off = false;
        set_off(&s);
        assert!(!hopperd_off(&hp.id) && !other_off(&op.id));
        assert_eq!(s.hopper_panels_on().count(), 1);
        assert_eq!(panels(&s).len(), 1);
    }

    #[test]
    fn off_is_saved_only_when_set() {
        let on = serde_json::to_value(crate::settings::HopperPanel::default()).unwrap();
        assert!(on.get("off").is_none());
        let off = crate::settings::HopperPanel { off: true, ..Default::default() };
        let back: crate::settings::HopperPanel = serde_json::from_value(serde_json::to_value(&off).unwrap()).unwrap();
        assert!(back.off);
        let old: crate::settings::OtherPanel = serde_json::from_str(r#"{"id":"a","kind":"mcss","url":"https://rig"}"#).unwrap();
        assert!(!old.off);
    }

    /// A Crafty on 127.0.0.1 behind a certificate it made itself (as Crafty
    /// does), answering every request with an empty server list. Returns
    /// its address, its certificate's fingerprint and the Authorization
    /// headers it was sent.
    fn self_signed_crafty() -> (String, String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::sync::{Arc, Mutex};
        let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let fp = crate::tls::fingerprint(made.cert.der());
        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![made.cert.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(made.key_pair.serialize_der().into()),
            )
            .unwrap();
        let cfg = Arc::new(cfg);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}", l.local_addr().unwrap());
        let keys = Arc::new(Mutex::new(Vec::new()));
        let keys2 = keys.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (cfg, keys) = (cfg.clone(), keys2.clone());
                std::thread::spawn(move || {
                    let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                    let Ok(conn) = rustls::ServerConnection::new(cfg) else { return };
                    let mut r = BufReader::new(rustls::StreamOwned::new(conn, c));
                    let mut line = String::new();
                    let mut auth = None;
                    loop {
                        line.clear();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(v) = line.strip_prefix("authorization: ").or_else(|| line.strip_prefix("Authorization: ")) {
                            auth = Some(v.trim().to_string());
                        }
                    }
                    keys.lock().unwrap().extend(auth);
                    let body = r#"{"status":"ok","data":[]}"#;
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let s = r.get_mut();
                    let _ = s.write_all(reply.as_bytes());
                    let _ = s.flush();
                    s.conn.send_close_notify();
                    let _ = s.flush();
                });
            }
        });
        (url, fp, keys)
    }

    use crate::certpin::{self, Subject};
    use crate::settings::OtherPanel;

    fn self_signed_panel(id: &str, url: &str) -> OtherPanel {
        OtherPanel { id: id.into(), url: url.into(), self_signed: true, ..Default::default() }
    }

    #[test]
    fn fingerprints_compare_however_written() {
        let fp = crate::tls::fingerprint(b"cert");
        assert_eq!(fp.len(), 32 * 3 - 1);
        assert!(fp.chars().all(|c| c == ':' || c.is_ascii_digit() || c.is_ascii_uppercase()));
        assert!(crate::tls::same_fingerprint(&fp, &fp.to_lowercase().replace(':', "")));
        assert!(crate::tls::same_fingerprint(&fp, &format!(" SHA256:{} ", fp.replace(':', " "))));
        assert!(!crate::tls::same_fingerprint(&fp, &crate::tls::fingerprint(b"other")));
        assert!(!crate::tls::same_fingerprint("", ""));
    }

    #[test]
    fn a_new_self_signed_panel_sends_no_key_until_its_certificate_is_trusted() {
        let (url, fp, keys) = self_signed_crafty();
        let mut p = OtherPanel { cert_ask: true, ..self_signed_panel("t-cert-ask", &url) };
        let e = Crafty::new(&url, "secret", PanelTls::of(&p)).servers().unwrap_err();
        assert!(format!("{e:#}").contains("Trust the panel's certificate first"), "{e:#}");
        // The form's look at the certificate sends nothing either.
        assert_eq!(probe_cert(&url).unwrap().as_deref(), Some(fp.as_str()));
        std::thread::sleep(Duration::from_millis(100));
        assert!(keys.lock().unwrap().is_empty(), "no request reached the panel");
        // Trusted: it connects.
        p.cert_pin = fp.clone();
        p.cert_ask = false;
        assert!(Crafty::new(&url, "secret", PanelTls::of(&p)).servers().unwrap().is_empty());
        assert_eq!(*keys.lock().unwrap(), vec!["Bearer secret".to_string()]);
        assert!(certpin::cert_changed(Subject::Panel, &p.id).is_none());
        assert!(certpin::take_learned_of(Subject::Panel, |i| i == p.id).is_empty(), "a trusted pin isn't learned");
    }

    #[test]
    fn a_pinned_panel_with_a_new_certificate_is_refused() {
        let (url, fp, keys) = self_signed_crafty();
        let was = crate::tls::fingerprint(b"the certificate it had");
        let p = OtherPanel { cert_pin: was.clone(), ..self_signed_panel("t-cert-changed", &url) };
        let e = Crafty::new(&url, "secret", PanelTls::of(&p)).servers().unwrap_err();
        let e = format!("{e:#}");
        assert!(e.contains("certificate changed") && e.contains(&fp) && e.contains(&was), "{e}");
        assert_eq!(certpin::cert_changed(Subject::Panel, &p.id), Some((was, fp.clone())));
        assert!(keys.lock().unwrap().is_empty(), "the key wasn't sent");
        // Trusting the new one works and clears the warning.
        let p = OtherPanel { cert_pin: fp.to_lowercase(), ..p };
        assert!(Crafty::new(&url, "secret", PanelTls::of(&p)).servers().is_ok());
        assert!(certpin::cert_changed(Subject::Panel, &p.id).is_none());
    }

    #[test]
    fn a_panel_saved_before_pinning_pins_on_its_next_connect() {
        let (url, fp, keys) = self_signed_crafty();
        // As read from settings.json of an older build: no pin, not asking.
        let p: OtherPanel = serde_json::from_value(serde_json::json!({"id": "t-cert-old", "kind": "crafty", "url": url, "self_signed": true})).unwrap();
        assert!(p.cert_pin.is_empty() && !p.cert_ask);
        assert!(Crafty::new(&url, "secret", PanelTls::of(&p)).servers().is_ok(), "a working setup keeps working");
        assert_eq!(keys.lock().unwrap().len(), 1);
        assert_eq!(certpin::take_learned_of(Subject::Panel, |i| i == p.id), vec![(p.id.clone(), Some(fp.clone()))]);
        assert!(certpin::take_learned_of(Subject::Panel, |i| i == p.id).is_empty(), "told once");
        // From then on, even before the settings are saved, only that one.
        let (url2, fp2, keys2) = self_signed_crafty();
        let e = Crafty::new(&url2, "secret", PanelTls::of(&OtherPanel { url: url2.clone(), ..p.clone() })).servers().unwrap_err();
        assert!(format!("{e:#}").contains("certificate changed"), "{e:#}");
        assert_eq!(certpin::cert_changed(Subject::Panel, &p.id), Some((fp.clone(), fp2)));
        assert!(keys2.lock().unwrap().is_empty());
        assert!(Crafty::new(&url, "secret", PanelTls::of(&p)).servers().is_ok());
        certpin::forget(Subject::Panel, &p.id);
        assert!(certpin::cert_changed(Subject::Panel, &p.id).is_none());
    }

    #[test]
    fn an_old_panel_with_a_real_certificate_stops_learning() {
        let (id, fp) = ("t-cert-vouched", crate::tls::fingerprint(b"self-made"));
        assert!(certpin::check(Subject::Panel, id, "", false, &crate::tls::fingerprint(b"lets-encrypt"), true).is_ok());
        assert_eq!(certpin::take_learned_of(Subject::Panel, |i| i == id), vec![(id.to_string(), None)], "saved as asking, nothing to tell");
        // A self-made certificate later isn't picked up quietly.
        let e = certpin::check(Subject::Panel, id, "", false, &fp, false).unwrap_err();
        assert!(e.contains("Trust the panel's certificate first"), "{e}");
        certpin::forget(Subject::Panel, id);
    }

    #[test]
    fn a_panel_not_marked_self_signed_keeps_the_usual_check() {
        let (url, _, keys) = self_signed_crafty();
        let p = OtherPanel { self_signed: false, ..self_signed_panel("t-cert-web", &url) };
        assert!(Crafty::new(&url, "secret", PanelTls::of(&p)).servers().is_err());
        assert!(keys.lock().unwrap().is_empty());
        assert!(certpin::take_learned_of(Subject::Panel, |i| i == p.id).is_empty());
        // Plain http has no certificate to trust.
        let (plain, _) = counting_panel();
        assert!(probe_cert(&plain).is_err() || probe_cert(&plain).unwrap().is_none());
    }

    #[test]
    fn pin_fields_are_saved_only_when_set() {
        let v = serde_json::to_value(OtherPanel::default()).unwrap();
        assert!(v.get("cert_pin").is_none() && v.get("cert_ask").is_none());
        let p = OtherPanel { cert_pin: "AB".into(), cert_ask: true, ..Default::default() };
        let back: OtherPanel = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!((back.cert_pin.as_str(), back.cert_ask), ("AB", true));
    }
}
