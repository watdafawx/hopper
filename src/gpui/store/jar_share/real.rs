//! The real sync service for shared jars: the mailbox's own account (the same
//! address and token friends sync uses) for the file routes
//! ([`HttpHost`]), and the group's offer list as a group pack event
//! ([`hopper::jarshare::announce`]).
//!
//! The service keeps this PC's own live offers (`mine`) so two shares or a
//! share and a "Stop sharing" running at once each publish the whole list as
//! it is then: a list built from a stale copy would take another jar back.

use super::{Incoming, JarService};
use hopper::jarshare::announce;
use hopper::jarshare::host::BlobHost;
use hopper::jarshare::http_host::HttpHost;
use hopper::jarshare::offer::{Offer, OnlineLookup, SiteLookup};
use hopper::mailbox::{self, Mailbox};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

pub struct RealService {
    mb: Arc<Mailbox>,
    host: HttpHost,
    sites: OnlineLookup,
    id: String,
    name: String,
    /// What this PC offers now, every group.
    mine: Mutex<Vec<Offer>>,
    /// One publish at a time, so the list a group gets last is the newest.
    publishing: Mutex<()>,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl RealService {
    /// The service for this signed-in mailbox account; `None` before the
    /// account has an id and token.
    pub fn new(mb: Arc<Mailbox>) -> Option<Arc<RealService>> {
        let a = mb.account().clone();
        if a.id.is_empty() || a.token.is_empty() {
            return None;
        }
        Some(Arc::new(RealService {
            host: HttpHost::new(mb.base(), &a.token),
            sites: OnlineLookup,
            id: a.id,
            name: a.name,
            mb,
            mine: Mutex::new(Vec::new()),
            publishing: Mutex::new(()),
        }))
    }

    /// Publishes the list of each group in `groups` as it is now.
    fn publish(&self, groups: &BTreeSet<String>) -> Result<(), String> {
        let _one_at_a_time = lock(&self.publishing);
        let t = now();
        lock(&self.mine).retain(|o| o.expires_at > t);
        for gid in groups {
            let list: Vec<Offer> = lock(&self.mine).iter().filter(|o| &o.group == gid).cloned().collect();
            let code = announce::encode(&list)?;
            let sent = self
                .mb
                .publish_with(&[], std::slice::from_ref(gid), &announce::inst_for(gid), "~sync", "Shared files", &code, &[], &Default::default(), "")
                .map_err(|e| mailbox::says(&e))?;
            if sent.skipped.contains(gid) {
                // Left, removed or an old service without groups.
                return Err("You're not in that group any more.".into());
            }
        }
        Ok(())
    }
}

impl JarService for RealService {
    fn host(&self) -> &dyn BlobHost {
        &self.host
    }

    fn sites(&self) -> &dyn SiteLookup {
        &self.sites
    }

    fn me(&self) -> Option<(String, String)> {
        let name = if self.name.trim().is_empty() { "Someone".to_string() } else { self.name.clone() };
        Some((self.id.clone(), name))
    }

    fn adopt(&self, live: &[Offer]) {
        *lock(&self.mine) = live.to_vec();
    }

    fn send(&self, offers: &[Offer]) -> Result<(), String> {
        let groups: BTreeSet<String> = offers.iter().map(|o| o.group.clone()).collect();
        {
            let mut mine = lock(&self.mine);
            mine.retain(|m| !offers.iter().any(|o| o.id == m.id));
            mine.extend(offers.iter().cloned());
        }
        self.publish(&groups)
    }

    fn withdraw(&self, gone: &[Offer]) -> Result<(), String> {
        let groups: BTreeSet<String> = gone.iter().map(|o| o.group.clone()).collect();
        lock(&self.mine).retain(|m| !gone.iter().any(|o| o.id == m.id));
        self.publish(&groups)
    }

    fn announce(&self, groups: &[String]) -> Result<(), String> {
        self.publish(&groups.iter().cloned().collect())
    }

    /// Nothing: offers come in with the mailbox's feed, which the store reads
    /// ([`super::Store::jar_got_list`]).
    fn poll(&self) -> Vec<Incoming> {
        Vec::new()
    }
}
