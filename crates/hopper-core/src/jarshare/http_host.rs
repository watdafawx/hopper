//! The real [`BlobHost`]: the sync service's jar routes over HTTP
//! (`relay/hopper_mailbox.py`, "shared jars").
//!
//! ```text
//! GET  /v1/health                          { jars: true, jar_max, jar_status } on a relay that has them
//! GET  /v1/jars/<sha256>/status?group=<g>  the sender only: { members: [{id, name, state}] }
//! PUT  /v1/jars/<sha256>?group=<g>[&...]   body = the jar, Content-Length = its size
//! GET  /v1/jars/<sha256>?group=<g>         the bytes, streamed
//! POST /v1/jars/<sha256>/done              { group, state: got | declined }
//! POST /v1/jars/<sha256>/withdraw          the sender only
//! ```
//!
//! The service knows who is asking from the token, so the `me` the trait
//! passes is not sent. The service checks the length and the sha256 itself;
//! this side still never trusts it: a download stops one byte past the cap,
//! and the receiver checks size, hash and shape again before anything lands
//! (`install::get_it`).

use super::host::{Answer, BlobHost, Done, HostError, MemberAnswer, PutReq};
use super::{is_sha256, MAX_JAR_BYTES};
use std::io::{self, Read, Write};
use std::time::Duration;

pub struct HttpHost {
    base: String,
    token: String,
    agent: ureq::Agent,
    /// The biggest jar sent or taken (tests use a small one).
    max: u64,
}

impl HttpHost {
    /// `base` is the sync service's address (the mailbox's), `token` this
    /// PC's mailbox token.
    pub fn new(base: &str, token: &str) -> HttpHost {
        let agent: ureq::Agent = crate::net::agent(
            ureq::Agent::config_builder()
                // A jar on a slow line takes minutes; a stalled one doesn't
                // get to hang for ever.
                .timeout_global(Some(Duration::from_secs(20 * 60)))
                .timeout_connect(Some(Duration::from_secs(15)))
                .timeout_recv_response(Some(Duration::from_secs(90)))
                .http_status_as_error(false)
                .build(),
        );
        HttpHost { base: base.trim_end_matches('/').to_string(), token: token.to_string(), agent, max: MAX_JAR_BYTES }
    }

    #[cfg(test)]
    fn with_max(mut self, max: u64) -> HttpHost {
        self.max = max;
        self
    }

    fn url(&self, sha256: &str, tail: &str, groups: &[&str]) -> String {
        let mut u = format!("{}/v1/jars/{sha256}{tail}", self.base);
        for (i, g) in groups.iter().enumerate() {
            u.push(if i == 0 { '?' } else { '&' });
            u.push_str("group=");
            u.push_str(&encode(g));
        }
        u
    }

    fn post(&self, sha256: &str, tail: &str, body: serde_json::Value) -> Result<(), HostError> {
        if !is_sha256(sha256) {
            return Err(HostError::NotFound);
        }
        let resp = self
            .agent
            .post(self.url(sha256, tail, &[]))
            .header("Authorization", format!("Bearer {}", self.token))
            .send_json(body)
            .map_err(offline)?;
        ok_or_error(resp)
    }
}

/// Query-safe text: ids are hex, so anything else is escaped.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn offline(e: ureq::Error) -> HostError {
    HostError::Offline(e.to_string())
}

/// The service's answer to a request, as the trait's error. `code` is the
/// JSON `code` the relay sends.
fn error_for(status: u16, code: &str, message: &str) -> HostError {
    match (status, code) {
        // No jar routes (an old relay answers PUT with 501 too), or the
        // maintainer switched them off.
        (501, _) => HostError::Unsupported,
        (404, _) => HostError::NotFound,
        (410, _) => HostError::Gone,
        (413, _) => HostError::TooBig,
        (409, "sender_full") => HostError::SenderQuota,
        (503, "busy") => HostError::ServiceFull,
        (429, _) => HostError::Rate,
        (451, _) => HostError::Blocked,
        (400, "bad_bytes" | "not_a_jar" | "bad_id") | (411 | 415, _) => HostError::BadBytes,
        _ if message.is_empty() => HostError::Offline(format!("the sync service answered {status}")),
        _ => HostError::Offline(message.to_string()),
    }
}

fn ok_or_error(mut resp: ureq::http::Response<ureq::Body>) -> Result<(), HostError> {
    let status = resp.status().as_u16();
    if status < 300 {
        return Ok(());
    }
    // A JSON error from the relay; a tunnel's HTML page has no code.
    let v: serde_json::Value = resp.body_mut().with_config().limit(64 * 1024).read_json().unwrap_or_default();
    Err(error_for(status, v["code"].as_str().unwrap_or(""), v["error"].as_str().unwrap_or("")))
}

/// Sends exactly `left` bytes of the inner reader, and fails if it ends
/// sooner: the service must never get a body shorter than its length.
struct Exact<'a> {
    inner: &'a mut dyn Read,
    left: u64,
}

impl Read for Exact<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        let want = buf.len().min(self.left.min(usize::MAX as u64) as usize);
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the jar ended before its size"));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

impl HttpHost {
    fn health(&self) -> Result<serde_json::Value, HostError> {
        let mut resp = self.agent.get(format!("{}/v1/health", self.base)).call().map_err(offline)?;
        if resp.status().as_u16() >= 300 {
            return Err(HostError::Offline(format!("the sync service answered {}", resp.status().as_u16())));
        }
        resp.body_mut().with_config().limit(64 * 1024).read_json().map_err(|e| HostError::Offline(e.to_string()))
    }
}

impl BlobHost for HttpHost {
    fn supports_jars(&self) -> Result<bool, HostError> {
        Ok(self.health()?["jars"].as_bool() == Some(true))
    }

    fn supports_status(&self) -> Result<bool, HostError> {
        let v = self.health()?;
        Ok(v["jars"].as_bool() == Some(true) && v["jar_status"].as_bool() == Some(true))
    }

    fn status(&self, _me: &str, group: &str, sha256: &str) -> Result<Vec<MemberAnswer>, HostError> {
        if !is_sha256(sha256) {
            return Err(HostError::NotFound);
        }
        let mut resp = self
            .agent
            .get(self.url(sha256, "/status", &[group]))
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .map_err(offline)?;
        if resp.status().as_u16() >= 300 {
            return ok_or_error(resp).map(|_| Vec::new());
        }
        let v: serde_json::Value = resp
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_json()
            .map_err(|e| HostError::Offline(e.to_string()))?;
        // An answer this side doesn't know is "hasn't answered", never a
        // made-up "got it".
        let list = v["members"].as_array().ok_or_else(|| HostError::Offline("the sync service sent no member list".into()))?;
        Ok(list
            .iter()
            .filter_map(|m| {
                let id = m["id"].as_str()?.to_string();
                let state = match m["state"].as_str() {
                    Some("got") => Answer::Got,
                    Some("declined") => Answer::Declined,
                    _ => Answer::Pending,
                };
                Some(MemberAnswer { id, name: m["name"].as_str().unwrap_or("").to_string(), state })
            })
            .collect())
    }

    fn put(&self, _me: &str, req: &PutReq, body: &mut dyn Read) -> Result<(), HostError> {
        if !is_sha256(&req.sha256) || req.groups.is_empty() {
            return Err(HostError::BadBytes);
        }
        if req.size > self.max {
            return Err(HostError::TooBig);
        }
        let groups: Vec<&str> = req.groups.iter().map(String::as_str).collect();
        let mut exact = Exact { inner: body, left: req.size };
        // Content-Length set by hand: ureq then sends a sized body, never a
        // chunked one (the service refuses those).
        let resp = self
            .agent
            .put(self.url(&req.sha256, "", &groups))
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Content-Type", "application/octet-stream")
            .header("Content-Length", req.size.to_string())
            .send(ureq::SendBody::from_reader(&mut exact))
            .map_err(offline)?;
        ok_or_error(resp)
    }

    fn get(&self, _me: &str, group: &str, sha256: &str, out: &mut dyn Write) -> Result<u64, HostError> {
        if !is_sha256(sha256) {
            return Err(HostError::NotFound);
        }
        let mut resp = self
            .agent
            .get(self.url(sha256, "", &[group]))
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .map_err(offline)?;
        let status = resp.status().as_u16();
        if status >= 300 {
            return ok_or_error(resp).map(|_| 0);
        }
        let announced = resp
            .headers()
            .get("Content-Length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if announced.is_some_and(|n| n > self.max) {
            return Err(HostError::TooBig);
        }
        // At most one byte past the cap, whatever the header said.
        let mut r = resp.body_mut().as_reader().take(self.max + 1);
        let mut buf = vec![0u8; 64 * 1024];
        let mut n = 0u64;
        loop {
            let k = r.read(&mut buf).map_err(|e| HostError::Offline(e.to_string()))?;
            if k == 0 {
                break;
            }
            n += k as u64;
            if n > self.max {
                return Err(HostError::TooBig);
            }
            out.write_all(&buf[..k]).map_err(|e| HostError::Offline(e.to_string()))?;
        }
        Ok(n)
    }

    fn done(&self, _me: &str, group: &str, sha256: &str, state: Done) -> Result<(), HostError> {
        let state = match state {
            Done::Got => "got",
            Done::Declined => "declined",
        };
        self.post(sha256, "/done", serde_json::json!({ "group": group, "state": state }))
    }

    fn withdraw(&self, _me: &str, sha256: &str) -> Result<(), HostError> {
        self.post(sha256, "/withdraw", serde_json::json!({}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// What the fake service saw of one request.
    #[derive(Clone, Debug, Default)]
    struct Seen {
        method: String,
        url: String,
        auth: String,
        length: Option<String>,
        chunked: bool,
        body: Vec<u8>,
    }

    /// A one-route fake on 127.0.0.1 (a free port): answers every request
    /// with `status` and `body`, and records what came in.
    struct Fake {
        base: String,
        seen: Arc<Mutex<Vec<Seen>>>,
        server: Arc<tiny_http::Server>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Fake {
        fn new(status: u16, body: Vec<u8>, headers: Vec<(&'static str, String)>) -> Fake {
            let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
            let port = server.server_addr().to_ip().unwrap().port();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let (s, sv) = (seen.clone(), server.clone());
            let thread = std::thread::spawn(move || {
                for mut req in sv.incoming_requests() {
                    let h = |name: &'static str| {
                        req.headers().iter().find(|x| x.field.equiv(name)).map(|x| x.value.as_str().to_string())
                    };
                    let mut seen = Seen {
                        method: req.method().as_str().to_string(),
                        url: req.url().to_string(),
                        auth: h("Authorization").unwrap_or_default(),
                        length: h("Content-Length"),
                        chunked: h("Transfer-Encoding").is_some(),
                        body: Vec::new(),
                    };
                    let _ = req.as_reader().read_to_end(&mut seen.body);
                    s.lock().unwrap().push(seen);
                    let mut resp = tiny_http::Response::from_data(body.clone()).with_status_code(status);
                    for (k, v) in &headers {
                        resp.add_header(tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap());
                    }
                    let _ = req.respond(resp);
                }
            });
            Fake { base: format!("http://127.0.0.1:{port}"), seen, server, thread: Some(thread) }
        }

        fn json(status: u16, v: serde_json::Value) -> Fake {
            Fake::new(status, v.to_string().into_bytes(), vec![("Content-Type", "application/json".into())])
        }

        fn host(&self) -> HttpHost {
            HttpHost::new(&self.base, "tok-0123456789abcdefghij")
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.server.unblock();
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    fn sha(b: &[u8]) -> String {
        crate::javadl::sha256_hex(b)
    }

    fn req(b: &[u8], groups: &[&str]) -> PutReq {
        PutReq { sha256: sha(b), size: b.len() as u64, groups: groups.iter().map(|g| g.to_string()).collect() }
    }

    #[test]
    fn an_upload_is_a_sized_put_with_the_token_and_every_group() {
        let f = Fake::json(200, serde_json::json!({"ok": true}));
        let b = vec![7u8; 100_000];
        f.host().put("mia", &req(&b, &["crew", "other"]), &mut &b[..]).unwrap();
        let s = &f.seen()[0];
        assert_eq!(s.method, "PUT");
        assert_eq!(s.url, format!("/v1/jars/{}?group=crew&group=other", sha(&b)));
        assert_eq!(s.auth, "Bearer tok-0123456789abcdefghij");
        assert_eq!(s.length.as_deref(), Some("100000"));
        assert!(!s.chunked, "the service refuses chunked bodies");
        assert_eq!(s.body, b);
    }

    #[test]
    fn a_body_shorter_than_its_size_is_not_sent_as_complete() {
        let f = Fake::json(200, serde_json::json!({"ok": true}));
        let b = vec![1u8; 1000];
        let mut r = req(&b, &["crew"]);
        r.size = 2000;
        assert!(matches!(f.host().put("mia", &r, &mut &b[..]), Err(HostError::Offline(_))));
    }

    #[test]
    fn only_the_announced_length_is_sent() {
        let f = Fake::json(200, serde_json::json!({"ok": true}));
        let b = vec![2u8; 1000];
        let mut r = req(&b, &["crew"]);
        r.size = 10;
        let _ = f.host().put("mia", &r, &mut &b[..]);
        assert_eq!(f.seen()[0].body.len(), 10);
    }

    #[test]
    fn an_oversize_jar_or_a_bad_id_never_leaves_the_pc() {
        let f = Fake::json(200, serde_json::json!({"ok": true}));
        let b = vec![3u8; 101];
        let h = f.host().with_max(100);
        assert_eq!(h.put("mia", &req(&b, &["crew"]), &mut &b[..]), Err(HostError::TooBig));
        let mut r = req(&b[..10], &["crew"]);
        r.sha256 = "../state.json".into();
        assert_eq!(h.put("mia", &r, &mut &b[..10]), Err(HostError::BadBytes));
        assert_eq!(h.put("mia", &req(&b[..10], &[]), &mut &b[..10]), Err(HostError::BadBytes));
        let mut out = Vec::new();
        assert_eq!(h.get("mia", "crew", "..", &mut out), Err(HostError::NotFound));
        assert!(f.seen().is_empty());
    }

    #[test]
    fn a_download_streams_the_bytes_for_the_group() {
        let b = vec![9u8; 300_000];
        let f = Fake::new(200, b.clone(), vec![]);
        let mut out = Vec::new();
        assert_eq!(f.host().get("noah", "crew 1", &sha(&b), &mut out), Ok(b.len() as u64));
        assert_eq!(out, b);
        assert_eq!(f.seen()[0].url, format!("/v1/jars/{}?group=crew%201", sha(&b)));
    }

    #[test]
    fn a_download_past_the_cap_is_cut_off() {
        // A server that streams more than any jar may be.
        let b = vec![5u8; 5000];
        let f = Fake::new(200, b.clone(), vec![]);
        let mut out = Vec::new();
        assert_eq!(f.host().with_max(4000).get("noah", "crew", &sha(&b), &mut out), Err(HostError::TooBig));
        assert!(out.len() <= 4000);
    }

    #[test]
    fn done_and_withdraw_say_which_group_and_what() {
        let f = Fake::json(200, serde_json::json!({"ok": true}));
        let h = "a".repeat(64);
        f.host().done("noah", "crew", &h, Done::Declined).unwrap();
        f.host().withdraw("mia", &h).unwrap();
        let s = f.seen();
        assert_eq!(s[0].url, format!("/v1/jars/{h}/done"));
        let v: serde_json::Value = serde_json::from_slice(&s[0].body).unwrap();
        assert_eq!(v, serde_json::json!({"group": "crew", "state": "declined"}));
        assert_eq!((s[1].method.as_str(), s[1].url.as_str()), ("POST", format!("/v1/jars/{h}/withdraw").as_str()));
    }

    #[test]
    fn the_services_answers_become_the_hosts_errors() {
        let cases = [
            (501, "jars_off", HostError::Unsupported),
            (404, "not_found", HostError::NotFound),
            (413, "too_large", HostError::TooBig),
            (409, "sender_full", HostError::SenderQuota),
            (503, "busy", HostError::ServiceFull),
            (429, "rate_limited", HostError::Rate),
            (451, "blocked", HostError::Blocked),
            (400, "bad_bytes", HostError::BadBytes),
            (415, "not_a_jar", HostError::BadBytes),
        ];
        let b = vec![4u8; 50];
        for (status, code, want) in cases {
            let f = Fake::json(status, serde_json::json!({"error": "x", "code": code}));
            assert_eq!(f.host().put("mia", &req(&b, &["crew"]), &mut &b[..]), Err(want.clone()), "{status} {code}");
            let mut out = Vec::new();
            assert_eq!(f.host().get("noah", "crew", &sha(&b), &mut out), Err(want), "{status} {code}");
            assert!(out.is_empty());
        }
        // A tunnel's error page is not the service's word.
        let f = Fake::new(502, b"<html>bad gateway</html>".to_vec(), vec![]);
        assert!(matches!(f.host().put("mia", &req(&b, &["crew"]), &mut &b[..]), Err(HostError::Offline(_))));
    }

    #[test]
    fn an_old_relay_has_no_jars() {
        let old = Fake::json(200, serde_json::json!({"ok": true, "v": 2, "configs": true}));
        assert_eq!(old.host().supports_jars(), Ok(false));
        let new = Fake::json(200, serde_json::json!({"ok": true, "v": 2, "jars": true}));
        assert_eq!(new.host().supports_jars(), Ok(true));
        let off = Fake::json(200, serde_json::json!({"ok": true, "v": 2, "jars": false}));
        assert_eq!(off.host().supports_jars(), Ok(false));
    }

    #[test]
    fn a_relay_says_whether_it_has_the_status_route() {
        let old = Fake::json(200, serde_json::json!({"ok": true, "v": 2, "jars": true}));
        assert_eq!(old.host().supports_status(), Ok(false));
        let new = Fake::json(200, serde_json::json!({"ok": true, "v": 2, "jars": true, "jar_status": true}));
        assert_eq!(new.host().supports_status(), Ok(true));
        // Switched off with the jars.
        let off = Fake::json(200, serde_json::json!({"ok": true, "v": 2, "jars": false, "jar_status": true}));
        assert_eq!(off.host().supports_status(), Ok(false));
    }

    #[test]
    fn a_status_read_is_a_get_with_the_token_and_the_group() {
        let body = serde_json::json!({"ok": true, "at": 1, "members": [
            {"id": "a1", "name": "Ava", "state": "got"},
            {"id": "n1", "name": "Noah", "state": "declined"},
            {"id": "k1", "name": "Kit", "state": "pending"},
            {"id": "z1", "name": "Zed", "state": "something new"},
        ]});
        let f = Fake::json(200, body);
        let h = "b".repeat(64);
        let got = f.host().status("mia", "crew 1", &h).unwrap();
        let s = &f.seen()[0];
        assert_eq!((s.method.as_str(), s.url.as_str()), ("GET", format!("/v1/jars/{h}/status?group=crew%201").as_str()));
        assert_eq!(s.auth, "Bearer tok-0123456789abcdefghij");
        let states: Vec<(&str, Answer)> = got.iter().map(|m| (m.name.as_str(), m.state)).collect();
        // An answer this side doesn't know is "hasn't answered", not "got it".
        assert_eq!(states, [("Ava", Answer::Got), ("Noah", Answer::Declined), ("Kit", Answer::Pending), ("Zed", Answer::Pending)]);
    }

    #[test]
    fn a_status_read_with_a_bad_id_never_leaves_the_pc() {
        let f = Fake::json(200, serde_json::json!({"ok": true, "members": []}));
        assert_eq!(f.host().status("mia", "crew", "../state.json"), Err(HostError::NotFound));
        assert!(f.seen().is_empty());
    }

    #[test]
    fn a_status_answer_that_is_an_error_or_not_a_list_is_not_trusted() {
        let h = "c".repeat(64);
        // The relay's 404 (not the sender, not there) and an old relay's 404/501.
        let nf = Fake::json(404, serde_json::json!({"error": "not found", "code": "not_found"}));
        assert_eq!(nf.host().status("mia", "crew", &h), Err(HostError::NotFound));
        let off = Fake::json(501, serde_json::json!({"error": "off", "code": "jars_off"}));
        assert_eq!(off.host().status("mia", "crew", &h), Err(HostError::Unsupported));
        let rate = Fake::json(429, serde_json::json!({"error": "slow", "code": "rate_limited"}));
        assert_eq!(rate.host().status("mia", "crew", &h), Err(HostError::Rate));
        // A tunnel's page, or a 200 with no list, is "can't tell", not "nobody".
        let page = Fake::new(200, b"<html>hi</html>".to_vec(), vec![]);
        assert!(matches!(page.host().status("mia", "crew", &h), Err(HostError::Offline(_))));
        let none = Fake::json(200, serde_json::json!({"ok": true}));
        assert!(matches!(none.host().status("mia", "crew", &h), Err(HostError::Offline(_))));
    }

    #[test]
    fn no_service_is_offline() {
        // A port nothing listens on.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let h = HttpHost::new(&format!("http://127.0.0.1:{port}"), "tok-0123456789abcdefghij");
        assert!(matches!(h.supports_jars(), Err(HostError::Offline(_))));
    }

    /// Against the real relay (`relay/hopper_mailbox.py`) on a loopback
    /// port with a temp state file, through `uv`. Not in the normal run
    /// (needs uv and Python): `cargo test -p hopper-core --lib
    /// jarshare::http_host -- --ignored`.
    #[test]
    #[ignore]
    fn the_real_relay_round_trip() {
        use std::process::{Command, Stdio};
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Dir(std::env::temp_dir().join(format!("hopper-jar-relay-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../relay/hopper_mailbox.py");
        let child = Command::new("uv")
            .args(["run", "--no-project", "python", "-B"])
            .arg(&script)
            .env("HOPPER_MAILBOX_HOST", "127.0.0.1")
            .env("HOPPER_MAILBOX_PORT", port.to_string())
            .env("HOPPER_MAILBOX_STATE", dir.0.join("state.json"))
            .env("HOPPER_MAILBOX_JAR_MIN_FREE", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("uv");
        // `uv run` on Windows starts a launcher that starts the real
        // python: the whole tree goes, or the relay outlives the test.
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                #[cfg(windows)]
                let _ = Command::new("taskkill")
                    .args(["/T", "/F", "/PID", &self.0.id().to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let _guard = Kill(child);
        let base = format!("http://127.0.0.1:{port}");
        let agent = ureq::Agent::new_with_defaults();
        // Ready when /v1/health answers; 60 s at most.
        let began = std::time::Instant::now();
        while agent.get(format!("{base}/v1/health")).call().is_err() {
            assert!(began.elapsed() < Duration::from_secs(60), "relay did not start");
            std::thread::sleep(Duration::from_millis(200));
        }
        let call = |tok: &str, path: &str, body: serde_json::Value| -> serde_json::Value {
            let mut r = agent.post(format!("{base}{path}"));
            if !tok.is_empty() {
                r = r.header("Authorization", format!("Bearer {tok}"));
            }
            r.send_json(body).unwrap().body_mut().read_json().unwrap()
        };
        let reg = |name: &str| {
            let v = call("", "/v1/register", serde_json::json!({"name": name}));
            (v["id"].as_str().unwrap().to_string(), v["token"].as_str().unwrap().to_string())
        };
        let (_mia_id, mia) = reg("hopper-test-mia");
        let (noah_id, noah) = reg("hopper-test-noah");
        let (_, zed) = reg("hopper-test-zed");
        let code = call(&mia, "/v1/invite", serde_json::json!({}))["code"].as_str().unwrap().to_string();
        call(&noah, "/v1/join", serde_json::json!({"code": code}));
        let gid = call(&mia, "/v1/groups", serde_json::json!({"name": "Crew", "members": [noah_id]}))["group"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(&noah, &format!("/v1/groups/{gid}/accept"), serde_json::json!({}));

        let (m, n, z) = (HttpHost::new(&base, &mia), HttpHost::new(&base, &noah), HttpHost::new(&base, &zed));
        assert_eq!(m.supports_jars(), Ok(true));
        let mut jar = b"PK\x03\x04".to_vec();
        jar.extend((0..200_000u32).map(|i| (i % 251) as u8));
        let r = PutReq { sha256: sha(&jar), size: jar.len() as u64, groups: vec![gid.clone()] };
        m.put("mia", &r, &mut &jar[..]).unwrap();
        // The relay re-hashes: other bytes under the same id are refused.
        let mut other = jar.clone();
        other[100] ^= 1;
        assert_eq!(m.put("mia", &r, &mut &other[..]), Err(HostError::BadBytes));
        let mut out = Vec::new();
        assert_eq!(z.get("zed", &gid, &r.sha256, &mut out), Err(HostError::NotFound));
        assert_eq!(n.get("noah", &gid, &r.sha256, &mut out), Ok(jar.len() as u64));
        assert_eq!(out, jar);
        n.done("noah", &gid, &r.sha256, Done::Got).unwrap();
        // Everyone answered: gone.
        assert_eq!(n.get("noah", &gid, &r.sha256, &mut Vec::new()), Err(HostError::NotFound));
        assert!(!dir.0.join("jars").join(&r.sha256).exists());
    }
}
