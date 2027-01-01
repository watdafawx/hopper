//! A server's Settings tab, on a Hopper Server or on this PC, like the
//! panel's: a section list on the left (with "Find a setting"), one page of
//! settings on the right. server.properties fields, memory and the Java
//! arguments, and the address players join by wait in one save bar; start
//! files are edited in place. What only a Hopper Server does (addresses,
//! sleep, copies) shows only there; what only a server Hopper hosts or
//! Crafty and MCSS have (which Java, the panel's options), only for those.

use super::motd_editor::{MotdChanged, MotdEditor};
use super::version::{VersionEvent, VersionPage};
use super::{Load, Target};
use crate::java_form::JavaForm;
use crate::store::Store;
use crate::widgets;
use crate::widgets::Clickable as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use crate::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::configedit::secret_key;
use hopper::hopperd::PanelApi;
use hopper::hosting::jvm::ARGS_FILE;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;

/// The pages: id, label, icon, and groups of server.properties keys on
/// each (a heading, keys). Same order and keys as the panel's Settings.
const PAGES: &[(&str, &str, IconName, &[(&str, &[&str])])] = &[
    (
        "general",
        "General",
        IconName::SlidersHorizontal,
        &[("Server list", &["motd"]), ("Game", &["difficulty", "gamemode", "hardcore", "pvp", "enable-command-block"])],
    ),
    ("version", "Version", IconName::ArrowRightLeft, &[]),
    (
        "players",
        "Players & access",
        IconName::Users,
        &[("Players", &["max-players", "spawn-protection", "allow-flight"]), ("Who can join", &["online-mode", "white-list"])],
    ),
    ("world", "World", IconName::Map, &[("World", &["level-name", "level-seed"]), ("Performance", &["view-distance", "simulation-distance"])]),
    ("network", "Network & address", IconName::Globe, &[("Network", &["server-port"])]),
    ("java", "Memory & Java", IconName::MemoryStick, &[]),
    ("all", "All properties", IconName::ListTree, &[]),
];

const UNITS: &[(&str, &str)] =
    &[("view-distance", "chunks"), ("simulation-distance", "chunks"), ("spawn-protection", "blocks"), ("max-players", "players")];

/// Words that find a page by what's on it besides server.properties keys,
/// and what its button in the results says. As the panel's Settings.
const PAGE_WORDS: &[(&str, &str, &str)] = &[
    ("general", "sleep wake idle asleep clone copy template duplicate remove delete", "Sleep, clone, save as template, remove"),
    ("version", "version minecraft loader neoforge forge fabric quilt paper purpur upgrade downgrade update", "Change Minecraft or loader version"),
    (
        "java",
        "java memory ram xmx xms gc garbage aikar zgc generator start files run.bat start.bat user_jvm_args flags jvm args arguments script command",
        "Memory, Java arguments, generator and start files",
    ),
];

/// The pages (index in [`PAGES`], hint) a search `q` (lower case) finds.
/// `local`: a server on this PC, whose General has no sleep or copies.
fn page_hits(q: &str, local: bool) -> Vec<(usize, &'static str)> {
    PAGE_WORDS
        .iter()
        .filter(|(id, ..)| !(local && *id == "general"))
        .filter(|(_, words, _)| words.split(' ').any(|w| w.starts_with(q)))
        .filter_map(|(id, _, hint)| Some((PAGES.iter().position(|p| p.0 == *id)?, *hint)))
        .collect()
}

// ---- what the panel sends ----------------------------------------------------

#[derive(Clone)]
enum Kind {
    Bool,
    Int,
    Enum(Vec<String>),
    Text,
}

/// A server.properties key Hopper knows (from `GET .../properties` specs).
#[derive(Clone)]
struct Spec {
    key: String,
    label: String,
    kind: Kind,
    description: String,
    default: String,
}

/// `GET .../jvm`.
#[derive(Clone)]
struct Jvm {
    memory_mb: Option<u32>,
    /// -Xms in user_jvm_args.txt (panels before 0.13.16 don't say).
    xms_mb: Option<u32>,
    /// The Java the panel's generator writes for (major, GraalVM, Oracle).
    target: hopper::jvm_args::Target,
    flags: Vec<String>,
    java: Option<String>,
    java_major: Option<u64>,
    host_mb: u64,
    files: Vec<String>,
    /// How the server starts (panels before 0.13.17 don't say).
    start: Option<Start>,
}

/// `start` in `GET .../jvm`: the start script's own line, and whether it
/// reads user_jvm_args.txt (then the flags live only there).
#[derive(Clone)]
struct Start {
    script: Option<String>,
    line: String,
    reads_args_file: bool,
}

/// `GET .../address`.
#[derive(Clone)]
struct Addr {
    addresses: Vec<String>,
    sleep: u32,
    port: u64,
    router_port: u64,
    /// The wake settings as saved (see [`Wake`]); None from a Hopper
    /// Server too old to have them.
    wake: Option<Wake>,
    default_message: String,
    /// "about 2 min", for the preview.
    estimate: String,
    /// (who, unix secs, why) of a wake that didn't come up.
    failed: Option<(String, i64, String)>,
    /// (who, unix secs) of the last wake.
    last_wake: Option<(String, i64)>,
}

/// Whether, by whom and how a sleeping server wakes on join.
#[derive(Clone, PartialEq)]
struct Wake {
    on: bool,
    /// "anyone", "whitelist" or "ops".
    who: String,
    retry: u32,
    message: String,
    /// "lobby" or "kick".
    starting: String,
    /// What Forge / NeoForge players get while it starts: "kick" or "wait".
    modded: String,
}

const WAKE_WHO: [(&str, &str); 3] = [("anyone", "Anyone"), ("whitelist", "Whitelist"), ("ops", "Ops")];
const WAKE_STARTING: [(&str, &str); 2] = [("lobby", "Lobby island"), ("kick", "Kick with rejoin message")];
const WAKE_MODDED: [(&str, &str); 2] = [("kick", "Join again message"), ("wait", "Wait (experimental)")];
const WAKE_RETRY: [(u32, &str); 4] = [(0, "Don't retry"), (2, "2 min"), (10, "10 min"), (30, "30 min")];

/// [`widgets::caption`] for a whole sentence: it wraps, where the one-line
/// caption cut it off in a narrow window.
fn sentence(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
}

/// "just now", "4 min ago", "2 h ago", "3 days ago".
fn since(at: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let s = (now - at).max(0);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86400 => format!("{} h ago", s / 3600),
        _ => format!("{} day{} ago", s / 86400, if s / 86400 == 1 { "" } else { "s" }),
    }
}

/// `GET /router`.
#[derive(Clone)]
struct Router {
    enabled: bool,
    domain: String,
    port: u64,
    listening: Option<u64>,
    error: Option<String>,
}

#[derive(Clone)]
struct Data {
    specs: Vec<Spec>,
    /// What the form started with: the file's values, else the defaults.
    orig: BTreeMap<String, String>,
    /// Keys the relay through a VPS sets, and why they can't be changed.
    locked: BTreeMap<String, String>,
    jvm: Option<Jvm>,
    addr: Option<Addr>,
    router: Option<Router>,
    /// stopped, starting, running, stopping, crashed.
    state: String,
    /// The message's variables and their values now (panels before 0.19 don't say).
    motd_vars: BTreeMap<String, String>,
    name: String,
    /// "2/20" for the message preview.
    players: String,
    /// What a server on this PC runs, for ranking the Javas here.
    minecraft: Option<String>,
}

impl Data {
    fn spec(&self, k: &str) -> Option<&Spec> {
        self.specs.iter().find(|s| s.key == k)
    }
}

pub(super) fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// An object's string values by key.
fn strings(v: &Value) -> BTreeMap<String, String> {
    v.as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect())
        .unwrap_or_default()
}

/// Keys among `keys` whose value in the file (`now`) differs from what the
/// form read (`orig`): someone else saved them meanwhile.
fn clashes(keys: &[String], now: &BTreeMap<String, String>, orig: &BTreeMap<String, String>) -> Vec<String> {
    keys.iter().filter(|k| now.get(*k).is_some_and(|v| v != orig.get(*k).map_or("", String::as_str))).cloned().collect()
}

/// The panel page's words for [`clashes`].
fn clash_text(clash: &[String]) -> String {
    let (more, theirs) = (if clash.len() > 3 { "…" } else { "" }, if clash.len() == 1 { ("", "it") } else { ("s", "them") });
    format!(
        "{}{more} changed in server.properties since you opened Settings. Saving puts your value{} in place of {}.",
        clash[..clash.len().min(3)].join(", "),
        theirs.0,
        theirs.1
    )
}

/// The panel's port check for `port` on server `id`, leaving out the server
/// itself. One on a node behind the panel is asked about on that node, by
/// the id it has there.
fn port_check_path(id: &str, port: u16) -> String {
    let node = hopper::hopperd::node_of(id);
    let own = node.map_or(id, |n| &id[n.len() + 1..]);
    let node = node.map(|n| format!("&node={}", super::q(n))).unwrap_or_default();
    format!("/servers/port-check?port={port}&skip={}{node}", super::q(own))
}

fn parse_specs(v: &Value) -> Vec<Spec> {
    v["specs"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let key = x["key"].as_str()?.to_string();
                    let kind = match x["kind"].as_str().unwrap_or_default() {
                        "bool" => Kind::Bool,
                        "int" => Kind::Int,
                        "enum" => Kind::Enum(
                            x["options"]
                                .as_array()
                                .map(|o| o.iter().filter_map(|o| o.as_str().map(String::from)).collect())
                                .unwrap_or_default(),
                        ),
                        _ => Kind::Text,
                    };
                    Some(Spec {
                        label: x["label"].as_str().unwrap_or(&key).to_string(),
                        description: s(x, "description"),
                        default: s(x, "default"),
                        key,
                        kind,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_jvm(v: &Value) -> Jvm {
    Jvm {
        memory_mb: v["memory_mb"].as_u64().map(|m| m as u32),
        xms_mb: v["xms_mb"].as_u64().map(|m| m as u32),
        target: hopper::jvm_args::Target {
            major: v["target"]["major"].as_u64().or(v["java_major"].as_u64()).map(|m| m as u32),
            graalvm: v["target"]["graalvm"].as_bool().unwrap_or(false),
            oracle: v["target"]["oracle"].as_bool().unwrap_or(false),
        },
        flags: v["flags"].as_array().map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect()).unwrap_or_default(),
        java: v["java"].as_str().map(String::from),
        java_major: v["java_major"].as_u64(),
        host_mb: v["host_memory_mb"].as_u64().unwrap_or(0),
        files: v["files"].as_array().map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect()).unwrap_or_default(),
        start: v["start"]["line"].as_str().map(|line| Start {
            script: v["start"]["script"].as_str().map(String::from),
            line: line.to_string(),
            reads_args_file: v["start"]["reads_args_file"].as_bool().unwrap_or(false),
        }),
    }
}

fn parse_addr(v: &Value) -> Addr {
    Addr {
        addresses: v["addresses"].as_array().map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect()).unwrap_or_default(),
        sleep: v["sleep_after_minutes"].as_u64().unwrap_or(0) as u32,
        port: v["port"].as_u64().unwrap_or(0),
        router_port: v["router_port"].as_u64().unwrap_or(0),
        wake: v["wake_on_join"].as_bool().map(|on| Wake {
            on,
            who: v["wake_who"].as_str().unwrap_or("anyone").to_string(),
            retry: v["retry_after_minutes"].as_u64().unwrap_or(0) as u32,
            message: s(v, "sleep_message"),
            starting: v["while_starting"].as_str().unwrap_or("lobby").to_string(),
            modded: v["modded_players"].as_str().unwrap_or("kick").to_string(),
        }),
        default_message: s(v, "default_sleep_message"),
        estimate: s(v, "wake_estimate"),
        failed: v["wake_failed"]["at"].as_i64().map(|at| (s(&v["wake_failed"], "by"), at, s(&v["wake_failed"], "why"))),
        last_wake: v["last_wake"]["at"].as_i64().map(|at| (s(&v["last_wake"], "by"), at)),
    }
}

fn parse_router(v: &Value) -> Router {
    let c = &v["config"];
    Router {
        enabled: c["enabled"].as_bool().unwrap_or(false),
        domain: s(c, "domain"),
        port: c["port"].as_u64().unwrap_or(0),
        listening: v["status"]["listening"].as_u64(),
        error: v["status"]["error"].as_str().map(String::from),
    }
}

/// "4 GB", "1.5 GB", "512 MB".
fn gb(mb: u64) -> String {
    if mb >= 1024 {
        if mb % 1024 == 0 { format!("{} GB", mb / 1024) } else { format!("{:.1} GB", mb as f64 / 1024.0) }
    } else {
        format!("{mb} MB")
    }
}

/// A start file open for editing.
struct Editor {
    path: String,
    area: Option<Entity<TextareaState>>,
    modified: Option<u64>,
    error: Option<String>,
    /// It changed on the panel since it was opened: the next save overwrites.
    force: bool,
    saving: bool,
}

pub enum SettingsEvent {
    /// The Version page's "Start and watch".
    StartAndWatch,
    /// A mod's page, beside the tab.
    Peek(u64),
}

impl EventEmitter<SettingsEvent> for SettingsTab {}

/// What runs after [`SettingsTab::save_then`], with whether it saved.
pub type Saved = Rc<dyn Fn(bool, &mut Window, &mut App)>;

pub struct SettingsTab {
    store: Entity<Store>,
    target: Option<Target>,
    /// The Servers page's controls, for the options Crafty and MCSS keep.
    control: Entity<crate::server_control::ServerControl>,
    /// Whether the server runs, as the Servers page knows it (None: ask
    /// what the last load said).
    running: Option<bool>,
    /// The Version page.
    version: Option<Entity<VersionPage>>,
    /// Bumped on every load, so a late answer for an old one is dropped.
    ticket: u64,
    data: Load<Data>,
    page: usize,
    search: Entity<InputState>,
    /// The form's values, by key.
    values: BTreeMap<String, String>,
    /// Text and number fields, by key.
    inputs: HashMap<String, Entity<InputState>>,
    /// The server list message's editor (it has two lines and a preview).
    motd: Option<Entity<MotdEditor>>,
    /// The server's `server-icon.png` on this PC, for the message's preview.
    icon: Option<PathBuf>,
    /// Start, as the Version page offers it.
    start: Option<Option<String>>,
    /// Memory and the Java arguments, as an instance has them.
    java_form: Option<Entity<JavaForm>>,
    /// What the form started with: -Xmx and the arguments line (memory first).
    xmx_orig: u32,
    args_orig: String,
    /// Another Java picked for a server Hopper hosts here.
    java: Option<PathBuf>,
    addr_inputs: Vec<Entity<InputState>>,
    sleep_on: bool,
    sleep_min: Entity<InputState>,
    wake_on: bool,
    wake_who: String,
    wake_retry: u32,
    wake_starting: String,
    wake_modded: String,
    sleep_msg: Entity<InputState>,
    /// DNS check results by address: (points here, note).
    dns: Option<HashMap<String, (bool, String)>>,
    checking: bool,
    /// What the panel says about the new port typed (what clashes, a free
    /// one), and the check it's from: a late answer for an old one is dropped.
    port_clash: Option<(String, Option<u16>)>,
    port_ticket: u64,
    editor: Option<Editor>,
    saving: bool,
    error: Option<String>,
    form_subs: Vec<Subscription>,
    _subs: Vec<Subscription>,
}

impl SettingsTab {
    pub fn new(store: Entity<Store>, control: Entity<crate::server_control::ServerControl>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a setting"));
        let sleep_min = cx.new(|cx| InputState::new(window, cx).placeholder("15"));
        let sleep_msg = cx.new(|cx| InputState::new(window, cx));
        let notify = |_: &mut Self, _: Entity<InputState>, e: &InputEvent, cx: &mut Context<Self>| {
            if matches!(e, InputEvent::Change) {
                cx.notify();
            }
        };
        let subs = vec![
            cx.subscribe(&search, notify),
            cx.subscribe(&sleep_min, notify),
            cx.subscribe(&sleep_msg, notify),
            // Its options are drawn on General.
            cx.observe(&control, |this, _, cx| {
                if this.local() && !this.hosted(cx) {
                    cx.notify();
                }
            }),
        ];
        Self {
            store,
            target: None,
            control,
            running: None,
            version: None,
            ticket: 0,
            data: Load::Waiting,
            page: 0,
            search,
            values: BTreeMap::new(),
            inputs: HashMap::new(),
            motd: None,
            icon: None,
            start: None,
            java_form: None,
            xmx_orig: 0,
            args_orig: String::new(),
            java: None,
            addr_inputs: Vec::new(),
            sleep_on: false,
            sleep_min,
            wake_on: true,
            wake_who: "anyone".into(),
            wake_retry: 0,
            wake_starting: "lobby".into(),
            wake_modded: "kick".into(),
            sleep_msg,
            dns: None,
            checking: false,
            port_clash: None,
            port_ticket: 0,
            editor: None,
            saving: false,
            error: None,
            form_subs: Vec::new(),
            _subs: subs,
        }
    }

    /// Shows `target`'s Settings. Again when it's the same server: the form
    /// is read again, unless it has edits not saved yet.
    pub fn show(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        // The same server at another address of its panel is the same one.
        let same = self
            .target
            .as_ref()
            .is_some_and(|t| (&t.remote.id, &t.remote.panel, &t.local) == (&target.remote.id, &target.remote.panel, &target.local));
        self.target = Some(target);
        if !same {
            self.data = Load::Waiting;
            self.editor = None;
            self.version = None;
        } else if self.unsaved(cx) {
            return;
        }
        self.load(window, cx);
    }

    pub fn set_icon(&mut self, icon: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.icon != icon {
            self.icon = icon;
            if let Some(ed) = &self.motd {
                ed.update(cx, |e, cx| e.set_icon(self.icon.clone(), cx));
            }
            cx.notify();
        }
    }

    /// [`ServerControl::start_offer`](crate::server_control::ServerControl),
    /// for the Version page's "Start and watch".
    pub fn set_start(&mut self, start: Option<Option<String>>, cx: &mut Context<Self>) {
        if self.start != start {
            self.start = start;
            self.tell_version(cx);
        }
    }

    /// The Servers page's word on whether the server runs.
    pub fn set_running(&mut self, running: Option<bool>, cx: &mut Context<Self>) {
        if self.running != running {
            self.running = running;
            self.tell_version(cx);
            cx.notify();
        }
    }

    fn alive(&self) -> bool {
        self.running.unwrap_or_else(|| self.data.ready().is_some_and(|d| matches!(d.state.as_str(), "running" | "starting" | "stopping")))
    }

    fn tell_version(&self, cx: &mut Context<Self>) {
        let alive = self.alive();
        if let Some(v) = &self.version {
            let start = self.start.clone();
            v.update(cx, |v, cx| {
                v.set_alive(alive, cx);
                v.set_start(start, cx);
            });
        }
    }

    /// A server folder on this PC, not one on a Hopper Server.
    fn local(&self) -> bool {
        self.target.as_ref().is_some_and(|t| t.local.is_some())
    }

    /// Hopper runs it on this PC.
    fn hosted(&self, cx: &App) -> bool {
        self.target.as_ref().and_then(|t| t.local.as_ref()).is_some_and(|r| self.store.read(cx).is_hosted(r))
    }

    /// Opens the page `id` (one of [`PAGES`]).
    pub fn open_page_named(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = PAGES.iter().position(|p| p.0 == id) {
            self.open_page(i, window, cx);
        }
    }

    /// Runs `work` off the UI thread with the panel's client, then `done`
    /// with a window (fields need one to be made).
    fn work<T: Send + 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&dyn PanelApi) -> anyhow::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(t) = &self.target else { return };
        super::call_in(window, cx, t, work, done);
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        self.ticket += 1;
        let ticket = self.ticket;
        let (props, jvm, addr, summary, version) = (t.sp("/properties"), t.sp("/jvm"), t.sp("/address"), t.sp(""), t.sp("/version"));
        let local = t.local.is_some();
        if let Some(v) = &self.version {
            v.update(cx, |v, cx| v.load(cx));
        }
        self.work(
            window,
            cx,
            move |c| {
                let p = c.get(&props)?;
                // Addresses are a Hopper Server's; which Minecraft it's for only
                // matters where the Java is picked.
                let (addr, router) = if local { (None, None) } else { (c.get(&addr).ok(), c.get("/router").ok()) };
                let minecraft = if local { c.get(&version).ok().map(|v| s(&v["installed"], "minecraft")) } else { None };
                Ok((p, c.get(&jvm).ok(), addr, router, c.get(&summary).ok(), minecraft.filter(|m| !m.is_empty())))
            },
            move |this, r, window, cx| {
                if this.ticket != ticket {
                    return;
                }
                match r {
                    Ok((p, jvm, addr, router, summary, minecraft)) => {
                        let specs = parse_specs(&p);
                        let mut orig = strings(&p["values"]);
                        for sp in &specs {
                            orig.entry(sp.key.clone()).or_insert_with(|| sp.default.clone());
                        }
                        let data = Data {
                            specs,
                            orig,
                            locked: strings(&p["locked"]),
                            jvm: jvm.as_ref().map(parse_jvm),
                            addr: addr.as_ref().map(parse_addr),
                            router: router.as_ref().map(parse_router),
                            state: summary.as_ref().map(|v| s(v, "state")).unwrap_or_default(),
                            motd_vars: strings(&p["motd_vars"]),
                            name: summary.as_ref().map(|v| s(v, "name")).unwrap_or_default(),
                            players: summary
                                .as_ref()
                                .map(|v| {
                                    let on = if matches!(v["state"].as_str(), Some("running" | "starting")) {
                                        v["players"].as_array().map_or(0, |a| a.len())
                                    } else {
                                        0
                                    };
                                    format!("{on}/{}", v["max_players"].as_u64().unwrap_or(20))
                                })
                                .unwrap_or_default(),
                            minecraft,
                        };
                        this.data = Load::Ready(data);
                        this.error = None;
                        this.dns = None;
                        this.reset_form(window, cx);
                        this.want_version(window, cx);
                        this.tell_version(cx);
                    }
                    Err(e) => {
                        if this.data.ready().is_none() {
                            this.data = Load::Failed(e);
                        } else {
                            this.error = Some(e);
                        }
                    }
                }
            },
        );
    }

    /// Makes the Version page once the server's name is known.
    fn want_version(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (None, Some(t), Some(d)) = (&self.version, self.target.clone(), self.data.ready()) else { return };
        let (store, name, alive) = (self.store.clone(), d.name.clone(), self.alive());
        let page = cx.new(|cx| VersionPage::new(store, t, name, alive, cx));
        cx.subscribe_in(&page, window, |this, _, e: &VersionEvent, window, cx| match e {
            // Its start files may be others now; edits here stay.
            VersionEvent::Changed if !this.edited(cx) => this.load(window, cx),
            VersionEvent::Changed => {}
            VersionEvent::StartAndWatch => cx.emit(SettingsEvent::StartAndWatch),
            VersionEvent::Peek(project) => cx.emit(SettingsEvent::Peek(*project)),
        })
        .detach();
        self.version = Some(page);
        self.tell_version(cx);
    }

    /// The form back to what the server has.
    fn reset_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.data.ready() else { return };
        self.values = d.orig.clone();
        self.port_clash = None;
        self.port_ticket += 1;
        self.java = None;
        let mut subs = Vec::new();
        let mut inputs = HashMap::new();
        for k in d.orig.keys() {
            if k == "motd" || matches!(d.spec(k).map(|s| &s.kind), Some(Kind::Bool | Kind::Enum(_))) {
                continue;
            }
            let v = d.orig.get(k).cloned().unwrap_or_default();
            let placeholder = d.spec(k).map(|s| s.default.clone()).unwrap_or_default();
            let input = cx.new(|cx| {
                // Passwords stay hidden until asked for (the panel may have made them).
                let mut st = InputState::new(window, cx).placeholder(placeholder).masked(secret_key(k));
                st.set_value(v, window, cx);
                st
            });
            let key = k.clone();
            subs.push(cx.subscribe(&input, move |this, st, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.values.insert(key.clone(), st.read(cx).value().to_string());
                    if key == "server-port" {
                        this.check_port(cx);
                    }
                    cx.notify();
                }
            }));
            inputs.insert(k.clone(), input);
        }
        self.inputs = inputs;
        let (motd, vars, name, players) =
            (d.orig.get("motd").cloned().unwrap_or_default(), d.motd_vars.clone(), d.name.clone(), d.players.clone());
        let editor = cx.new(|cx| MotdEditor::new(&motd, vars, name, players, window, cx));
        subs.push(cx.subscribe(&editor, |this, _, e: &MotdChanged, cx| {
            this.values.insert("motd".into(), e.0.clone());
            cx.notify();
        }));
        editor.update(cx, |e, cx| e.set_icon(self.icon.clone(), cx));
        self.motd = Some(editor);

        self.java_form = None;
        if let Some(j) = d.jvm.clone() {
            let max = hopper::jvm_args::memory_max_mb(j.host_mb);
            let xmx = j.memory_mb.unwrap_or(4096).clamp(1024, max.max(j.memory_mb.unwrap_or(0)));
            let line = j.flags.iter().map(|f| hopper::hosting::jvm::quote(f)).collect::<Vec<_>>().join(" ");
            self.xmx_orig = xmx;
            self.args_orig = hopper::jvm_args::set_memory(&line, j.xms_mb.map(|m| m.min(xmx)), Some(xmx));
            let (store, args) = (self.store.clone(), self.args_orig.clone());
            let form = cx.new(|cx| {
                let mut f = JavaForm::new(store, None, window, cx);
                f.set_server(max.max(xmx) as f32 / 1024.0, window, cx);
                f.set_target(Some(j.target), cx);
                f.set(xmx, "", &args, None, window, cx);
                f
            });
            subs.push(cx.observe(&form, |_, _, cx| cx.notify()));
            self.java_form = Some(form);
        }

        let domain = d.router.as_ref().map(|r| r.domain.clone()).unwrap_or_default();
        let (addrs, sleep) = d.addr.as_ref().map_or((Vec::new(), 0), |a| (a.addresses.clone(), a.sleep));
        self.sleep_on = sleep > 0;
        let mins = if sleep > 0 { sleep } else { 15 }.to_string();
        self.sleep_min.update(cx, |s, cx| s.set_value(mins, window, cx));
        if let Some(a) = d.addr.as_ref() {
            let w = a.wake.clone().unwrap_or(Wake { on: true, who: "anyone".into(), retry: 0, message: String::new(), starting: "lobby".into(), modded: "kick".into() });
            (self.wake_on, self.wake_who, self.wake_retry, self.wake_starting, self.wake_modded) = (w.on, w.who, w.retry, w.starting, w.modded);
            let placeholder = a.default_message.clone();
            self.sleep_msg.update(cx, |s, cx| {
                s.set_value(w.message, window, cx);
                s.set_placeholder(placeholder, window, cx);
            });
        }
        self.addr_inputs.clear();
        let shown: Vec<String> = if addrs.is_empty() { vec![String::new()] } else { addrs };
        for a in shown {
            let suffix = format!(".{domain}");
            let v = if !domain.is_empty() && a.ends_with(&suffix) { a[..a.len() - suffix.len()].to_string() } else { a };
            self.push_addr(v, &mut subs, window, cx);
        }
        self.form_subs = subs;
        cx.notify();
    }

    fn push_addr(&mut self, v: String, subs: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("survival.example.com");
            st.set_value(v, window, cx);
            st
        });
        subs.push(cx.subscribe(&input, |_, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                cx.notify();
            }
        }));
        self.addr_inputs.push(input);
    }

    /// Asks whether a new port clashes with another server on the same machine
    /// (or anything listening), once typing pauses: the panel, or this PC for a
    /// server Hopper hosts here.
    fn check_port(&mut self, cx: &mut Context<Self>) {
        self.port_clash = None;
        self.port_ticket += 1;
        let ticket = self.port_ticket;
        let was = self.data.ready().and_then(|d| d.orig.get("server-port")).and_then(|p| p.trim().parse().ok());
        let port = self.values.get("server-port").and_then(|p| p.trim().parse::<u16>().ok()).filter(|p| *p > 0 && Some(*p) != was);
        let (Some(port), Some(t)) = (port, self.target.clone()) else { return };
        let here = match &t.local {
            Some(root) if self.store.read(cx).is_hosted(root) => Some(self.store.read(cx).hosted_ports(Some(root))),
            // Run by something else, maybe on another PC: Hopper can't tell.
            Some(_) => return,
            None => None,
        };
        let path = port_check_path(t.id(), port);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            this.update(cx, |this, cx| {
                if this.port_ticket != ticket {
                    return;
                }
                let work = move |c: &dyn PanelApi| match here {
                    Some(used) => {
                        let c = hopper::hosting::ports::check_here(port, &used);
                        Ok(c.message(port, "this PC").map(|m| (m, c.suggest)))
                    }
                    None => {
                        let v = c.get(&path)?;
                        Ok(v["message"].as_str().map(|m| (m.to_string(), v["suggest"].as_u64().map(|p| p as u16))))
                    }
                };
                super::call(cx, &t, work, move |this, r, _| {
                    // A panel too old to check says nothing.
                    if this.port_ticket == ticket
                        && let Ok(clash) = r
                    {
                        this.port_clash = clash;
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    // ---- what changed ------------------------------------------------------------

    fn domain(&self) -> String {
        self.data.ready().and_then(|d| d.router.as_ref()).map(|r| r.domain.clone()).unwrap_or_default()
    }

    /// An address field's address: a bare name gets the domain.
    fn full_address(v: &str, domain: &str) -> String {
        let v = v.trim();
        if !domain.is_empty() && !v.is_empty() && !v.contains('.') {
            format!("{}.{domain}", v.to_lowercase())
        } else {
            v.to_string()
        }
    }

    fn addresses(&self, cx: &App) -> Vec<String> {
        let domain = self.domain();
        let mut out: Vec<String> = Vec::new();
        for i in &self.addr_inputs {
            let a = Self::full_address(&i.read(cx).value(), &domain);
            if !a.is_empty() && !out.contains(&a) {
                out.push(a);
            }
        }
        out
    }

    fn sleep_minutes(&self, cx: &App) -> u32 {
        if !self.sleep_on {
            return 0;
        }
        self.sleep_min.read(cx).value().trim().parse::<u32>().unwrap_or(1).max(1)
    }

    /// The form's -Xmx and arguments line (memory first).
    fn form_args(&self, cx: &App) -> Option<(u32, String)> {
        self.java_form.as_ref().map(|f| {
            let (mb, _, args) = f.read(cx).values();
            (mb, args)
        })
    }

    fn changed_props(&self) -> Vec<String> {
        let Some(d) = self.data.ready() else { return Vec::new() };
        self.values
            .iter()
            .filter(|(k, v)| d.orig.get(*k).map(String::as_str).unwrap_or_default() != v.as_str())
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// (memory changed, other arguments changed).
    fn jvm_changed(&self, cx: &App) -> (bool, bool) {
        use hopper::jvm_args::{memory, without_memory};
        let Some((mb, args)) = self.form_args(cx) else { return (false, false) };
        (
            mb != self.xmx_orig || memory(&args).0 != memory(&self.args_orig).0,
            without_memory(&args) != without_memory(&self.args_orig),
        )
    }

    fn addr_changed(&self, cx: &App) -> (bool, bool) {
        let Some(a) = self.data.ready().and_then(|d| d.addr.as_ref()) else { return (false, false) };
        let wake = a.wake.as_ref().is_some_and(|w| *w != self.wake(cx));
        (self.addresses(cx) != a.addresses, self.sleep_minutes(cx) != a.sleep || wake)
    }

    /// The wake settings as the form has them.
    fn wake(&self, cx: &App) -> Wake {
        Wake {
            on: self.wake_on,
            who: self.wake_who.clone(),
            retry: self.wake_retry,
            message: self.sleep_msg.read(cx).value().trim().to_string(),
            starting: self.wake_starting.clone(),
            modded: self.wake_modded.clone(),
        }
    }

    /// Edits not saved yet, an editor open, or a version picked or being
    /// changed to: a change made elsewhere doesn't replace them, and leaving
    /// the server keeps them.
    pub fn unsaved(&self, cx: &App) -> bool {
        self.edited(cx) || self.version.as_ref().is_some_and(|v| v.read(cx).pending())
    }

    fn edited(&self, cx: &App) -> bool {
        self.editor.is_some() || !self.changes(cx).is_empty()
    }

    /// The save bar holds something: quitting would drop it.
    pub fn has_changes(&self, cx: &App) -> bool {
        !self.changes(cx).is_empty()
    }

    /// Saves as the save bar does, then says whether it went through. Not
    /// called when the player says no to "Save anyway?".
    pub fn save_then(&mut self, then: Saved, window: &mut Window, cx: &mut Context<Self>) {
        self.save(Some(then), window, cx);
    }

    /// Ctrl+S: what the save bar's button does, when there is something to save.
    pub fn save_if_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.saving && !self.changes(cx).is_empty() {
            self.save(None, window, cx);
        }
    }

    /// Names of everything unsaved, for the save bar.
    fn changes(&self, cx: &App) -> Vec<String> {
        let mut out = self.changed_props();
        let (mem, args) = self.jvm_changed(cx);
        if mem {
            out.push("memory".into());
        }
        if self.java.is_some() {
            out.push("Java".into());
        }
        if args {
            out.push("Java arguments".into());
        }
        let (addr, sleep) = self.addr_changed(cx);
        if addr {
            out.push("address".into());
        }
        if sleep {
            out.push("sleep".into());
        }
        out
    }

    // ---- saving -------------------------------------------------------------------

    /// Saves, asking first when a setting changed here was also changed in
    /// server.properties since it was read, as the panel's page does.
    fn save(&mut self, then: Option<Saved>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let keys = self.changed_props();
        let Some(orig) = self.data.ready().map(|d| d.orig.clone()).filter(|_| !keys.is_empty()) else {
            return self.write(then, window, cx);
        };
        self.saving = true;
        cx.notify();
        let path = t.sp("/properties");
        self.work(
            window,
            cx,
            move |c| c.get(&path),
            move |this, r, window, cx| {
                this.saving = false;
                // Picked another server meanwhile: nothing to save here.
                if this.target.as_ref() != Some(&t) {
                    return;
                }
                // Unreadable: the save itself says what's wrong.
                let clash = r.map(|p| clashes(&keys, &strings(&p["values"]), &orig)).unwrap_or_default();
                if clash.is_empty() {
                    return this.write(then, window, cx);
                }
                let view = cx.entity().downgrade();
                super::confirm(
                    window,
                    cx,
                    "Save anyway?".into(),
                    clash_text(&clash),
                    "Save anyway",
                    false,
                    move |window, cx| {
                        view.update(cx, |this, cx| {
                            if this.target.as_ref() == Some(&t) {
                                this.write(then.clone(), window, cx);
                            }
                        })
                        .ok();
                    },
                    None,
                );
            },
        );
    }

    fn write(&mut self, then: Option<Saved>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let props: serde_json::Map<String, Value> = self
            .changed_props()
            .into_iter()
            .map(|k| {
                let v = self.values.get(&k).cloned().unwrap_or_default();
                (k, Value::String(v))
            })
            .collect();
        let mut jvm = serde_json::Map::new();
        let (mem, args_changed) = self.jvm_changed(cx);
        if let Some((mb, args)) = self.form_args(cx) {
            if mem {
                // The panel sets -Xmx, then -Xms on its own (0: none).
                jvm.insert("memory_mb".into(), json!(mb));
                jvm.insert("xms_mb".into(), json!(hopper::jvm_args::memory(&args).0.unwrap_or(0)));
            }
            if args_changed {
                let flags = hopper::hosting::JvmArgs::parse(&hopper::jvm_args::without_memory(&args)).flags;
                let text = flags.iter().map(|f| hopper::hosting::jvm::quote(f)).collect::<Vec<_>>().join("\n");
                jvm.insert("flags_text".into(), json!(text));
            }
        }
        if let Some(java) = &self.java {
            jvm.insert("java".into(), json!(java));
        }
        let (a, sl) = self.addr_changed(cx);
        // Wake settings only to a Hopper Server that has them.
        let has_wake = self.data.ready().and_then(|d| d.addr.as_ref()).is_some_and(|a| a.wake.is_some());
        let w = self.wake(cx);
        let addr = (a || sl).then(|| {
            let mut b = json!({ "addresses": self.addresses(cx), "sleep_after_minutes": self.sleep_minutes(cx) });
            if has_wake {
                b["wake_on_join"] = json!(w.on);
                b["wake_who"] = json!(w.who);
                b["retry_after_minutes"] = json!(w.retry);
                b["sleep_message"] = json!(w.message);
                b["while_starting"] = json!(w.starting);
                b["modded_players"] = json!(w.modded);
            }
            b
        });
        let (pp, jp, ap) = (t.sp("/properties"), t.sp("/jvm"), t.sp("/address"));
        self.saving = true;
        self.error = None;
        cx.notify();
        self.work(
            window,
            cx,
            move |c| {
                let mut restart = false;
                if !props.is_empty() {
                    let r = c.put(&pp, json!({ "values": props }))?;
                    restart |= r["restart_needed"].as_bool().unwrap_or(false);
                }
                if !jvm.is_empty() {
                    let r = c.put(&jp, Value::Object(jvm))?;
                    restart |= r["restart_needed"].as_bool().unwrap_or(false);
                }
                if let Some(b) = addr {
                    c.put(&ap, b)?;
                }
                Ok(restart)
            },
            |this, r, window, cx| {
                this.saving = false;
                if let Some(then) = then {
                    // After this update: what comes next reads this form.
                    let ok = r.is_ok();
                    window.defer(cx, move |window, cx| then(ok, window, cx));
                }
                match r {
                    Ok(restart) => {
                        if this.local() {
                            // The header and the other servers' port checks read it from the list.
                            this.store.update(cx, |s, _| s.rediscover_servers());
                        }
                        window.push_notification(
                            Notification::success(if restart || this.alive() { "Saved. Restart the server to apply." } else { "Saved." }),
                            cx,
                        );
                        this.load(window, cx);
                    }
                    Err(e) => this.error = Some(e),
                }
            },
        );
    }

    fn move_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let (path, join) = (t.sp("/address/move-port"), self.data.ready().and_then(|d| d.addr.as_ref()).map_or(0, |a| a.router_port));
        self.work(
            window,
            cx,
            move |c| c.post(&path, json!({})),
            move |this, r, window, cx| match r {
                Ok(v) => {
                    let port = v["port"].as_u64().map_or_else(|| "a new port".to_string(), |p| format!("port {p}"));
                    window.push_notification(
                        Notification::success(format!("It now uses {port}. Players still join on {join}.")),
                        cx,
                    );
                    this.load(window, cx);
                }
                Err(e) => this.error = Some(e),
            },
        );
    }

    fn check_dns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.checking = true;
        cx.notify();
        self.work(
            window,
            cx,
            |c| c.post("/router/check", json!({})),
            |this, r, _, _| {
                this.checking = false;
                match r {
                    Ok(v) => {
                        this.dns = Some(
                            v["dns"]
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .map(|d| (s(d, "name"), (d["ok"].as_bool().unwrap_or(false), s(d, "note"))))
                                        .collect()
                                })
                                .unwrap_or_default(),
                        )
                    }
                    Err(e) => this.error = Some(e),
                }
            },
        );
    }

    /// The DNS result for an address: its own, else its domain's wildcard.
    fn dns_of(&self, a: &str) -> Option<(bool, String)> {
        let dns = self.dns.as_ref()?;
        let domain = self.domain();
        dns.get(a)
            .or_else(|| (!domain.is_empty() && a.ends_with(&format!(".{domain}"))).then(|| dns.get(&format!("*.{domain}"))).flatten())
            .cloned()
    }

    fn pick_icon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else { return };
        if let Some(root) = target.local {
            return crate::icon_pick::open_server_of(self.store.clone(), root, window, cx);
        }
        // The panel's next report brings the new picture to every view.
        crate::icon_pick::open_server(target, |_, _, _| {}, window, cx);
    }

    // ---- start files ----------------------------------------------------------------

    fn open_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        self.editor = Some(Editor { path: path.clone(), area: None, modified: None, error: None, force: false, saving: false });
        cx.notify();
        let url = t.fp(&format!("/text?path={}", super::q(&path)));
        self.work(
            window,
            cx,
            move |c| c.get(&url),
            move |this, r, window, cx| {
                let Some(ed) = this.editor.as_mut().filter(|e| e.path == path) else { return };
                match r {
                    Ok(v) => {
                        let text = s(&v, "content");
                        ed.modified = v["modified"].as_u64();
                        ed.area = Some(cx.new(|cx| {
                            let mut st = TextareaState::new(window, cx).auto_grow(6, 24);
                            st.set_value(text, window, cx);
                            st
                        }));
                    }
                    Err(e) => ed.error = Some(e),
                }
            },
        );
    }

    fn save_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let Some(ed) = self.editor.as_mut() else { return };
        let Some(area) = &ed.area else { return };
        let body = json!({
            "path": ed.path, "content": area.read(cx).value().to_string(),
            "modified": ed.modified, "force": ed.force,
        });
        ed.saving = true;
        ed.error = None;
        let url = t.fp("/text");
        cx.notify();
        self.work(
            window,
            cx,
            move |c| c.put(&url, body),
            |this, r, window, cx| {
                let Some(ed) = this.editor.as_mut() else { return };
                ed.saving = false;
                match r {
                    Ok(v) => match v["result"].as_str().unwrap_or_default() {
                        "conflict" => {
                            let at = if this.target.as_ref().is_some_and(|t| t.local.is_some()) { "" } else { " on Hopper Server" };
                            ed.error = Some(format!("It changed{at} since you opened it. Save again to overwrite it."));
                            ed.force = true;
                        }
                        "invalid" => ed.error = Some(s(&v, "error")),
                        _ => {
                            let name = ed.path.clone();
                            this.editor = None;
                            let running = this.alive();
                            window.push_notification(
                                Notification::success(if running {
                                    format!("Saved {name}. Restart the server to apply.")
                                } else {
                                    format!("Saved {name}.")
                                }),
                                cx,
                            );
                            this.load(window, cx);
                        }
                    },
                    Err(e) => ed.error = Some(e),
                }
            },
        );
    }

    // ---- pieces ----------------------------------------------------------------------

    /// One setting: its label, description and raw key on the left, its
    /// control on the right; tinted while it has an unsaved change.
    pub(super) fn row(label: AnyElement, desc: Option<String>, key: Option<&str>, control: AnyElement, dirty: bool, cx: &App) -> Div {
        let theme = cx.theme();
        h_flex()
            .gap_4()
            .px_2()
            .py_2p5()
            .border_b_1()
            .border_color(theme.border)
            .when(dirty, |r| r.bg(theme.primary.opacity(0.08)).rounded(theme.radius))
            .child(
                // The words keep a readable width: a wide input gives way.
                v_flex()
                    .flex_1()
                    .min_w(rems(11.))
                    .gap_0p5()
                    .child(label)
                    .when(desc.is_some() || key.is_some(), |c| {
                        c.child(
                            h_flex()
                                .flex_wrap()
                                .gap_x_1p5()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                // Its own box, free to narrow: a bare sentence in a wrapping row
                                // keeps its one-line width and runs off the page.
                                .when_some(desc, |r, d| r.child(div().min_w_0().child(d)))
                                .when_some(key, |r, k| r.child(div().font_family(theme.mono_font_family.clone()).child(k.to_string()))),
                        )
                    }),
            )
            .child(h_flex().min_w_0().gap_2().justify_end().child(control))
    }

    pub(super) fn label(text: impl Into<SharedString>) -> AnyElement {
        div().text_sm().font_medium().child(text.into()).into_any_element()
    }

    pub(super) fn heading(text: &str, cx: &App) -> Div {
        div()
            .pt_5()
            .pb_1()
            .px_2()
            .text_xs()
            .font_semibold()
            .text_color(cx.theme().muted_foreground)
            .child(text.to_uppercase())
    }

    /// A dropdown of `items` (label, checked, enabled).
    pub(super) fn dropdown(
        id: ElementId,
        label: String,
        items: Vec<(String, bool, bool)>,
        disabled: bool,
        rem: Pixels,
        on_pick: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    ) -> impl IntoElement {
        Button::new(id).outline().small().w_full().label(label).disabled(disabled).dropdown_caret(true).dropdown_menu(
            move |menu: PopupMenu, _, _| {
                let mut menu = menu.min_w(rems(12.).to_pixels(rem)).max_h(rems(24.).to_pixels(rem)).scrollable(true);
                for (ix, (l, checked, enabled)) in items.iter().enumerate() {
                    let f = on_pick.clone();
                    menu = menu.item(
                        PopupMenuItem::new(l.clone())
                            .checked(*checked)
                            .disabled(!*enabled)
                            .on_click(move |_, w, cx| f(ix, w, cx)),
                    );
                }
                menu
            },
        )
    }

    /// The field for server.properties key `k`.
    fn field(&self, k: &str, rem: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let Some(d) = self.data.ready() else { return div().into_any_element() };
        let value = self.values.get(k).cloned().unwrap_or_default();
        let dirty = d.orig.get(k).map(String::as_str).unwrap_or_default() != value;
        let theme = cx.theme().clone();
        // Set by the relay: the reason instead of the usual line, and the control off.
        let why = d.locked.get(k).cloned();
        let locked = why.is_some();
        let input = |w: Rems| match self.inputs.get(k) {
            Some(i) => div()
                .w(w)
                .min_w_0()
                .child(Input::new(i).small().disabled(locked).when(secret_key(k), |i| i.mask_toggle()))
                .into_any_element(),
            None => div().into_any_element(),
        };
        if k == "motd"
            && let Some(ed) = &self.motd
        {
            // The whole width: tools, two lines and the preview under the label.
            let (label, desc) = d.spec(k).map_or(("Message of the day".to_string(), String::new()), |s| (s.label.clone(), s.description.clone()));
            return v_flex()
                .gap_2()
                .px_2()
                .py_2p5()
                .border_b_1()
                .border_color(theme.border)
                .when(dirty, |r| r.bg(theme.primary.opacity(0.08)).rounded(theme.radius))
                .child(
                    v_flex().gap_0p5().child(Self::label(label)).child(
                        h_flex()
                            .flex_wrap()
                            .gap_x_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(div().min_w_0().child(format!("{desc} Use variables like {{pack_version}} to keep it up to date.")))
                            .child(div().font_family(theme.mono_font_family.clone()).child("motd")),
                    ),
                )
                .child(ed.clone())
                .into_any_element();
        }
        let Some(spec) = d.spec(k).cloned() else {
            let label = div().text_sm().font_family(theme.mono_font_family.clone()).child(k.to_string()).into_any_element();
            return Self::row(label, why, None, input(rems(20.)), dirty, cx).into_any_element();
        };
        let key = spec.key.clone();
        let control = match &spec.kind {
            Kind::Bool => Switch::new(ElementId::Name(format!("prop:{key}").into()))
                .checked(value.trim() == "true")
                .disabled(locked)
                .on_click(cx.listener(move |this, v: &bool, _, cx| {
                    this.values.insert(key.clone(), v.to_string());
                    cx.notify();
                }))
                .into_any_element(),
            Kind::Enum(options) => {
                let items = options.iter().map(|o| (o.clone(), *o == value, true)).collect();
                let (view, opts) = (cx.entity(), options.clone());
                div()
                    .w_48()
                    .child(Self::dropdown(
                        ElementId::Name(format!("prop:{key}").into()),
                        value.clone(),
                        items,
                        locked,
                        rem,
                        Rc::new(move |ix, _, cx| {
                            if let Some(o) = opts.get(ix).cloned() {
                                let key = key.clone();
                                view.update(cx, |this, cx| {
                                    this.values.insert(key, o);
                                    cx.notify();
                                });
                            }
                        }),
                    ))
                    .into_any_element()
            }
            Kind::Int => h_flex()
                .gap_2()
                .child(input(rems(7.)))
                .when_some(UNITS.iter().find(|(u, _)| *u == k).map(|(_, u)| *u), |r, u| {
                    r.child(div().w(rems(3.)).text_xs().text_color(theme.muted_foreground).child(u))
                })
                .into_any_element(),
            Kind::Text => input(rems(20.)),
        };
        let clash = self.port_clash.clone().filter(|_| k == "server-port");
        Self::row(Self::label(spec.label.clone()), Some(why.unwrap_or(spec.description.clone())), Some(&spec.key), control, dirty, cx)
            .when_some(clash, |r, (msg, free)| {
                let use_free = cx.listener(|this, p: &u16, window, cx| {
                    if let Some(i) = this.inputs.get("server-port") {
                        i.update(cx, |i, cx| i.set_value(p.to_string(), window, cx));
                    }
                    this.values.insert("server-port".into(), p.to_string());
                    this.check_port(cx);
                    cx.notify();
                });
                // On its own line: beside the field it runs over the description.
                r.flex_wrap().gap_y_2().child(super::port_notice(msg, free, use_free, cx).w_full())
            })
            .into_any_element()
    }

    fn nav(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let searching = !self.search.read(cx).value().trim().is_empty();
        let all = self.all_keys().len();
        v_flex()
            .w(rems(13.))
            .flex_none()
            .h_full()
            .gap_0p5()
            .pr_3()
            .pb_3()
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .pb_2()
                    .child(widgets::search_input(&self.search).small().prefix(Icon::new(IconName::Search).small()).cleanable(true)),
            )
            .children(PAGES.iter().enumerate().map(|(i, (id, _, icon, _))| {
                let active = !searching && i == self.page;
                let label = if *id == "all" && all > 0 { format!("{} {all}", self.page_label(i)) } else { self.page_label(i).to_string() };
                h_flex()
                    .id(ElementId::Name(format!("settings-page:{id}").into()))
                    .h(rems(2.))
                    .px_2p5()
                    .gap_2p5()
                    .rounded(theme.radius)
                    .text_sm()
                    .clickable(cx)
                    .when(active, |r| widgets::row_selected(r, cx).font_medium())
                    .when(!active, |r| r.hover(|s| widgets::row_hover(s, cx)))
                    .child(Icon::new(icon.clone()).small().text_color(if active { theme.primary } else { theme.muted_foreground }))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_page(i, window, cx)))
            }))
    }

    /// A page the search found, as a button that opens it.
    fn page_hit(&self, i: usize, hint: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (id, _, icon, _) = &PAGES[i];
        h_flex()
            .id(ElementId::Name(format!("settings-hit:{id}").into()))
            .mb_1p5()
            .px_2p5()
            .py_2()
            .gap_2p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .text_sm()
            .clickable(cx)
            .hover(|s| widgets::row_hover(s, cx))
            .child(Icon::new(icon.clone()).small().flex_none().text_color(theme.muted_foreground))
            .child(div().flex_none().child(self.page_label(i)))
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(hint))
            .on_click(cx.listener(move |this, _, window, cx| this.open_page(i, window, cx)))
            .into_any_element()
    }

    /// Page `i`'s name: a server on this PC has no addresses there.
    fn page_label(&self, i: usize) -> &'static str {
        match PAGES[i].0 {
            "network" if self.local() => "Network",
            _ => PAGES[i].1,
        }
    }

    /// Not on an SFTP or FTP site, whose folder here is only a copy.
    fn can_change_icon(&self, cx: &App) -> bool {
        self.target.as_ref().and_then(|t| t.local.as_ref()).is_none_or(|r| crate::icon_pick::server_can_change(self.store.read(cx), r))
    }

    fn open_page(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.page = i;
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    /// Every key: the known ones and whatever else the file has.
    fn all_keys(&self) -> Vec<String> {
        let Some(d) = self.data.ready() else { return Vec::new() };
        let set: BTreeSet<String> = d.specs.iter().map(|s| s.key.clone()).chain(self.values.keys().cloned()).collect();
        set.into_iter().collect()
    }

    fn icon_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let control = Button::new("settings-icon")
            .outline()
            .small()
            .icon(IconName::ImageUp)
            .label("Change…")
            .on_click(cx.listener(|this, _, window, cx| this.pick_icon(window, cx)))
            .into_any_element();
        Self::row(
            Self::label("Icon"),
            Some("server-icon.png in the server folder, 64 × 64 PNG".into()),
            None,
            control,
            false,
            cx,
        )
        .into_any_element()
    }

    /// Memory & Java: memory and the Java arguments in the instance form
    /// (two-thumb slider, generator), the Java, and the start files.
    fn java_page(&self, d: &Data, rem: Pixels, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let Some(j) = d.jvm.clone() else {
            return vec![sentence("Hopper can't tell how this server starts.", cx).into_any_element()];
        };
        let mut out = vec![Self::heading("Memory", cx).into_any_element()];
        let parts = self.java_form.as_ref().map(|f| f.update(cx, |f, cx| f.parts(rem, cx)));
        // Narrow (the Generator a tab), the slider goes under its words: beside
        // them it squeezed the words off the page.
        let wide = self.java_form.as_ref().is_some_and(|f| f.read(cx).is_wide(rem));
        let (mem_dirty, args_dirty) = self.jvm_changed(cx);
        let [memory, _, args] = match parts {
            Some(p) => p,
            None => return out,
        };
        let host = if j.host_mb > 0 { format!(" This PC has {}.", gb(j.host_mb)) } else { String::new() };
        let mem_desc = format!("The left end sets -Xms, the right end -Xmx. Modded servers want 6 to 10 GB.{host}");
        out.push(if wide {
            Self::row(Self::label("Memory"), Some(mem_desc), None, memory, mem_dirty, cx).into_any_element()
        } else {
            v_flex()
                .gap_2()
                .px_2()
                .py_2p5()
                .border_b_1()
                .border_color(theme.border)
                .when(mem_dirty, |r| r.bg(theme.primary.opacity(0.08)).rounded(theme.radius))
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(Self::label("Memory"))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(mem_desc)),
                )
                .child(memory)
                .into_any_element()
        });
        out.push(Self::heading("Java", cx).into_any_element());
        out.push(if self.hosted(cx) { self.java_pick(d, &j, rem, cx) } else { self.java_shown(&j, cx) });
        out.push(Self::heading("Java arguments", cx).into_any_element());
        out.push(
            div()
                .px_2()
                .py_2()
                .rounded(theme.radius)
                .when(args_dirty, |c| c.bg(theme.primary.opacity(0.08)))
                .child(args)
                .into_any_element(),
        );
        out.extend(self.files_page(d, cx));
        out
    }

    /// Which Java the server starts with, where Hopper can't change it.
    fn java_shown(&self, j: &Jvm, cx: &App) -> AnyElement {
        let theme = cx.theme();
        Self::row(
            Self::label("Java"),
            Some(match j.java_major {
                Some(m) => format!("Java {m}: the one the server starts with"),
                None => "Version unknown: the one the server starts with".into(),
            }),
            None,
            div()
                .max_w(rems(24.))
                .truncate()
                .text_sm()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.muted_foreground)
                .child(j.java.clone().unwrap_or_else(|| "java on PATH".into()))
                .into_any_element(),
            false,
            cx,
        )
        .into_any_element()
    }

    /// Which Java a server Hopper hosts here starts with, to pick another.
    fn java_pick(&self, d: &Data, j: &Jvm, rem: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let saved = j.java.clone().map(PathBuf::from);
        let view = cx.entity();
        let on_pick = Rc::new(move |java: PathBuf, _: &mut Window, cx: &mut App| view.update(cx, |this, cx| this.set_java(java, cx)));
        let p = crate::host_dialog::java_pick(&self.store, self.java.clone().or(saved), d.minecraft.clone(), rem, on_pick, cx);
        Self::row(Self::label("Java"), Some(p.note), None, p.control, self.java.is_some(), cx)
            .when_some(p.warning, |r, w| r.flex_wrap().gap_y_2().child(div().w_full().text_sm().text_color(cx.theme().warning).child(w)))
            .into_any_element()
    }

    fn set_java(&mut self, java: PathBuf, cx: &mut Context<Self>) {
        use hopper::hosting::script::console_java;
        let Some(j) = self.data.ready().and_then(|d| d.jvm.as_ref()) else { return };
        let saved = j.java.as_deref().map(|p| console_java(std::path::Path::new(p)));
        let picked = Some(console_java(&java)) != saved;
        // The generator writes for the picked one.
        let target = if picked {
            self.store.read(cx).javas().and_then(|l| l.iter().find(|i| i.exe == java)).map(hopper::jvm_args::Target::of)
        } else {
            Some(j.target)
        };
        self.java = picked.then_some(java);
        if let (Some(f), Some(t)) = (&self.java_form, target) {
            f.update(cx, |f, cx| f.set_target(Some(t), cx));
        }
        cx.notify();
    }

    /// Crafty's and MCSS's own options for a server they run.
    fn panel_options(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.local() || self.hosted(cx) {
            return Vec::new();
        }
        let Some((panel, body)) = self.control.update(cx, |c, cx| c.options_view(window, cx)) else { return Vec::new() };
        vec![Self::heading(panel, cx).into_any_element(), div().px_2().pt_2().child(body).into_any_element()]
    }

    fn files_page(&self, d: &Data, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let Some(j) = d.jvm.clone() else {
            return Vec::new();
        };
        let mut out = vec![Self::heading("How the server starts", cx).into_any_element()];
        let mut shown: Vec<&str> = Vec::new();
        if let Some(st) = &j.start {
            let (mem_dirty, args_dirty) = self.jvm_changed(cx);
            let note = match (&st.script, st.reads_args_file) {
                (None, _) => "No start script: Hopper starts the server jar and reads the flags from user_jvm_args.txt.".to_string(),
                (Some(sc), true) => format!("{sc} starts Java and reads the flags from user_jvm_args.txt."),
                (Some(sc), false) => format!(
                    "{sc} has its flags in it and doesn't read user_jvm_args.txt. Saving changes only its -Xmx; edit {sc} for other flags."
                ),
            };
            out.push(div().px_2().pb_1().child(sentence(note, cx)).into_any_element());
            // The script's line and the args file in boxes of their own, so
            // the flags don't look written into both.
            let mono_box = |lines: Vec<String>| {
                v_flex()
                    .mx_2()
                    .mb_2()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .children(lines.into_iter().map(|l| div().child(l)))
                    .into_any_element()
            };
            let desc = if st.script.is_some() { "The start script" } else { "Hopper starts the server jar itself" };
            let name = st.script.clone().unwrap_or_else(|| "No start script".into());
            out.extend(self.file_row(0, &name, desc, mem_dirty && !st.reads_args_file, &j, cx));
            out.push(mono_box(vec![st.line.clone()]));
            if let Some(sc) = &st.script {
                shown.push(sc.as_str());
            }
            if st.reads_args_file {
                shown.push(ARGS_FILE);
                let desc = "Java arguments, one per line: memory and flags, written by this page";
                out.extend(self.file_row(1, ARGS_FILE, desc, mem_dirty || args_dirty, &j, cx));
                // What saving writes: the form as it is now.
                let args = self
                    .form_args(cx)
                    .map(|(_, a)| hopper::hosting::jvm::JvmArgs::parse(&a).args())
                    .unwrap_or_else(|| j.flags.clone());
                out.push(mono_box(if args.is_empty() { vec!["Empty: Java picks its own memory.".into()] } else { args }));
            }
        } else if j.files.is_empty() {
            out.push(
                div()
                    .px_2()
                    .child(sentence("No run.bat, start.bat or user_jvm_args.txt; the server starts from its jar.", cx))
                    .into_any_element(),
            );
        }
        let others: Vec<String> = j.files.iter().filter(|f| !shown.contains(&f.as_str())).cloned().collect();
        if j.start.is_some() && !others.is_empty() {
            out.push(Self::heading("Other start files", cx).into_any_element());
        }
        for (i, f) in others.iter().enumerate() {
            let desc = match (f.as_str() == ARGS_FILE, j.start.is_some()) {
                (true, true) => "Java arguments; the start script above doesn't read it",
                (true, false) => "Java arguments: memory and flags",
                (false, true) => "A start script the server doesn't use",
                (false, false) => "The start script",
            };
            out.extend(self.file_row(i + 2, f, desc, false, &j, cx));
        }
        out
    }

    /// A start file's row: its name, what it is, "Not saved yet" while the
    /// form differs from it, and Edit (the editor opens under it).
    fn file_row(&self, i: usize, f: &str, desc: &str, unsaved: bool, j: &Jvm, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let mut out = Vec::new();
        let open = self.editor.as_ref().is_some_and(|e| e.path == f);
        let path = f.to_string();
        let control = if open || !j.files.iter().any(|x| x == f) {
            div().into_any_element()
        } else {
            Button::new(("settings-edit-file", i))
                .outline()
                .small()
                .icon(IconName::FileCode)
                .label("Edit")
                .on_click(cx.listener(move |this, _, window, cx| this.open_file(path.clone(), window, cx)))
                .into_any_element()
        };
        let label = h_flex()
            .gap_2()
            .child(div().text_sm().font_medium().font_family(theme.mono_font_family.clone()).child(f.to_string()))
            .when(unsaved, |r| r.child(widgets::chip(theme.warning).child("Not saved yet")))
            .into_any_element();
        out.push(Self::row(label, Some(desc.into()), None, control, false, cx).into_any_element());
        if open && let Some(ed) = &self.editor {
            let mut col = v_flex().gap_2().px_2().py_3();
            match &ed.area {
                Some(a) => col = col.child(Textarea::new(a)),
                None if ed.error.is_none() => col = col.child(widgets::skeleton_rows(3, rems(1.5), cx)),
                None => {}
            }
            col = col
                .when_some(ed.error.clone(), |c, e| c.child(div().text_sm().text_color(theme.danger).child(e)))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("settings-file-save")
                                .primary()
                                .small()
                                .icon(IconName::Save)
                                .label(if ed.force { "Save anyway" } else { "Save" })
                                .disabled(ed.area.is_none() || ed.saving)
                                .on_click(cx.listener(|this, _, window, cx| this.save_file(window, cx))),
                        )
                        .child(
                            Button::new("settings-file-cancel")
                                .ghost()
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.editor = None;
                                    cx.notify();
                                })),
                        ),
                );
            out.push(col.into_any_element());
        }
        out
    }

    /// The Sleep card: stop when nobody is on, and wake when someone joins.
    fn sleep(&self, d: &Data, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let Some(a) = d.addr.clone() else { return Vec::new() };
        let mut out = vec![Self::heading("Sleep", cx).into_any_element()];
        let mut col = v_flex().gap_2().px_2();
        // A failed wake holds joins back until a start here, or until the
        // saved retry time has passed.
        let retry = a.wake.as_ref().map_or(0, |w| w.retry) as i64 * 60;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        if let Some((by, at, why)) = a.failed.clone().filter(|(_, at, _)| self.sleep_on && self.wake_on && (retry == 0 || now < at + retry)) {
            col = col.child(widgets::notice_bar(theme.danger, IconName::TriangleAlert, cx).child(div().flex_1().min_w_0().text_sm().child(format!(
                "{by} woke it {}, but it {why}. {}",
                since(at),
                if self.wake_retry > 0 { format!("Joining tries again {} min after that.", self.wake_retry) } else { "Joining won't start it again until you start it here.".into() }
            ))));
        }
        col = col.child(
            h_flex()
                .gap_2()
                .child(Switch::new("settings-sleep").label("Sleep when empty for").checked(self.sleep_on).on_click(cx.listener(|this, v: &bool, _, cx| {
                    this.sleep_on = *v;
                    cx.notify();
                })))
                .child(widgets::wheel_number(&self.sleep_min, Some(1.), Some(1440.), 1., true, Input::new(&self.sleep_min).small().disabled(!self.sleep_on)).w(rems(4.5)))
                .child(div().text_sm().child("min")),
        );
        // Sleep off: the wake options below stay in view but greyed, so people
        // can see they exist. Their values are kept and saved as they are.
        let dis = !self.sleep_on;
        if a.wake.is_none() {
            if dis {
                out.push(col.child(sentence("Off: it runs until someone stops it.", cx)).into_any_element());
                return out;
            }
            // An older Hopper Server: it always wakes on join.
            out.push(col.child(sentence("Joining starts it again; the server list shows \"Sleeping\" meanwhile.", cx)).into_any_element());
            return out;
        }
        col = col.child(Switch::new("settings-wake").label("Wake when someone joins").checked(self.wake_on).disabled(dis).on_click(cx.listener(|this, v: &bool, _, cx| {
            this.wake_on = *v;
            cx.notify();
        })));
        if dis {
            col = col.child(sentence("Turn on sleep above to use these: a server that sleeps wakes when someone joins.", cx));
        }
        if !self.wake_on {
            if !dis {
                col = col.child(sentence("Joining doesn't start it: players see \"Offline\" until someone starts it here.", cx));
            }
            out.push(col.into_any_element());
            return out;
        }
        // Waking goes through the address router, so say so when players
        // have no address to wake it by.
        let reachable = d.router.as_ref().is_some_and(|r| r.enabled && r.error.is_none()) && !a.addresses.is_empty();
        if !dis {
            col = col.child(sentence(
                if reachable {
                    "Joining from Minecraft's server list starts it again. The first join takes about a minute."
                } else {
                    "Players wake it by joining its address, and it has none yet. Add one in Network & address."
                },
                cx,
            ));
        }
        let label = |t: &str| div().w(rems(9.)).flex_none().text_sm().child(t.to_string());
        let who_i = WAKE_WHO.iter().position(|(k, _)| *k == self.wake_who);
        let retry_i = WAKE_RETRY.iter().position(|(m, _)| *m == self.wake_retry);
        let starting_i = WAKE_STARTING.iter().position(|(k, _)| *k == self.wake_starting);
        let modded_i = WAKE_MODDED.iter().position(|(k, _)| *k == self.wake_modded);
        let who_note = match self.wake_who.as_str() {
            "whitelist" => "Players on the whitelist or the ops list.",
            "ops" => "Only players on the ops list.",
            _ => "Anyone who joins starts it.",
        };
        col = col
            .child(
                h_flex().gap_2().child(label("Who can wake it")).child(
                    widgets::Segmented::new("settings-wake-who")
                        .xsmall()
                        .when_some(who_i, |t, i| t.selected_index(i))
                        .children(WAKE_WHO.iter().map(|(_, l)| widgets::SegItem::new().label(*l).disabled(dis)))
                        .on_click(cx.listener(|this, i: &usize, _, cx| {
                            this.wake_who = WAKE_WHO[*i].0.to_string();
                            cx.notify();
                        })),
                ),
            )
            .child(div().pl(rems(9.5)).child(sentence(
                format!("{who_note} Names aren't checked until the server is up, so this keeps strangers from waking it by accident, not on purpose."),
                cx,
            )))
            .child(
                h_flex().gap_2().child(label("While it starts")).child(
                    widgets::Segmented::new("settings-wake-starting")
                        .xsmall()
                        .when_some(starting_i, |t, i| t.selected_index(i))
                        .children(WAKE_STARTING.iter().map(|(_, l)| widgets::SegItem::new().label(*l).disabled(dis)))
                        .on_click(cx.listener(|this, i: &usize, _, cx| {
                            this.wake_starting = WAKE_STARTING[*i].0.to_string();
                            cx.notify();
                        })),
                ),
            )
            .child(div().pl(rems(9.5)).child(sentence(
                if self.wake_starting == "lobby" {
                    "Players wait on a small island with the start's progress, then move over by themselves. Works for Minecraft 1.21 and 1.21.1; other versions and modded clients get the rejoin message. Hopper turns on accepts-transfers in server.properties for this."
                } else {
                    "Players are told when to join again."
                },
                cx,
            )))
            .child(
                h_flex().gap_2().child(label("Modded players")).child(
                    widgets::Segmented::new("settings-wake-modded")
                        .xsmall()
                        .when_some(modded_i, |t, i| t.selected_index(i))
                        .children(WAKE_MODDED.iter().map(|(_, l)| widgets::SegItem::new().label(*l).disabled(dis)))
                        .on_click(cx.listener(|this, i: &usize, _, cx| {
                            this.wake_modded = WAKE_MODDED[*i].0.to_string();
                            cx.notify();
                        })),
                ),
            )
            .child(div().pl(rems(9.5)).child(sentence(
                if self.wake_modded == "wait" {
                    "Modded players can wait on the connecting screen until the server is up. They see no progress bar."
                } else {
                    "Modded players get a message to join again."
                },
                cx,
            )))
            .child(
                h_flex().gap_2().child(label("After a failed start")).child(
                    widgets::Segmented::new("settings-wake-retry")
                        .xsmall()
                        .when_some(retry_i, |t, i| t.selected_index(i))
                        .children(WAKE_RETRY.iter().map(|(_, l)| widgets::SegItem::new().label(*l).disabled(dis)))
                        .on_click(cx.listener(|this, i: &usize, _, cx| {
                            this.wake_retry = WAKE_RETRY[*i].0;
                            cx.notify();
                        })),
                ),
            )
            .child(h_flex().gap_2().child(label("Server list message")).child(div().flex_1().min_w_0().child(Input::new(&self.sleep_msg).small().disabled(dis))));
        // How players see it in their server list while it sleeps.
        let msg = self.sleep_msg.read(cx).value().trim().to_string();
        let msg = if msg.is_empty() { a.default_message.clone() } else { msg };
        let name = d.name.clone();
        let max = d.players.split('/').nth(1).unwrap_or("20").to_string();
        col = col.child(
            v_flex()
                .p_2()
                .when(dis, |p| p.opacity(0.6))
                .rounded(theme.radius)
                .bg(rgb(0x1d1813))
                .border_1()
                .border_color(theme.border)
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .child(h_flex().child(div().text_color(rgb(0xffffff)).child(name.clone())).child(div().flex_1()).child(div().text_color(rgb(0xaaaaaa)).child(format!("0/{max}"))))
                .child(div().text_color(rgb(0xffffff)).child(name))
                .child(h_flex().child(div().text_color(rgb(0xffff55)).child(msg)).child(div().text_color(rgb(0xaaaaaa)).child(format!(" ({})", a.estimate)))),
        );
        if let Some((by, at)) = a.last_wake {
            col = col.child(sentence(format!("Last woken by {by}, {}. The console notes each wake.", since(at)), cx));
        }
        out.push(col.into_any_element());
        out
    }

    /// Sleep lives in General; a line here says joining the address wakes it.
    fn sleep_pointer(&self, d: &Data, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if d.addr.is_none() || !self.sleep_on {
            return Vec::new();
        }
        let theme = cx.theme().clone();
        let wakes = d.addr.as_ref().is_some_and(|a| !a.addresses.is_empty() && (self.wake_on || a.wake.is_none()));
        let text = format!(
            "Sleeps after {} min with nobody online.{}",
            self.sleep_minutes(cx),
            if wakes { " Joining this address wakes it." } else { "" }
        );
        let general = PAGES.iter().position(|p| p.0 == "general").unwrap_or(0);
        vec![
            h_flex()
                .mx_2()
                .mt_2()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .bg(theme.muted)
                .child(Icon::new(IconName::Moon).small().text_color(theme.muted_foreground))
                .child(div().flex_1().min_w_0().text_sm().child(text))
                .child(Button::new("settings-sleep-goto").ghost().small().label("Change in General").on_click(cx.listener(move |this, _, _, cx| {
                    this.page = general;
                    cx.notify();
                })))
                .into_any_element(),
        ]
    }

    /// The Address card: addresses and the router's state.
    fn address(&self, d: &Data, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let mut out = vec![Self::heading("Address players join by", cx).into_any_element()];
        let (Some(a), Some(router)) = (d.addr.clone(), d.router.clone()) else {
            out.push(div().px_2().child(sentence("This Hopper Server doesn't have server addresses.", cx)).into_any_element());
            return out;
        };
        let alive = self.alive();
        let mut col = v_flex().gap_2().px_2();
        if router.enabled && a.port == a.router_port {
            col = col.child(
                widgets::notice_bar(theme.warning, IconName::TriangleAlert, cx)
                    .child(
                        div().flex_1().min_w_0().text_sm().child(format!(
                            "This server uses port {}, the port players join on. Give it its own port so the router can take {}.",
                            a.port, a.port
                        )),
                    )
                    .when(alive, |r| r.child(widgets::caption("Stop it first.", cx).flex_none()))
                    .child(
                        Button::new("settings-move-port")
                            .outline()
                            .small()
                            .icon(IconName::ArrowRightLeft)
                            .label("Move it")
                            .disabled(alive)
                            .on_click(cx.listener(|this, _, window, cx| this.move_port(window, cx))),
                    ),
            );
        }
        let suffix = if router.domain.is_empty() { String::new() } else { format!(".{}", router.domain) };
        let n = self.addr_inputs.len();
        for (i, input) in self.addr_inputs.iter().enumerate() {
            let v = input.read(cx).value().to_string();
            let bare = !suffix.is_empty() && !v.contains('.');
            let full = Self::full_address(&v, &router.domain);
            let dns = self.dns_of(&full);
            col = col.child(
                h_flex()
                    .gap_2()
                    .child(div().when(bare, |d| d.w(rems(10.))).when(!bare, |d| d.flex_1().min_w_0()).child(Input::new(input).small()))
                    .when(bare, |r| {
                        r.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(suffix.clone()),
                        )
                    })
                    .child(div().flex_1())
                    .when_some(dns, |r, (ok, note)| {
                        r.child(widgets::chip(if ok { theme.success } else { theme.danger }).child(if ok { "✓ DNS".to_string() } else { note }))
                    })
                    .when(n > 1 || !v.is_empty(), |r| {
                        r.child(
                            Button::new(("settings-addr-remove", i))
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .tooltip("Remove")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.addr_inputs.len() > 1 {
                                        this.addr_inputs.remove(i);
                                    } else if let Some(f) = this.addr_inputs.first() {
                                        f.update(cx, |s, cx| s.set_value("", window, cx));
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            );
        }
        col = col
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("settings-addr-add")
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .label("Add another address")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let mut subs = std::mem::take(&mut this.form_subs);
                                this.push_addr(String::new(), &mut subs, window, cx);
                                this.form_subs = subs;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .when(!a.addresses.is_empty(), |r| {
                        r.child(
                            Button::new("settings-dns")
                                .ghost()
                                .small()
                                .icon(IconName::SearchCheck)
                                .label(if self.checking { "Checking…" } else { "Check DNS" })
                                .disabled(self.checking)
                                .on_click(cx.listener(|this, _, window, cx| this.check_dns(window, cx))),
                        )
                    }),
            )
            ;
        col = if !router.enabled {
            col.child(sentence("Server addresses are off. Turn them on in Hopper Server's Access & devices.", cx))
        } else if let Some(e) = router.error {
            col.child(div().text_sm().text_color(theme.danger).child(e))
        } else if let Some(p) = router.listening {
            col.child(sentence(
                format!(
                    "Players join on port {p}.{}",
                    if router.domain.is_empty() { " Set a domain in Hopper Server's Access & devices to type only names." } else { "" }
                ),
                cx,
            ))
        } else {
            col.child(sentence(format!("The router starts on port {} once a server has an address.", router.port), cx))
        };
        out.push(col.into_any_element());
        out
    }

    fn save_bar(&self, changes: &[String], alive: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let n = changes.len();
        let list = format!(
            "{n} unsaved change{}: {}{}",
            if n == 1 { "" } else { "s" },
            changes.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
            if n > 3 { "…" } else { "" }
        );
        h_flex()
            .flex_none()
            .gap_3()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(list))
                    .when(alive, |c| c.child(sentence("The server is running: restart it to apply.", cx))),
            )
            .child(
                Button::new("settings-discard")
                    .outline()
                    .small()
                    .label("Discard")
                    .disabled(self.saving)
                    .on_click(cx.listener(|this, _, window, cx| this.reset_form(window, cx))),
            )
            .child(
                Button::new("settings-save")
                    .primary()
                    .small()
                    .icon(IconName::Save)
                    .label(format!("Save {n}"))
                    .disabled(self.saving)
                    .on_click(cx.listener(|this, _, window, cx| this.save(None, window, cx))),
            )
    }
}

impl Render for SettingsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rem = window.rem_size();
        let theme = cx.theme().clone();
        if let (true, Load::Failed(e)) = (self.local(), &self.data) {
            let e = widgets::empty_state(IconName::TriangleAlert, "Can't read this server's settings", Some(e.clone().into()), cx);
            return div().size_full().p_4().child(e).into_any_element();
        }
        if let Some(e) = super::load_state(&self.data, cx) {
            return div().size_full().p_4().child(e).into_any_element();
        }
        let Some(d) = self.data.ready().cloned() else {
            return div().into_any_element();
        };
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut body: Vec<AnyElement> = Vec::new();
        if !query.is_empty() {
            let hits: Vec<String> = self
                .all_keys()
                .into_iter()
                .filter(|k| {
                    let sp = d.spec(k);
                    format!("{k} {} {}", sp.map_or("", |s| &s.label), sp.map_or("", |s| &s.description))
                        .to_lowercase()
                        .contains(&query)
                })
                .collect();
            let pages = page_hits(&query, self.local());
            let raw = self.search.read(cx).value().trim().to_string();
            // "0 settings" over a page that has it would say it isn't there.
            if !hits.is_empty() || pages.is_empty() {
                body.push(
                    div()
                        .px_2()
                        .pb_1()
                        .text_lg()
                        .font_semibold()
                        .child(format!("{} setting{} matching “{raw}”", hits.len(), if hits.len() == 1 { "" } else { "s" }))
                        .into_any_element(),
                );
            }
            body.extend(pages.iter().map(|(i, hint)| self.page_hit(*i, hint, cx)));
            if hits.is_empty() && pages.is_empty() {
                body.push(div().px_2().child(sentence("Nothing matches. Try the key name, like view-distance.", cx)).into_any_element());
            }
            for k in hits {
                body.push(self.field(&k, rem, cx));
            }
        } else {
            let (id, _, _, groups) = PAGES[self.page.min(PAGES.len() - 1)];
            body.push(div().px_2().text_lg().font_semibold().child(self.page_label(self.page.min(PAGES.len() - 1))).into_any_element());
            for (heading, keys) in groups {
                body.push(Self::heading(heading, cx).into_any_element());
                for k in *keys {
                    body.push(self.field(k, rem, cx));
                }
                if id == "general" && *heading == "Server list" && self.can_change_icon(cx) {
                    body.push(self.icon_row(cx));
                }
            }
            match id {
                "general" => {
                    body.extend(self.sleep(&d, cx));
                    if let Some(t) = self.target.clone().filter(|t| t.local.is_none()) {
                        body.extend(super::copy_remove::rows(&t, &self.store, self.alive(), cx));
                    }
                    body.extend(self.panel_options(window, cx));
                }
                "version" => body.extend(self.version.clone().map(IntoElement::into_any_element)),
                "network" if self.local() => {}
                "network" => {
                    body.extend(self.address(&d, cx));
                    body.extend(self.sleep_pointer(&d, cx));
                }
                "java" => body.extend(self.java_page(&d, rem, cx)),
                "all" => {
                    body.push(
                        div()
                            .px_2()
                            .pt_2()
                            .child(sentence("Every key in server.properties. Keys without a description here are shown by name.", cx))
                            .into_any_element(),
                    );
                    for k in self.all_keys() {
                        body.push(self.field(&k, rem, cx));
                    }
                }
                _ => {}
            }
        }
        let changes = self.changes(cx);
        let alive = self.alive();
        let bar = (!changes.is_empty()).then(|| self.save_bar(&changes, alive, cx));

        h_flex()
            .size_full()
            .items_start()
            .child(self.nav(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        div()
                            .id("settings-tab-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(
                                v_flex()
                                    .w_full()
                                    .max_w(rems(54.))
                                    .px_6()
                                    .py_4()
                                    .when_some(self.error.clone(), |c, e| {
                                        c.child(div().px_2().pb_2().text_sm().text_color(theme.danger).child(e))
                                    })
                                    .children(body),
                            ),
                    )
                    .children(bar),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{PAGE_WORDS, PAGES, clash_text, clashes, page_hits, port_check_path};

    #[test]
    fn only_values_saved_by_someone_else_ask_first() {
        let map = |a: &[(&str, &str)]| a.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let keys: Vec<String> = ["motd", "pvp", "gone"].map(str::to_string).into();
        let orig = map(&[("motd", "a"), ("pvp", "true"), ("gone", "1")]);
        let clash = clashes(&keys, &map(&[("motd", "b"), ("pvp", "true")]), &orig);
        assert_eq!(clash, ["motd"]);
        assert_eq!(
            clash_text(&clash),
            "motd changed in server.properties since you opened Settings. Saving puts your value in place of it."
        );
        assert!(clash_text(&["a", "b", "c", "d"].map(str::to_string)).starts_with("a, b, c… changed"));
    }

    #[test]
    fn a_search_finds_the_pages_that_arent_properties() {
        let ids = |q: &str| page_hits(q, false).iter().map(|(i, _)| PAGES[*i].0).collect::<Vec<_>>();
        assert_eq!(ids("memory"), ["java"]);
        assert_eq!(ids("sleep"), ["general"]);
        assert_eq!(ids("clon"), ["general"]);
        assert_eq!(ids("neoforge"), ["version"]);
        // Nothing sleeps or is copied on this PC.
        assert!(page_hits("sleep", true).is_empty() && page_hits("minecraft", true).len() == 1);
        assert!(ids("view-distance").is_empty());
        // Every page named here exists.
        assert!(PAGE_WORDS.iter().all(|(id, ..)| PAGES.iter().any(|p| p.0 == *id)));
    }

    #[test]
    fn a_port_is_checked_on_the_machine_the_server_runs_on() {
        assert_eq!(port_check_path("smp", 25566), "/servers/port-check?port=25566&skip=smp");
        assert_eq!(port_check_path("f94a:smp", 25566), "/servers/port-check?port=25566&skip=smp&node=f94a");
    }
}
