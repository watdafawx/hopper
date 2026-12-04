//! A made-up sync service for the jar screens (`HOPPER_JARSHARE_FAKE=1`),
//! so they can be run and measured with no friend and no relay. It is the
//! core's in-memory host plus a group, "Survival crew", with Mia and Ava.
//!
//! - Every `*.jar` in `<data>/jar-fake/from-mia/` is a jar Mia offers to the
//!   group. Dropping one in while the app runs makes a new card; deleting
//!   one withdraws the offer. A name with `tampered` in it arrives changed,
//!   so the check fails.
//! - A file `<data>/jar-fake/answers/mia` (or `ava`) holding `got` or
//!   `declined` makes that friend answer every jar this PC sent, so the
//!   sender's "who answered" lines can be shown in each state.
//! - `HOPPER_JARSHARE_FAKE` is `1` (the first instance is the group's copy
//!   here) or the folder name of the instance that is.
//! - `HOPPER_JARSHARE_SLOW_MS` slows each 64 KB of a download, so a bar can
//!   be seen moving. `HOPPER_JARSHARE_GROUPS=2` adds a second group.
//!
//! Nothing here is used by a normal run.

use super::{Incoming, JarGroup, JarService};
use hopper::instances::Instance;
use hopper::jarshare::host::{BlobHost, Done, HostError, MemberAnswer, MemoryHost, PutReq};
use hopper::jarshare::offer::{self, Offer, Outbox, Sender, SiteLookup, SiteRef};
use hopper::jarshare::{shape, Caps};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// The service, if the variable asks for it.
pub fn from_env(_instances: &[Instance]) -> Option<Arc<dyn JarService>> {
    let v = std::env::var("HOPPER_JARSHARE_FAKE").ok().filter(|v| !v.is_empty() && v != "0")?;
    let dir = hopper::paths::dirs()?.data_dir().join("jar-fake");
    let _ = std::fs::create_dir_all(dir.join("from-mia"));
    log::warn!("local jar: using the made-up sync service ({})", dir.display());
    Some(Arc::new(FakeService::new(dir, v)))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The core's host behind a lock (it isn't `Sync` by itself), with a slow
/// download and a way to damage a file in transit.
pub struct FakeHost {
    inner: Mutex<MemoryHost>,
    tampered: Mutex<HashSet<String>>,
    slow_ms: u64,
}

impl FakeHost {
    fn run<T>(&self, f: impl FnOnce(&MemoryHost) -> T) -> T {
        let h = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        h.set_now(now());
        f(&h)
    }
}

impl BlobHost for FakeHost {
    fn supports_jars(&self) -> Result<bool, HostError> {
        self.run(|h| h.supports_jars())
    }

    fn supports_status(&self) -> Result<bool, HostError> {
        self.run(|h| h.supports_status())
    }

    fn status(&self, me: &str, group: &str, sha256: &str) -> Result<Vec<MemberAnswer>, HostError> {
        self.run(|h| h.status(me, group, sha256))
    }

    fn put(&self, me: &str, req: &PutReq, body: &mut dyn Read) -> Result<(), HostError> {
        self.run(|h| h.put(me, req, body))
    }

    fn get(&self, me: &str, group: &str, sha256: &str, out: &mut dyn Write) -> Result<u64, HostError> {
        let mut bytes = Vec::new();
        self.run(|h| h.get(me, group, sha256, &mut bytes))?;
        if self.tampered.lock().unwrap_or_else(|e| e.into_inner()).contains(sha256) && !bytes.is_empty() {
            let mid = bytes.len() / 2;
            bytes[mid] ^= 0x55;
        }
        for chunk in bytes.chunks(64 * 1024) {
            if self.slow_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(self.slow_ms));
            }
            out.write_all(chunk).map_err(|e| HostError::Offline(e.to_string()))?;
        }
        Ok(bytes.len() as u64)
    }

    fn done(&self, me: &str, group: &str, sha256: &str, state: Done) -> Result<(), HostError> {
        self.run(|h| h.done(me, group, sha256, state))
    }

    fn withdraw(&self, me: &str, sha256: &str) -> Result<(), HostError> {
        self.run(|h| h.withdraw(me, sha256))
    }
}

/// The mod sites, for the fake: they know JEI and Sodium, and nothing else.
struct FakeSites;

impl SiteLookup for FakeSites {
    fn find(&self, jar: &[u8]) -> anyhow::Result<Option<SiteRef>> {
        let Ok(info) = shape::inspect(jar) else { return Ok(None) };
        Ok(match info.mod_id.as_str() {
            "jei" => Some(SiteRef::CurseForge { project: 238222, file: 1, name: "Just Enough Items".into() }),
            "sodium" => Some(SiteRef::Modrinth { project: "AANobbMI".into(), version: "v".into(), name: "Sodium".into() }),
            _ => None,
        })
    }
}

pub struct FakeService {
    host: FakeHost,
    sites: FakeSites,
    dir: PathBuf,
    hint: String,
    two_groups: bool,
    mia: Mutex<Outbox>,
    /// What Mia offered, by file name.
    offered: Mutex<HashMap<String, Offer>>,
    seen: Mutex<HashSet<String>>,
    sent: Mutex<Vec<Offer>>,
    asked: Mutex<Vec<String>>,
}

impl FakeService {
    fn new(dir: PathBuf, hint: String) -> FakeService {
        let host = MemoryHost::new(Caps::default());
        for g in ["crew", "pals"] {
            for m in ["noah", "mia", "ava"] {
                host.join(g, m);
            }
        }
        FakeService {
            host: FakeHost {
                inner: Mutex::new(host),
                tampered: Mutex::new(HashSet::new()),
                slow_ms: std::env::var("HOPPER_JARSHARE_SLOW_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
            },
            sites: FakeSites,
            dir,
            hint,
            two_groups: std::env::var("HOPPER_JARSHARE_GROUPS").is_ok_and(|v| v == "2"),
            mia: Mutex::new(Outbox::default()),
            offered: Mutex::new(HashMap::new()),
            seen: Mutex::new(HashSet::new()),
            sent: Mutex::new(Vec::new()),
            asked: Mutex::new(Vec::new()),
        }
    }
}

impl FakeService {
    /// Mia and Ava answer the jars this PC sent, the way a file says: a file
    /// `answers/mia` (or `answers/ava`) holding `got` or `declined`. No file,
    /// no answer. Lets the sender's screens be shown in every state.
    fn answer_for_friends(&self) {
        let sent: Vec<Offer> = self.sent.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for who in ["mia", "ava"] {
            let said = std::fs::read_to_string(self.dir.join("answers").join(who)).unwrap_or_default();
            let state = match said.trim() {
                "got" => Done::Got,
                "declined" => Done::Declined,
                _ => continue,
            };
            for o in &sent {
                // A jar already answered (or taken back) says no: nothing to do.
                let _ = self.host.done(who, &o.group, &o.sha256, state);
            }
        }
    }
}

impl JarService for FakeService {
    fn host(&self) -> &dyn BlobHost {
        &self.host
    }

    fn sites(&self) -> &dyn SiteLookup {
        &self.sites
    }

    fn me(&self) -> Option<(String, String)> {
        Some(("noah".into(), "Noah".into()))
    }

    fn groups(&self) -> Option<Vec<JarGroup>> {
        let mut g = vec![JarGroup { id: "crew".into(), name: "Survival crew".into(), members: vec![("mia".into(), "Mia".into()), ("ava".into(), "Ava".into())] }];
        if self.two_groups {
            g.push(JarGroup { id: "pals".into(), name: "Weekend pals".into(), members: vec![("mia".into(), "Mia".into())] });
        }
        Some(g)
    }

    fn copy_root(&self, group: &str, instances: &[Instance]) -> Option<PathBuf> {
        if group != "crew" {
            return None;
        }
        let pick = if self.hint == "1" {
            instances.first()
        } else {
            instances.iter().find(|i| i.root.file_name().is_some_and(|n| n.to_string_lossy() == self.hint) || i.name == self.hint)
        };
        pick.map(|i| i.root.clone())
    }

    fn send(&self, offers: &[Offer]) -> Result<(), String> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).extend(offers.iter().cloned());
        Ok(())
    }

    fn withdraw(&self, _offers: &[Offer]) -> Result<(), String> {
        Ok(())
    }

    fn can_ask(&self) -> bool {
        true
    }

    fn ask(&self, group: &str, to: &str, name: &str) -> Result<(), String> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner()).push(format!("{group}/{to}/{name}"));
        Ok(())
    }

    fn poll(&self) -> Vec<Incoming> {
        let mut out = Vec::new();
        self.answer_for_friends();
        let folder = self.dir.join("from-mia");
        let caps = Caps::default();
        let mut here = HashSet::new();
        if let Ok(rd) = std::fs::read_dir(&folder) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.to_ascii_lowercase().ends_with(".jar") {
                    continue;
                }
                here.insert(name.clone());
                if !self.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone()) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(e.path()) else { continue };
                let p = match offer::prepare_bytes(bytes, &name, &self.sites, &caps) {
                    Ok(p) => p,
                    Err(why) => {
                        log::info!("local jar (fake): Mia's {name} isn't offered: {why}");
                        continue;
                    }
                };
                let who = Sender { id: "mia", name: "Mia" };
                let mut outbox = self.mia.lock().unwrap_or_else(|e| e.into_inner());
                match offer::share(&self.host, &mut outbox, &p, &who, &["crew".to_string()], true, now(), &caps) {
                    Ok(offers) => {
                        if name.contains("tampered") {
                            self.host.tampered.lock().unwrap_or_else(|e| e.into_inner()).insert(p.info.sha256.clone());
                        }
                        for o in offers {
                            self.offered.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone(), o.clone());
                            out.push(Incoming::Offer(o));
                        }
                    }
                    Err(why) => log::info!("local jar (fake): Mia's {name} isn't offered: {why}"),
                }
            }
        }
        // A jar taken out of the folder is a jar Mia stopped sharing.
        let gone: Vec<(String, Offer)> = self.offered.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|(n, _)| !here.contains(*n)).map(|(n, o)| (n.clone(), o.clone())).collect();
        for (n, o) in gone {
            let _ = self.host.withdraw("mia", &o.sha256);
            self.offered.lock().unwrap_or_else(|e| e.into_inner()).remove(&n);
            self.seen.lock().unwrap_or_else(|e| e.into_inner()).remove(&n);
            out.push(Incoming::Withdrawn { group: o.group, from: o.from, sha256: o.sha256 });
        }
        out
    }
}
