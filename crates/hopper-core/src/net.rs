//! Opening connections to web hosts on networks that lose some of them.
//!
//! On some routes a share of new connections to a host never get an
//! answer: the first packet and every resend of it vanish, while the next
//! connection (from a new local port) goes through at once. Seen on
//! Modrinth's CDN: a quarter to almost half of the connections to two of
//! its four addresses went unanswered, the others never. Windows keeps
//! resending into the dead one for about 21 seconds, so an icon or a
//! download waited that long (or until the agent's connect limit) and then
//! failed. Here a connection that hasn't answered in a second or two is
//! dropped and a fresh one opened, within the agent's own connect limit.
//!
//! On Hopper Server the connections for web downloads also refuse
//! addresses that aren't on the public internet ([`public_only`]): people
//! give it links, and it must not fetch its own machine's or network's
//! pages for them.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport};

/// How long each try may wait for the host to answer before a fresh
/// connection is opened. A healthy connect takes well under a second (one
/// lost packet is resent after 1 s), and Windows takes about 2 s to report
/// a refused one, so the first try is 2.5 s: a refused host still fails
/// at once rather than being tried again. Later tries get longer, for slow
/// links. After these, a try gets all the time left.
const TRIES: [Duration; 4] =
    [Duration::from_millis(2500), Duration::from_secs(3), Duration::from_secs(4), Duration::from_secs(6)];

/// An agent with `config` whose connects retry as described above.
pub fn agent(config: ureq::config::Config) -> ureq::Agent {
    ureq::Agent::with_parts(config, Retry(DefaultConnector::default()), DefaultResolver::default())
}

/// [`agent`] for anything whose address may come from a person or a pack:
/// after [`public_only`] it reaches the public internet and nothing else.
pub fn web_agent(config: ureq::config::Config) -> ureq::Agent {
    let guard = Guard { inner: Retry(DefaultConnector::default()), proxy: proxy_of(&config), on: || PUBLIC_ONLY.load(Ordering::Relaxed) };
    ureq::Agent::with_parts(config, guard, DefaultResolver::default())
}

static PUBLIC_ONLY: AtomicBool = AtomicBool::new(false);

/// From now on every [`web_agent`] refuses private addresses. Hopper Server
/// calls it as it starts; desktop never does (its user may fetch from
/// their own network). There is no way back, on purpose.
pub fn public_only() {
    PUBLIC_ONLY.store(true, Ordering::Relaxed);
}

/// A [`web_agent`] was asked to connect to an address that isn't public.
#[derive(Debug)]
pub struct PrivateAddress;

impl std::fmt::Display for PrivateAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("That link leads to a private address, not to the public internet, so Hopper Server doesn't download from it.")
    }
}

impl std::error::Error for PrivateAddress {}

/// `e` failed because of [`PrivateAddress`].
pub fn is_private_address(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<PrivateAddress>() || matches!(c.downcast_ref::<ureq::Error>(), Some(ureq::Error::Other(o)) if o.is::<PrivateAddress>()))
}

/// A refused address as its own plain sentence, without the request around
/// it; any other error as it is.
pub fn plain(e: anyhow::Error) -> anyhow::Error {
    if is_private_address(&e) { PrivateAddress.into() } else { e }
}

/// Whether `ip` is on the public internet: not this machine, a private or
/// link-local network, a carrier's shared range (Tailscale's too) or
/// "any". An IPv6 address that stands for an IPv4 one counts as that one.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            !(v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || v.is_broadcast()
                || matches!(v.octets(), [0, ..] | [100, 64..=127, ..]))
        }
        IpAddr::V6(v) => match inner_v4(v) {
            Some(v4) => is_public(IpAddr::V4(v4)),
            // Unique local, link-local, the old site-local, and NAT64's
            // range for a network's own use.
            None => !matches!(v.segments(), [0xfc00..=0xfdff, ..] | [0xfe80..=0xfeff, ..] | [0x64, 0xff9b, 1, ..]),
        },
    }
}

/// The IPv4 address inside an IPv6 one: mapped (`::ffff:a.b.c.d`), the old
/// compatible form (`::a.b.c.d`, which takes `::` and `::1` along as
/// 0.0.0.0 and 0.0.0.1), NAT64 (`64:ff9b::a.b.c.d`) and 6to4 (`2002:…`).
fn inner_v4(v: Ipv6Addr) -> Option<Ipv4Addr> {
    let v4 = |hi: u16, lo: u16| Some(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
    match v.segments() {
        [0, 0, 0, 0, 0, 0 | 0xffff, hi, lo] | [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] | [0x2002, hi, lo, ..] => v4(hi, lo),
        _ => None,
    }
}

/// Where `config` sends its requests through, when it uses a proxy.
fn proxy_of(config: &ureq::config::Config) -> Option<ureq::http::Uri> {
    config.proxy().map(|p| p.uri().clone())
}

/// Wraps a connector: refuses private addresses while `on` says so. It
/// looks at the very addresses the connection is then opened to, for every
/// connection (each redirect opens its own), so neither a redirect nor a
/// name that answers differently the second time gets past it.
#[derive(Debug)]
struct Guard<C> {
    inner: C,
    /// The agent's proxy, which may well be on this machine.
    proxy: Option<ureq::http::Uri>,
    on: fn() -> bool,
}

impl<C> Guard<C> {
    fn check(&self, d: &ConnectionDetails) -> Result<(), ureq::Error> {
        // The connection to the proxy itself: ureq opens it with the proxy
        // taken out of the config. A request *for* the proxy's address
        // still has it in, and is checked.
        if self.proxy.is_some() && d.config.proxy().is_none() && self.proxy.as_ref() == Some(d.uri) {
            return Ok(());
        }
        let private = if d.addrs.is_empty() {
            // The proxy looks the name up and connects, so this can only
            // ask the same question here. A name only the proxy knows can't
            // be checked; refusing it would stop every download on a
            // network where only the proxy has DNS.
            match d.resolver.resolve(d.uri, d.config, d.timeout) {
                Ok(addrs) => addrs.iter().any(|a| !is_public(a.ip())),
                Err(e) => {
                    log::debug!("couldn't look up {} before asking the proxy: {e}", d.uri);
                    false
                }
            }
        } else {
            d.addrs.iter().any(|a| !is_public(a.ip()))
        };
        if private {
            log::warn!("refused to connect to {}: a private address", d.uri.host().unwrap_or_default());
            return Err(ureq::Error::Other(Box::new(PrivateAddress)));
        }
        Ok(())
    }
}

impl<C: Connector<(), Out = Box<dyn Transport>>> Connector<()> for Guard<C> {
    type Out = Box<dyn Transport>;

    fn connect(&self, d: &ConnectionDetails, chained: Option<()>) -> Result<Option<Self::Out>, ureq::Error> {
        if (self.on)() {
            self.check(d)?;
        }
        self.inner.connect(d, chained)
    }
}

/// Wraps a connector: a try that times out connecting is tried again on a
/// new connection while the connect limit allows.
#[derive(Debug)]
struct Retry<C>(C);

impl<C: Connector<(), Out = Box<dyn Transport>>> Connector<()> for Retry<C> {
    type Out = Box<dyn Transport>;

    fn connect(&self, d: &ConnectionDetails, chained: Option<()>) -> Result<Option<Self::Out>, ureq::Error> {
        // `None`: the agent sets no connect limit.
        let limit = d.timeout.not_zero().map(|t| *t);
        let began = Instant::now();
        for n in 0.. {
            let left = limit.map(|l| l.saturating_sub(began.elapsed()));
            let wait = TRIES.get(n).copied();
            // The last try: the default chain with whatever time is left.
            let this = match (wait, left) {
                (Some(w), Some(l)) if w < l => w,
                (Some(w), None) => w,
                _ => return self.0.connect(&with_timeout(d, left, d.timeout), chained),
            };
            match self.0.connect(&with_timeout(d, Some(this), d.timeout), chained) {
                Err(ureq::Error::Timeout(_)) => {
                    log::debug!("connecting to {} took over {this:?}; trying a new connection", d.uri);
                }
                other => return other,
            }
        }
        unreachable!()
    }
}

/// `d` with `after` (or no limit) as its connect timeout.
fn with_timeout<'a>(d: &ConnectionDetails<'a>, after: Option<Duration>, was: NextTimeout) -> ConnectionDetails<'a> {
    ConnectionDetails {
        uri: d.uri,
        addrs: d.addrs.clone(),
        config: d.config,
        request_level: d.request_level,
        resolver: d.resolver,
        now: (d.current_time)(),
        timeout: NextTimeout {
            after: after.map_or(ureq::unversioned::transport::time::Duration::NotHappening, Into::into),
            reason: was.reason,
        },
        current_time: d.current_time.clone(),
        run_connector: d.run_connector.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A connector whose first `stall` tries time out (after a short
    /// sleep, standing in for the wait), then hands over to the real one.
    #[derive(Debug)]
    struct Flaky {
        stall: usize,
        tries: Arc<Mutex<Vec<Option<Duration>>>>,
    }

    impl Connector<()> for Flaky {
        type Out = Box<dyn Transport>;
        fn connect(&self, d: &ConnectionDetails, chained: Option<()>) -> Result<Option<Self::Out>, ureq::Error> {
            let mut tries = self.tries.lock().unwrap();
            tries.push(d.timeout.not_zero().map(|t| *t));
            if tries.len() <= self.stall {
                return Err(ureq::Error::Timeout(ureq::Timeout::Connect));
            }
            drop(tries);
            DefaultConnector::default().connect(d, chained)
        }
    }

    fn serve_once() -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        std::thread::spawn(move || {
            if let Ok(rq) = server.recv() {
                let _ = rq.respond(tiny_http::Response::from_string("icon"));
            }
        });
        format!("http://{addr}/icon.webp")
    }

    fn agent_with(stall: usize, connect: Option<u64>) -> (ureq::Agent, Arc<Mutex<Vec<Option<Duration>>>>) {
        let tries = Arc::new(Mutex::new(Vec::new()));
        let config = ureq::Agent::config_builder().timeout_connect(connect.map(Duration::from_secs)).build();
        let agent = ureq::Agent::with_parts(
            config,
            Retry(Flaky { stall, tries: tries.clone() }),
            ureq::unversioned::resolver::DefaultResolver::default(),
        );
        (agent, tries)
    }

    #[test]
    fn a_connect_that_hangs_is_tried_again_on_a_new_connection() {
        let url = serve_once();
        let (agent, tries) = agent_with(2, Some(30));
        let body = agent.get(&url).call().unwrap().into_body().read_to_string().unwrap();
        assert_eq!(body, "icon");
        let tries = tries.lock().unwrap();
        assert_eq!(tries.len(), 3);
        // Short tries first, then a longer one.
        assert_eq!(tries[0], Some(TRIES[0]));
        assert_eq!(tries[1], Some(TRIES[1]));
        assert_eq!(tries[2], Some(TRIES[2]));
    }

    #[test]
    fn the_tries_stay_inside_the_connect_limit() {
        let url = serve_once();
        // A 2.8 s limit: one 2.5 s try, then the last one gets what's
        // left (a 3 s try would overrun it).
        let tries = {
            let tries = Arc::new(Mutex::new(Vec::new()));
            let config = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_millis(2800))).build();
            let flaky = Retry(Flaky { stall: 1, tries: tries.clone() });
            let agent = ureq::Agent::with_parts(config, flaky, ureq::unversioned::resolver::DefaultResolver::default());
            agent.get(&url).call().unwrap();
            tries
        };
        let tries = tries.lock().unwrap();
        assert_eq!(tries.len(), 2);
        assert_eq!(tries[0], Some(TRIES[0]));
        let last = tries[1].unwrap();
        assert!(last <= Duration::from_millis(2800) && last > TRIES[0], "{last:?}");
    }

    #[test]
    fn a_host_that_never_answers_still_fails() {
        let (agent, tries) = agent_with(usize::MAX, Some(20));
        let err = agent.get("http://127.0.0.1:9/x").call().unwrap_err();
        assert!(matches!(err, ureq::Error::Timeout(_)), "{err}");
        // Every short try, then one with the rest of the limit.
        assert_eq!(tries.lock().unwrap().len(), TRIES.len() + 1);
    }

    #[test]
    fn other_errors_are_not_retried() {
        // Nothing listens on this port: refused at once, no second try.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (agent, tries) = agent_with(0, Some(10));
        assert!(agent.get(&format!("http://127.0.0.1:{port}/x")).call().is_err());
        assert_eq!(tries.lock().unwrap().len(), 1);
    }

    /// Names as a DNS server under someone else's control would answer
    /// them: each lookup takes the next answer (the last one stays).
    #[derive(Debug)]
    struct Names(Mutex<std::collections::HashMap<String, Vec<Vec<IpAddr>>>>);

    impl ureq::unversioned::resolver::Resolver for Names {
        fn resolve(
            &self,
            uri: &ureq::http::Uri,
            _: &ureq::config::Config,
            _: NextTimeout,
        ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
            let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
            let port = uri.port_u16().unwrap_or(80);
            let mut names = self.0.lock().unwrap();
            let ips = match (host.parse::<IpAddr>(), names.get_mut(host)) {
                (Ok(ip), _) => vec![ip],
                (_, Some(answers)) if answers.len() > 1 => answers.remove(0),
                (_, Some(answers)) => answers[0].clone(),
                _ => return Err(ureq::Error::HostNotFound),
            };
            let mut out = self.empty();
            ips.into_iter().for_each(|ip| out.push(std::net::SocketAddr::new(ip, port)));
            Ok(out)
        }
    }

    /// Stands in for the internet: whatever address the guard let through,
    /// the connection goes to the test's own server. Notes the addresses.
    #[derive(Debug)]
    struct Internet {
        server: std::net::SocketAddr,
        reached: Arc<Mutex<Vec<IpAddr>>>,
    }

    impl Connector<()> for Internet {
        type Out = Box<dyn Transport>;
        fn connect(&self, d: &ConnectionDetails, chained: Option<()>) -> Result<Option<Self::Out>, ureq::Error> {
            self.reached.lock().unwrap().extend(d.addrs.iter().map(|a| a.ip()));
            let mut there = with_timeout(d, d.timeout.not_zero().map(|t| *t), d.timeout);
            there.addrs = d.resolver.empty();
            there.addrs.push(self.server);
            DefaultConnector::default().connect(&there, chained)
        }
    }

    const PUBLIC: &str = "93.184.215.14";

    /// An agent behind the guard, with `names` for DNS and a server that
    /// answers `/go` with a redirect to `to` and anything else with "file".
    fn guarded(names: &[(&str, &[&[&str]])], to: &str, on: fn() -> bool) -> (ureq::Agent, Arc<Mutex<Vec<IpAddr>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let at = server.server_addr().to_ip().unwrap();
        let to = to.to_string();
        std::thread::spawn(move || {
            for rq in server.incoming_requests() {
                let _ = if rq.url() == "/go" {
                    let loc = tiny_http::Header::from_bytes(&b"Location"[..], to.as_bytes()).unwrap();
                    rq.respond(tiny_http::Response::from_string("").with_status_code(302).with_header(loc))
                } else {
                    rq.respond(tiny_http::Response::from_string("file"))
                };
            }
        });
        let ips = |a: &[&str]| a.iter().map(|i| i.parse().unwrap()).collect::<Vec<IpAddr>>();
        let names = names.iter().map(|(n, answers)| (n.to_string(), answers.iter().map(|a| ips(a)).collect())).collect();
        let reached = Arc::new(Mutex::new(Vec::new()));
        // No idle connections kept: each request opens (and checks) its own.
        let config = ureq::Agent::config_builder().proxy(None).max_idle_connections(0).build();
        let guard = Guard { inner: Internet { server: at, reached: reached.clone() }, proxy: None, on };
        (ureq::Agent::with_parts(config, guard, Names(Mutex::new(names))), reached)
    }

    fn get(agent: &ureq::Agent, url: &str) -> anyhow::Result<String> {
        Ok(agent.get(url).call()?.body_mut().read_to_string()?)
    }

    #[test]
    fn only_public_addresses_are_public() {
        for ip in [
            "127.0.0.1", "127.8.9.1", "0.0.0.0", "0.1.2.3", "10.0.0.1", "172.16.0.1", "172.31.255.255", "192.168.50.3", "169.254.169.254",
            "100.64.0.1", "100.127.255.255", "255.255.255.255", "::", "::1", "fe80::1", "febf::1", "fec0::1", "fc00::1", "fd12:3456::1",
            "::ffff:127.0.0.1", "::ffff:10.0.0.1", "::ffff:169.254.169.254", "::ffff:100.64.0.1", "::ffff:0.0.0.0", "::127.0.0.1",
            "64:ff9b::7f00:1", "64:ff9b::192.168.1.1", "64:ff9b:1::1", "2002:7f00:1::1", "2002:c0a8:101::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            PUBLIC, "1.1.1.1", "100.63.255.255", "100.128.0.1", "172.15.0.1", "172.32.0.1", "192.167.1.1", "169.253.1.1", "11.0.0.1",
            "2606:4700:4700::1111", "::ffff:1.1.1.1", "64:ff9b::1.1.1.1", "2002:101:101::1", "2a01:4f8::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_link_to_a_private_address_is_refused_before_connecting() {
        let names: &[(&str, &[&[&str]])] = &[
            ("files.example", &[&[PUBLIC]]),
            ("inside.example", &[&["192.168.1.5"]]),
            ("inside6.example", &[&["fd00::5"]]),
            // One good address doesn't make the other one fine.
            ("both.example", &[&[PUBLIC, "127.0.0.1"]]),
        ];
        let (agent, reached) = guarded(names, "", || true);
        assert_eq!(get(&agent, "http://files.example/a.jar").unwrap(), "file");
        assert_eq!(reached.lock().unwrap().len(), 1);
        for url in [
            "http://127.0.0.1/a.jar", "http://127.0.0.1:8790/a.jar", "http://[::1]/a.jar", "http://[::ffff:127.0.0.1]/a.jar", "http://0.0.0.0/a.jar",
            "http://169.254.169.254/latest", "http://inside.example/a.jar", "http://inside6.example/a.jar", "http://both.example/a.jar",
        ] {
            let e = get(&agent, url).unwrap_err().context("download it");
            assert!(is_private_address(&e), "{url}: {e:#}");
            assert_eq!(format!("{:#}", plain(e)), PrivateAddress.to_string());
        }
        assert_eq!(reached.lock().unwrap().len(), 1, "nothing private was connected to");
        // Another failure stays what it was.
        let e = get(&agent, "http://nobody.example/").unwrap_err();
        assert!(!is_private_address(&e) && plain(e).to_string().contains("host not found"));
    }

    #[test]
    fn a_redirect_to_a_private_address_is_refused() {
        let names: &[(&str, &[&[&str]])] = &[("files.example", &[&[PUBLIC]]), ("inside.example", &[&["10.0.0.7"]])];
        for to in ["http://127.0.0.1:8790/secret", "http://[::1]/secret", "http://inside.example/secret"] {
            let (agent, reached) = guarded(names, to, || true);
            let e = get(&agent, "http://files.example/go").unwrap_err();
            assert!(is_private_address(&e), "{to}: {e:#}");
            assert_eq!(*reached.lock().unwrap(), [PUBLIC.parse::<IpAddr>().unwrap()]);
        }
        let (agent, _) = guarded(names, "http://files.example/a.jar", || true);
        assert_eq!(get(&agent, "http://files.example/go").unwrap(), "file");
    }

    /// A name that is public when first looked up and private right after:
    /// the check is on the answer the connection uses, not on another one.
    #[test]
    fn a_name_that_changes_its_answer_is_refused() {
        let (agent, reached) = guarded(&[("rebind.example", &[&[PUBLIC], &["127.0.0.1"]])], "", || true);
        assert_eq!(get(&agent, "http://rebind.example/a.jar").unwrap(), "file");
        assert!(is_private_address(&get(&agent, "http://rebind.example/a.jar").unwrap_err()));
        assert_eq!(*reached.lock().unwrap(), [PUBLIC.parse::<IpAddr>().unwrap()]);
    }

    /// Desktop never turns it on.
    #[test]
    fn a_private_address_is_fine_where_the_guard_is_off() {
        let (agent, _) = guarded(&[], "", || false);
        assert_eq!(get(&agent, "http://192.168.1.5/a.jar").unwrap(), "file");
    }

    /// The proxy may be on this machine; what is asked of it may not be.
    #[test]
    fn a_proxy_does_not_open_the_private_network() {
        let proxy = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let at = proxy.server_addr().to_ip().unwrap();
        let asked = Arc::new(Mutex::new(0));
        let n = asked.clone();
        std::thread::spawn(move || {
            for rq in proxy.incoming_requests() {
                *n.lock().unwrap() += 1;
                let _ = rq.respond(tiny_http::Response::from_string("").with_status_code(502));
            }
        });
        let config = ureq::Agent::config_builder().proxy(Some(ureq::Proxy::new(&format!("http://{at}")).unwrap())).build();
        let guard = Guard { inner: Retry(DefaultConnector::default()), proxy: proxy_of(&config), on: || true };
        let agent = ureq::Agent::with_parts(config, guard, DefaultResolver::default());
        for url in ["http://127.0.0.1:1/x".to_string(), "http://10.0.0.1/x".into(), "http://[::1]/x".into(), format!("http://{at}/x")] {
            assert!(is_private_address(&get(&agent, &url).unwrap_err()), "{url}");
        }
        assert_eq!(*asked.lock().unwrap(), 0);
        // A public one does go to the proxy (which says no here).
        let e = get(&agent, &format!("http://{PUBLIC}/x")).unwrap_err();
        assert!(!is_private_address(&e), "{e:#}");
        assert_eq!(*asked.lock().unwrap(), 1);
    }
}
