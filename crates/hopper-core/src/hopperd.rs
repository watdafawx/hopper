//! Talking to Hopper Server (`hopperd`, crates/hopperd): finding it on the
//! LAN, pairing, and the calls the desktop app makes for servers it runs:
//! their details and mods, power and console, and file transfers for sync.
//!
//! A server on a Hopper Server shows up in Hopper as a [`ServerInfo`] whose
//! `remote` is set. Its `root` is a stand-in (`hopperd:\<folder>`) that
//! keeps the folder name for matching and pairing; no local file exists
//! there, so anything that reads it directly finds nothing, quickly.

use crate::model::{ModInfo, SyncOp, SyncResult};
use crate::server::{Manager, ServerInfo};
use anyhow::{Context as _, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The panel's default port.
pub const PORT: u16 = 8790;
/// mDNS service hopperd announces.
pub const SERVICE: &str = "_hopperd._tcp.local.";
/// Upload chunk size (hopperd takes up to 32 MB).
const CHUNK: usize = 8 * 1024 * 1024;
/// Upload chunks for the panel's incoming folder (zips to make servers from).
const INCOMING_CHUNK: usize = 2 * 1024 * 1024 - 64 * 1024;
/// One chunk's limits. Sending it may take 5 minutes (8 MB at under
/// 30 KB/s), the reply then a minute (the panel answers as soon as the
/// chunk is written), the whole chunk 7 minutes. A connection that dies
/// quietly mid-chunk then ends in an error the upload recovers from,
/// instead of a wait of up to an hour that looks like a stuck task.
const CHUNK_SEND: Duration = Duration::from_secs(300);
const CHUNK_REPLY: Duration = Duration::from_secs(60);
const CHUNK_WAIT: Duration = Duration::from_secs(420);
/// Chunks in a row that may fail before an upload gives up.
const CHUNK_TRIES: u32 = 5;

/// Which Hopper Server a server is on, and its id there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// "https://192.168.50.3:8790"
    pub base: String,
    pub id: String,
    /// The panel's certificate authority (PEM), pinned at pairing.
    pub ca: String,
    /// Which paired panel ([`crate::settings::HopperPanel::id`]).
    pub panel: String,
}

/// Stand-in roots and the panels they're on, so code given only a path
/// (config compare, file copies, crash scan) can reach the server.
static REMOTES: std::sync::LazyLock<std::sync::Mutex<Vec<(PathBuf, Remote)>>> = std::sync::LazyLock::new(Default::default);

pub fn register(root: &Path, remote: &Remote) {
    let mut r = REMOTES.lock().unwrap_or_else(|e| e.into_inner());
    r.retain(|(p, _)| p != root);
    r.push((root.to_path_buf(), remote.clone()));
}

/// The server root `p` is in (or is), and its panel, when it's remote.
pub fn remote_of(p: &Path) -> Option<(PathBuf, Remote)> {
    if !is_remote_root(p) {
        return None;
    }
    REMOTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(root, _)| p.starts_with(root))
        .cloned()
}

/// `p` inside a remote server: the client, the server's id, and the path
/// relative to its folder.
pub fn locate(p: &Path) -> Option<anyhow::Result<(Client, String, String)>> {
    let (root, r) = remote_of(p)?;
    let rel = remote_rel(&root, p).unwrap_or_default();
    Some(Client::for_remote(&r).map(|c| (c, r.id.clone(), rel)))
}

/// Where the panel's web UI shows `p` (a file opens in its editor, a
/// folder in its file manager), when `p` is on a remote server.
pub fn web_url(p: &Path) -> Option<String> {
    let (root, r) = remote_of(p)?;
    let rel = remote_rel(&root, p).unwrap_or_default();
    let segs: Vec<String> = rel.split('/').filter(|s| !s.is_empty()).map(enc).collect();
    let file = segs.last().is_some_and(|l| l.contains('.'));
    let tab = if file { "edit" } else { "files" };
    let mut url = format!("{}/#/server/{}/{tab}", r.base, enc(&r.id));
    for s in segs {
        url.push('/');
        url.push_str(&s);
    }
    Some(url)
}

/// The panel's Settings > Mod sources page (where "mods from links" is
/// turned on), for the panel a remote server is on.
pub fn mod_sources_url(p: &Path) -> Option<String> {
    let (_, r) = remote_of(p)?;
    Some(format!("{}/#/settings/content", r.base))
}

/// The stand-in root for a server on a Hopper Server. The first panel's
/// servers keep `hopperd:\<folder>` (pairings are saved by it); others get
/// their panel's id in between (see [`panel_root`]).
pub fn remote_root(folder: &str) -> PathBuf {
    PathBuf::from(format!("hopperd:\\{folder}"))
}

/// [`remote_root`] for a server on panel `panel`.
pub fn panel_root(panel: &str, folder: &str) -> PathBuf {
    if panel.is_empty() { remote_root(folder) } else { PathBuf::from(format!("hopperd:\\@{panel}\\{folder}")) }
}

/// [`panel_root`] for a server on node `node` behind panel `panel`: the
/// node's id in between, so a folder with the same name on the main or on
/// another node is a different server.
pub fn node_root(panel: &str, node: &str, folder: &str) -> PathBuf {
    PathBuf::from(format!("hopperd:\\@{panel}\\@{node}\\{folder}"))
}

/// Between a node's id and its server's id on a main (hopperd's
/// `relay::SEP`): a node's server is `<node>:<server>` there.
pub const NODE_SEP: char = ':';

/// The node a server id on a paired panel lives on (`"f94a:smp"` →
/// `"f94a"`); `None` for the panel's own servers, whose ids never hold a
/// `:`.
pub fn node_of(id: &str) -> Option<&str> {
    let (n, s) = id.split_once(NODE_SEP)?;
    (!n.is_empty() && !s.is_empty() && !s.contains(NODE_SEP)).then_some(n)
}

/// Names of the nodes behind each paired panel, by (panel, node id), as
/// the panel's server list last named them.
static NODE_NAMES: std::sync::LazyLock<std::sync::Mutex<HashMap<(String, String), String>>> = std::sync::LazyLock::new(Default::default);

/// What node `node` behind panel `panel` is called ("oracle"); its id when
/// the panel hasn't named it.
pub fn node_name(panel: &str, node: &str) -> String {
    NODE_NAMES.lock().unwrap_or_else(|e| e.into_inner()).get(&(panel.to_string(), node.to_string())).cloned().unwrap_or_else(|| node.to_string())
}

/// A server pack update's `/pack/apply` body: the plan's id and the picks
/// when the panel kept the plan, else the whole plan with its mod choices
/// made (an older panel).
fn pack_apply_body(plan: &crate::server_pack_update::ServerPlan, picks: &crate::server_pack_update::Picks) -> Value {
    match &plan.plan_id {
        Some(plan_id) => json!({
            "plan_id": plan_id, "take": picks.take, "keep": picks.keep, "reset_versions": picks.reset_versions,
            "carry": picks.carry, "report": true,
        }),
        None => json!({ "plan": plan.picked(picks), "take": picks.take, "carry": picks.carry, "report": true }),
    }
}

/// The panel's `/crash/card` answer.
#[derive(Debug, Default)]
pub struct PanelCrash {
    pub card: Option<crate::crashdetect::Card>,
    pub crash: Option<crate::crashdetect::Crash>,
    pub names: std::collections::HashMap<String, String>,
    pub needs: std::collections::BTreeMap<String, crate::crashdetect::NeedStatus>,
}

fn panel_crash(mut v: Value) -> serde_json::Result<PanelCrash> {
    if let Some(Value::Array(entries)) = v.pointer_mut("/card/changes/entries") {
        for e in entries.iter_mut().filter(|e| e["kept"] == true) {
            e["backup"] = json!("kept");
        }
    }
    Ok(PanelCrash {
        card: serde_json::from_value(v["card"].take())?,
        crash: serde_json::from_value(v["crash"].take())?,
        names: serde_json::from_value(v["names"].take()).unwrap_or_default(),
        needs: serde_json::from_value(v["needs"].take()).unwrap_or_default(),
    })
}

/// The job a panel's answer started: a number for its own, `"<node>:7"`
/// for one a node runs (the main passes the node's job on under that id).
fn job_id(v: &Value) -> Option<String> {
    match &v["job"] {
        Value::Number(n) => n.as_u64().map(|n| n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// "rig" from "https://rig:8790", for a panel's default name.
pub fn host_name(base: &str) -> String {
    let host = base.split("://").nth(1).unwrap_or(base).split('/').next().unwrap_or("");
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    host.trim_matches(['[', ']']).to_string()
}

/// Whether the panel's `/auth/me` answer says this PC may delete or remove
/// servers there: the owner, a manager, or a paired PC the owner let manage
/// the panel. An answer without a role (an old panel) counts as yes; the
/// panel still checks.
pub fn may_manage(me: &Value) -> bool {
    match me["role"].as_str() {
        Some("owner" | "manager") | None => true,
        Some("device") => me["manage"].as_bool().unwrap_or(false),
        Some(_) => false,
    }
}

/// What a plain paired PC is told when it can't delete or remove servers
/// (`verb`: "delete" or "remove"). The panel says the same when asked.
pub fn cant_manage_text(host: &str, verb: &str) -> String {
    format!(
        "This PC can't {verb} servers on {host}. In Hopper Server on {host}, open Settings › Access & devices and allow this PC to manage it, or {verb} the server there."
    )
}

pub fn is_remote_root(p: &Path) -> bool {
    p.to_string_lossy().starts_with("hopperd:")
}

/// `https://host:8790` from what was typed ("rig", "rig:8790", a URL).
/// An old `http://` address is moved to HTTPS.
pub fn base_url(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    let url = match url.split_once("://") {
        Some(("http", rest)) | Some(("https", rest)) => format!("https://{rest}"),
        Some(_) => url.to_string(),
        None => format!("https://{url}"),
    };
    let after = url.split("://").nth(1).unwrap_or("");
    let host = after.split('/').next().unwrap_or("");
    // No port given: hopperd's.
    let has_port = host.rsplit_once(':').is_some_and(|(_, p)| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty());
    if has_port || host.is_empty() { url } else { format!("{url}:{PORT}") }
}

/// The addresses to try, in order, for what was typed. A web address with
/// no port (`https://hopper.example.com`) is most likely a panel behind a
/// reverse proxy on 443, so that comes first, then hopperd's own port.
/// Everything else has one answer: [`base_url`]. An `http://` address with
/// no port stays on hopperd's port, as before: the panel only speaks HTTPS,
/// and a proxy's port 80 just redirects. Each address names its port, so
/// what pairing saves never needs probing again.
pub fn candidates(url: &str) -> Vec<String> {
    let base = base_url(url);
    let t = url.trim();
    let Some(rest) = t.strip_prefix("https://") else { return vec![base] };
    let host = rest.split('/').next().unwrap_or("");
    let has_port = host.rsplit_once(':').is_some_and(|(_, p)| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    if host.is_empty() || has_port {
        return vec![base];
    }
    vec![format!("https://{host}:443"), base]
}

/// Whether a saved panel address and a typed one are the same panel.
pub fn same_panel(saved: &str, typed: &str) -> bool {
    let saved = base_url(saved);
    candidates(typed).iter().any(|c| *c == saved)
}

/// The first of [`candidates`] that `check` accepts, with what it gave.
/// `check` gets how long to wait for the connection to open: short on the
/// first of several tries ([`PROBE_WAIT`]), so a wrong guess doesn't hold
/// pairing up; the last (or only) one gets the normal [`CONNECT_WAIT`]. When
/// all fail, the error names every address.
fn first_reachable<T>(url: &str, check: impl Fn(&str, Duration) -> anyhow::Result<T>) -> anyhow::Result<(String, T)> {
    let tries = candidates(url);
    if tries.len() == 1 {
        let base = tries.into_iter().next().unwrap_or_default();
        return check(&base, CONNECT_WAIT).map(|v| (base, v));
    }
    let mut errors = Vec::new();
    for (i, base) in tries.iter().enumerate() {
        let wait = if i + 1 < tries.len() { PROBE_WAIT } else { CONNECT_WAIT };
        match check(base, wait) {
            Ok(v) => return Ok((base.clone(), v)),
            Err(e) => errors.push(format!("{base}: {e:#}")),
        }
    }
    bail!("No Hopper Server found at {}. Tried {}", tries.join(" or "), errors.join("; "))
}

/// Whether `base`'s host is a LAN, Tailscale or local name: the panel's
/// own certificate covers those. A public domain has a Let's Encrypt one.
fn private_host(base: &str) -> bool {
    let host = base.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("");
    let host = host.rsplit_once(':').map_or(host, |(h, p)| if p.chars().all(|c| c.is_ascii_digit()) { h } else { host });
    let host = host.trim_matches(['[', ']']);
    host.parse::<std::net::IpAddr>().is_ok() || !host.contains('.') || host.ends_with(".local") || host.ends_with(".ts.net")
}

/// How to trust the panel's certificate.
#[derive(Clone)]
enum Trust {
    /// Its own CA (PEM), pinned at pairing.
    Pinned(String),
    /// The normal web roots (Let's Encrypt on a public domain).
    Web,
    /// Anything: only to fetch the CA before pairing.
    Unverified,
}

fn trust_for(base: &str, ca: &str) -> Trust {
    if !ca.trim().is_empty() && private_host(base) { Trust::Pinned(ca.to_string()) } else { Trust::Web }
}

/// How long to wait for a connection to open (name lookup, then TCP and
/// the TLS handshake), for the reply to start, and for a whole request. A
/// panel on the other side of the world, behind a proxy, can take a few
/// seconds just to open a connection; each step gets its own limit so an
/// error can say which step it was.
const CONNECT_WAIT: Duration = Duration::from_secs(10);
const REPLY_WAIT: Duration = Duration::from_secs(20);
const CALL_WAIT: Duration = Duration::from_secs(30);
/// The same for a mod update check on a Hopper Server that answers only
/// once it's done.
const CHECK_WAIT: Duration = Duration::from_secs(120);
/// How long the first of several guessed addresses may take to connect,
/// so a wrong guess doesn't hold pairing up.
const PROBE_WAIT: Duration = Duration::from_secs(5);
/// Pauses before opening a connection again after one didn't open.
const RETRY_PAUSES: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];

/// An agent for normal calls to `base`.
fn agent_with(base: &str, trust: &Trust) -> ureq::Agent {
    agent_timed(base, CONNECT_WAIT, Some(REPLY_WAIT), CALL_WAIT, trust)
}

/// `connect`: how long the name lookup and opening the connection may each
/// take. `reply`: how long to wait for the reply to start. `total`: the
/// whole request.
fn agent_timed(base: &str, connect: Duration, reply: Option<Duration>, total: Duration, trust: &Trust) -> ureq::Agent {
    agent_limits(base, connect, None, reply, total, trust)
}

/// An agent for upload chunks (see [`CHUNK_SEND`]).
fn agent_chunk(base: &str, trust: &Trust) -> ureq::Agent {
    agent_limits(base, CONNECT_WAIT, Some(CHUNK_SEND), Some(CHUNK_REPLY), CHUNK_WAIT, trust)
}

/// [`agent_timed`], with `send` limiting how long the request body may
/// take to go out.
fn agent_limits(base: &str, connect: Duration, send: Option<Duration>, reply: Option<Duration>, total: Duration, trust: &Trust) -> ureq::Agent {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let tls = match trust {
        Trust::Pinned(pem) => match Certificate::from_pem(pem.as_bytes()) {
            Ok(c) => TlsConfig::builder().root_certs(RootCerts::Specific(std::sync::Arc::new(vec![c]))).build(),
            // A broken pin trusts nothing rather than everything.
            Err(_) => TlsConfig::builder().root_certs(RootCerts::Specific(std::sync::Arc::new(Vec::new()))).build(),
        },
        Trust::Web => TlsConfig::builder().root_certs(RootCerts::WebPki).build(),
        Trust::Unverified => TlsConfig::builder().disable_verification(true).build(),
    };
    // A public address goes through the PC's proxy when it has one, as the
    // browser does; a LAN or Tailscale panel is always reached directly.
    let proxy = if private_host(base) { None } else { ureq::Proxy::try_from_env() };
    ureq::Agent::config_builder()
        .timeout_global(Some(total))
        .timeout_resolve(Some(connect))
        .timeout_connect(Some(connect))
        .timeout_send_body(send)
        .timeout_recv_response(reply)
        .user_agent(concat!("Hopper/", env!("CARGO_PKG_VERSION")))
        .proxy(proxy)
        .http_status_as_error(false)
        .tls_config(tls)
        .build()
        .into()
}

/// What a PC the panel no longer knows is told.
const UNKNOWN_PC: &str = "Hopper Server doesn't know this PC any more. Pair again in Settings › Servers.";

/// Which step of a request failed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// Looking up the address.
    Lookup,
    /// Opening the connection: TCP, then the TLS handshake.
    Connect,
    /// The certificate or the TLS handshake was refused.
    Tls,
    /// Sending the request.
    Send,
    /// Waiting for or reading the reply.
    Reply,
    /// Something else (the whole request ran out of time, a broken reply).
    Other,
}

impl Step {
    fn of(e: &ureq::Error) -> Step {
        use std::io::ErrorKind as K;
        use ureq::Timeout as T;
        match e {
            ureq::Error::HostNotFound | ureq::Error::Timeout(T::Resolve) => Step::Lookup,
            // Windows' "No such host is known" and friends (WSAHOST_NOT_FOUND
            // to WSANO_DATA); elsewhere getaddrinfo's own message.
            ureq::Error::Io(io)
                if matches!(io.raw_os_error(), Some(11001..=11004))
                    || io.to_string().contains("failed to lookup address") =>
            {
                Step::Lookup
            }
            ureq::Error::Timeout(T::Connect) | ureq::Error::ConnectionFailed | ureq::Error::ConnectProxyFailed(_) => {
                Step::Connect
            }
            ureq::Error::Io(io)
                if matches!(
                    io.kind(),
                    K::ConnectionRefused | K::HostUnreachable | K::NetworkUnreachable | K::AddrNotAvailable
                ) =>
            {
                Step::Connect
            }
            ureq::Error::Tls(_) | ureq::Error::Rustls(_) => Step::Tls,
            ureq::Error::Timeout(T::SendRequest | T::SendBody) => Step::Send,
            ureq::Error::Timeout(T::RecvResponse | T::RecvBody) | ureq::Error::BodyStalled => Step::Reply,
            _ => Step::Other,
        }
    }

    /// Whether nothing was sent yet, so trying again can't run a request
    /// twice, and a second try may get through.
    fn retry(self) -> bool {
        matches!(self, Step::Lookup | Step::Connect)
    }

    fn says(self) -> &'static str {
        match self {
            Step::Lookup => "looking up the address failed",
            Step::Connect => "the connection didn't open",
            Step::Tls => "the secure connection was refused",
            Step::Send => "sending the request stalled",
            Step::Reply => "no reply came",
            Step::Other => "the request failed",
        }
    }
}

/// Sends a request made by `f`, opening the connection again after a short
/// pause when it couldn't be opened: a far-away panel on a lossy link
/// sometimes loses a new connection that the next try gets through. Only
/// failures before anything was sent are tried again, so a POST never runs
/// twice. The error says which step failed and how long it took, and for a
/// connection that didn't open, how long the lookup and TCP took on their
/// own, so a report shows whether DNS, TCP or the TLS handshake stalled.
fn send(
    base: &str,
    retry: bool,
    f: impl FnMut() -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> anyhow::Result<ureq::http::Response<ureq::Body>> {
    send_with(base, retry, f, std::thread::sleep, probe)
}

/// [`send`] with the pause and the connection check passed in.
fn send_with<R>(
    base: &str,
    retry: bool,
    mut f: impl FnMut() -> Result<R, ureq::Error>,
    mut sleep: impl FnMut(Duration),
    check: impl Fn(&str) -> String,
) -> anyhow::Result<R> {
    let first = Instant::now();
    let mut tries = 0;
    loop {
        let start = Instant::now();
        let e = match f() {
            Ok(r) => return Ok(r),
            Err(e) => e,
        };
        let took = start.elapsed();
        let step = Step::of(&e);
        // A try that ran out of time is tried once more, not twice, so a
        // panel that's switched off doesn't keep the answer waiting long.
        let most = if took >= CONNECT_WAIT / 2 { 1 } else { RETRY_PAUSES.len() };
        if retry && step.retry() && tries < most {
            sleep(RETRY_PAUSES[tries]);
            tries += 1;
            continue;
        }
        let mut msg = format!("{} after {:.1} s ({e})", step.says(), took.as_secs_f32());
        if tries > 0 {
            msg.push_str(&format!(", tried {} times in {:.0} s", tries + 1, first.elapsed().as_secs_f32()));
        }
        if step == Step::Connect {
            msg.push_str(&format!("; {}", check(base)));
        }
        return Err(anyhow::anyhow!(msg).context(format!("can't reach Hopper Server at {base}")));
    }
}

/// Looks up `base`'s host and opens a plain TCP connection to it, timing
/// each, to tell apart a slow lookup, a blocked port and a TLS handshake
/// that stalls after TCP opened. Skipped behind a proxy (it would test
/// another path than the one Hopper uses).
fn probe(base: &str) -> String {
    use std::net::ToSocketAddrs as _;
    if !private_host(base) && ureq::Proxy::try_from_env().is_some() {
        return "sent through the PC's proxy".into();
    }
    let after = base.split("://").nth(1).unwrap_or(base);
    let authority = after.split('/').next().unwrap_or("").to_string();
    let start = Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    let lookup = authority.clone();
    std::thread::spawn(move || {
        let _ = tx.send(lookup.to_socket_addrs().map(|a| a.collect::<Vec<_>>()));
    });
    let addrs = match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(a)) if !a.is_empty() => a,
        Ok(Ok(_)) | Ok(Err(_)) => return format!("checked again: the address lookup found nothing ({:.1} s)", start.elapsed().as_secs_f32()),
        Err(_) => return "checked again: the address lookup took over 5 s".into(),
    };
    let looked = start.elapsed();
    let ips = addrs.iter().map(|a| a.ip().to_string()).collect::<Vec<_>>().join(", ");
    let start = Instant::now();
    for a in &addrs {
        if std::net::TcpStream::connect_timeout(a, Duration::from_secs(5)).is_ok() {
            return format!(
                "checked again: lookup {:.1} s ({ips}), TCP {:.1} s, so the TLS handshake is what stalled",
                looked.as_secs_f32(),
                start.elapsed().as_secs_f32()
            );
        }
    }
    format!(
        "checked again: lookup {:.1} s ({ips}), TCP didn't open in {:.1} s",
        looked.as_secs_f32(),
        start.elapsed().as_secs_f32()
    )
}

/// "AB:CD:…" of a PEM certificate, worked out here (never taken from what
/// the panel says about itself).
pub fn fingerprint_of(pem: &str) -> Option<String> {
    use base64::Engine as _;
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    Some(crate::tls::fingerprint(&der))
}

/// A paired Hopper Server.
pub struct Client {
    pub base: String,
    /// Which paired panel ([`crate::settings::HopperPanel::id`]).
    pub panel: String,
    token: String,
    ca: String,
    agent: ureq::Agent,
    /// For file transfers, which take as long as they take.
    slow: ureq::Agent,
    /// For upload chunks, each with its own limits.
    chunk: ureq::Agent,
    /// With a pinned CA: the same agents checking with the web roots,
    /// for when the panel answers with a Let's Encrypt certificate (its
    /// automatic certificate, served to the internet by IP or name).
    web: Option<std::sync::OnceLock<(ureq::Agent, ureq::Agent, ureq::Agent)>>,
    /// The last answer came with the web roots, so start with them.
    on_web: std::sync::atomic::AtomicBool,
    /// What the panel says it can do (its hello), asked once.
    caps: std::sync::OnceLock<Vec<String>>,
}

/// An answer from `GET /changes` ([`Client::changes`]).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct PanelChanges {
    /// The panel's run: a new one means start over.
    pub boot: String,
    /// The place to ask from next time.
    pub rev: u64,
    /// Changes were missed: reload everything shown.
    pub reset: bool,
    pub changes: Vec<PanelChange>,
}

/// One change: what about which server (`None`: the panel, or its list).
#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct PanelChange {
    pub server: Option<String>,
    /// `list`, `server`, `mods`, `configs`, `files`, `backups`, `schedule`,
    /// `players`, `worlds`, `panel`, or `*` for anything.
    pub areas: Vec<String>,
}

impl PanelChange {
    pub fn touches(&self, area: &str) -> bool {
        self.areas.iter().any(|a| a == area || a == "*")
    }
}

/// The reply's JSON, or its `error` as the error.
fn reply(resp: anyhow::Result<ureq::http::Response<ureq::Body>>) -> anyhow::Result<Value> {
    let mut resp = resp?;
    let status = resp.status().as_u16();
    let retry_after = resp.headers().get("retry-after").and_then(|h| h.to_str().ok()).and_then(|s| s.trim().parse().ok());
    let text = match resp.body_mut().read_to_string() {
        Ok(t) => t,
        // Half an answer isn't an empty one.
        Err(e) if status < 300 => return Err(anyhow::Error::new(e).context("Hopper Server's answer stopped part way")),
        Err(_) => String::new(),
    };
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    match status {
        200..=299 => Ok(v),
        401 => bail!(UNKNOWN_PC),
        // axum's own refusal is plain text, no JSON error.
        413 => Err(Refused { status, retry_after, msg: "Hopper Server turned the request away: it was too large.".into() }.into()),
        _ => Err(Refused {
            status,
            retry_after,
            msg: v["error"].as_str().map(str::to_string).unwrap_or_else(|| format!("Hopper Server answered {status}")),
        }
        .into()),
    }
}

/// The calls to Hopper Servers that fail right now, each since when, so the
/// log says once that one started failing and once that it answers again, not
/// every retry in between.
#[derive(Default)]
struct Outages(HashMap<String, Instant>);

impl Outages {
    /// The line to log for a GET of `path` that waited `waited` and ended at
    /// `now`, if it's news. Only the route: a query can hold what the player
    /// typed.
    fn note(&mut self, base: &str, path: &str, err: Option<&anyhow::Error>, waited: Duration, now: Instant) -> Option<String> {
        let route = format!("GET {base}{}", path.split('?').next().unwrap_or_default());
        // An older panel without the route answered.
        let err = err.filter(|e| !Refused::of(e).is_some_and(|r| matches!(r.status, 404 | 405)));
        match err {
            Some(_) if self.0.contains_key(&route) => None,
            Some(e) => {
                let line = format!("{route} failed after {:.1} s: {e:#}", waited.as_secs_f32());
                self.0.insert(route, now);
                Some(line)
            }
            None => self.0.remove(&route).map(|since| format!("{route} answers again, after {} s", now.duration_since(since).as_secs())),
        }
    }
}

/// A Hopper Server's refusal, with its status: callers tell "slow down"
/// (429, with how long to wait) and "no such route" (404, an older panel)
/// from other failures. It reads as the panel's own message.
#[derive(Debug)]
pub struct Refused {
    pub status: u16,
    /// Seconds to wait, from the reply's Retry-After.
    pub retry_after: Option<u64>,
    pub msg: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Refused {}

impl Refused {
    /// The refusal in `e`, when it is one.
    pub fn of(e: &anyhow::Error) -> Option<&Refused> {
        e.chain().find_map(|c| c.downcast_ref::<Refused>())
    }

    /// Seconds to wait when `e` is the panel asking to slow down (429).
    pub fn slow_down(e: &anyhow::Error) -> Option<u64> {
        Refused::of(e).filter(|r| r.status == 429).map(|r| r.retry_after.unwrap_or(60).clamp(1, 120))
    }
}

/// Panels that answered 429: when asking them is fine again.
static PAUSED: std::sync::LazyLock<std::sync::Mutex<HashMap<String, Instant>>> = std::sync::LazyLock::new(Default::default);

/// Seconds left of `base`'s pause, if it is paused.
fn pause_left(base: &str) -> Option<u64> {
    let m = PAUSED.lock().unwrap_or_else(|e| e.into_inner());
    let left = m.get(base)?.checked_duration_since(Instant::now())?;
    Some(left.as_secs().max(1))
}

/// Leaves `base` alone for `secs` (at least 1, at most a minute).
fn pause_for(base: &str, secs: u64) {
    PAUSED.lock().unwrap_or_else(|e| e.into_inner()).insert(base.to_string(), Instant::now() + Duration::from_secs(secs.clamp(1, 60)));
}

/// How long a kept mod list may stand when nothing says it changed: a
/// Hopper Server too old to send change events says nothing when only a
/// mod's record (its side, its name) changed.
const MOD_LIST_FOR: Duration = Duration::from_secs(600);

/// One server's `mods?off=1` answer, shared by everything that compares with
/// it. It stands while the server's mods folder has the same fingerprint and
/// no change was heard of ([`forget_mods`]); each new look asks only for the
/// fingerprint.
#[derive(Default)]
struct ModList {
    /// Goes up with each change heard of.
    changes: std::sync::atomic::AtomicU64,
    /// Held while asking, so views that ask at once wait for one answer.
    kept: std::sync::Mutex<ModsKept>,
}

#[derive(Default)]
struct ModsKept {
    /// The list, its fingerprint, the `changes` it was read at, and when.
    list: Option<(Vec<ModInfo>, Option<u64>, u64, Instant)>,
    /// When the panel was last asked, and why that failed if it did.
    asked: Option<(Instant, Option<String>)>,
}

impl ModList {
    fn get(
        &self,
        stamp: impl FnOnce() -> anyhow::Result<Option<u64>>,
        read: impl FnOnce() -> anyhow::Result<Vec<ModInfo>>,
    ) -> anyhow::Result<Vec<ModInfo>> {
        let wanted = Instant::now();
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let changes = self.changes.load(std::sync::atomic::Ordering::SeqCst);
        let ModsKept { list, asked } = &mut *kept;
        let good = list.as_ref().filter(|(_, _, c, at)| *c == changes && at.elapsed() < MOD_LIST_FOR);
        // Someone else asked after this call began: that answer is as new.
        if let Some((at, failed)) = asked
            && *at >= wanted
        {
            match (failed, good) {
                (Some(why), _) => bail!("{why}"),
                (None, Some((mods, ..))) => return Ok(mods.clone()),
                (None, None) => {}
            }
        }
        let now = Instant::now();
        let got = stamp().and_then(|s| match good {
            Some((mods, was, ..)) if s.is_some() && *was == s => Ok((mods.clone(), None)),
            _ => read().map(|mods| (mods.clone(), Some((mods, s, changes, now)))),
        });
        match got {
            Ok((mods, fresh)) => {
                if fresh.is_some() {
                    *list = fresh;
                }
                *asked = Some((now, None));
                Ok(mods)
            }
            Err(e) => {
                // "Slow down" keeps its own kind of error for each caller:
                // asking again is refused here, without the panel.
                *asked = Refused::slow_down(&e).is_none().then(|| (Instant::now(), Some(format!("{e:#}"))));
                Err(e)
            }
        }
    }
}

static MOD_LISTS: std::sync::LazyLock<std::sync::Mutex<HashMap<(String, String), std::sync::Arc<ModList>>>> =
    std::sync::LazyLock::new(Default::default);

fn mod_list(base: &str, id: &str) -> std::sync::Arc<ModList> {
    MOD_LISTS.lock().unwrap_or_else(|e| e.into_inner()).entry((base.to_string(), id.to_string())).or_default().clone()
}

/// The server's mods changed (here, or its panel says so): the kept list is
/// read again the next time it's wanted.
pub fn forget_mods(r: &Remote) {
    mod_list(&base_url(&r.base), &r.id).changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod outage_tests {
    use super::*;

    #[test]
    fn an_outage_is_logged_when_it_starts_and_when_it_ends() {
        let (mut o, t) = (Outages::default(), Instant::now());
        let at = |s| t + Duration::from_secs(s);
        let wait = Duration::from_millis(20_040);
        let e = anyhow::anyhow!("no answer").context("can't reach it");
        let mut note = |path: &str, e: Option<&anyhow::Error>, s| o.note("https://a:1", path, e, wait, at(s));
        assert_eq!(note("/x?q=secret", None, 0), None);
        assert_eq!(note("/x?q=secret", Some(&e), 0).as_deref(), Some("GET https://a:1/x failed after 20.0 s: can't reach it: no answer"));
        // Its retries say nothing, whatever they ask; another call does.
        assert_eq!(note("/x?q=other", Some(&e), 5), None);
        assert!(note("/y", Some(&e), 6).is_some());
        assert_eq!(note("/x", None, 40).as_deref(), Some("GET https://a:1/x answers again, after 40 s"));
        assert_eq!(note("/x", None, 41), None);
        // It fails again later: news again.
        assert!(note("/x", Some(&e), 50).is_some());
        // A panel without the route answered.
        let old = Refused { status: 404, retry_after: None, msg: "not found".into() }.into();
        assert_eq!(note("/z", Some(&old), 51), None);
    }
}

#[cfg(test)]
mod mod_list_tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    #[test]
    fn views_share_one_mod_list_until_the_mods_change() {
        let (l, reads) = (ModList::default(), AtomicU32::new(0));
        let read = || {
            reads.fetch_add(1, SeqCst);
            Ok(vec![ModInfo::default()])
        };
        let get = |s: Option<u64>| l.get(|| Ok(s), read).unwrap().len();
        assert_eq!((get(Some(1)), get(Some(1)), reads.load(SeqCst)), (1, 1, 1));
        // Another fingerprint, or a change that left the jars alone.
        get(Some(2));
        assert_eq!(reads.load(SeqCst), 2);
        l.changes.fetch_add(1, SeqCst);
        get(Some(2));
        get(Some(2));
        assert_eq!(reads.load(SeqCst), 3);
        // A panel that sends no fingerprint is read each time.
        get(None);
        get(None);
        assert_eq!(reads.load(SeqCst), 5);
    }

    #[test]
    fn views_that_ask_at_once_wait_for_one_answer() {
        let ask = |fails: bool| {
            let (l, stamps, reads) = (ModList::default(), AtomicU32::new(0), AtomicU32::new(0));
            let all = std::sync::Barrier::new(8);
            std::thread::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|| {
                        all.wait();
                        let r = l.get(
                            || {
                                stamps.fetch_add(1, SeqCst);
                                // Long enough for the others to be waiting.
                                std::thread::sleep(Duration::from_millis(300));
                                if fails { bail!("no reply came") }
                                Ok(Some(1))
                            },
                            || {
                                reads.fetch_add(1, SeqCst);
                                Ok(Vec::new())
                            },
                        );
                        assert_eq!(r.is_err(), fails);
                    });
                }
            });
            (stamps.load(SeqCst), reads.load(SeqCst))
        };
        // (One that comes just after the first asked looks at the
        // fingerprint once more, for all the rest.)
        let (stamps, reads) = ask(false);
        assert!(stamps <= 2 && reads == 1, "{stamps} {reads}");
        // One that ran out of time isn't waited out eight times in a row.
        assert_eq!(ask(true), (1, 0));
    }
}

/// Which of a client's agents a request goes through.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    /// A normal call, answered within seconds.
    Call,
    /// A whole file going one way, as long as it takes.
    Slow,
    /// One upload chunk.
    Chunk,
}

impl Client {
    /// `ca`: the panel's certificate authority, pinned at pairing.
    pub fn new(url: &str, token: &str, ca: &str) -> Self {
        let base = base_url(url);
        let trust = trust_for(&base, ca);
        Client {
            agent: agent_with(&base, &trust),
            // No limit on the reply: a download takes as long as it takes.
            slow: agent_timed(&base, CONNECT_WAIT, None, Duration::from_secs(3600), &trust),
            chunk: agent_chunk(&base, &trust),
            web: matches!(trust, Trust::Pinned(_)).then(std::sync::OnceLock::new),
            on_web: Default::default(),
            caps: Default::default(),
            base,
            panel: String::new(),
            token: token.to_string(),
            ca: ca.to_string(),
        }
    }

    /// A paired panel, when its token is saved.
    pub fn for_panel(p: &crate::settings::HopperPanel) -> Option<Client> {
        // Turned off: no client, so nothing can ask it anything.
        if p.off || crate::panel::hopperd_off(&p.id) {
            return None;
        }
        let url = if p.id.is_empty() {
            std::env::var("HOPPER_PANEL_URL").ok().filter(|u| !u.trim().is_empty()).unwrap_or_else(|| p.url.clone())
        } else {
            p.url.clone()
        };
        if url.trim().is_empty() {
            return None;
        }
        let mut c = Client::new(&url, &crate::panel::hopperd_token_for(&p.id)?, &p.ca);
        c.panel = p.id.clone();
        Some(c)
    }

    /// The token, to make a [`crate::panel::HopperServer`] from this client.
    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn ca(&self) -> &str {
        &self.ca
    }

    /// The first paired panel.
    pub fn from_settings(s: &crate::settings::Settings) -> Option<Client> {
        s.hopper_panels_on().next().and_then(Client::for_panel)
    }

    /// For a server on this panel.
    pub fn for_remote(r: &Remote) -> anyhow::Result<Client> {
        if crate::panel::hopperd_off(&r.panel) {
            bail!("This Hopper Server is turned off in Settings › Servers.");
        }
        let token =
            crate::panel::hopperd_token_for(&r.panel).context("Pair with the Hopper Server first (Settings → Servers).")?;
        let mut c = Client::new(&r.base, &token, &r.ca);
        c.panel = r.panel.clone();
        Ok(c)
    }

    fn url(&self, path: &str) -> String {
        // Paths are relative to /api/v1; passing the prefix too 404s.
        debug_assert!(!path.starts_with("/api/"), "hopperd path {path} already has the /api/v1 prefix");
        format!("{}/api/v1{path}", self.base)
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// [`send`] with this panel's agent (`slow` for file transfers). A
    /// pinned panel may answer with its Let's Encrypt certificate instead
    /// of its own (from the internet, by its public IP or name), or the
    /// other way round when that's switched off: a certificate the one
    /// check refuses is tried with the other, which is kept for next time.
    fn send_via(
        &self,
        lane: Lane,
        f: impl Fn(&ureq::Agent) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> anyhow::Result<ureq::http::Response<ureq::Body>> {
        use std::sync::atomic::Ordering::Relaxed;
        let pick = |web: bool| -> &ureq::Agent {
            let (a, s, c) = match (&self.web, web) {
                (Some(w), true) => {
                    let (a, s, c) = w.get_or_init(|| {
                        (
                            agent_with(&self.base, &Trust::Web),
                            agent_timed(&self.base, CONNECT_WAIT, None, Duration::from_secs(3600), &Trust::Web),
                            agent_chunk(&self.base, &Trust::Web),
                        )
                    });
                    (a, s, c)
                }
                _ => (&self.agent, &self.slow, &self.chunk),
            };
            match lane {
                Lane::Call => a,
                Lane::Slow => s,
                Lane::Chunk => c,
            }
        };
        // A panel that said "slow down" is left alone until its minute is
        // over. Answers it refused still count towards its limit, so asking
        // again at once keeps it refusing (a page redrawing in a loop kept
        // one at 429 for minutes).
        if lane == Lane::Call
            && let Some(left) = pause_left(&self.base)
        {
            return Err(Refused { status: 429, retry_after: Some(left), msg: "Too many requests. Wait a minute.".into() }.into());
        }
        let web = self.on_web.load(Relaxed);
        let sent = match send(&self.base, true, || f(pick(web))) {
            Err(e) if self.web.is_some() && cert_rejected(&e) => match send(&self.base, true, || f(pick(!web))) {
                Ok(r) => {
                    self.on_web.store(!web, Relaxed);
                    Ok(r)
                }
                Err(_) => Err(e),
            },
            r => r,
        };
        if lane == Lane::Call
            && let Ok(r) = &sent
            && r.status().as_u16() == 429
        {
            let secs = r.headers().get("retry-after").and_then(|h| h.to_str().ok()).and_then(|s| s.trim().parse().ok()).unwrap_or(60);
            pause_for(&self.base, secs);
        }
        sent
    }

    pub fn get(&self, path: &str) -> anyhow::Result<Value> {
        let t = Instant::now();
        let r = reply(self.send_via(Lane::Call, |a| a.get(&self.url(path)).header("Authorization", &self.auth()).call()));
        // With RUST_LOG=hopper_core::hopperd=debug: each call and how long
        // it took, to see what a slow page is waiting for.
        log::debug!("GET {path}: {:.0} ms{}", t.elapsed().as_secs_f64() * 1000.0, if r.is_err() { " (failed)" } else { "" });
        self.note(path, t, &r);
        r
    }

    /// Logs how the GET of `path`, asked at `t`, went when that's news (see
    /// [`Outages`]).
    fn note(&self, path: &str, t: Instant, r: &anyhow::Result<Value>) {
        static OUT: std::sync::LazyLock<std::sync::Mutex<Outages>> = std::sync::LazyLock::new(Default::default);
        let now = Instant::now();
        let news = OUT.lock().unwrap_or_else(|e| e.into_inner()).note(&self.base, path, r.as_ref().err(), now - t, now);
        match news {
            Some(line) if r.is_err() => log::warn!("{line}"),
            Some(line) => log::info!("{line}"),
            None => {}
        }
    }

    pub fn post(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        reply(self.send_via(Lane::Call, |a| a.post(&self.url(path)).header("Authorization", &self.auth()).send_json(&body)))
    }

    /// [`Client::post`] for a call the panel answers late (a relay test or a
    /// setup step that signs in to a VPS): waits up to `wait`.
    pub fn post_wait(&self, path: &str, body: Value, wait: Duration) -> anyhow::Result<Value> {
        let url = self.url(path);
        reply(self.send_via(Lane::Slow, |slow| {
            slow.post(&url).config().timeout_global(Some(wait)).build().header("Authorization", &self.auth()).send_json(&body)
        }))
    }

    pub fn put(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        reply(self.send_via(Lane::Call, |a| a.put(&self.url(path)).header("Authorization", &self.auth()).send_json(&body)))
    }

    pub fn delete(&self, path: &str) -> anyhow::Result<Value> {
        reply(self.send_via(Lane::Call, |a| a.delete(&self.url(path)).header("Authorization", &self.auth()).call()))
    }

    /// Unpairs this PC in the panel, so it leaves Access & devices and the
    /// token stops working there. Panels before this route answer 403.
    pub fn unpair(&self) -> anyhow::Result<()> {
        self.delete("/devices/me").map(|_| ())
    }

    /// Starts a job with a POST and follows it to the end (see [`Client::follow`]).
    pub fn run_job(&self, path: &str, body: Value, job: &crate::jobs::Job) -> anyhow::Result<Value> {
        let v = self.post(path, body)?;
        let id = job_id(&v).context("Hopper Server didn't start a job")?;
        self.follow(&id, job)
    }

    /// The panel's update check of a server's mods (`GET mods/updates`), the
    /// pack's own included; `force` checks again. It takes longer than a
    /// normal answer may on a big pack, so the panel runs it as a job; one
    /// too old for that sends the answer itself, once it has it.
    pub fn mod_updates(&self, id: &str, force: bool) -> anyhow::Result<Value> {
        let path = Self::server_path(id, if force { "/mods/updates?pack=1&job=1&force=1" } else { "/mods/updates?pack=1&job=1" });
        let t = Instant::now();
        let r = reply(self.send_via(Lane::Call, |a| {
            a.get(&self.url(&path))
                .config()
                .timeout_global(Some(CHECK_WAIT))
                .timeout_recv_response(Some(CHECK_WAIT))
                .build()
                .header("Authorization", &self.auth())
                .call()
        }))
        .and_then(|v| match job_id(&v) {
            Some(job) => self.follow_each(&job, &crate::jobs::Jobs::default().start("update check"), Duration::from_secs(1)),
            None => Ok(v),
        });
        self.note(&path, t, &r);
        r
    }

    /// [`Client::run_job`] for a DELETE; a panel that just answers is done.
    pub fn delete_job(&self, path: &str, job: &crate::jobs::Job) -> anyhow::Result<Value> {
        let v = self.delete(path)?;
        match job_id(&v) {
            Some(id) => self.follow(&id, job),
            None => Ok(v),
        }
    }

    /// `/servers/{id}` + `rest`, with the id encoded.
    pub fn server_path(id: &str, rest: &str) -> String {
        format!("/servers/{}{rest}", enc(id))
    }

    /// The server's "Relay through a VPS" status; `None` when it doesn't use
    /// the relay or the panel is too old to know it.
    pub fn vps_relay(&self, id: &str) -> Option<crate::relay_view::RelayView> {
        crate::relay_view::RelayView::parse(&self.get(&Self::server_path(id, "/vps-relay")).ok()?)
    }

    /// Where data packs can go on a server, as its own Browse lists them:
    /// (label, folder relative to the server).
    pub fn datapack_folders(&self, id: &str) -> anyhow::Result<Vec<(String, String)>> {
        Ok(parse_datapack_folders(&self.get(&format!("/browse/target?into={}", enc(id)))?))
    }

    /// `/fs/{id}` + `rest`, with the id encoded.
    pub fn fs_path(id: &str, rest: &str) -> String {
        format!("/fs/{}{rest}", enc(id))
    }

    // ---- servers -------------------------------------------------------------

    /// Every server on the panel, as Hopper's [`ServerInfo`].
    pub fn server_infos(&self) -> anyhow::Result<Vec<ServerInfo>> {
        let list = self.get("/servers/infos")?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| info_from(v, &self.base, &self.ca, &self.panel))
            .collect())
    }

    /// What changed on the panel after `at` (its run and place, from the
    /// last answer), waiting up to `wait` seconds for something. Without
    /// `at`: where to start from. See hopperd's `changes.rs`.
    pub fn changes(&self, at: Option<(&str, u64)>, wait: u64) -> anyhow::Result<PanelChanges> {
        let q = match at {
            Some((boot, since)) => format!("/changes?boot={}&since={since}&wait={wait}", enc(boot)),
            None => "/changes".to_string(),
        };
        Ok(serde_json::from_value(self.get(&q)?)?)
    }

    /// A server's mods, read by the panel itself (no jar crosses the wire).
    pub fn mods(&self, id: &str) -> anyhow::Result<Vec<ModInfo>> {
        let v = self.get(&format!("/servers/{}/mods", enc(id)))?;
        Ok(serde_json::from_value(v["mods"].clone())?)
    }

    /// [`Client::mods`] with the jars turned off (`off` set). The list is
    /// megabytes on a big pack and several views compare with it after each
    /// change, so they share one answer (see [`ModList`]).
    pub fn mods_with_off(&self, id: &str) -> anyhow::Result<Vec<ModInfo>> {
        mod_list(&self.base, id).get(
            || Ok(self.get(&Self::server_path(id, ""))?["mods_stamp"].as_u64()),
            || {
                let mut v = self.get(&format!("/servers/{}/mods?off=1", enc(id)))?;
                Ok(serde_json::from_value(v["mods"].take())?)
            },
        )
    }

    /// The server's last crash, read by the panel from its logs.
    pub fn crash(&self, id: &str) -> anyhow::Result<Option<crate::crashdetect::Crash>> {
        let v = self.get(&format!("/servers/{}/crash", enc(id)))?["crash"].clone();
        // Hopper Server before 0.14 sends its old scan: say it crashed, with
        // its headline, but no mods (that scan's guesses were often wrong).
        if v.get("hits").is_some() {
            return Ok(Some(crate::crashdetect::Crash {
                headline: v["headline"].as_str().unwrap_or_default().to_string(),
                server: true,
                ..Default::default()
            }));
        }
        Ok(serde_json::from_value(v)?)
    }

    /// Puts back the older copy of the mod the server's last crash names
    /// (`file`: the jar there now), as [`crate::crashdetect::put_back`].
    /// The server's crash reports, newest first: (path in the server
    /// folder, modified unix seconds, Hopper's one-line verdict when it read
    /// that one).
    pub fn crashes(&self, id: &str) -> anyhow::Result<Vec<(String, u64, Option<String>, bool, Option<String>)>> {
        let v = self.get(&format!("/servers/{}/crashes", enc(id)))?;
        Ok(v["crashes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| {
                        let text = |k: &str| c[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
                        (c["path"].as_str().unwrap_or_default().to_string(), c["modified"].as_u64().unwrap_or(0), text("verdict"), c["follow"].as_bool().unwrap_or(false), text("context"))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The server's older logs: (path in the server folder, size, modified
    /// unix seconds), newest first, without the current latest.log / debug.log.
    pub fn old_logs(&self, id: &str) -> anyhow::Result<Vec<(String, u64, i64)>> {
        let v = self.get(&format!("/servers/{}/logs", enc(id)))?;
        let mut out: Vec<(String, u64, i64)> = v["logs"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|f| !f["crash"].as_bool().unwrap_or(false) && !f["busy"].as_bool().unwrap_or(false))
                    .map(|f| (f["path"].as_str().unwrap_or_default().to_string(), f["size"].as_u64().unwrap_or(0), f["modified"].as_i64().unwrap_or(0)))
                    .filter(|(p, _, _)| p != "logs/latest.log" && p != "logs/debug.log")
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| b.2.cmp(&a.2).then(b.0.cmp(&a.0)));
        Ok(out)
    }

    /// Deletes crash reports / logs (paths under the server folder) to the
    /// panel's trash. Returns how many went.
    pub fn delete_logs(&self, id: &str, paths: &[String]) -> anyhow::Result<usize> {
        let v = self.post(&format!("/servers/{}/logs/delete", enc(id)), serde_json::json!({ "paths": paths }))?;
        Ok(v["deleted"].as_u64().unwrap_or(0) as usize)
    }

    /// "Clear all" for `what` ("crashes" or "logs").
    pub fn clear_logs(&self, id: &str, what: &str) -> anyhow::Result<usize> {
        let v = self.post(&format!("/servers/{}/logs/clear", enc(id)), serde_json::json!({ "what": what }))?;
        Ok(v["deleted"].as_u64().unwrap_or(0) as usize)
    }

    /// One crash report read like the crash card reads the last one, with
    /// each named jar's name for people.
    pub fn crash_read(&self, id: &str, path: &str) -> anyhow::Result<(Option<crate::crashdetect::Crash>, std::collections::HashMap<String, String>)> {
        let v = self.get(&format!("/servers/{}/crashes/read?path={}", enc(id), enc(path)))?;
        let c = serde_json::from_value(v["crash"].clone())?;
        let names = serde_json::from_value(v["names"].clone()).unwrap_or_default();
        Ok((c, names))
    }

    /// A log's text: its end (`from` 0), or what was written since `from`.
    /// (text, the offset to read from next, whether it started over).
    pub fn log_text(&self, id: &str, path: &str, from: u64) -> anyhow::Result<(String, u64, bool)> {
        let v = self.get(&format!("/servers/{}/logs/text?path={}&from={from}", enc(id), enc(path)))?;
        Ok((v["text"].as_str().unwrap_or_default().to_string(), v["to"].as_u64().unwrap_or(0), v["reset"].as_bool().unwrap_or(true)))
    }

    /// The crash card of the report `path` (under the server folder; empty:
    /// the last crash), read by the panel, which has the server's files. The
    /// card's `report` is a path under the server folder, and a change whose
    /// older copy History kept has some `backup` (the panel's own paths stay
    /// there).
    pub fn crash_card(&self, id: &str, path: &str) -> anyhow::Result<PanelCrash> {
        let v = self.get(&format!("/servers/{}/crash/card?path={}", enc(id), enc(path)))?;
        Ok(panel_crash(v)?)
    }

    /// "Undo those changes" for the server's last crash, done by the panel.
    pub fn crash_undo(&self, id: &str) -> anyhow::Result<crate::crashdetect::Undone> {
        Ok(serde_json::from_value(self.post(&format!("/servers/{}/crash/undo-changes", enc(id)), json!({}))?)?)
    }

    pub fn crash_put_back(&self, id: &str, file: &str) -> anyhow::Result<()> {
        self.post(&format!("/servers/{}/crash/put-back", enc(id)), serde_json::json!({ "file": file }))?;
        Ok(())
    }

    /// The NeoForge version the server's run.bat starts.
    pub fn neoforge(&self, id: &str) -> anyhow::Result<Option<String>> {
        Ok(self.get(&format!("/servers/{}/neoforge", enc(id)))?["version"].as_str().map(str::to_string))
    }

    /// Every file under `folder` (relative to the server folder) as (path
    /// inside the folder, size, modified time). Empty when it's missing.
    pub fn walk(&self, id: &str, folder: &str) -> anyhow::Result<Vec<(String, u64, u64)>> {
        let v = self.get(&format!("/fs/{}/walk?path={}", enc(id), enc(folder)))?;
        Ok(serde_json::from_value(v["files"].clone())?)
    }

    /// Content hashes of files (paths relative to the server folder).
    pub fn hashes(&self, id: &str, rels: &[String]) -> anyhow::Result<std::collections::HashMap<String, String>> {
        let v = self.post(&format!("/fs/{}/hashes", enc(id)), json!({ "paths": rels }))?;
        Ok(serde_json::from_value(v["hashes"].clone())?)
    }

    /// Many text files' content in as few requests as the panel allows
    /// (400 a request); files it can't read are left out. A Hopper Server
    /// older than the `texts` route is asked one file at a time, as before.
    pub fn read_texts(&self, id: &str, rels: &[String]) -> std::collections::HashMap<String, String> {
        let mut out = std::collections::HashMap::new();
        let mut left: Vec<String> = rels.to_vec();
        left.sort();
        left.dedup();
        while !left.is_empty() {
            let part: Vec<String> = left.drain(..left.len().min(400)).collect();
            match self.post(&format!("/fs/{}/texts", enc(id)), json!({ "paths": part })) {
                Ok(v) => {
                    if let Some(t) = v["texts"].as_object() {
                        out.extend(t.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))));
                    }
                    // Past the panel's byte cap: those go in the next ask.
                    let skipped: Vec<String> = v["skipped"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect();
                    if !skipped.is_empty() && skipped.len() < part.len() {
                        left.extend(skipped);
                    }
                }
                Err(e) if Refused::of(&e).is_some_and(|r| r.status == 404 || r.status == 405) => {
                    for rel in part {
                        if let Ok(t) = self.read_text(id, &rel) {
                            out.insert(rel, t);
                        }
                    }
                }
                Err(_) => {}
            }
        }
        out
    }

    /// A text file's content.
    pub fn read_text(&self, id: &str, rel: &str) -> anyhow::Result<String> {
        let v = self.get(&format!("/fs/{}/text?path={}", enc(id), enc(rel)))?;
        Ok(v["content"].as_str().unwrap_or("").to_string())
    }

    /// Which of `names` are folders in the server folder.
    pub fn dirs(&self, id: &str, names: &[&str]) -> anyhow::Result<Vec<String>> {
        let v = self.get(&format!("/fs/{}/dirs?names={}", enc(id), enc(&names.join(","))))?;
        Ok(serde_json::from_value(v["dirs"].clone())?)
    }

    // ---- configs -------------------------------------------------------------------

    /// The server's config files with their mods, sides and changed counts
    /// (the panel's Configs page reads the same).
    pub fn configs_index(&self, id: &str) -> anyhow::Result<Value> {
        self.get(&Self::server_path(id, "/configs/index"))
    }

    /// Settings in the server's config files whose name or key (and with
    /// `desc` their description) hold every word of `q`: `{ hits: [{ rel,
    /// owner, entry }] }`, as the panel's Configs page searches.
    pub fn configs_search(&self, id: &str, q: &str, desc: bool, limit: usize) -> anyhow::Result<Value> {
        self.get(&format!("{}?q={}&desc={}&limit={limit}", Self::server_path(id, "/configs/search"), enc(q), if desc { 1 } else { 0 }))
    }

    /// Config files' text, read by the panel: per file the text, or why it
    /// couldn't be read as settings.
    pub fn configs_parse(&self, id: &str, rels: &[String]) -> anyhow::Result<std::collections::HashMap<String, Result<String, String>>> {
        let v = self.post(&Self::server_path(id, "/configs/parse"), json!({ "rels": rels }))?;
        let mut out = std::collections::HashMap::new();
        for (rel, f) in v["files"].as_object().into_iter().flatten() {
            let r = if f["ok"].as_bool() == Some(true) {
                Ok(f["text"].as_str().unwrap_or("").to_string())
            } else {
                Err(f["error"].as_str().unwrap_or("Hopper Server couldn't read it.").to_string())
            };
            out.insert(rel.clone(), r);
        }
        Ok(out)
    }

    /// Saves settings in one of the server's config files, checked together
    /// on the panel; `base` is the text they were made on (when the file
    /// changed since, the panel puts them onto the newer copy). The old copy
    /// goes to the server's `.hopper-backups`.
    pub fn configs_batch(&self, id: &str, rel: &str, base: &str, edits: &[crate::configedit::Edit]) -> anyhow::Result<crate::configedit::Saved> {
        let edits: Vec<Value> = edits.iter().map(|e| json!({ "path": e.path, "key": e.key, "value": e.value.text() })).collect();
        let v = self.post(&Self::server_path(id, "/configs/batch"), json!({ "rel": rel, "base": base, "edits": edits }))?;
        if v["ok"].as_bool() != Some(true) {
            let errs: Vec<String> = v["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| {
                    let (k, m) = (e["key"].as_str().unwrap_or(""), e["error"].as_str().unwrap_or(""));
                    if k.is_empty() { m.to_string() } else { format!("{k}: {m}") }
                })
                .collect();
            anyhow::bail!("{}", if errs.is_empty() { "Hopper Server didn't save it.".to_string() } else { errs.join(" ") });
        }
        Ok(crate::configedit::Saved { text: v["text"].as_str().unwrap_or("").to_string(), reapplied: v["reapplied"].as_bool().unwrap_or(false) })
    }

    /// Sends this PC's copy of the settings files both sides read (paths as
    /// here, `config/x-common.toml` -> text) so the panel can show players'
    /// copies beside the server's. The latest replaces the one before.
    pub fn configs_snapshot(&self, id: &str, files: &BTreeMap<String, String>) -> anyhow::Result<()> {
        self.put(&Self::server_path(id, "/configs/client-snapshot"), json!({ "files": files }))?;
        Ok(())
    }

    /// The settings the server's owner pushed to this Hopper and it hasn't
    /// applied or dismissed yet.
    pub fn configs_pushes(&self, id: &str) -> anyhow::Result<Vec<ConfigPush>> {
        let v = self.get(&Self::server_path(id, "/configs/pushes"))?;
        Ok(v["pushes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["state"].as_str().is_none_or(|s| s == "pending"))
            .map(|p| ConfigPush {
                id: p["id"].as_str().unwrap_or("").to_string(),
                rel: p["rel"].as_str().unwrap_or("").to_string(),
                edits: p["edits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| crate::configedit::Edit {
                        path: serde_json::from_value(e["path"].clone()).unwrap_or_default(),
                        key: e["key"].as_str().unwrap_or("").to_string(),
                        value: crate::configedit::Value::Str(e["value"].as_str().unwrap_or("").to_string()),
                    })
                    .collect(),
                from: p["from"].as_str().unwrap_or("").to_string(),
                at: p["at"].as_u64().unwrap_or(0),
            })
            .filter(|p| !p.id.is_empty() && !p.edits.is_empty())
            .collect())
    }

    /// Tells the panel a push was applied or dismissed (`state`), with a
    /// note the owner sees ("Applied", "Create isn't installed here").
    pub fn configs_push_done(&self, id: &str, pid: &str, state: &str, note: &str) -> anyhow::Result<()> {
        self.post(&Self::server_path(id, &format!("/configs/pushes/{}", enc(pid))), json!({ "state": state, "note": note }))?;
        Ok(())
    }

    // ---- jobs on the panel ---------------------------------------------------------

    /// Follows a job the panel runs until it ends, showing its detail and
    /// progress in `job`; cancelling `job` cancels it there. Returns its result.
    pub fn follow(&self, remote_job: &str, job: &crate::jobs::Job) -> anyhow::Result<Value> {
        self.follow_each(remote_job, job, Duration::from_millis(400))
    }

    /// [`Client::follow`], asking every `pause`.
    fn follow_each(&self, remote_job: &str, job: &crate::jobs::Job, pause: Duration) -> anyhow::Result<Value> {
        let mut cancelled = false;
        let remote_job = enc(remote_job);
        loop {
            std::thread::sleep(pause);
            if job.is_cancelled() && !cancelled {
                cancelled = true;
                let _ = self.post(&format!("/jobs/{remote_job}/cancel"), json!({}));
            }
            let v = self.get(&format!("/jobs/{remote_job}"))?;
            if let Some(d) = v["detail"].as_str().filter(|d| !d.is_empty()) {
                job.detail(d);
            }
            if let Some(p) = v["progress"].as_f64() {
                job.progress((p * 1000.0) as usize, 1000);
            }
            if v["done"].as_bool() == Some(true) {
                if let Some(e) = v["error"].as_str() {
                    bail!("{e}");
                }
                return Ok(v["result"].clone());
            }
        }
    }

    /// Plans a server pack update on the panel (it downloads the server
    /// pack and compares it with the server's files there).
    pub fn pack_plan(
        &self,
        id: &str,
        inst: &crate::instances::Instance,
        pack: &crate::cf::File,
        compare: bool,
        job: &crate::jobs::Job,
    ) -> anyhow::Result<crate::server_pack_update::ServerPlan> {
        let v = self.post(
            &format!("/servers/{}/pack/plan", enc(id)),
            json!({ "inst": inst, "pack": pack, "compare": compare, "cf_key": crate::cf::api_key().unwrap_or(""), "keep_days": keep_days() }),
        )?;
        let plan_job = job_id(&v).context("no job id")?;
        let result = self.follow(&plan_job, job)?;
        let mut plan: crate::server_pack_update::ServerPlan = serde_json::from_value(result)?;
        // A panel that keeps the plan is sent its id back, not the plan.
        if self.can(PACK_APPLY_ID) && node_of(id).is_none() {
            plan.plan_id = Some(plan_job);
        }
        Ok(plan)
    }

    /// Applies a server pack update on the panel: by the plan's id when the
    /// panel kept it (the body is then only the picks), else the whole plan
    /// with the mod choices made here.
    pub fn pack_apply(
        &self,
        id: &str,
        plan: &crate::server_pack_update::ServerPlan,
        picks: &crate::server_pack_update::Picks,
        job: &crate::jobs::Job,
    ) -> anyhow::Result<crate::server_pack_update::Report> {
        let mut body = pack_apply_body(plan, picks);
        body["cf_key"] = json!(crate::cf::api_key().unwrap_or(""));
        body["keep_days"] = json!(keep_days());
        let v = self.post(&format!("/servers/{}/pack/apply", enc(id)), body)?;
        let result = self.follow(&job_id(&v).context("no job id")?, job)?;
        Ok(serde_json::from_value(result)?)
    }

    /// The lines where the server's copy of `rel` and the pack's differ, from
    /// the plan the panel kept (`None`: not text).
    pub fn pack_diff(&self, id: &str, plan_id: &str, rel: &str) -> anyhow::Result<Option<String>> {
        let v = self.get(&format!("/servers/{}/pack/diff?plan={}&rel={}", enc(id), enc(plan_id), enc(rel)))?;
        Ok(v["diff"].as_str().map(str::to_string))
    }

    // ---- files -----------------------------------------------------------------

    /// Uploads `local` to `rel` in the server folder, replacing what is
    /// there (the panel keeps the old file in its trash).
    pub fn upload(&self, id: &str, local: &Path, rel: &str) -> anyhow::Result<()> {
        self.upload_with(id, local, rel, &|_| {})
    }

    /// [`Client::upload`], telling `progress` the bytes the panel has so far.
    pub fn upload_with(&self, id: &str, local: &Path, rel: &str, progress: &dyn Fn(u64)) -> anyhow::Result<()> {
        let size = std::fs::metadata(local).with_context(|| format!("opening {}", local.display()))?.len();
        let link = ClientLink {
            client: self,
            uploads: format!("/fs/{}/uploads", enc(id)),
            start: json!({ "path": rel, "size": size, "overwrite": true }),
        };
        self.push(&link, local, size, CHUNK, progress).map(|_| ())
    }

    /// Has the panel download `link` to `rel` in the server folder itself
    /// (checked against its sha1 and size there), replacing what is there.
    /// `Ok(false)` when the panel is older than that and the file has to be
    /// uploaded instead.
    pub fn fetch_file(&self, id: &str, rel: &str, link: &crate::modfetch::Link) -> anyhow::Result<bool> {
        // A main never has a node download from a URL (it would fetch from
        // the node's own network), so a node's server gets the upload.
        if !self.can("files.fetch") || node_of(id).is_some() {
            return Ok(false);
        }
        let url = self.url(&Client::fs_path(id, "/fetch"));
        let body = json!({ "path": rel, "url": link.url, "size": link.size, "sha1": link.sha1 });
        // The panel answers once the file is in: as long as its download takes.
        let wait = Duration::from_secs(120) + Duration::from_secs(link.size / (256 * 1024));
        reply(self.send_via(Lane::Slow, |slow| {
            slow.post(&url)
                .config()
                .timeout_global(Some(wait))
                .build()
                .header("Authorization", &self.auth())
                .send_json(&body)
        }))
        .with_context(|| format!("Hopper Server downloading {rel}"))?;
        Ok(true)
    }

    /// Adds jar `local` to the server's mods, as a jar dropped on its Mods
    /// tab. `conflict` says what to do when the server has the mod already:
    /// "ask" answers [`ModUpload::Conflict`] and changes nothing, "replace"
    /// takes the old jar out (kept in the panel's backups), "both" keeps it.
    /// `progress` hears the bytes sent so far.
    /// The jar goes in resumable chunks (as [`Client::upload`]) to where
    /// the panel's mods route stages it, then one small call adds it; a
    /// panel from before that gets the whole jar in one request, with
    /// limits and a few tries. Either way it ends, with the panel's error
    /// when it failed.
    pub fn upload_mod_with(&self, id: &str, local: &Path, conflict: &str, progress: &dyn Fn(u64)) -> anyhow::Result<ModUpload> {
        let name = local.file_name().map(|n| n.to_string_lossy().into_owned()).context("no file name")?;
        let size = std::fs::metadata(local).with_context(|| format!("opening {}", local.display()))?.len();
        let add = format!("/servers/{}/mods/upload?name={}&conflict={conflict}", enc(id), enc(&name));
        // With a jar of that name there already, its being listed later says
        // nothing about this upload (the panel drops the staged copy when it
        // asks, too).
        let had = conflict == "ask" && self.mod_listed(id, &name);
        let v = if self.can("mods.staged") {
            self.upload_with(id, local, &format!("mods/.{name}.upload"), progress)?;
            let url = self.url(&format!("{add}&staged=1"));
            with_tries(FINISH_TRIES, &mut std::thread::sleep, |n| {
                // A lost reply: the panel may have added it already.
                if n > 1 && !had && self.mod_landed(id, &name) {
                    return Try::Done(json!({}));
                }
                Try::added(self.send_via(Lane::Chunk, |a| a.post(&url).header("Authorization", &self.auth()).send_empty()))
            })
        } else {
            let body = std::fs::read(local).with_context(|| format!("opening {}", local.display()))?;
            let url = self.url(&add);
            // 32 KB/s at least, and never under the chunk's own limits.
            let send = CHUNK_SEND.max(Duration::from_secs(size / (32 * 1024)));
            let v = with_tries(FINISH_TRIES, &mut std::thread::sleep, |_| {
                Try::added(self.send_via(Lane::Slow, |slow| {
                    slow.post(&url)
                        .config()
                        .timeout_send_body(Some(send))
                        .timeout_recv_response(Some(CHUNK_REPLY))
                        .timeout_global(Some(send + CHUNK_WAIT))
                        .build()
                        .header("Authorization", &self.auth())
                        .content_type("application/octet-stream")
                        .send(&body[..])
                }))
            });
            if v.is_ok() {
                progress(size);
            }
            v
        };
        let v = v.with_context(|| format!("adding {name}"))?;
        if v["conflict"].is_object() {
            return Ok(ModUpload::Conflict(serde_json::from_value(v["conflict"].clone())?));
        }
        Ok(ModUpload::Added { replaced: v["replaced"].as_bool().unwrap_or(false) })
    }

    /// Whether the panel says it has `cap` (its hello's capabilities).
    pub(crate) fn can(&self, cap: &str) -> bool {
        self.caps
            .get_or_init(|| {
                self.get("/hello")
                    .ok()
                    .and_then(|v| serde_json::from_value::<Vec<String>>(v["capabilities"].clone()).ok())
                    .unwrap_or_default()
            })
            .iter()
            .any(|c| c == cap)
    }

    /// A jar called `name` (on or off) is in the server's mods.
    fn mod_listed(&self, id: &str, name: &str) -> bool {
        let Ok(v) = self.get(&format!("/fs/{}/list?path=mods", enc(id))) else { return false };
        let off = format!("{name}.disabled");
        v["entries"].as_array().into_iter().flatten().filter_map(|e| e["name"].as_str()).any(|n| n.eq_ignore_ascii_case(name) || n.eq_ignore_ascii_case(&off))
    }

    /// The jar `name` is in the server's mods and its staged copy is gone:
    /// a call that adds it went through.
    fn mod_landed(&self, id: &str, name: &str) -> bool {
        let Ok(v) = self.get(&format!("/fs/{}/list?path=mods", enc(id))) else { return false };
        let names: Vec<&str> = v["entries"].as_array().into_iter().flatten().filter_map(|e| e["name"].as_str()).collect();
        names.contains(&name) && !names.contains(&format!(".{name}.upload").as_str())
    }

    /// Uploads zip `local` to the panel's incoming folder, where its zip
    /// import (`/servers/import-zip`) finds it; returns its name there.
    /// `progress` gets the bytes sent so far.
    pub fn upload_incoming(&self, local: &Path, progress: impl Fn(u64)) -> anyhow::Result<String> {
        let size = std::fs::metadata(local).with_context(|| format!("opening {}", local.display()))?.len();
        let name = local.file_name().map(|n| n.to_string_lossy().into_owned()).context("no file name")?;
        let link = ClientLink { client: self, uploads: "/incoming/uploads".into(), start: json!({ "path": name, "size": size }) };
        // Older panels take at most 2 MB a chunk here.
        let start = self.push(&link, local, size, INCOMING_CHUNK, &progress)?;
        Ok(start["path"].as_str().filter(|p| !p.is_empty()).unwrap_or(&name).to_string())
    }

    /// Sends `local` through `link` in chunks of `chunk` bytes; the reply
    /// that started the upload.
    fn push(&self, link: &ClientLink, local: &Path, size: u64, chunk: usize, progress: &dyn Fn(u64)) -> anyhow::Result<Value> {
        let mut f = std::fs::File::open(local).with_context(|| format!("opening {}", local.display()))?;
        push_chunks(link, &mut f, size, chunk, progress, &mut std::thread::sleep)
            .with_context(|| format!("uploading {}", local.file_name().unwrap_or_default().to_string_lossy()))
    }

    /// Downloads `rel` from the server folder to `local`.
    pub fn download(&self, id: &str, rel: &str, local: &Path) -> anyhow::Result<()> {
        self.save_to(&format!("/fs/{}/file?path={}", enc(id), enc(rel)), local)
    }

    /// Saves what a GET of `path` answers (a file, a backup's zip) to
    /// `local`, through a temporary file so a cut-off transfer leaves nothing
    /// that looks whole.
    pub fn save_to(&self, path: &str, local: &Path) -> anyhow::Result<()> {
        let url = self.url(path);
        let mut resp = self.send_via(Lane::Slow, |slow| slow.get(&url).header("Authorization", &self.auth()).call())?;
        if !resp.status().is_success() {
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            bail!("{}", v["error"].as_str().unwrap_or("download failed"));
        }
        if let Some(p) = local.parent() {
            std::fs::create_dir_all(p)?;
        }
        let tmp = local.with_extension("hopper-download");
        let mut out = std::fs::File::create(&tmp)?;
        let mut body = resp.body_mut().with_config().limit(u64::MAX).reader();
        std::io::copy(&mut body, &mut out)?;
        out.flush()?;
        drop(out);
        std::fs::rename(&tmp, local)?;
        Ok(())
    }

    /// Saves the server's `server-icon.png` to `local` (any role may read
    /// it, unlike the file routes).
    pub fn icon(&self, id: &str, local: &Path) -> anyhow::Result<()> {
        let url = self.url(&Self::server_path(id, "/icon"));
        let mut resp = self.send_via(Lane::Call, |a| a.get(&url).header("Authorization", &self.auth()).call())?;
        if !resp.status().is_success() {
            bail!("no icon ({})", resp.status());
        }
        let png = resp.body_mut().with_config().limit(4 << 20).read_to_vec()?;
        if let Some(p) = local.parent() {
            std::fs::create_dir_all(p)?;
        }
        let tmp = local.with_extension("hopper-download");
        std::fs::write(&tmp, png)?;
        std::fs::rename(&tmp, local)?;
        Ok(())
    }

    /// Moves files on the server to its trash. The ids that put them back
    /// (none from a Hopper Server that doesn't say).
    pub fn trash(&self, id: &str, rels: &[String]) -> anyhow::Result<Vec<String>> {
        let v = self.post(&format!("/fs/{}/ops", enc(id)), json!({ "ops": [{ "op": "trash", "paths": rels }] }))?;
        Ok(v["trashed"].as_array().into_iter().flatten().filter_map(|t| t["id"].as_str().map(str::to_string)).collect())
    }

    /// Puts a trashed item back where it was.
    pub fn trash_restore(&self, id: &str, trash_id: &str) -> anyhow::Result<()> {
        self.post(&format!("/fs/{}/trash/restore", enc(id)), json!({ "id": trash_id }))?;
        Ok(())
    }

    /// What's in the server's trash.
    pub fn trash_items(&self, id: &str) -> anyhow::Result<Vec<crate::hosting::files::TrashItem>> {
        let mut v = self.get(&format!("/fs/{}/trash", enc(id)))?;
        Ok(serde_json::from_value(v["items"].take())?)
    }

    /// Whether `rel` is a file in the server folder.
    pub fn file_there(&self, id: &str, rel: &str) -> anyhow::Result<bool> {
        Ok(self.hashes(id, &[rel.to_string()])?.contains_key(rel))
    }
}

fn read_full(f: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        let r = f.read(&mut buf[n..])?;
        if r == 0 {
            break;
        }
        n += r;
    }
    Ok(n)
}

// ---- resumable chunked uploads -------------------------------------------------------

/// What adding a jar to a server's mods came to.
#[derive(Debug)]
pub enum ModUpload {
    Added { replaced: bool },
    /// The server has the mod already and was asked to say so.
    Conflict(ModConflict),
}

/// The copy of a mod a server has, as its panel tells it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct ModConflict {
    #[serde(rename = "mod")]
    pub mod_name: String,
    pub old_file: String,
    pub old_version: String,
    pub new_version: String,
    /// The old jar has the new one's name: both can't stay.
    pub same_name: bool,
}

/// How many times a single call that ends an upload is tried.
const FINISH_TRIES: u32 = 3;

/// What one try of a call came to.
enum Try<T> {
    Done(T),
    /// Worth another try: no answer, or a busy or broken-off one.
    Again(anyhow::Error),
    /// A refusal: trying again won't help.
    Stop(anyhow::Error),
}

impl Try<Value> {
    /// [`Try::of`] for the call that adds a mod: the panel's question about
    /// a copy it has (409 with `conflict`) is an answer, not a failure.
    fn added(resp: anyhow::Result<ureq::http::Response<ureq::Body>>) -> Try<Value> {
        let mut resp = match resp {
            Ok(r) if r.status().as_u16() == 409 => r,
            other => return Try::of(other),
        };
        let v: Value = serde_json::from_str(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null);
        if v["conflict"].is_object() {
            return Try::Done(v);
        }
        let msg = v["error"].as_str().unwrap_or("Hopper Server answered 409").to_string();
        Try::Stop(Refused { status: 409, retry_after: None, msg }.into())
    }

    /// A reply's JSON as a try: signed out, refused, missing or too big
    /// stop; everything else is tried again.
    fn of(resp: anyhow::Result<ureq::http::Response<ureq::Body>>) -> Try<Value> {
        let resp = match resp {
            Ok(r) => r,
            Err(e) => return Try::Again(e),
        };
        let status = resp.status().as_u16();
        let refused = matches!(status, 401 | 403 | 404 | 409 | 413);
        match reply(Ok(resp)) {
            Ok(v) => Try::Done(v),
            Err(e) if refused => Try::Stop(e),
            Err(e) => Try::Again(e),
        }
    }
}

/// Runs `f` (given the try's number, from 1) up to `max` times, pausing
/// 2, 4, 8 s… between; the last error once they're used up.
fn with_tries<T>(max: u32, pause: &mut dyn FnMut(Duration), mut f: impl FnMut(u32) -> Try<T>) -> anyhow::Result<T> {
    let mut n = 1;
    loop {
        match f(n) {
            Try::Done(v) => return Ok(v),
            Try::Stop(e) => return Err(e),
            Try::Again(e) if n >= max => return Err(e.context(format!("gave up after {n} tries"))),
            Try::Again(e) => {
                log::warn!("try {n} of {max} failed: {e:#}");
                pause(Duration::from_secs(1 << n));
                n += 1;
            }
        }
    }
}

/// What a chunk's PUT came back with.
enum Put {
    /// Written: where the upload stands now, and whether the file is in place.
    Took { offset: u64, done: bool },
    /// The panel has a different number of bytes than the chunk assumed
    /// (an older panel after a reply was lost): carry on from there.
    Moved(u64),
    /// No answer, or one that says it failed. `again`: worth another try
    /// (a dropped connection, a cut-short chunk, a busy panel), as opposed
    /// to a refusal (signed out, no such server).
    Failed { error: anyhow::Error, again: bool },
}

/// Where an upload stands, asked after a chunk failed.
enum Where {
    At { offset: u64, done: bool },
    /// The panel no longer knows it (it expired): start that file again.
    Gone,
    /// Couldn't ask (the connection is still down).
    Unknown,
}

/// One upload's three calls, so [`push_chunks`] can be tested without a
/// panel.
trait ChunkLink {
    /// Starts the upload; the reply, with its `id`.
    fn start(&self) -> anyhow::Result<Value>;
    /// Sends one chunk; `sent` hears how many of its bytes have gone out
    /// while it goes, so a jar smaller than a chunk still shows progress.
    fn put(&self, up: &str, offset: u64, data: &[u8], sent: &dyn Fn(u64)) -> Put;
    fn status(&self, up: &str) -> Where;
    /// Drops an upload that won't be finished, so its part file doesn't
    /// sit on the panel for a day. Best effort.
    fn cancel(&self, up: &str);
}

/// Sends `file` (`size` bytes) through `link`. A chunk that fails is never
/// just sent again blind: the panel is asked where the upload stands (its
/// reply may have been lost after it wrote the chunk) and sending carries
/// on from there. [`CHUNK_TRIES`] failures in a row end it with the last
/// error, and an upload the panel forgot starts once more from the
/// beginning. `pause` waits between tries. Returns the reply that started
/// the upload.
fn push_chunks(
    link: &dyn ChunkLink,
    file: &mut (impl std::io::Read + std::io::Seek),
    size: u64,
    chunk: usize,
    progress: &dyn Fn(u64),
    pause: &mut dyn FnMut(Duration),
) -> anyhow::Result<Value> {
    let mut up = String::new();
    let r = push_chunks_to(link, file, size, chunk, progress, pause, &mut up);
    if r.is_err() && !up.is_empty() {
        link.cancel(&up);
    }
    r
}

/// [`push_chunks`]; `up` holds the upload's id once it started.
fn push_chunks_to(
    link: &dyn ChunkLink,
    file: &mut (impl std::io::Read + std::io::Seek),
    size: u64,
    chunk: usize,
    progress: &dyn Fn(u64),
    pause: &mut dyn FnMut(Duration),
    up: &mut String,
) -> anyhow::Result<Value> {
    use std::io::SeekFrom;
    let id_of = |v: &Value| v["id"].as_str().map(str::to_string).context("Hopper Server didn't start the upload");
    let mut start = link.start()?;
    *up = id_of(&start)?;
    let mut offset = 0u64;
    let mut fails = 0u32;
    let mut restarted = false;
    let mut buf = vec![0u8; chunk];
    loop {
        file.seek(SeekFrom::Start(offset))?;
        let want = (size - offset).min(chunk as u64) as usize;
        let n = read_full(file, &mut buf[..want])?;
        if n < want {
            bail!("the file got shorter while it was being sent");
        }
        // Bytes on their way count, short of the chunk's end: that one
        // waits for the panel's answer.
        let at = offset;
        let sent = |b: u64| {
            let b = b.min((n as u64).saturating_sub(1));
            if b > 0 {
                progress(at + b);
            }
        };
        let error = match link.put(up, offset, &buf[..n], &sent) {
            Put::Took { done: true, .. } => {
                progress(size);
                return Ok(start);
            }
            Put::Took { offset: o, .. } if o > offset && o <= size => {
                offset = o;
                fails = 0;
                progress(o);
                continue;
            }
            Put::Took { offset: o, .. } => anyhow::anyhow!("Hopper Server didn't take the chunk at {offset} (it has {o} bytes)"),
            Put::Moved(o) if o <= size => {
                let e = anyhow::anyhow!("Hopper Server had {o} bytes, not {offset}");
                offset = o;
                progress(o);
                e
            }
            Put::Moved(o) => bail!("Hopper Server has more of the file than it is ({o} of {size} bytes)"),
            Put::Failed { error, again: false } => return Err(error),
            Put::Failed { error, .. } => error,
        };
        fails += 1;
        if fails >= CHUNK_TRIES {
            return Err(error.context(format!("gave up after {fails} tries in a row")));
        }
        log::warn!("upload chunk at {offset} failed (try {fails} of {CHUNK_TRIES}): {error:#}");
        pause(Duration::from_secs(1 << fails));
        match link.status(up) {
            Where::At { done: true, .. } => {
                progress(size);
                return Ok(start);
            }
            Where::At { offset: o, .. } if o <= size => {
                offset = o;
                progress(o);
            }
            Where::At { .. } | Where::Unknown => {}
            Where::Gone if restarted => return Err(error.context("Hopper Server forgot the upload twice")),
            Where::Gone => {
                restarted = true;
                start = link.start()?;
                *up = id_of(&start)?;
                offset = 0;
                progress(0);
            }
        }
    }
}

/// [`ChunkLink`] over a panel's upload routes (`uploads`: `/fs/{id}/uploads`
/// or `/incoming/uploads`).
struct ClientLink<'a> {
    client: &'a Client,
    uploads: String,
    start: Value,
}

/// A chunk's bytes as they're read onto the connection, telling `sent`
/// how far it got (a few times a second at most).
struct Counted<'a> {
    data: &'a [u8],
    at: usize,
    told: Option<Instant>,
    sent: &'a dyn Fn(u64),
}

impl std::io::Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = (self.data.len() - self.at).min(buf.len());
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        if self.told.is_none_or(|t| t.elapsed() >= Duration::from_millis(200)) {
            self.told = Some(Instant::now());
            (self.sent)(self.at as u64);
        }
        Ok(n)
    }
}

impl ChunkLink for ClientLink<'_> {
    fn start(&self) -> anyhow::Result<Value> {
        self.client.post(&self.uploads, self.start.clone())
    }

    fn put(&self, up: &str, offset: u64, data: &[u8], sent: &dyn Fn(u64)) -> Put {
        let c = self.client;
        let url = c.url(&format!("{}/{up}?offset={offset}", self.uploads));
        let resp = c.send_via(Lane::Chunk, |a| {
            let mut body = Counted { data, at: 0, told: None, sent };
            a.put(&url)
                .header("Authorization", &c.auth())
                .header("Content-Length", data.len().to_string())
                .content_type("application/octet-stream")
                .send(ureq::SendBody::from_reader(&mut body))
        });
        let mut resp = match resp {
            Ok(r) => r,
            Err(error) => return Put::Failed { error, again: true },
        };
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string();
        let v: Value = text.as_deref().ok().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null);
        match status {
            200..=299 => match v["offset"].as_u64() {
                Some(offset) => Put::Took { offset, done: v["done"].as_bool() == Some(true) },
                // The reply was cut off: ask where it stands.
                None => Put::Failed { error: anyhow::anyhow!("the reply to a chunk was cut off"), again: true },
            },
            409 if v["offset"].is_u64() => Put::Moved(v["offset"].as_u64().unwrap_or(0)),
            _ => {
                let error = match v["error"].as_str() {
                    Some(e) => anyhow::anyhow!("{e}"),
                    None if status == 401 => anyhow::anyhow!(UNKNOWN_PC),
                    // Older panels answer a chunk that didn't arrive whole
                    // with a bare 400.
                    None => anyhow::anyhow!("Hopper Server answered {status}"),
                };
                Put::Failed { error, again: !matches!(status, 401 | 403 | 404 | 413) }
            }
        }
    }

    fn cancel(&self, up: &str) {
        let _ = self.client.delete(&format!("{}/{up}", self.uploads));
    }

    fn status(&self, up: &str) -> Where {
        let c = self.client;
        let url = c.url(&format!("{}/{up}", self.uploads));
        let Ok(mut resp) = c.send_via(Lane::Call, |a| a.get(&url).header("Authorization", &c.auth()).call()) else {
            return Where::Unknown;
        };
        let status = resp.status().as_u16();
        let v: Value = resp.body_mut().read_to_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        match (status, v["offset"].as_u64()) {
            (200..=299, Some(offset)) => Where::At { offset, done: v["done"].as_bool() == Some(true) },
            // Its record is gone ("That upload has expired").
            (400, _) => Where::Gone,
            _ => Where::Unknown,
        }
    }
}

/// `s` percent-encoded for a URL path segment or query value.
/// Settings a server's owner pushed to this Hopper ([`Client::configs_pushes`]).
#[derive(Clone, Debug)]
pub struct ConfigPush {
    pub id: String,
    /// The file as on this PC (`config/x-common.toml`).
    pub rel: String,
    /// Values as the panel typed them (each a [`crate::configedit::Value::Str`]
    /// of the value's text): [`ConfigPush::typed`] reads them as each
    /// setting's kind in this PC's file.
    pub edits: Vec<crate::configedit::Edit>,
    /// Who pushed them.
    pub from: String,
    /// Unix seconds.
    pub at: u64,
}

impl ConfigPush {
    /// The edits read as the settings in `text` (this PC's copy of the file)
    /// take them; a setting the file doesn't have, or a value it can't take,
    /// says which.
    pub fn typed(&self, text: &str) -> Result<Vec<crate::configedit::Edit>, String> {
        let f = crate::configedit::Format::of(&self.rel).ok_or("Hopper can't read this kind of file as settings.")?;
        let sections = crate::configedit::parse_as(f, text)?;
        self.edits
            .iter()
            .map(|e| {
                let entry = sections
                    .iter()
                    .flat_map(|s| &s.entries)
                    .find(|x| x.path == e.path && x.key == e.key)
                    .ok_or_else(|| format!("{} isn't in this copy of the file.", e.key))?;
                let value = entry.value.parse_like(&e.value.text()).map_err(|m| format!("{}: {m}", e.key))?;
                Ok(crate::configedit::Edit { path: e.path.clone(), key: e.key.clone(), value })
            })
            .collect()
    }
}

/// This PC's settings files the server reads too (common and server
/// side), for [`Client::configs_snapshot`]: path -> text, the big and
/// unreadable ones left out, at most what the panel keeps.
pub fn snapshot_files(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut total = 0usize;
    for (rel, size) in crate::configindex::list(root) {
        // defaultconfigs/ only seeds a missing file: nothing a player's game reads.
        if !crate::configcompare::compared(&rel) || rel.starts_with("defaultconfigs/") || size > crate::configindex::MAX_BYTES {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(&rel)) else { continue };
        total += text.len();
        if out.len() >= 500 || total > 10 * 1024 * 1024 {
            break;
        }
        out.insert(rel, text);
    }
    out
}

/// A server's panel API as Hopper's server tabs use it: a Hopper Server
/// over HTTP ([`Client`]), or a server folder on this PC answered in
/// process ([`crate::hosting::local_api::LocalApi`]) with the same routes
/// and replies, so one view serves both.
pub trait PanelApi: Send + Sync {
    fn get(&self, path: &str) -> anyhow::Result<Value>;
    fn post(&self, path: &str, body: Value) -> anyhow::Result<Value>;
    fn put(&self, path: &str, body: Value) -> anyhow::Result<Value>;
    fn delete(&self, path: &str) -> anyhow::Result<Value>;
    /// A POST that starts a job, followed until it ends; its result.
    fn run_job(&self, path: &str, body: Value, job: &crate::jobs::Job) -> anyhow::Result<Value>;
    /// A DELETE that may take a while, followed until it ends.
    fn delete_job(&self, path: &str, job: &crate::jobs::Job) -> anyhow::Result<Value>;
    /// Copies `local` to `rel` in the server folder, replacing what's there.
    fn upload(&self, id: &str, local: &Path, rel: &str) -> anyhow::Result<()>;
    /// Copies `rel` in the server folder to `local`.
    fn download(&self, id: &str, rel: &str, local: &Path) -> anyhow::Result<()>;
    /// Saves what a GET of `path` answers (e.g. a backup as a zip) to `local`.
    fn save(&self, path: &str, _local: &Path) -> anyhow::Result<()> {
        bail!("Hopper can't save {path} here.")
    }
    /// The HTTP client, for what only a Hopper Server does.
    fn client(&self) -> Option<&Client> {
        None
    }
}

impl PanelApi for Client {
    fn get(&self, path: &str) -> anyhow::Result<Value> {
        Client::get(self, path)
    }
    fn post(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        Client::post(self, path, body)
    }
    fn put(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        Client::put(self, path, body)
    }
    fn delete(&self, path: &str) -> anyhow::Result<Value> {
        Client::delete(self, path)
    }
    fn run_job(&self, path: &str, body: Value, job: &crate::jobs::Job) -> anyhow::Result<Value> {
        Client::run_job(self, path, body, job)
    }
    fn delete_job(&self, path: &str, job: &crate::jobs::Job) -> anyhow::Result<Value> {
        Client::delete_job(self, path, job)
    }
    fn upload(&self, id: &str, local: &Path, rel: &str) -> anyhow::Result<()> {
        Client::upload(self, id, local, rel)
    }
    fn download(&self, id: &str, rel: &str, local: &Path) -> anyhow::Result<()> {
        Client::download(self, id, rel, local)
    }
    fn save(&self, path: &str, local: &Path) -> anyhow::Result<()> {
        Client::save_to(self, path, local)
    }
    fn client(&self) -> Option<&Client> {
        Some(self)
    }
}

pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The desktop's "keep downloaded packs" days, sent with pack jobs so the
/// panel prunes its own cache the same way.
fn keep_days() -> u32 {
    crate::settings::Settings::load().map_or(30, |s| s.pack_keep_days)
}

/// Twins found so far: a local (share) server root and the same folder on a
/// Hopper Server.
static TWINS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, ServerInfo>>> =
    std::sync::LazyLock::new(Default::default);

/// `server` reached through a share (like `Q:\Minecraft\packs\atm10`) as
/// the same folder on one of `panels`, so work that downloads (server pack
/// updates) runs on the server's PC instead of over the share: same folder
/// name and the same `server.properties`. `None` when it isn't on one, or
/// no panel answers.
pub fn twin(server: &ServerInfo, panels: &[crate::settings::HopperPanel]) -> Option<ServerInfo> {
    if server.remote.is_some() || panels.is_empty() {
        return None;
    }
    if let Some(t) = TWINS.lock().unwrap_or_else(|e| e.into_inner()).get(&server.root) {
        return Some(t.clone());
    }
    let folder = server.root.file_name()?.to_string_lossy().to_lowercase();
    let props = "server.properties".to_string();
    let ours = crate::configdiff::file_hash(&server.root.join(&props))?;
    for p in panels {
        let Some(c) = Client::for_panel(p) else { continue };
        let Ok(infos) = c.server_infos() else { continue };
        for info in infos {
            let same_name = info.root.file_name().is_some_and(|f| f.to_string_lossy().to_lowercase() == folder);
            let Some(r) = info.remote.as_ref().filter(|_| same_name) else { continue };
            let theirs = c.hashes(&r.id, std::slice::from_ref(&props)).ok().and_then(|h| h.get(&props).cloned());
            if theirs.as_deref() == Some(ours.as_str()) {
                TWINS.lock().unwrap_or_else(|e| e.into_inner()).insert(server.root.clone(), info.clone());
                return Some(info);
            }
        }
    }
    None
}

fn info_from(v: &Value, base: &str, ca: &str, panel: &str) -> ServerInfo {
    let s = |k: &str| v[k].as_str().map(str::to_string);
    let name = s("name").unwrap_or_default();
    let folder = s("path")
        .and_then(|p| p.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().map(str::to_string))
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| name.clone());
    let properties: BTreeMap<String, String> = serde_json::from_value(v["properties"].clone()).unwrap_or_default();
    let id = s("id").unwrap_or_default();
    let root = match node_of(&id) {
        Some(node) => {
            if let Some(n) = s("node_name").filter(|n| !n.trim().is_empty()) {
                NODE_NAMES.lock().unwrap_or_else(|e| e.into_inner()).insert((panel.to_string(), node.to_string()), n);
            }
            node_root(panel, node, &folder)
        }
        None => panel_root(panel, &folder),
    };
    let remote = Remote { base: base.to_string(), id, ca: ca.to_string(), panel: panel.to_string() };
    register(&root, &remote);
    ServerInfo {
        name,
        root,
        manager: match v["managed_by"].as_str() {
            Some("Crafty") => Manager::Crafty,
            Some("MCSS") => Manager::Mcss,
            _ => Manager::Unknown,
        },
        properties,
        loader: s("loader"),
        java: s("java"),
        max_memory: s("max_memory"),
        remote: Some(remote),
    }
}

// ---- running sync operations on a remote server --------------------------------

/// Files a panel downloads at once for a sync. Uploads go one at a time:
/// they share this PC's upload speed.
const FETCHES: usize = 4;

/// `p` relative to the stand-in root, with forward slashes.
fn remote_rel(root: &Path, p: &Path) -> Option<String> {
    let rel = p.strip_prefix(root).ok()?;
    Some(rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
}

/// Runs sync operations where one side is a remote server: copies to it
/// upload, copies from it download (through the local side's backups),
/// deletes on it go to the panel's trash.
/// `watch` gets each operation as it starts and the bytes of each upload
/// as they go (see [`crate::sync::Step`]). A copy whose source has a link
/// in `links` is downloaded by the panel itself; it's uploaded when the
/// panel can't (an older one, or its download failed).
pub fn execute(
    ops: Vec<SyncOp>,
    remote: &Remote,
    root: &Path,
    local_root: &Path,
    links: &HashMap<PathBuf, crate::modfetch::Link>,
    watch: &dyn Fn(crate::sync::Step),
) -> Vec<SyncResult> {
    match Client::for_remote(remote) {
        Ok(client) => execute_with(&client, ops, remote, root, local_root, links, watch),
        Err(e) => ops
            .into_iter()
            .map(|op| SyncResult { op, ok: false, error: Some(format!("{e:#}")), backup: None })
            .collect(),
    }
}

/// [`execute`] over a client that's already made.
pub fn execute_with(
    client: &Client,
    ops: Vec<SyncOp>,
    remote: &Remote,
    root: &Path,
    local_root: &Path,
    links: &HashMap<PathBuf, crate::modfetch::Link>,
    watch: &dyn Fn(crate::sync::Step),
) -> Vec<SyncResult> {
    // What's in the server's trash already, so what this run moves there can
    // be told apart (Undo brings it back from there).
    let before: Option<HashSet<String>> = ops
        .iter()
        .any(|op| replaces(root, op).is_some())
        .then(|| client.trash_items(&remote.id))
        .and_then(|r| r.map_err(|e| log::warn!("can't list the server's trash, so this sync can't be undone: {e:#}")).ok())
        .map(|items| items.into_iter().map(|t| t.id).collect());
    let mut out = Vec::new();
    let weights: Vec<u64> = ops.iter().map(crate::sync::op_weight).collect();
    let total: u64 = weights.iter().sum();
    let count = ops.len();
    // Operations through, and their weights.
    let (mut finished, mut through) = (0usize, 0u64);
    // The files the panel can download itself go first, several at once.
    let fetched = fetch_ahead(client, remote, root, &ops, links, |index, ok| {
        let op = &ops[index];
        let from = links.get(source(op)).map(|l| l.from);
        let part = if ok { weights[index] } else { 0 };
        if ok {
            finished += 1;
            through += part;
        }
        let ended = ok.then_some(None);
        watch(crate::sync::Step { index, count, op: Some(op), done: through, total, from, part, finished, ended });
    });
    for (index, op) in ops.into_iter().enumerate() {
        if fetched.contains(&index) {
            out.push(SyncResult { op, ok: true, error: None, backup: None });
            continue;
        }
        let weight = weights[index];
        let step = |part: u64, ended| crate::sync::Step { index, count, op: Some(&op), done: through + part, total, from: None, part, finished: finished + usize::from(ended != None), ended };
        watch(step(0, None));
        // Where the copy this replaced or removed went, when that's known.
        let mut backup = None;
        let r: anyhow::Result<()> = match &op {
            _ if crate::sync::keeps_old(&op, &out) => Err(anyhow::anyhow!(crate::sync::KEPT_OLD)),
            SyncOp::Copy { src, dst } if is_remote_root(dst) => match remote_rel(root, dst) {
                Some(rel) => client.upload_with(&remote.id, src, &rel, &|sent| watch(step(sent.min(weight), None))),
                None => Err(anyhow::anyhow!("{} isn't on this server", dst.display())),
            },
            SyncOp::Copy { src, dst } if is_remote_root(src) => match remote_rel(root, src) {
                // Through a temp file and the local backups, like a copy.
                Some(rel) => {
                    // A folder of its own: two pulls at once don't delete
                    // each other's download.
                    tempfile::tempdir().map_err(anyhow::Error::from).and_then(|tmp| {
                        let staged = tmp.path().join(src.file_name().unwrap_or_default());
                        client.download(&remote.id, &rel, &staged)?;
                        let res = crate::sync::execute_local(vec![SyncOp::Copy { src: staged.clone(), dst: dst.clone() }], local_root);
                        match res.into_iter().next() {
                            Some(r) if r.ok => {
                                backup = r.backup;
                                Ok(())
                            }
                            Some(r) => Err(anyhow::anyhow!(r.error.unwrap_or_default())),
                            None => Ok(()),
                        }
                    })
                }
                None => Err(anyhow::anyhow!("{} isn't on this server", src.display())),
            },
            SyncOp::Delete { path } | SyncOp::Retire { path, .. } if is_remote_root(path) => match remote_rel(root, path) {
                Some(rel) => client.trash(&remote.id, &[rel]).map(|ids| backup = ids.first().map(|t| trash_path(root, Some(t)))),
                None => Err(anyhow::anyhow!("{} isn't on this server", path.display())),
            },
            // Through the panel's own switch, so its mod list stays right.
            SyncOp::Disable { path } | SyncOp::Enable { path } if is_remote_root(path) => {
                let enabled = matches!(op, SyncOp::Enable { .. });
                match remote_rel(root, path).as_deref().and_then(|r| r.strip_prefix("mods/")) {
                    Some(file) if !file.contains('/') => client
                        .post(&Client::server_path(&remote.id, "/mods/toggle"), serde_json::json!({ "file": file, "enabled": enabled }))
                        .map(|_| ()),
                    _ => Err(anyhow::anyhow!("{} isn't in the server's mods folder", path.display())),
                }
            }
            // Local-only operations (removing the client's old jar on a pull).
            _ => {
                let res = crate::sync::execute_local(vec![op.clone()], local_root);
                let why = res.iter().find(|r| !r.ok).map(|r| r.error.clone().unwrap_or_default());
                watch(step(weight, Some(why.as_deref())));
                finished += 1;
                through += weight;
                out.extend(res);
                continue;
            }
        };
        let done = match r {
            Ok(()) => SyncResult { op, ok: true, error: None, backup },
            Err(e) => SyncResult { op, ok: false, error: Some(format!("{e:#}")), backup: None },
        };
        finished += 1;
        through += weight;
        watch(crate::sync::Step { index, count, op: Some(&done.op), done: through, total, from: None, part: weight, finished, ended: Some(done.error.as_deref()) });
        out.push(done);
    }
    note_trashed(client, &remote.id, root, before, &mut out);
    watch(crate::sync::Step::over(count, total));
    out
}

/// The path on the server whose file `op` replaces or removes.
fn replaces(root: &Path, op: &SyncOp) -> Option<String> {
    let p = match op {
        SyncOp::Copy { dst, .. } => dst,
        SyncOp::Delete { path } | SyncOp::Retire { path, .. } => path,
        SyncOp::Disable { .. } | SyncOp::Enable { .. } => return None,
    };
    is_remote_root(p).then(|| remote_rel(root, p)).flatten()
}

/// Notes in each result where the server's trash kept the file it replaced
/// or removed, where the server didn't say it itself; `None` stays for a
/// file that's new there. `before`: the trash's ids from before the run;
/// without them nothing is claimed.
fn note_trashed(client: &Client, id: &str, root: &Path, before: Option<HashSet<String>>, out: &mut [SyncResult]) {
    if !out.iter().any(|r| r.ok && r.backup.is_none() && replaces(root, &r.op).is_some()) {
        return;
    }
    let new = before.and_then(|before| {
        let mut now = client.trash_items(id).map_err(|e| log::warn!("can't list the server's trash, so this sync can't be undone: {e:#}")).ok()?;
        now.retain(|t| !before.contains(&t.id));
        Some(now)
    });
    match_trashed(root, new.as_deref(), out);
}

/// [`note_trashed`] from the items that are `new` in the trash (`None`: it
/// couldn't be listed). Someone else can trash files during a sync too, so
/// with more than one item that could be the one, Hopper doesn't guess.
fn match_trashed(root: &Path, new: Option<&[crate::hosting::files::TrashItem]>, out: &mut [SyncResult]) {
    let named: HashSet<String> = out.iter().filter_map(|r| trash_id(r.backup.as_deref()?).map(str::to_string)).collect();
    for r in out.iter_mut().filter(|r| r.ok && r.backup.is_none()) {
        let Some(rel) = replaces(root, &r.op) else { continue };
        r.backup = match new {
            Some(new) => {
                let mut could = new.iter().filter(|t| t.path == rel && !named.contains(&t.id));
                match (could.next(), could.next()) {
                    (Some(t), None) => Some(trash_path(root, Some(&t.id))),
                    (Some(_), Some(_)) => Some(trash_path(root, None)),
                    (None, _) => None,
                }
            }
            None => Some(trash_path(root, None)),
        };
    }
}

/// The stand-in path of trash item `id` on the server at `root`; without an
/// id, of a kept file Hopper can't name (so it can't bring it back).
pub fn trash_path(root: &Path, id: Option<&str>) -> PathBuf {
    let dir = root.join(crate::hosting::files::TRASH_DIR);
    match id {
        Some(id) => dir.join(id).join("item"),
        None => dir,
    }
}

/// The trash item a [`trash_path`] names.
pub fn trash_id(p: &Path) -> Option<&str> {
    let slot = p.parent()?;
    (p.file_name()? == "item" && slot.parent()?.file_name()? == crate::hosting::files::TRASH_DIR).then(|| slot.file_name()?.to_str()).flatten()
}

/// The file a copy sends; empty for anything else.
fn source(op: &SyncOp) -> &Path {
    match op {
        SyncOp::Copy { src, .. } => src,
        _ => Path::new(""),
    }
}

/// The copies the panel may download before the rest of the sync runs: ones
/// with a link, to a file nothing earlier in the list removes or switches.
/// By index, with the path on the server.
fn can_go_first(root: &Path, ops: &[SyncOp], links: &HashMap<PathBuf, crate::modfetch::Link>) -> Vec<(usize, String)> {
    let mut touched = HashSet::new();
    let mut out = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        match op {
            SyncOp::Copy { src, dst } if links.contains_key(src) && is_remote_root(dst) && !touched.contains(dst) => {
                if let Some(rel) = remote_rel(root, dst) {
                    out.push((i, rel));
                }
            }
            SyncOp::Copy { .. } => {}
            SyncOp::Delete { path } | SyncOp::Retire { path, .. } | SyncOp::Disable { path } | SyncOp::Enable { path } => {
                touched.insert(path);
            }
        }
    }
    out
}

/// Has the panel download what it can, [`FETCHES`] at once, telling `tell`
/// (index, whether it's in) on the calling thread as each starts and lands.
/// Returns the ones that are in; the rest are uploaded in their turn.
fn fetch_ahead(
    client: &Client,
    remote: &Remote,
    root: &Path,
    ops: &[SyncOp],
    links: &HashMap<PathBuf, crate::modfetch::Link>,
    mut tell: impl FnMut(usize, bool),
) -> HashSet<usize> {
    let mut got = HashSet::new();
    if links.is_empty() || !client.can("files.fetch") || node_of(&remote.id).is_some() {
        return got;
    }
    let jobs = can_go_first(root, ops, links);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Option<bool>)>();
    std::thread::scope(|s| {
        for _ in 0..FETCHES.min(jobs.len()) {
            let (tx, jobs, next) = (tx.clone(), &jobs, &next);
            s.spawn(move || {
                while let Some((i, rel)) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let Some(link) = links.get(source(&ops[*i])) else { continue };
                    let _ = tx.send((*i, None));
                    let ok = match client.fetch_file(&remote.id, rel, link) {
                        Ok(ok) => ok,
                        Err(e) => {
                            log::warn!("{rel}: Hopper Server couldn't download it, uploading it instead: {e:#}");
                            false
                        }
                    };
                    let _ = tx.send((*i, Some(ok)));
                }
            });
        }
        drop(tx);
        for (i, result) in rx {
            match result {
                None => tell(i, false),
                Some(true) => {
                    got.insert(i);
                    tell(i, true);
                }
                Some(false) => {}
            }
        }
    });
    got
}

// ---- finding and pairing ----------------------------------------------------------

/// A panel found on the LAN.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub url: String,
    pub version: String,
}

/// Looks for Hopper Servers on the LAN for up to `wait`.
pub fn discover(wait: Duration) -> Vec<Found> {
    // Test copies skip the multicast socket: Windows asks for firewall
    // access for it.
    if crate::paths::loopback_only() {
        return Vec::new();
    }
    let Ok(mdns) = mdns_sd::ServiceDaemon::new() else { return Vec::new() };
    let Ok(rx) = mdns.browse(SERVICE) else { return Vec::new() };
    let end = std::time::Instant::now() + wait;
    let mut out: Vec<Found> = Vec::new();
    while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
        if let Ok(mdns_sd::ServiceEvent::ServiceResolved(info)) = rx.recv_timeout(left) {
            // One entry per panel, on its likeliest LAN address.
            let mut addrs: Vec<std::net::IpAddr> = info.get_addresses().iter().copied().filter(|a| a.is_ipv4()).collect();
            addrs.sort_by_key(addr_rank);
            if let Some(ip) = addrs.first() {
                let name = info.get_fullname().trim_end_matches(SERVICE).trim_end_matches('.').to_string();
                let found = Found {
                    name: name.clone(),
                    url: format!("http://{ip}:{}", info.get_port()),
                    version: info.get_property_val_str("version").unwrap_or("").to_string(),
                };
                match out.iter_mut().find(|f| f.name == name) {
                    Some(f) if addr_rank(ip) < url_rank(&f.url) => *f = found,
                    Some(_) => {}
                    None => out.push(found),
                }
            }
        }
    }
    let _ = mdns.shutdown();
    out
}

/// Home LAN first, then other private ranges, Tailscale, the rest.
fn addr_rank(a: &std::net::IpAddr) -> u8 {
    match a {
        std::net::IpAddr::V4(v) => match v.octets() {
            [192, 168, ..] => 0,
            [10, ..] => 1,
            [172, 16..=31, ..] => 2,
            [100, 64..=127, ..] => 3,
            _ => 4,
        },
        std::net::IpAddr::V6(_) => 5,
    }
}

fn url_rank(url: &str) -> u8 {
    url.split("://")
        .nth(1)
        .and_then(|h| h.split(':').next())
        .and_then(|h| h.parse::<std::net::IpAddr>().ok())
        .map_or(9, |a| addr_rank(&a))
}

#[derive(Debug, Deserialize)]
pub struct Hello {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub tls: Option<HelloTls>,
}

#[derive(Debug, Deserialize)]
pub struct HelloTls {
    pub fingerprint: String,
    pub ca: String,
    pub domain: Option<String>,
    /// The panel's address with a Let's Encrypt certificate (`https://…`,
    /// port 443), while it has one.
    #[serde(default)]
    pub trusted: Option<String>,
}

/// The panel's name, version and certificate authority. Unverified: only
/// to learn the CA, which pairing then pins and the codes confirm.
pub fn hello(url: &str) -> anyhow::Result<Hello> {
    hello_at(&base_url(url), CONNECT_WAIT)
}

/// `connect`: how long to wait for the connection to open. A short wait is
/// a guess at one of several addresses, so it isn't tried again.
fn hello_at(base: &str, connect: Duration) -> anyhow::Result<Hello> {
    let agent = agent_timed(base, connect, Some(REPLY_WAIT), CALL_WAIT, &Trust::Unverified);
    let v = reply(send(base, connect >= CONNECT_WAIT, || agent.get(&format!("{base}/api/v1/hello")).call()))?;
    if v["panel"].as_str() != Some("hopperd") {
        bail!("{base} isn't a Hopper Server.");
    }
    Ok(serde_json::from_value(v)?)
}

/// [`hello`] for a typed address, trying each of [`candidates`]: the
/// address that answered (port included) and what it said.
pub fn find(url: &str) -> anyhow::Result<(String, Hello)> {
    let (base, h) = first_reachable(url, hello_at)?;
    // Reached by a public IP while the panel has a trusted name for it: use
    // that name when it answers, so what's saved works like any website.
    if let Some(t) = h.tls.as_ref().and_then(|t| t.trusted.as_deref()).filter(|t| prefer_trusted(&base, t)) {
        let t = trusted_base(t);
        if let Ok(h2) = hello_at(&t, PROBE_WAIT)
            && h2.tls.as_ref().map(|x| &x.fingerprint) == h.tls.as_ref().map(|x| &x.fingerprint)
        {
            return Ok((t, h2));
        }
    }
    Ok((base, h))
}

/// Whether to move from `base` to the panel's trusted address: only from a
/// public IP (a LAN, Tailscale or named address stays as typed).
fn prefer_trusted(base: &str, trusted: &str) -> bool {
    let host = base.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("");
    let host = host.rsplit_once(':').map_or(host, |(h, p)| if p.chars().all(|c| c.is_ascii_digit()) { h } else { host });
    let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() else { return false };
    let public = match ip {
        std::net::IpAddr::V4(v) => !(v.is_private() || v.is_loopback() || v.is_link_local() || matches!(v.octets(), [100, 64..=127, ..])),
        std::net::IpAddr::V6(v) => (v.segments()[0] & 0xe000) == 0x2000,
    };
    public && trusted_base(trusted) != base_url(base)
}

/// The trusted address names no port: it's 443, where Let's Encrypt checked it.
fn trusted_base(trusted: &str) -> String {
    let t = trusted.trim().trim_end_matches('/');
    let host = t.split("://").nth(1).unwrap_or(t);
    let has_port = host.rsplit_once(':').is_some_and(|(h, p)| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) && (!h.contains(':') || h.ends_with(']')));
    base_url(&if has_port { t.to_string() } else { format!("{t}:443") })
}

/// A pairing request waiting for the owner.
#[derive(Clone, Debug)]
pub struct Pairing {
    pub base: String,
    pub id: String,
    pub secret: String,
    /// The 6-digit code, worked out here from the panel's certificate; the
    /// panel shows its own, and they only match for the real panel.
    pub code: String,
    /// The panel's CA (PEM), to keep once paired; empty when a LAN name's
    /// certificate turned out to be a proxy's public one, so the saved
    /// panel is checked with the web roots instead of a pin.
    pub ca: String,
    pub fingerprint: String,
    /// The nonce this PC committed to by hash in the request and revealed
    /// on its first status ask (see [`committed_pair_code`]).
    nonce: String,
    /// One agent for the whole wait, so the polls reuse one connection
    /// instead of opening a new one through the proxy every second.
    agent: ureq::Agent,
}

/// Whether an error is the certificate being refused (rather than the
/// panel being slow or away).
fn cert_rejected(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        let s = c.to_string().to_lowercase();
        s.contains("certificate") || s.contains("unknownissuer") || s.contains("notvalidforname")
    })
}

/// Asks the panel to pair this PC, named `device`. Everything after
/// learning the CA goes over a checked connection: pinned to that CA on a
/// LAN address, the web roots on a public name. A LAN or Tailscale name
/// whose certificate isn't the panel's own (a proxy in front of it, such as
/// `tailscale serve`) is checked with the web roots instead; if those don't
/// accept it either, pairing stops.
pub fn pair_request(url: &str, device: &str) -> anyhow::Result<Pairing> {
    let (base, h) = find(url)?;
    pairable(&h)?;
    let tls = h.tls.context("This Hopper Server is too old for encrypted pairing; update it.")?;
    let fingerprint = fingerprint_of(&tls.ca).context("The panel sent a broken certificate.")?;
    let nonce = pair_nonce();
    let commit = pair_commit(&nonce);
    let ask = |trust: &Trust| {
        let agent = agent_with(&base, trust);
        let v = reply(send(&base, true, || {
            agent.post(&format!("{base}/api/v1/pair/request")).send_json(json!({ "device": device, "commit": commit }))
        }));
        v.map(|v| (v, agent))
    };
    let first = trust_for(&base, &tls.ca);
    let (v, agent, ca) = match ask(&first) {
        Ok((v, a)) => (v, a, tls.ca),
        Err(e) if matches!(first, Trust::Pinned(_)) && cert_rejected(&e) => match ask(&Trust::Web) {
            Ok((v, a)) => (v, a, String::new()),
            Err(_) => return Err(e.context(format!("{base} answered with a certificate that isn't the panel's"))),
        },
        Err(e) if cert_rejected(&e) => return Err(e.context(format!("{base}'s certificate didn't check out"))),
        Err(e) => return Err(e.context("Couldn't send the pairing request")),
    };
    let (id, secret) = (v["id"].as_str().unwrap_or("").to_string(), v["secret"].as_str().unwrap_or("").to_string());
    if id.is_empty() || secret.is_empty() {
        bail!("{base} didn't take the pairing request.");
    }
    let code = committed_pair_code(&fingerprint, &id, &secret, &nonce);
    let p = Pairing { code, base, id, secret, ca, fingerprint, nonce, agent };
    // The reveal, now that the panel has picked the id and secret: only
    // after it does the panel show the request and its code.
    match pair_status(&p) {
        Ok(PairState::Waiting) => Ok(p),
        Ok(_) => bail!("{} didn't take the pairing request. Pair again.", p.base),
        Err(e) => Err(e.context("Couldn't send the pairing request")),
    }
}

#[derive(Debug, PartialEq)]
pub enum PairState {
    Waiting,
    /// The token to keep.
    Approved(String),
    Denied,
    Expired,
}

/// Where a pairing request stands.
pub fn pair_status(p: &Pairing) -> anyhow::Result<PairState> {
    let v = reply(send(&p.base, true, || {
        p.agent.post(&format!("{}/api/v1/pair/status", p.base)).send_json(json!({ "id": p.id, "secret": p.secret, "nonce": p.nonce }))
    }))?;
    Ok(match v["status"].as_str() {
        Some("waiting") => PairState::Waiting,
        Some("approved") => PairState::Approved(v["token"].as_str().unwrap_or("").into()),
        Some("denied") => PairState::Denied,
        _ => PairState::Expired,
    })
}

/// How long the owner has to allow a request (the panel forgets it then).
pub const PAIR_WAIT: Duration = Duration::from_secs(300);
/// How long the panel may stay out of reach while waiting before pairing
/// gives up. One lost poll on a slow link or through a proxy is normal.
const PAIR_OUT_OF_REACH: Duration = Duration::from_secs(60);

/// Waits for the owner to answer `p`, asking every second or so. Polls that
/// fail are tried again; pairing only stops when the panel has been out of
/// reach for a minute. Returns `Approved`, `Denied` or `Expired`.
pub fn wait_for_answer(p: &Pairing) -> anyhow::Result<PairState> {
    wait_with(|| pair_status(p), std::thread::sleep, Instant::now, PAIR_WAIT)
}

/// [`wait_for_answer`] with the poll, sleep and clock passed in.
fn wait_with(
    mut poll: impl FnMut() -> anyhow::Result<PairState>,
    mut sleep: impl FnMut(Duration),
    now: impl Fn() -> Instant,
    wait: Duration,
) -> anyhow::Result<PairState> {
    let start = now();
    let mut reached = start;
    let mut failed: Option<anyhow::Error> = None;
    loop {
        sleep(if failed.is_some() { Duration::from_secs(3) } else { Duration::from_secs(1) });
        match poll() {
            Ok(PairState::Waiting) if now().duration_since(start) < wait => {
                reached = now();
                failed = None;
            }
            Ok(PairState::Waiting) => return Ok(PairState::Expired),
            // The panel forgot the request right after a lost answer: it
            // may have been the approval (panels before 0.13.14 hand the
            // token out only once).
            Ok(PairState::Expired) if failed.is_some() => bail!(
                "Lost the panel's answer: it may have allowed this PC already. Remove this PC from Access & devices in the panel, then pair again."
            ),
            Ok(s) => return Ok(s),
            Err(e) => {
                if now().duration_since(reached) >= PAIR_OUT_OF_REACH || now().duration_since(start) >= wait {
                    return Err(e.context("Lost the connection to the panel while waiting for it to allow this PC"));
                }
                failed = Some(e);
            }
        }
    }
}

/// Whether the panel pairs with commit and reveal. The old flow lets a
/// machine in the middle choose the code, so it is never used: an older
/// panel is told to update instead. (The hello is unchecked, so a middle can
/// claim either; claiming the old flow only stops pairing.)
fn pairable(h: &Hello) -> anyhow::Result<()> {
    if !h.capabilities.iter().any(|c| c == PAIR_COMMIT) {
        bail!("{OLD_PANEL}");
    }
    Ok(())
}

/// What a desktop says when the panel is too old for safe pairing.
pub const OLD_PANEL: &str = "This Hopper Server is too old to pair with this version of Hopper. Update Hopper Server, then pair again.";
/// What a panel says to a desktop too old for safe pairing.
pub const OLD_HOPPER: &str = "This version of Hopper is too old to pair with this Hopper Server. Update Hopper, then pair again.";
/// The panel capability (in its hello) for commit-and-reveal pairing.
pub const PAIR_COMMIT: &str = "pair.commit";
/// The panel capability for a server pack update applied by its plan's id
/// (it keeps the desktop's plans), with the instance's picks carried along.
pub const PACK_APPLY_ID: &str = "pack.apply_id";
/// The panel capability for a clean update from a compared plan. An older
/// panel leaves the files only the server edited as they are, so it needs
/// an uncompared plan for that.
pub const PACK_CLEAN_COMPARED: &str = "pack.clean_compared";

/// The random nonce a joining side (a desktop, a node) picks before it
/// learns the request's id and secret.
pub fn pair_nonce() -> String {
    crate::peer::random_hex(32)
}

/// What the joining side sends instead of the nonce: its SHA-256 (hex).
pub fn pair_commit(nonce: &str) -> String {
    crate::javadl::sha256_hex(nonce.as_bytes())
}

/// Whether a revealed `nonce` is the one committed to by `commit` (hex).
/// Compared in constant time; a nonce of the wrong size never matches.
pub fn pair_reveal_matches(commit: &str, nonce: &str) -> bool {
    if !(32..=128).contains(&nonce.len()) || commit.len() != 64 {
        return false;
    }
    let got = pair_commit(nonce);
    got.bytes().zip(commit.to_ascii_lowercase().bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether `commit` looks like a commitment (64 hex digits).
pub fn is_pair_commit(commit: &str) -> bool {
    commit.len() == 64 && commit.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The 6-digit code both sides show when pairing.
///
/// A machine in the middle shows the joining side its own certificate, so
/// the codes can only differ if neither side's inputs can be chosen after
/// seeing the other's. The joining side picks `nonce` and sends only its
/// hash with the request; the panel then picks `id` and `secret`; only then
/// is the nonce revealed. A middle has to commit to what it tells each side
/// before it learns the random part the other side adds, so it matches by
/// luck only (one in a million per try, and tries are rate limited).
pub fn committed_pair_code(fingerprint: &str, id: &str, secret: &str, nonce: &str) -> String {
    pair_code(fingerprint, id, &format!("{secret}|{nonce}"))
}

/// The 6-digit code over the panel's certificate fingerprint and the
/// request. On its own a machine in the middle can choose `secret` until the
/// codes match; pairing uses [`committed_pair_code`].
pub fn pair_code(fingerprint: &str, id: &str, secret: &str) -> String {
    let h = crate::javadl::sha256_hex(format!("{}|{id}|{secret}", fingerprint.to_uppercase()).as_bytes());
    let n = u32::from_str_radix(&h[..8], 16).unwrap_or(0);
    format!("{:06}", n % 1_000_000)
}

/// "Hopper on FOX".
pub fn device_name() -> String {
    let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "this PC".into());
    format!("Hopper on {host}")
}

fn parse_datapack_folders(target: &Value) -> Vec<(String, String)> {
    let dirs = target["datapack_dirs"].as_array().into_iter().flatten();
    dirs.filter_map(|d| Some((d["label"].as_str()?.to_string(), d["path"].as_str()?.to_string()))).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_servers_data_pack_folders() {
        let v = serde_json::json!({ "datapack_dirs": [
            { "label": "World: world (active)", "path": "world/datapacks" },
            { "label": "Paxi: every world (config/paxi/datapacks)", "path": "config/paxi/datapacks" },
        ] });
        let dirs = super::parse_datapack_folders(&v);
        assert_eq!(dirs.iter().map(|d| d.1.as_str()).collect::<Vec<_>>(), ["world/datapacks", "config/paxi/datapacks"]);
        assert!(super::parse_datapack_folders(&serde_json::json!({})).is_empty());
    }

    use super::*;

    #[test]
    fn undo_never_takes_a_trash_item_that_may_be_someone_elses() {
        let root = panel_root("p", "srv");
        let item = |id: &str, path: &str| crate::hosting::files::TrashItem { id: id.into(), path: path.into(), kind: "deleted".into(), at: 5, seq: 0, size: 1, dir: false };
        let copy = |rel: &str, backup: Option<PathBuf>| SyncResult { op: SyncOp::Copy { src: "x".into(), dst: root.join(rel) }, ok: true, error: None, backup };
        let run = |new: Option<&[crate::hosting::files::TrashItem]>, mut out: Vec<SyncResult>| {
            match_trashed(&root, new, &mut out);
            out.into_iter().map(|r| r.backup).collect::<Vec<_>>()
        };
        let named = |id: &str| Some(trash_path(&root, Some(id)));
        let unnamed = Some(trash_path(&root, None));
        // The one item of exactly that path; a new file replaced nothing.
        let items = [item("1-a", "config/A.toml"), item("2-b", "config/a.toml")];
        assert_eq!(run(Some(&items), vec![copy("config/a.toml", None), copy("config/new.toml", None)]), [named("2-b"), None]);
        assert_eq!(run(Some(&items[..1]), vec![copy("config/a.toml", None)]), [None], "another file's name in other letters");
        // Two that could be it: it can't be undone, and says so.
        let items = [item("1-a", "config/a.toml"), item("2-b", "config/a.toml")];
        assert_eq!(run(Some(&items), vec![copy("config/a.toml", None)]), [unnamed.clone()]);
        // What the server said itself stands, and isn't another file's.
        let gone = SyncResult { op: SyncOp::Delete { path: root.join("config/a.toml") }, ok: true, error: None, backup: named("1-a") };
        assert_eq!(run(Some(&items), vec![gone, copy("config/a.toml", None)]), [named("1-a"), named("2-b")]);
        assert_eq!(run(None, vec![copy("config/a.toml", None)]), [unnamed]);
    }

    /// The live test (2026-12-18): a big pack's compared plan was 3 MB, the
    /// panel turned it away (axum's 2 MB), and the desktop said "can't
    /// reach". A plan the panel kept goes back as its id and the picks.
    #[test]
    fn a_kept_plan_is_applied_by_its_id_and_the_picks_alone() {
        use crate::server_pack_update::{CarryFile, Picks, ServerPlan};
        let mut plan = ServerPlan::of(crate::packdiff::UpdatePlan::sample(40_000, 500));
        let picks = Picks {
            take: ["config/edited-0001.toml".to_string()].into(),
            keep: ["needed-1.0.jar".to_string()].into(),
            reset_versions: true,
            carry: vec![CarryFile { rel: "config/ae2-common.toml".into(), text: "x = 1".into() }],
        };
        let whole = pack_apply_body(&plan, &picks).to_string().len();
        assert!(whole > 2 << 20, "the sample is as big as the live one: {whole}");
        plan.plan_id = Some("42".into());
        let body = pack_apply_body(&plan, &picks);
        assert!(body.to_string().len() < 4096, "{}", body.to_string().len());
        assert_eq!(body["plan_id"], "42");
        assert!(body.get("plan").is_none());
        assert_eq!(body["reset_versions"], true);
        assert_eq!(body["keep"][0], "needed-1.0.jar");
        assert_eq!(body["carry"][0]["rel"], "config/ae2-common.toml");
        assert_eq!(body["report"], true);
    }

    #[test]
    fn a_panel_refusing_a_large_request_says_so() {
        let resp = ureq::http::Response::builder().status(413).body(ureq::Body::builder().data("Failed to buffer the request body: length limit exceeded")).unwrap();
        let e = reply(Ok(resp)).unwrap_err().to_string();
        assert_eq!(e, "Hopper Server turned the request away: it was too large.");
    }

    #[test]
    fn who_may_manage_a_panel() {
        let me = |v: Value| may_manage(&v);
        assert!(me(json!({ "role": "owner" })) && me(json!({ "role": "manager" })));
        assert!(me(json!({ "role": "device", "manage": true })));
        // A plain device (and an old panel's answer without the flag) can't.
        assert!(!me(json!({ "role": "device" })) && !me(json!({ "role": "device", "manage": false })));
        assert!(!me(json!({ "role": "admin" })) && !me(json!({ "role": "token" })));
        // Nothing known (an old panel): offered; the panel still checks.
        assert!(me(json!({})));
        assert_eq!(
            cant_manage_text("rig", "delete"),
            "This PC can't delete servers on rig. In Hopper Server on rig, open Settings › Access & devices and allow this PC to manage it, or delete the server there."
        );
    }

    #[test]
    fn a_panel_that_said_slow_down_is_left_alone_for_its_minute() {
        let base = "https://pause-test.invalid:1";
        assert_eq!(pause_left(base), None);
        pause_for(base, 30);
        assert!(pause_left(base).is_some_and(|s| (1..=30).contains(&s)));
        assert_eq!(pause_left("https://another-panel.invalid:1"), None, "per panel");
        // Never longer than a minute, whatever the panel sends.
        pause_for(base, 9999);
        assert!(pause_left(base).is_some_and(|s| s <= 60));
    }

    /// Against the real panel and share named in `HOPPER_TWIN_ROOT`: read
    /// only (lists servers, hashes server.properties).
    #[test]
    #[ignore]
    fn twin_live() {
        let Ok(root) = std::env::var("HOPPER_TWIN_ROOT") else { return };
        let s = crate::settings::Settings::load().expect("settings");
        let server = crate::server::load(Path::new(&root));
        let t = twin(&server, &s.hopper_panels);
        println!("twin of {root}: {:?}", t.as_ref().map(|t| (t.root.clone(), t.remote.as_ref().map(|r| r.id.clone()))));
        assert!(t.is_some());
    }

    #[test]
    fn urls() {
        assert_eq!(base_url("rig"), "https://rig:8790");
        assert_eq!(base_url("192.168.50.3:9000/"), "https://192.168.50.3:9000");
        assert_eq!(base_url("https://panel.example.com"), "https://panel.example.com:8790");
        assert_eq!(base_url("http://rig:8790"), "https://rig:8790");
        assert_eq!(base_url("https://panel.example.com:443"), "https://panel.example.com:443");
        for (b, private) in [
            ("https://rig:8790", true),
            ("https://192.168.50.3:8790", true),
            ("https://rig.tail3c9e.ts.net:8790", true),
            ("https://fox.local:8790", true),
            ("https://panel.example.com", false),
        ] {
            assert_eq!(private_host(b), private, "{b}");
        }
        assert_eq!(pair_code("aa:bb", "1", "2"), pair_code("AA:BB", "1", "2"));
        assert_ne!(pair_code("AA:BB", "1", "2"), pair_code("AA:BC", "1", "2"));
        assert_eq!(pair_code("AA", "1", "2").len(), 6);
        assert_eq!(committed_pair_code("AA", "1", "2", "n"), pair_code("AA", "1", "2|n"), "the node's formula, shared");
        assert_eq!(enc("config/a b.toml"), "config%2Fa%20b.toml");
    }

    /// Commit and reveal (security review H4): a nonce matches only its own
    /// commitment, and every bit of it changes the code.
    #[test]
    fn pairing_commit_and_reveal() {
        let n = pair_nonce();
        assert_eq!(n.len(), 64);
        assert_ne!(n, pair_nonce());
        let c = pair_commit(&n);
        assert!(is_pair_commit(&c) && !is_pair_commit("") && !is_pair_commit(&"g".repeat(64)));
        assert!(pair_reveal_matches(&c, &n));
        assert!(pair_reveal_matches(&c.to_uppercase(), &n));
        assert!(!pair_reveal_matches(&c, &pair_nonce()));
        assert!(!pair_reveal_matches(&c, ""), "a missing reveal");
        assert!(!pair_reveal_matches(&pair_commit("short"), "short"), "too short to be a nonce");
        assert_ne!(committed_pair_code("AA", "1", "2", &n), committed_pair_code("AA", "1", "2", &pair_nonce()));
    }

    /// A panel from before commit and reveal is never paired the old way:
    /// the PC says to update Hopper Server.
    #[test]
    fn an_older_panel_is_told_to_update() {
        let old: Hello = serde_json::from_value(json!({ "name": "rig", "version": "0.61.0", "capabilities": ["servers", "pairing", "tls"] })).unwrap();
        assert_eq!(pairable(&old).unwrap_err().to_string(), OLD_PANEL);
        let older: Hello = serde_json::from_value(json!({ "name": "rig", "version": "0.12.0" })).unwrap();
        assert_eq!(pairable(&older).unwrap_err().to_string(), OLD_PANEL);
        let new: Hello = serde_json::from_value(json!({ "name": "rig", "version": "0.62.0", "capabilities": ["pairing", PAIR_COMMIT] })).unwrap();
        assert!(pairable(&new).is_ok());
    }

    #[test]
    fn address_candidates() {
        // A web address with no port: the proxy's 443 first, then hopperd's.
        for typed in ["https://hopper.example.com", "https://hopper.example.com/", " https://hopper.example.com/ "] {
            assert_eq!(candidates(typed), ["https://hopper.example.com:443", "https://hopper.example.com:8790"], "{typed:?}");
        }
        // Everything else: one address, as before.
        assert_eq!(candidates("rig"), ["https://rig:8790"]);
        assert_eq!(candidates("rig:9000"), ["https://rig:9000"]);
        assert_eq!(candidates("192.168.50.3"), ["https://192.168.50.3:8790"]);
        assert_eq!(candidates("https://hopper.example.com:8443"), ["https://hopper.example.com:8443"]);
        assert_eq!(candidates("http://hopper.example.com"), ["https://hopper.example.com:8790"]);
        assert_eq!(candidates("http://rig:8791"), ["https://rig:8791"]);

        assert!(same_panel("https://hopper.example.com:443", "https://hopper.example.com"));
        assert!(same_panel("https://hopper.example.com:8790", "https://hopper.example.com/"));
        assert!(same_panel("https://rig:8790", "rig"));
        assert!(!same_panel("https://rig:8791", "rig"));
    }

    #[test]
    fn probe_falls_back_to_panel_port() {
        use std::cell::RefCell;
        let tried = RefCell::new(Vec::new());
        // 443 answers: no second try, and the saved address names the port.
        let r = first_reachable("https://hopper.example.com", |b, t| {
            tried.borrow_mut().push((b.to_string(), t));
            Ok(1)
        });
        assert_eq!(r.unwrap(), ("https://hopper.example.com:443".to_string(), 1));
        assert_eq!(tried.borrow().len(), 1);
        assert_eq!(tried.borrow()[0].1, PROBE_WAIT);

        // 443 times out: 8790 is tried and kept.
        tried.borrow_mut().clear();
        let r = first_reachable("https://hopper.example.com", |b, t| {
            tried.borrow_mut().push((b.to_string(), t));
            if b.ends_with(":443") { bail!("timeout: global") } else { Ok(2) }
        });
        assert_eq!(r.unwrap(), ("https://hopper.example.com:8790".to_string(), 2));
        assert_eq!(tried.borrow().len(), 2);
        assert_eq!(tried.borrow()[1].1, CONNECT_WAIT);

        // Both fail: the error names both addresses.
        let e = first_reachable("https://hopper.example.com", |b, _| -> anyhow::Result<()> { bail!("{b} isn't a Hopper Server.") })
            .unwrap_err()
            .to_string();
        assert!(e.contains("https://hopper.example.com:443") && e.contains("https://hopper.example.com:8790"), "{e}");

        // One address: one try, its error unchanged.
        tried.borrow_mut().clear();
        let e = first_reachable("rig", |b, t| -> anyhow::Result<()> {
            tried.borrow_mut().push((b.to_string(), t));
            bail!("timeout: global")
        })
        .unwrap_err();
        assert_eq!(e.to_string(), "timeout: global");
        assert_eq!(*tried.borrow(), [("https://rig:8790".to_string(), CONNECT_WAIT)]);
    }

    /// Runs [`wait_with`] over scripted poll results on a fake clock; each
    /// poll takes `poll_takes`. Returns the outcome and how many polls ran.
    fn wait_script(script: Vec<anyhow::Result<PairState>>, poll_takes: Duration) -> (anyhow::Result<PairState>, usize) {
        use std::cell::{Cell, RefCell};
        let t0 = Instant::now();
        let clock = Cell::new(t0);
        let script = RefCell::new(script.into_iter());
        let polls = Cell::new(0);
        let out = wait_with(
            || {
                polls.set(polls.get() + 1);
                clock.set(clock.get() + poll_takes);
                // Past the script: the panel stays out of reach.
                script.borrow_mut().next().unwrap_or_else(|| Err(anyhow::anyhow!("timeout: global")))
            },
            |d| clock.set(clock.get() + d),
            || clock.get(),
            PAIR_WAIT,
        );
        (out, polls.get())
    }

    #[test]
    fn waiting_for_approval_survives_lost_polls() {
        use PairState::*;
        let lost = || Err(anyhow::anyhow!("can't reach Hopper Server at https://x:443: timeout: global"));
        let slow = Duration::from_secs(15);
        // A poll lost through the proxy, then the approval: paired.
        let (out, polls) = wait_script(vec![Ok(Waiting), lost(), lost(), Ok(Approved("tok".into()))], slow);
        assert_eq!(out.unwrap(), Approved("tok".into()));
        assert_eq!(polls, 4);
        // Denied and expired come straight back.
        assert_eq!(wait_script(vec![Ok(Waiting), Ok(Denied)], slow).0.unwrap(), Denied);
        assert_eq!(wait_script(vec![Ok(Expired)], slow).0.unwrap(), Expired);
        // Out of reach for a minute: gives up, and says at which step.
        let (out, polls) = wait_script(vec![Ok(Waiting)], slow);
        let e = format!("{:#}", out.unwrap_err());
        assert!(e.starts_with("Lost the connection to the panel while waiting") && e.contains("timeout: global"), "{e}");
        assert!((3..=6).contains(&polls), "{polls}");
        // An old panel that forgot the request after a lost reply: it may
        // have been the approval, so say what to do instead of "expired".
        let e = format!("{:#}", wait_script(vec![Ok(Waiting), lost(), Ok(Expired)], slow).0.unwrap_err());
        assert!(e.contains("Remove this PC"), "{e}");
        // Nobody answers for the whole wait: expired.
        let fast = Duration::from_millis(50);
        let (out, polls) = wait_script((0..1000).map(|_| Ok(Waiting)).collect(), fast);
        assert_eq!(out.unwrap(), Expired);
        assert!(polls > 200 && polls < 320, "{polls}");
    }

    /// Runs [`send_with`] over scripted results; returns the outcome, how
    /// many tries ran and the pauses taken.
    fn send_script(retry: bool, script: Vec<Result<u8, ureq::Error>>) -> (anyhow::Result<u8>, usize, Vec<Duration>) {
        use std::cell::{Cell, RefCell};
        let script = RefCell::new(script.into_iter());
        let tries = Cell::new(0);
        let mut pauses = Vec::new();
        let out = send_with(
            "https://hopper.example.com:443",
            retry,
            || {
                tries.set(tries.get() + 1);
                script.borrow_mut().next().unwrap_or(Err(ureq::Error::Timeout(ureq::Timeout::Connect)))
            },
            |d| pauses.push(d),
            |_| "checked again: TCP 0.1 s".into(),
        );
        (out, tries.get(), pauses)
    }

    #[test]
    fn connections_that_dont_open_are_tried_again() {
        use ureq::{Error as E, Timeout as T};
        // A lost connection, then it opens: one pause, no error.
        let (out, tries, pauses) = send_script(true, vec![Err(E::Timeout(T::Connect)), Ok(7)]);
        assert_eq!(out.unwrap(), 7);
        assert_eq!((tries, pauses), (2, vec![RETRY_PAUSES[0]]));
        // Never opens: three tries, and the error says which step, how
        // many tries and what the TCP check found.
        let (out, tries, pauses) = send_script(true, vec![]);
        let e = format!("{:#}", out.unwrap_err());
        assert_eq!(tries, 3);
        assert_eq!(pauses, RETRY_PAUSES.to_vec());
        assert!(e.starts_with("can't reach Hopper Server at https://hopper.example.com:443: the connection didn't open after"), "{e}");
        assert!(e.contains("timeout: connect") && e.contains("tried 3 times") && e.contains("TCP 0.1 s"), "{e}");
        // A lookup that fails is tried again too.
        let (out, tries, _) = send_script(true, vec![Err(E::HostNotFound), Ok(1)]);
        assert_eq!((out.unwrap(), tries), (1, 2));
        // Once the request may have been sent, it isn't sent again.
        for e in [E::Timeout(T::RecvResponse), E::Timeout(T::Global), E::Timeout(T::SendBody)] {
            let (out, tries, pauses) = send_script(true, vec![Err(e), Ok(1)]);
            assert!(out.is_err());
            assert_eq!((tries, pauses.len()), (1, 0));
        }
        let (out, _, _) = send_script(true, vec![Err(E::Timeout(T::RecvResponse))]);
        let e = format!("{:#}", out.unwrap_err());
        assert!(e.contains("no reply came after") && !e.contains("checked again"), "{e}");
        // A guess at one of several addresses isn't tried again.
        let (out, tries, _) = send_script(false, vec![Err(E::Timeout(T::Connect)), Ok(1)]);
        assert!(out.is_err());
        assert_eq!(tries, 1);
    }

    #[test]
    fn certificate_errors_told_apart() {
        let cert = anyhow::anyhow!("invalid peer certificate: UnknownIssuer").context("can't reach Hopper Server at https://rig:8790");
        assert!(cert_rejected(&cert));
        assert!(cert_rejected(&anyhow::anyhow!("invalid peer certificate: NotValidForName")));
        let slow = anyhow::anyhow!("timeout: global").context("can't reach Hopper Server at https://rig:8790");
        assert!(!cert_rejected(&slow));
    }

    #[test]
    fn web_urls() {
        let root = remote_root("Web Test");
        register(&root, &Remote { base: "http://rig:8790".into(), id: "web-test".into(), ca: String::new(), panel: String::new() });
        assert_eq!(
            web_url(&root.join("config").join("a b.toml")).unwrap(),
            "http://rig:8790/#/server/web-test/edit/config/a%20b.toml"
        );
        assert_eq!(web_url(&root.join("mods")).unwrap(), "http://rig:8790/#/server/web-test/files/mods");
        assert_eq!(web_url(&root).unwrap(), "http://rig:8790/#/server/web-test/files");
        assert!(web_url(Path::new(r"C:\x")).is_none());
    }

    #[test]
    fn a_public_ip_moves_to_the_trusted_address() {
        assert!(prefer_trusted("https://81.2.69.160:8790", "https://81-2-69-160.sslip.io"));
        assert!(prefer_trusted("https://81.2.69.160:8790", "https://81.2.69.160"));
        assert!(!prefer_trusted("https://192.168.50.3:8790", "https://81-2-69-160.sslip.io"));
        assert!(!prefer_trusted("https://100.101.102.103:8790", "https://81-2-69-160.sslip.io"));
        assert!(!prefer_trusted("https://hopper.example.com", "https://81-2-69-160.sslip.io"));
        assert!(!prefer_trusted("https://81.2.69.160:443", "https://81.2.69.160"));
        assert_eq!(trusted_base("https://81-2-69-160.sslip.io"), "https://81-2-69-160.sslip.io:443");
        assert_eq!(trusted_base("https://[2a01:4f8::1]"), "https://[2a01:4f8::1]:443");
    }

    #[test]
    fn lan_addresses_rank_first() {
        assert!(url_rank("http://192.168.50.2:8790") < url_rank("http://10.66.0.2:8790"));
        assert!(url_rank("http://10.66.0.2:8790") < url_rank("http://100.101.2.3:8790"));
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses Windows paths and tools")]
    fn remote_roots() {
        let root = remote_root("TNP Limitless 8");
        assert!(is_remote_root(&root));
        assert_eq!(root.file_name().unwrap(), "TNP Limitless 8");
        assert_eq!(remote_rel(&root, &root.join("mods").join("a.jar")).as_deref(), Some("mods/a.jar"));
        assert!(!is_remote_root(Path::new(r"Q:\Minecraft\packs\TNP")));
        // Reading it fails at once instead of waiting on the network.
        let t = std::time::Instant::now();
        assert!(std::fs::read_dir(root.join("mods")).is_err());
        assert!(t.elapsed() < Duration::from_millis(500));
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses Windows paths and tools")]
    fn server_info_from_panel_json() {
        let v = json!({
            "id": "tnp-limitless-8", "name": "TNP Limitless 8", "path": "G:\\Minecraft\\packs\\TNP Limitless 8",
            "managed_by": null, "loader": "neoforge 21.1.172", "java": null, "max_memory": "12G",
            "properties": { "server-port": "25565", "motd": "hi" }
        });
        let i = info_from(&v, "https://rig:8790", "", "");
        assert_eq!(i.root, remote_root("TNP Limitless 8"));
        let j = info_from(&v, "https://vps:8790", "", "p2");
        assert_eq!(j.root, panel_root("p2", "TNP Limitless 8"));
        assert_eq!(j.root.file_name().unwrap(), "TNP Limitless 8");
        assert_eq!(host_name("https://rig:8790"), "rig");
        assert_eq!(i.port(), 25565);
        assert_eq!(i.remote.as_ref().unwrap().id, "tnp-limitless-8");
        assert_eq!(i.max_memory.as_deref(), Some("12G"));
        assert_eq!(i.manager, Manager::Unknown);
    }

    /// A server on a node behind the paired panel: its own stand-in root
    /// (a folder of the same name on the main is another server), its
    /// node named, and every URL carries the `:` encoded.
    #[test]
    fn node_servers() {
        assert_eq!(node_of("f94ab9d535da:smp"), Some("f94ab9d535da"));
        assert_eq!(node_of("smp"), None);
        assert_eq!(node_of(":smp"), None);
        assert_eq!(node_of("a:b:c"), None);
        assert_eq!(Client::server_path("f94a:smp", "/power"), "/servers/f94a%3Asmp/power");
        assert_eq!(Client::fs_path("f94a:smp", "/list?path=mods"), "/fs/f94a%3Asmp/list?path=mods");
        let v = json!({
            "id": "f94a:smp", "name": "SMP", "path": "/srv/minecraft/SMP", "node": "f94a", "node_name": "oracle",
            "properties": { "motd": "on a node" }
        });
        let i = info_from(&v, "https://rig:8790", "", "p2");
        assert_eq!(i.root, node_root("p2", "f94a", "SMP"));
        assert_ne!(i.root, panel_root("p2", "SMP"));
        assert_eq!(i.root.file_name().unwrap(), "SMP");
        assert!(is_remote_root(&i.root));
        assert_eq!(i.remote.as_ref().unwrap().id, "f94a:smp");
        assert_eq!(node_name("p2", "f94a"), "oracle");
        assert_eq!(node_name("p2", "other"), "other");
        assert_eq!(remote_of(&i.root.join("mods")).unwrap().1.id, "f94a:smp");
        // Sentences name the machine it runs on, then the panel.
        assert_eq!(i.place(&[]), "SMP on oracle via rig");
        let own = info_from(&json!({ "id": "home", "name": "Home", "path": "/srv/home" }), "https://rig:8790", "", "p2");
        assert_eq!(own.place(&[]), "Home on rig");
        // A node's job comes back under its namespaced id, and is followed
        // with the ':' encoded like a server id.
        assert_eq!(job_id(&json!({ "job": 7 })).as_deref(), Some("7"));
        assert_eq!(job_id(&json!({ "job": "f94a:7" })).as_deref(), Some("f94a:7"));
        assert_eq!(job_id(&json!({ "job": "" })), None);
        assert_eq!(job_id(&json!({})), None);
        assert_eq!(format!("/jobs/{}", enc("f94a:7")), "/jobs/f94a%3A7");
    }
}

#[cfg(test)]
mod chunk_tests {
    use super::*;
    use std::cell::RefCell;

    /// What goes wrong with one PUT.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Fault {
        None,
        /// The panel writes the chunk, the reply never arrives.
        LoseReply,
        /// The connection drops mid-chunk: nothing written, a 400.
        CutShort,
        /// Signed out.
        Refused,
        /// The panel forgets the upload (it expired) before this chunk.
        Forget,
    }

    /// A panel's upload routes in memory. `old`: a panel from before
    /// chunks could be sent twice (a 409 for any other offset, no record
    /// of finished uploads).
    struct Fake {
        old: bool,
        size: u64,
        faults: RefCell<Vec<Fault>>,
        state: RefCell<FakeState>,
    }

    #[derive(Default)]
    struct FakeState {
        id: u32,
        data: Vec<u8>,
        done: bool,
        known: bool,
        puts: Vec<(u64, usize)>,
        starts: u32,
        /// Copies of the file put in place.
        placed: Vec<Vec<u8>>,
        cancelled: Vec<String>,
    }

    impl Fake {
        fn new(old: bool, size: u64, faults: &[Fault]) -> Fake {
            let mut f = faults.to_vec();
            f.reverse();
            Fake { old, size, faults: RefCell::new(f), state: RefCell::default() }
        }
    }

    impl ChunkLink for Fake {
        fn start(&self) -> anyhow::Result<Value> {
            let mut s = self.state.borrow_mut();
            s.id += 1;
            s.starts += 1;
            s.data.clear();
            s.done = false;
            s.known = true;
            Ok(json!({ "id": format!("{:x}", s.id), "path": "mods/a.jar" }))
        }

        fn put(&self, up: &str, offset: u64, data: &[u8], sent: &dyn Fn(u64)) -> Put {
            sent(1);
            let fault = self.faults.borrow_mut().pop().unwrap_or(Fault::None);
            let mut s = self.state.borrow_mut();
            s.puts.push((offset, data.len()));
            if fault == Fault::Forget {
                s.known = false;
            }
            if up != format!("{:x}", s.id) || (!s.known && !(s.done && !self.old)) {
                return Put::Failed { error: anyhow::anyhow!("That upload has expired. Start it again."), again: true };
            }
            match fault {
                Fault::CutShort => return Put::Failed { error: anyhow::anyhow!("Hopper Server answered 400"), again: true },
                Fault::Refused => return Put::Failed { error: anyhow::anyhow!("signed out"), again: false },
                _ => {}
            }
            let have = s.data.len() as u64;
            if s.done {
                return Put::Took { offset: self.size, done: true };
            }
            if offset > have || (self.old && offset != have) {
                return Put::Moved(have);
            }
            let skip = (have - offset) as usize;
            if skip < data.len() {
                s.data.extend_from_slice(&data[skip..]);
            }
            let now = s.data.len() as u64;
            let done = now == self.size;
            if done {
                s.done = true;
                let d = s.data.clone();
                s.placed.push(d);
                if self.old {
                    s.known = false;
                }
            }
            if fault == Fault::LoseReply {
                return Put::Failed { error: anyhow::anyhow!("no reply came after 60.0 s (timeout: recv_response)"), again: true };
            }
            Put::Took { offset: now, done }
        }

        fn cancel(&self, up: &str) {
            self.state.borrow_mut().cancelled.push(up.to_string());
        }

        fn status(&self, up: &str) -> Where {
            let s = self.state.borrow();
            if up != format!("{:x}", s.id) {
                return Where::Gone;
            }
            if s.done && !self.old {
                return Where::At { offset: self.size, done: true };
            }
            if !s.known {
                return Where::Gone;
            }
            Where::At { offset: s.data.len() as u64, done: false }
        }
    }

    fn file(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    /// Sends a 10-byte file in 3-byte chunks; the result, the pauses taken
    /// and the progress reported.
    fn run(fake: &Fake) -> (anyhow::Result<Value>, Vec<Duration>, Vec<u64>) {
        let bytes = file(fake.size as usize);
        let mut cur = std::io::Cursor::new(bytes);
        let mut pauses = Vec::new();
        let seen = RefCell::new(Vec::new());
        let r = push_chunks(fake, &mut cur, fake.size, 3, &|o| seen.borrow_mut().push(o), &mut |d| pauses.push(d));
        (r, pauses, seen.into_inner())
    }

    #[test]
    fn a_clean_upload_sends_each_chunk_once() {
        let fake = Fake::new(false, 10, &[]);
        let (r, pauses, seen) = run(&fake);
        r.unwrap();
        let s = fake.state.borrow();
        assert_eq!(s.puts, vec![(0, 3), (3, 3), (6, 3), (9, 1)]);
        assert_eq!(s.placed, vec![file(10)]);
        assert!(pauses.is_empty() && s.cancelled.is_empty());
        assert_eq!(seen, vec![1, 3, 4, 6, 7, 9, 10], "bytes on their way count, short of each chunk's end");
    }

    #[test]
    fn a_lost_reply_asks_where_it_stands_and_goes_on() {
        // The panel wrote chunk 2 but the reply was lost (the case behind
        // a sync stuck at "Syncing 1 files").
        let fake = Fake::new(false, 10, &[Fault::None, Fault::LoseReply]);
        let (r, pauses, _) = run(&fake);
        r.unwrap();
        let s = fake.state.borrow();
        assert_eq!(s.puts, vec![(0, 3), (3, 3), (6, 3), (9, 1)], "nothing sent twice");
        assert_eq!(s.placed, vec![file(10)]);
        assert_eq!(pauses, vec![Duration::from_secs(2)]);
    }

    #[test]
    fn a_chunk_cut_short_is_sent_again() {
        let fake = Fake::new(false, 10, &[Fault::None, Fault::None, Fault::CutShort]);
        let (r, _, _) = run(&fake);
        r.unwrap();
        let s = fake.state.borrow();
        assert_eq!(s.puts, vec![(0, 3), (3, 3), (6, 3), (6, 3), (9, 1)]);
        assert_eq!(s.placed, vec![file(10)]);
    }

    #[test]
    fn a_lost_reply_to_the_last_chunk_finishes_without_sending_it_again() {
        let fake = Fake::new(false, 10, &[Fault::None, Fault::None, Fault::None, Fault::LoseReply]);
        let (r, _, seen) = run(&fake);
        r.unwrap();
        let s = fake.state.borrow();
        assert_eq!(s.puts.len(), 4);
        assert_eq!(s.placed.len(), 1);
        assert_eq!(seen.last(), Some(&10));
    }

    #[test]
    fn an_older_panel_after_a_lost_reply_still_finishes() {
        // An older panel answers the repeated chunk with 409 and its offset.
        let fake = Fake::new(true, 10, &[Fault::None, Fault::LoseReply]);
        let (r, _, _) = run(&fake);
        r.unwrap();
        assert_eq!(fake.state.borrow().placed, vec![file(10)]);
        // Its last chunk's reply lost: it has no record, so the file goes again.
        let fake = Fake::new(true, 10, &[Fault::None, Fault::None, Fault::None, Fault::LoseReply]);
        let (r, _, _) = run(&fake);
        r.unwrap();
        let s = fake.state.borrow();
        assert_eq!(s.starts, 2);
        assert_eq!(s.placed, vec![file(10), file(10)]);
    }

    #[test]
    fn a_forgotten_upload_starts_again_once() {
        let fake = Fake::new(false, 10, &[Fault::None, Fault::Forget]);
        let (r, _, seen) = run(&fake);
        r.unwrap();
        let s = fake.state.borrow();
        assert_eq!(s.starts, 2);
        assert_eq!(s.placed, vec![file(10)]);
        assert!(seen.contains(&0), "the bar goes back when it starts over");
        drop(s);
        let fake = Fake::new(false, 10, &[Fault::Forget, Fault::None, Fault::Forget]);
        let (r, _, _) = run(&fake);
        let e = format!("{:#}", r.unwrap_err());
        assert!(e.contains("forgot the upload twice"), "{e}");
    }

    #[test]
    fn a_panel_that_keeps_failing_ends_with_its_error_never_hangs() {
        let fake = Fake::new(false, 10, &[Fault::CutShort; 20]);
        let (r, pauses, _) = run(&fake);
        let e = format!("{:#}", r.unwrap_err());
        assert!(e.contains("gave up after 5 tries") && e.contains("Hopper Server answered 400"), "{e}");
        assert_eq!(fake.state.borrow().puts.len(), CHUNK_TRIES as usize);
        assert_eq!(fake.state.borrow().cancelled, vec!["1"], "the panel drops the part file");
        assert_eq!(pauses.len(), CHUNK_TRIES as usize - 1);
        // Failures that come and go don't add up: each chunk gets its tries.
        let mut f = Vec::new();
        for _ in 0..4 {
            f.extend([Fault::CutShort, Fault::CutShort, Fault::None]);
        }
        let fake = Fake::new(false, 10, &f);
        run(&fake).0.unwrap();
    }

    #[test]
    fn a_refusal_ends_at_once() {
        let fake = Fake::new(false, 10, &[Fault::None, Fault::Refused]);
        let (r, pauses, _) = run(&fake);
        assert_eq!(r.unwrap_err().to_string(), "signed out");
        assert!(pauses.is_empty());
        assert!(fake.state.borrow().placed.is_empty());
    }

    #[test]
    fn single_calls_get_a_few_tries_then_a_plain_error() {
        // Fails twice, then works.
        let mut pauses = Vec::new();
        let mut calls = 0;
        let v = with_tries(3, &mut |d| pauses.push(d), |n| {
            calls += 1;
            if n < 3 { Try::Again(anyhow::anyhow!("no reply came")) } else { Try::Done(7) }
        });
        assert_eq!((v.unwrap(), calls), (7, 3));
        assert_eq!(pauses, vec![Duration::from_secs(2), Duration::from_secs(4)]);
        // Never works: the last error, after exactly the tries.
        let mut calls = 0;
        let e = with_tries::<()>(3, &mut |_| {}, |_| {
            calls += 1;
            Try::Again(anyhow::anyhow!("Hopper Server answered 502"))
        })
        .unwrap_err();
        assert_eq!(calls, 3);
        assert_eq!(format!("{e:#}"), "gave up after 3 tries: Hopper Server answered 502");
        // A refusal ends at once.
        let mut calls = 0;
        let e = with_tries::<()>(3, &mut |_| panic!("no pause"), |_| {
            calls += 1;
            Try::Stop(anyhow::anyhow!("signed out"))
        })
        .unwrap_err();
        assert_eq!((calls, e.to_string().as_str()), (1, "signed out"));
    }

    #[test]
    fn an_empty_file_is_one_empty_chunk() {
        let fake = Fake::new(false, 0, &[]);
        let (r, _, seen) = run(&fake);
        r.unwrap();
        assert_eq!(fake.state.borrow().puts, vec![(0, 0)]);
        assert_eq!(seen, vec![0]);
    }
}

/// Against a scratch Hopper Server (never a real one): uploads a 20 MB file
/// through a proxy that loses the reply to one chunk and cuts the next one
/// short (the panel answers that with a 400), then through one that cuts
/// every chunk short. The first must arrive whole, the second must fail
/// with a plain error, and neither may hang.
/// `HOPPER_UPLOAD_LIVE="<base>|<server id>|<that server's folder>"`, the
/// token in `HOPPER_PANEL_TOKEN`.
/// `cargo test -p hopper-core --lib upload_over_a_flaky_link_live -- --ignored --nocapture`
#[cfg(test)]
mod chunk_live {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Clone, Copy, PartialEq)]
    enum Cut {
        Pass,
        /// Forward the chunk, then close on the client instead of replying.
        LoseReply,
        /// Forward half the chunk and close towards the panel; pass on its answer.
        Half,
        /// Forward the chunk, then hold the connection open without a reply
        /// (a link that died quietly: what used to wait for an hour).
        Stall,
    }

    fn read_head(r: &mut impl BufRead) -> Option<Vec<u8>> {
        let mut head = Vec::new();
        loop {
            let mut line = Vec::new();
            if r.read_until(b'\n', &mut line).ok()? == 0 {
                return None;
            }
            head.extend_from_slice(&line);
            if line == b"\r\n" {
                return Some(head);
            }
        }
    }

    fn header(head: &[u8], name: &str) -> Option<String> {
        String::from_utf8_lossy(head).lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_ascii_lowercase())
        })
    }

    /// A reply's head and body, as it came (Content-Length or chunked).
    fn read_reply(r: &mut impl BufRead) -> Option<Vec<u8>> {
        let mut out = read_head(r)?;
        if let Some(n) = header(&out, "content-length").and_then(|n| n.parse::<usize>().ok()) {
            let mut b = vec![0; n];
            r.read_exact(&mut b).ok()?;
            out.extend(b);
        } else if header(&out, "transfer-encoding").is_some_and(|t| t.contains("chunked")) {
            loop {
                let mut line = Vec::new();
                r.read_until(b'\n', &mut line).ok()?;
                out.extend_from_slice(&line);
                let n = usize::from_str_radix(String::from_utf8_lossy(&line).trim(), 16).ok()?;
                let mut b = vec![0; n + 2];
                r.read_exact(&mut b).ok()?;
                out.extend(b);
                if n == 0 {
                    break;
                }
            }
        }
        Some(out)
    }

    /// A TLS proxy (its CA pinned by the client, as at pairing) to the
    /// panel's plain HTTP at `to`; `plan(n)` decides what happens to the
    /// n-th chunk. Returns its address and CA.
    fn proxy(to: SocketAddr, plan: Arc<dyn Fn(u32) -> Cut + Send + Sync>) -> (SocketAddr, String) {
        use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
        let ca_key = KeyPair::generate().unwrap();
        let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = ca.self_signed(&ca_key).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap().signed_by(&leaf_key, &ca, &ca_key).unwrap();
        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
            )
            .unwrap();
        let cfg = Arc::new(cfg);
        let ca_pem = ca.pem();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let count = Arc::new(AtomicU32::new(0));
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (plan, count, cfg) = (plan.clone(), count.clone(), cfg.clone());
                std::thread::spawn(move || {
                    let Ok(s) = TcpStream::connect(to) else { return };
                    let Ok(conn) = rustls::ServerConnection::new(cfg) else { return };
                    let mut cr = BufReader::new(rustls::StreamOwned::new(conn, c));
                    let mut sr = BufReader::new(s.try_clone().unwrap());
                    let mut s = s;
                    while let Some(head) = read_head(&mut cr) {
                        let len = header(&head, "content-length").and_then(|n| n.parse().ok()).unwrap_or(0);
                        let mut body = vec![0u8; len];
                        if cr.read_exact(&mut body).is_err() {
                            return;
                        }
                        let line = String::from_utf8_lossy(&head[..head.iter().position(|&b| b == b'\r').unwrap_or(0)]).to_string();
                        let counted = (line.starts_with("PUT ") && line.contains("/uploads/")) || (line.starts_with("POST ") && line.contains("/mods/upload"));
                        let cut = if counted {
                            plan(count.fetch_add(1, Ordering::SeqCst) + 1)
                        } else {
                            Cut::Pass
                        };
                        let sent = if cut == Cut::Half { len / 2 } else { len };
                        if s.write_all(&head).and_then(|_| s.write_all(&body[..sent])).is_err() {
                            return;
                        }
                        if cut == Cut::Half {
                            let _ = s.shutdown(Shutdown::Write);
                        }
                        let Some(reply) = read_reply(&mut sr) else { return };
                        let c = cr.get_mut();
                        if cut == Cut::Stall {
                            std::thread::sleep(Duration::from_secs(150));
                            return;
                        }
                        if cut == Cut::LoseReply {
                            let _ = c.sock.shutdown(Shutdown::Both);
                            return;
                        }
                        if c.write_all(&reply).and_then(|_| c.flush()).is_err() || cut == Cut::Half {
                            c.conn.send_close_notify();
                            let _ = c.flush();
                            let _ = c.sock.shutdown(Shutdown::Both);
                            return;
                        }
                    }
                });
            }
        });
        (at, ca_pem)
    }

    #[test]
    #[ignore]
    fn upload_over_a_flaky_link_live() {
        let spec = std::env::var("HOPPER_UPLOAD_LIVE").expect("HOPPER_UPLOAD_LIVE=<base>|<server id>|<server folder>");
        let token = std::env::var("HOPPER_PANEL_TOKEN").expect("HOPPER_PANEL_TOKEN");
        let mut parts = spec.split('|');
        let (base, id, folder) = (parts.next().unwrap(), parts.next().unwrap(), PathBuf::from(parts.next().unwrap()));
        let to: SocketAddr = base.trim_start_matches("http://").trim_end_matches('/').parse().expect("http://127.0.0.1:<port>");
        let size = 20 * 1024 * 1024 + 12345;
        let mut x = 0x2545_f491_u32;
        let data: Vec<u8> = (0..size)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let local = std::env::temp_dir().join(format!("hopper-flaky-{}.jar", std::process::id()));
        std::fs::write(&local, &data).unwrap();

        // 1: the reply to chunk 2 is lost, chunk 3 is cut short.
        let (at, ca) = proxy(to, Arc::new(|n| match n {
            2 => Cut::LoseReply,
            3 => Cut::Half,
            _ => Cut::Pass,
        }));
        let c = Client::new(&format!("https://{at}"), &token, &ca);
        let seen = std::sync::Mutex::new(Vec::new());
        let t = Instant::now();
        c.upload_with(id, &local, "mods/flaky-test.jar", &|o| seen.lock().unwrap().push(o)).expect("the upload should recover");
        println!("recovered in {:.1} s; progress {:?}", t.elapsed().as_secs_f32(), seen.lock().unwrap());
        assert!(t.elapsed() < Duration::from_secs(60));
        assert_eq!(seen.lock().unwrap().last(), Some(&(size as u64)));
        let landed = std::fs::read(folder.join("mods/flaky-test.jar")).unwrap();
        assert!(landed == data, "the file arrived changed ({} bytes)", landed.len());

        // 2: every chunk cut short: a plain error, after the tries.
        let (at, ca) = proxy(to, Arc::new(|_| Cut::Half));
        let c = Client::new(&format!("https://{at}"), &token, &ca);
        let t = Instant::now();
        let e = format!("{:#}", c.upload(id, &local, "mods/flaky-test-2.jar").unwrap_err());
        println!("failed in {:.1} s: {e}", t.elapsed().as_secs_f32());
        assert!(e.contains("gave up after 5 tries") && e.contains("didn't arrive whole"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(90));
        assert!(!folder.join("mods/flaky-test-2.jar").exists());
        let left = std::fs::read_dir(folder.join(".hopper-uploads")).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "part")).count();
        assert_eq!(left, 0, "the failed upload's part file is dropped");

        // 3: the reply to the first chunk never comes and the connection
        // stays open: the chunk's reply limit ends it, and it goes on.
        let (at, ca) = proxy(to, Arc::new(|n| if n == 1 { Cut::Stall } else { Cut::Pass }));
        let c = Client::new(&format!("https://{at}"), &token, &ca);
        let t = Instant::now();
        c.upload(id, &local, "mods/flaky-test-3.jar").expect("the upload should go on after the stall");
        println!("went on after a stall in {:.1} s", t.elapsed().as_secs_f32());
        assert!(t.elapsed() < Duration::from_secs(120));
        assert!(std::fs::read(folder.join("mods/flaky-test-3.jar")).unwrap() == data);

        // 4: a jar added like one dropped on the Mods tab: the reply to a
        // chunk and the reply to the call that adds it are both lost.
        let mut jar = data.clone();
        jar[..4].copy_from_slice(b"PK\x03\x04");
        let local_jar = local.with_file_name(format!("flaky-mod-{}.jar", std::process::id()));
        std::fs::write(&local_jar, &jar).unwrap();
        let (at, ca) = proxy(to, Arc::new(|n| if n == 2 || n == 4 { Cut::LoseReply } else { Cut::Pass }));
        let c = Client::new(&format!("https://{at}"), &token, &ca);
        let t = Instant::now();
        let seen = std::sync::Mutex::new(Vec::new());
        c.upload_mod_with(id, &local_jar, "replace", &|o| seen.lock().unwrap().push(o)).expect("the mod should be added");
        println!("mod added in {:.1} s; progress {:?}", t.elapsed().as_secs_f32(), seen.lock().unwrap());
        let name = local_jar.file_name().unwrap().to_string_lossy().into_owned();
        assert!(std::fs::read(folder.join("mods").join(&name)).unwrap() == jar);
        assert!(!folder.join("mods").join(format!(".{name}.upload")).exists());
        let _ = std::fs::remove_file(folder.join("mods").join(&name));
        let _ = std::fs::remove_file(&local_jar);

        let _ = std::fs::remove_file(&local);
        for f in ["flaky-test.jar", "flaky-test-3.jar"] {
            let _ = std::fs::remove_file(folder.join("mods").join(f));
        }
    }
}

#[cfg(test)]
mod panel_crash_tests {
    use super::*;

    /// The panel's card comes without its paths; a kept copy still counts.
    #[test]
    fn a_kept_copy_is_kept_without_its_path() {
        let entry = |kept: bool| json!({ "kind": "updated", "file_name": "a.jar", "name": "A", "from": "1", "to": "2", "when": 5, "involved": false, "kept": kept });
        let got = panel_crash(json!({
            "card": { "verdict": { "case": "unsure" }, "stage": "mods", "server": true, "changes": { "since": 1, "entries": [entry(true), entry(false)] },
                "excerpt": null, "evidence": [], "knock_ons": { "because_of": null, "failed": [], "nearby": [] }, "report": "crash-reports/c.txt", "log_file": null },
            "crash": null, "needs": { "b": "missing" }
        }))
        .unwrap();
        let entries = got.card.unwrap().changes.entries;
        assert!(entries[0].backup.is_some() && entries[1].backup.is_none());
        assert_eq!(got.needs.get("b"), Some(&crate::crashdetect::NeedStatus::Missing));
    }
}

#[cfg(test)]
mod mod_upload_tests {
    use super::*;

    fn answer(status: u16, body: &str) -> Try<Value> {
        let body = ureq::Body::builder().data(body.to_string());
        Try::added(Ok(ureq::http::Response::builder().status(status).body(body).unwrap()))
    }

    #[test]
    fn a_copy_on_the_server_comes_back_to_be_asked_about() {
        let asked = r#"{"error":"M is already on the server.","conflict":{"mod":"M","old_file":"m-1.jar","old_version":"1","new_version":"2","same_name":false}}"#;
        let Try::Done(v) = answer(409, asked) else { panic!("the question is an answer") };
        let c: ModConflict = serde_json::from_value(v["conflict"].clone()).unwrap();
        assert_eq!((c.mod_name.as_str(), c.old_file.as_str(), c.new_version.as_str(), c.same_name), ("M", "m-1.jar", "2", false));
        assert!(matches!(answer(200, r#"{"replaced":true}"#), Try::Done(_)));
        // A 409 that isn't the question is still a failure, in the panel's words.
        let Try::Stop(e) = answer(409, r#"{"error":"Busy."}"#) else { panic!("a refusal") };
        assert_eq!(format!("{e:#}"), "Busy.");
    }
}

#[cfg(test)]
mod fetch_order_tests {
    use super::*;

    #[test]
    fn only_copies_nothing_earlier_touches_are_downloaded_first() {
        let root = panel_root("p", "srv");
        register(&root, &Remote { base: "https://x".into(), id: "1".into(), ca: String::new(), panel: "p".into() });
        let dst = |n: &str| root.join("mods").join(n);
        let copy = |n: &str| SyncOp::Copy { src: PathBuf::from(n), dst: dst(n) };
        let ops = vec![copy("a.jar"), copy("unlinked.jar"), SyncOp::Delete { path: dst("b.jar") }, copy("b.jar"), copy("c.jar")];
        let link = crate::modfetch::Link { url: String::new(), sha1: String::new(), size: 1, from: "Modrinth" };
        let links: HashMap<PathBuf, crate::modfetch::Link> = ["a.jar", "b.jar", "c.jar"].iter().map(|n| (PathBuf::from(n), link.clone())).collect();
        let got: Vec<usize> = can_go_first(&root, &ops, &links).into_iter().map(|(i, _)| i).collect();
        assert_eq!(got, [0, 4]);
    }
}
