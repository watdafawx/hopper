//! The server list, panels, pings, pairing and server tools.

use super::{Msg, Store, StoreEvent, PING_EVERY, panel_slow};
use gpui_kit::*;
use hopper::instances::Instance;
use hopper::panel::{PanelServer, PanelStats, ServerPanel};
use hopper::server::{ServerInfo, Status};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The servers here that a Crafty, MCSS or Pterodactyl panel has, each with
/// its stats when the panel gave them.
type PanelHas = Vec<(PathBuf, Option<PanelStats>)>;

/// A panel's server list, kept for a minute.
struct Listed {
    /// The panel's settings it was read with (`hopper::panel::setup_key`).
    key: String,
    at: Instant,
    servers: Vec<PanelServer>,
}

/// What the panel poll has heard. Every panel is asked on its own: one that's
/// off takes long to fail and must hold up nothing else.
#[derive(Default)]
struct Heard {
    /// Panels being asked now: none is asked twice at once.
    asking: HashSet<String>,
    /// By panel id, as are the next two: Crafty, MCSS and Pterodactyl lists...
    listed: HashMap<String, Listed>,
    /// ...their last answers...
    panels: HashMap<String, PanelHas>,
    /// ...and each Hopper Server's.
    hopper: HashMap<String, Vec<(PathBuf, PanelStats)>>,
    /// Servers hosted on this PC.
    local: Vec<(PathBuf, PanelStats)>,
}

impl Heard {
    /// The stats to show for the servers listed now (`servers`: each one's
    /// root, and the Hopper Server it's on). A Hopper Server's come from that
    /// one's answer. Any other server is on the first panel (`order`, as in
    /// Settings) that has it, also returned so actions go there; one hosted
    /// here has this PC's own stats.
    fn stats<'a>(
        &self,
        order: &[String],
        servers: impl Iterator<Item = (&'a PathBuf, Option<&'a str>)>,
    ) -> (HashMap<PathBuf, PanelStats>, Vec<(PathBuf, String)>) {
        let (mut stats, mut on) = (HashMap::new(), Vec::new());
        for (root, hopper) in servers {
            let found = match hopper {
                Some(panel) => self.hopper.get(panel).and_then(|a| a.iter().find(|g| &g.0 == root)).map(|g| &g.1),
                None => {
                    let first = order.iter().find_map(|id| Some((id, self.panels.get(id)?.iter().find(|g| &g.0 == root)?)));
                    if let Some((id, _)) = first {
                        on.push((root.clone(), id.clone()));
                    }
                    self.local.iter().find(|g| &g.0 == root).map(|g| &g.1).or_else(|| first?.1.1.as_ref())
                }
            };
            if let Some(st) = found {
                stats.insert(root.clone(), st.clone());
            }
        }
        (stats, on)
    }
}

/// Asks one panel (`who`) in its own task, unless it is still being asked, and
/// shows the answer as it arrives.
fn ask_panel<T: Send + 'static>(
    this: &WeakEntity<Store>,
    cx: &mut AsyncApp,
    heard: &Rc<RefCell<Heard>>,
    who: String,
    ask: impl FnOnce() -> T + Send + 'static,
    keep: impl FnOnce(&mut Heard, T) + 'static,
) {
    if !heard.borrow_mut().asking.insert(who.clone()) {
        return;
    }
    let (this, heard) = (this.clone(), heard.clone());
    cx.spawn(async move |cx| {
        let got = cx.background_spawn(async move { ask() }).await;
        let _ = this.update(cx, |s, cx| {
            let mut heard = heard.borrow_mut();
            heard.asking.remove(&who);
            keep(&mut heard, got);
            s.show_panel_stats(&heard, cx);
        });
    })
    .detach();
}

/// What one Crafty, MCSS or Pterodactyl panel says: its server list when it
/// was read anew (`known` is None), and the `servers` here that it has.
fn ask_other(panel: &dyn ServerPanel, known: Option<Vec<PanelServer>>, servers: &[ServerInfo]) -> (Option<Vec<PanelServer>>, PanelHas) {
    let fresh = known.is_none();
    let list = known.unwrap_or_else(|| panel.servers().unwrap_or_default());
    let has = servers
        .iter()
        .filter_map(|srv| {
            let hit = hopper::panel::match_server(&list, srv)?;
            Some((srv.root.clone(), panel.stats(&hit.id).ok()))
        })
        .collect();
    (fresh.then_some(list), has)
}

/// What one Hopper Server says about its servers (`ids`: their id there and
/// root here). Nothing when it can't be reached.
fn remote_stats(r: &hopper::hopperd::Remote, ids: &[(String, PathBuf)]) -> Vec<(PathBuf, PanelStats)> {
    let Ok(c) = hopper::hopperd::Client::for_remote(r) else { return Vec::new() };
    let Ok(all) = hopper::panel::HopperServer::from_client(c).all_stats() else { return Vec::new() };
    ids.iter()
        .filter_map(|(id, root)| all.iter().find(|(i, _)| i == id).map(|(_, st)| (root.clone(), st.clone())))
        .collect()
}

impl Store {
    /// Pings every server again every [`PING_EVERY`], so the state dots and
    /// ping bars stay current while Hopper stays open.
    pub(super) fn ping_watch(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PING_EVERY).await;
                let ok = this.update(cx, |s, _| {
                    for srv in s.servers.clone() {
                        s.ping(&srv);
                    }
                });
                if ok.is_err() {
                    return;
                }
            }
        })
    }

    /// Whether anything is there for the panel poll to ask.
    pub(super) fn wants_panel_poll(&self) -> bool {
        !hopper::panel::panels(&self.settings).is_empty()
            || self.settings.hopper_panels_on().next().is_some()
            || self.servers.iter().any(|x| x.remote.is_some() || self.is_hosted(&x.root))
    }

    pub(super) fn panel_poll(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let heard: Rc<RefCell<Heard>> = Default::default();
            loop {
                crate::wakes::hit(&crate::wakes::PANEL);
                let Ok((panels, servers, remotes)) = this.update(cx, |s, _| {
                    let panels: Vec<(String, String, Arc<dyn ServerPanel>)> = hopper::panel::panels(&s.settings)
                        .iter()
                        .filter_map(|p| Some((p.id.clone(), hopper::panel::setup_key(p), hopper::panel::open(p)?.into())))
                        .collect();
                    // Servers on a Hopper Server are asked their own panel.
                    let servers: Vec<ServerInfo> = s.servers.iter().filter(|x| x.remote.is_none()).cloned().collect();
                    let mut remotes: Vec<(hopper::hopperd::Remote, Vec<(String, PathBuf)>)> = Vec::new();
                    for x in &s.servers {
                        let Some(r) = &x.remote else { continue };
                        match remotes.iter_mut().find(|(k, _)| k.panel == r.panel) {
                            Some((_, v)) => v.push((r.id.clone(), x.root.clone())),
                            None => remotes.push((r.clone(), vec![(r.id.clone(), x.root.clone())])),
                        }
                    }
                    (panels, servers, remotes)
                }) else {
                    return;
                };
                for (r, ids) in remotes {
                    let id = r.panel.clone();
                    ask_panel(&this, cx, &heard, format!("hopperd:{id}"), move || remote_stats(&r, &ids), move |h, got| {
                        h.hopper.insert(id, got);
                    });
                }
                for (id, key, panel) in &panels {
                    // Each panel's list is re-read every minute, or when its
                    // settings change.
                    let known = heard
                        .borrow()
                        .listed
                        .get(id)
                        .filter(|l| &l.key == key && l.at.elapsed() <= Duration::from_secs(60))
                        .map(|l| l.servers.clone());
                    let (id, key, panel, servers) = (id.clone(), key.clone(), panel.clone(), servers.clone());
                    ask_panel(
                        &this,
                        cx,
                        &heard,
                        format!("other:{id}"),
                        move || ask_other(&*panel, known, &servers),
                        move |h, (list, has)| {
                            if let Some(servers) = list {
                                h.listed.insert(id.clone(), Listed { key, at: Instant::now(), servers });
                            }
                            h.panels.insert(id, has);
                        },
                    );
                }
                let alive = this.update(cx, |s, cx| {
                    s.save_learned_pins(cx);
                    let events = s.scheduler.as_ref().map(|x| x.events()).unwrap_or_default();
                    for e in events {
                        use hopper::hosting::ScheduleEvent as E;
                        let bad = matches!(e, E::GaveUp { .. } | E::Failed { .. } | E::CrashRestarted { .. } | E::BackupWarning { .. });
                        cx.emit(StoreEvent::Schedule(e.message(), bad));
                    }
                    let mut heard = heard.borrow_mut();
                    heard.listed.retain(|id, _| panels.iter().any(|p| &p.0 == id));
                    // A panel without its key any more is no longer asked.
                    heard.panels.retain(|id, _| panels.iter().any(|p| &p.0 == id));
                    // Hosted servers: straight from the local panel, no network.
                    let local = s.local.clone();
                    heard.local = s
                        .servers
                        .iter()
                        .filter(|x| s.is_hosted(&x.root))
                        .filter_map(|x| {
                            let id = x.root.to_string_lossy().to_string();
                            ServerPanel::stats(&*local, &id).ok().map(|st| (x.root.clone(), st))
                        })
                        .collect();
                    s.show_panel_stats(&heard, cx);
                });
                if alive.is_err() {
                    return;
                }
                // Nothing left to ask (the panel was removed): that last
                // pass cleared its stats; stop until something needs it.
                let keep = this
                    .update(cx, |s, _| {
                        let keep = s.wants_panel_poll();
                        if !keep {
                            s._panel_poll = None;
                        }
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(5))
                    .await;
            }
        })
    }

    /// Shows the panels' latest stats and follows up on what changed.
    fn show_panel_stats(&mut self, heard: &Heard, cx: &mut Context<Self>) {
        let order: Vec<String> = hopper::panel::panels(&self.settings).into_iter().map(|p| p.id).collect();
        let servers = self.servers.iter().map(|x| (&x.root, x.remote.as_ref().map(|r| r.panel.as_str())));
        let (next, on) = heard.stats(&order, servers);
        for (root, panel) in &on {
            hopper::panel::remember(root, panel);
        }
        if next == self.panel_stats {
            return;
        }
        // A join address showed up (or changed): ping that.
        let moved: Vec<ServerInfo> = self
            .servers
            .iter()
            .filter(|x| {
                x.remote.is_some()
                    && next.get(&x.root).map(|p| p.addresses.first())
                        != self.panel_stats.get(&x.root).map(|p| p.addresses.first())
            })
            .cloned()
            .collect();
        self.panel_stats = next;
        for x in &moved {
            self.ping(x);
        }
        // Mods changed on the server's own page, or it restarted: compare
        // the packs paired with it again.
        self.refresh_pre_joins();
        cx.notify();
    }

    /// Goes up when the server in `root` may have changed: with the whole
    /// list, or with what its own panel says about it.
    pub fn server_rev(&self, root: &Path) -> u64 {
        self.server_rev + self.server_revs.get(root).copied().unwrap_or(0)
    }

    pub fn servers(&self) -> &[ServerInfo] {
        &self.servers
    }

    pub fn server(&self, root: &Path) -> Option<&ServerInfo> {
        self.servers.iter().find(|s| s.root == root)
    }

    /// Reads the server list again (after pairing with a Hopper Server, or
    /// changing the panel).
    pub fn rediscover_servers(&mut self) {
        self.discover_servers();
    }

    /// The rig's servers, then the ones Hopper hosts here (run by Hopper
    /// itself through the local panel).
    pub(super) fn discover_servers(&mut self) {
        // Hosted servers are on this PC: read now. The rig's folder is a
        // network share that can hang for seconds: read it off the UI thread.
        let hosted_root = self.hosted_root();
        self.servers.retain(|s| !s.root.starts_with(&hosted_root) || hosted_root.trim().is_empty());
        let rig_root = PathBuf::from(&self.settings.servers_root);
        if !hosted_root.trim().is_empty() && Path::new(&hosted_root) != rig_root {
            for s in hopper::server::discover(Path::new(&hosted_root)) {
                self.local.add(&s.root);
                self.ping(&s);
                self.servers.push(s);
            }
        }
        // Each Hopper Server lists its servers itself; no shared drive needed.
        // ...and says when they change.
        self.follow_panels();
        // Panels turned off drop out here: their servers leave the list now.
        let ids: Vec<String> = self.settings.hopper_panels_on().map(|p| p.id.clone()).collect();
        let before = self.panel_servers.len();
        self.panel_servers.retain(|k, _| ids.contains(k));
        self.panel_last.retain(|k, _| ids.contains(k));
        self.panel_asked.retain(|k, _| ids.contains(k));
        self.node_heads.retain(|k, _| ids.contains(k));
        if self.panel_servers.len() != before {
            self.merge_servers_quiet();
        }
        for p in self.settings.hopper_panels_on().cloned().collect::<Vec<_>>() {
            let id = p.id.clone();
            self.list_node_heads(id.clone(), &p);
            match hopper::hopperd::Client::for_panel(&p) {
                Some(client) => {
                    self.panel_asked.insert(id.clone(), std::time::Instant::now());
                    self.spawn(move || panel_slow::list_servers(id, &client))
                }
                None => {
                    self.panel_last.remove(&id);
                    self.panel_servers.insert(id, Err("Not paired. Pair it again in Settings › Servers.".into()));
                }
            }
        }
        // Servers over SFTP / FTP: listed off the UI thread too.
        let ids: Vec<String> = self.settings.file_sites.iter().map(|p| p.id.clone()).collect();
        self.site_servers.retain(|k, _| ids.contains(k));
        for site in self.settings.file_sites.clone() {
            let id = site.id.clone();
            self.spawn(move || Msg::SiteServers(id, hopper::remotefs::discover(&site).map_err(|e| format!("{e:#}"))));
        }
        if rig_root.as_os_str().is_empty() {
            self.folder_servers.clear();
            self.merge_servers_quiet();
            return;
        }
        self.spawn(move || Msg::RigServers(hopper::server::discover(&rig_root)));
    }

    /// The server list from its sources: each Hopper Server's, then the
    /// servers folder's (minus the ones a Hopper Server also lists: the same
    /// folder shows once, under the panel), then the hosted ones.
    pub(super) fn merge_servers(&mut self, cx: &mut Context<Self>) {
        self.merge_servers_quiet();
        for s in self.servers.clone() {
            self.ping(&s);
        }
        self.settle_server_tools(cx);
    }

    fn merge_servers_quiet(&mut self) {
        let hosted_root = self.hosted_root();
        let hosted_root = hosted_root.trim().to_string();
        let hosted: Vec<ServerInfo> = std::mem::take(&mut self.servers)
            .into_iter()
            // With the servers folder as the hosted one too, the folder's
            // list already has them: taken from both, each showed twice.
            .filter(|s| !hosted_root.is_empty() && s.root.starts_with(&hosted_root) && !self.folder_servers.iter().any(|f| f.root == s.root))
            .collect();
        let mut out: Vec<ServerInfo> = Vec::new();
        for p in self.settings.hopper_panels_on() {
            if let Some(list) = self.panel_last.get(&p.id) {
                out.extend(list.iter().cloned());
            }
        }
        for site in &self.settings.file_sites {
            if let Some(Ok(list)) = self.site_servers.get(&site.id) {
                out.extend(list.iter().cloned());
            }
        }
        let folder_of = |s: &ServerInfo| s.root.file_name().map(|f| f.to_string_lossy().to_lowercase());
        let mut moved: Vec<(String, String)> = Vec::new();
        for f in &self.folder_servers {
            let twin = out.iter().find(|r| r.remote.is_some() && folder_of(r) == folder_of(f) && r.port() == f.port());
            match twin {
                // Its pairing goes with it.
                Some(r) => moved.push((f.root.to_string_lossy().to_string(), r.root.to_string_lossy().to_string())),
                None => out.push(f.clone()),
            }
        }
        for (from, to) in moved {
            if let Some(inst) = self.settings.pairings.get(&from).cloned()
                && !self.settings.pairings.contains_key(&to)
            {
                self.update_settings_quietly(|st| {
                    st.pairings.insert(to, inst);
                });
            }
        }
        out.extend(hosted);
        self.servers = out;
        self.server_rev += 1;
    }

    /// The servers folder's servers that a Hopper Server also lists are
    /// shown once; this says whether `s` (on a panel) is also in that folder.
    pub fn also_in_folder(&self, s: &ServerInfo) -> bool {
        s.remote.is_some()
            && self.folder_servers.iter().any(|f| f.root.file_name() == s.root.file_name() && f.port() == s.port())
    }

    /// Why a paired Hopper Server couldn't list its servers, if it couldn't.
    pub fn panel_error(&self, panel: &str) -> Option<&str> {
        match self.panel_servers.get(panel) {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    /// Whether a paired panel's list has come back (either way).
    pub fn panel_listed(&self, panel: &str) -> bool {
        self.panel_servers.contains_key(panel)
    }

    /// How long a paired panel has been asked for its list without an
    /// answer yet, while it is being asked.
    pub fn panel_waiting(&self, panel: &str) -> Option<std::time::Duration> {
        self.panel_asked.get(panel).map(|t| t.elapsed())
    }

    /// Asks one paired panel (turned on) for its servers again now: the
    /// list's Try again.
    pub fn refresh_panel(&mut self, panel: &str, cx: &mut Context<Self>) {
        let Some(p) = self.settings.hopper_panels_on().find(|p| p.id == panel).cloned() else { return };
        let Some(client) = hopper::hopperd::Client::for_panel(&p) else { return };
        // Asked a moment ago: that answer is still coming.
        if self.panel_asked.get(panel).is_some_and(|t| t.elapsed().as_secs() < 2) {
            return;
        }
        self.panel_asked.insert(p.id.clone(), std::time::Instant::now());
        let id = p.id.clone();
        self.spawn(move || panel_slow::list_servers(id, &client));
        cx.notify();
    }

    /// Why an SFTP / FTP site couldn't list its servers, if it couldn't.
    pub fn site_error(&self, id: &str) -> Option<&str> {
        match self.site_servers.get(id) {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    /// The site has answered (with servers or an error).
    pub fn site_listed(&self, id: &str) -> bool {
        self.site_servers.contains_key(id)
    }

    /// The SFTP / FTP site whose server is in `root`, if it's one.
    pub fn site_of(&self, root: &Path) -> Option<String> {
        hopper::remotefs::mirror_of(root).map(|m| m.site.id)
    }

    /// Where hosted servers live (HOPPER_HOSTED_ROOT wins, for tests).
    pub fn hosted_root(&self) -> String {
        std::env::var("HOPPER_HOSTED_ROOT").unwrap_or_else(|_| self.settings.hosted_root.clone())
    }

    /// Whether Hopper hosts this server on this PC.
    pub fn is_hosted(&self, root: &Path) -> bool {
        let h = self.hosted_root();
        !h.trim().is_empty() && root.starts_with(h.trim())
    }

    /// The servers Hopper hosts on this PC and their ports, but the one in
    /// `skip`: what a port typed here can clash with.
    pub fn hosted_ports(&self, skip: Option<&Path>) -> Vec<(String, u16)> {
        self.servers.iter().filter(|s| Some(s.root.as_path()) != skip && self.is_hosted(&s.root)).map(|s| (s.name.clone(), s.port())).collect()
    }

    /// Why crash restarts stopped for a hosted server, if they did.
    pub fn schedule_gave_up(&self, root: &Path) -> Option<String> {
        self.scheduler.as_ref()?.gave_up(root)
    }

    /// Stops the scheduler (before hosted servers are stopped on quit, so
    /// it doesn't start them again).
    pub fn stop_scheduler(&mut self) {
        if let Some(mut s) = self.scheduler.take() {
            s.stop();
        }
    }

    pub fn local_panel(&self) -> Arc<hopper::hosting::LocalPanel> {
        self.local.clone()
    }

    /// The server's state in the server panel, when one is set up.
    /// How many servers here were found on Crafty / MCSS / Pterodactyl
    /// panel `id`.
    pub fn panel_server_count(&self, id: &str) -> usize {
        self.servers
            .iter()
            .filter(|x| x.remote.is_none() && self.panel_stats.contains_key(&x.root))
            .filter(|x| hopper::panel::known_panel(&self.settings, &x.root).is_some_and(|p| p.id == id))
            .count()
    }

    pub fn panel_stats(&self, root: &Path) -> Option<&hopper::panel::PanelStats> {
        self.panel_stats.get(root)
    }

    pub fn status(&self, root: &Path) -> Option<&Status> {
        self.statuses.get(root)
    }

    /// A ping to the server is on its way.
    pub fn pinging(&self, root: &Path) -> bool {
        self.pinging.contains(root)
    }

    /// Whether this PC knows where to ping the server. A server on a node
    /// behind a paired panel runs on another machine than the panel, whose
    /// address only the panel knows: without an address players join it
    /// by, there's nothing to ping.
    pub fn pingable(&self, s: &ServerInfo) -> bool {
        let Some(r) = &s.remote else { return true };
        hopper::hopperd::node_of(&r.id).is_none() || self.panel_stats(&s.root).is_some_and(|p| p.addresses.first().and_then(|a| hopper::server::join_target(a)).is_some())
    }

    /// Pings the server (unless a ping is already on its way); its result
    /// lands in [`Self::status`].
    pub fn ping(&mut self, s: &ServerInfo) {
        if !self.pingable(s) || !self.pinging.insert(s.root.clone()) {
            return;
        }
        // Hosted servers answer on this PC.
        // A server behind Hopper Server's router: the address players join
        // by, so the number is the one they'd see (its own port is often
        // closed to other PCs).
        let join = s
            .remote
            .as_ref()
            .and_then(|_| self.panel_stats(&s.root)?.addresses.first())
            .and_then(|a| hopper::server::join_target(a));
        if let Some((host, port)) = join {
            let key = s.root.clone();
            self.spawn(move || Msg::Status { key, status: hopper::server::ping(&host, port) });
            return;
        }
        let host = if self.is_hosted(&s.root) {
            "127.0.0.1".to_string()
        } else if let Some(r) = &s.remote {
            // On a Hopper Server: the machine the panel runs on.
            hopper::hopperd::host_name(&r.base)
        } else {
            self.settings.server_host.clone()
        };
        let (port, key) = (s.port(), s.root.clone());
        self.spawn(move || Msg::Status {
            key,
            status: hopper::server::ping(&host, port),
        });
    }

    /// The pack a server runs.
    pub fn paired(&self, s: &ServerInfo) -> Option<&Instance> {
        hopper::rigsync::paired(&self.settings.pairings, s, &self.instances)
    }

    /// Every server an instance is paired with, in the servers' order.
    pub fn servers_of(&self, inst_root: &Path) -> Vec<&ServerInfo> {
        hopper::rigsync::servers_of(&self.settings.pairings, &self.servers, &self.instances, inst_root)
    }

    /// The server an instance's page shows: the one picked there, else its
    /// first paired one.
    pub fn server_of(&self, inst_root: &Path) -> Option<&ServerInfo> {
        let picked = self.settings.shown_server.get(inst_root.to_string_lossy().as_ref());
        hopper::rigsync::shown_server(&self.servers_of(inst_root), picked.map(String::as_str))
    }

    /// Shows `server` on the instance's page (header, Server tab).
    pub fn show_server(&mut self, inst_root: &Path, server: &Path, cx: &mut Context<Self>) {
        let (i, s) = (inst_root.to_string_lossy().into_owned(), server.to_string_lossy().into_owned());
        self.update_settings(|st| { st.shown_server.insert(i, s); }, cx);
    }

    /// Takes a server off its pack (the pack's other servers stay).
    pub fn unpair(&mut self, server: &Path, cx: &mut Context<Self>) {
        self.update_settings(|st| hopper::rigsync::unpair(&mut st.pairings, &mut st.shown_server, server), cx);
    }

    /// A deleted server: its pairing goes with it.
    pub fn forget_server(&mut self, server: &Path) {
        self.update_settings_quietly(|st| {
            hopper::rigsync::forget_server(&mut st.pairings, &mut st.shown_server, server);
            st.server_never.remove(server.to_string_lossy().as_ref());
        });
    }

    pub fn set_pairing(&mut self, server: &Path, inst: &Path, cx: &mut Context<Self>) {
        self.update_settings(
            |st| {
                hopper::rigsync::pair(&mut st.pairings, &mut st.shown_server, server, inst);
                // Pairing is using server tools.
                st.server_tools = Some(true);
            },
            cx,
        );
    }

    /// Whether server tools show (the Servers page, server buttons on
    /// instances, Peers): the user's choice, else on when anything
    /// server-related is set up and off for a fresh install.
    pub fn server_tools(&self) -> bool {
        self.settings.server_tools.unwrap_or_else(|| self.server_tools_used())
    }

    /// Servers, a panel, a servers folder, pairings or peers are set up.
    fn server_tools_used(&self) -> bool {
        let s = &self.settings;
        !self.servers.is_empty()
            || !s.servers_root.trim().is_empty()
            || !s.panels.is_empty()
            || !s.file_sites.is_empty()
            || !s.hopper_panels.is_empty()
            || !s.pairings.is_empty()
            || s.peer_sync
    }

    /// Not chosen yet but in use: remembered as on, so it stays on if the
    /// servers later go.
    pub(super) fn settle_server_tools(&mut self, cx: &mut Context<Self>) {
        if self.settings.server_tools.is_none() && self.server_tools_used() {
            self.update_settings(|st| st.server_tools = Some(true), cx);
        }
    }

    /// Turns server tools on or off (the Settings switch, and every server
    /// action used while they are off).
    pub fn set_server_tools(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|st| st.server_tools = Some(on), cx);
    }

    /// Notes that a modpack's server files were downloaded (a sign for the
    /// instance's server hint).
    pub fn note_server_files(&mut self, project_id: u64) {
        if project_id != 0 {
            self.server_files_got.insert(project_id);
        }
    }

    /// Whether the "Running a server for this pack?" hint shows for an
    /// instance: server tools are off, it wasn't dismissed, and there is a
    /// clear sign: its server files were downloaded, a server hosted here
    /// is for it, or another Hopper asked to pair.
    pub fn server_hint(&self, inst: &Instance) -> bool {
        if self.server_tools() {
            return false;
        }
        let key = inst.root.to_string_lossy();
        if self.settings.server_hint_dismissed.iter().any(|k| *k == key) {
            return false;
        }
        let files = inst
            .pack
            .as_ref()
            .is_some_and(|p| self.server_files_got.contains(&p.project_id));
        let name = inst.name.to_lowercase();
        let hosted = self.server_of(&inst.root).is_some_and(|s| self.is_hosted(&s.root))
            || (!name.is_empty()
                && self
                    .servers
                    .iter()
                    .any(|s| self.is_hosted(&s.root) && s.name.to_lowercase().contains(&name)));
        files || hosted || self.pair_asked
    }

    /// Hides an instance's server hint for good.
    pub fn dismiss_server_hint(&mut self, root: &Path, cx: &mut Context<Self>) {
        let key = root.to_string_lossy().into_owned();
        self.update_settings(
            |st| {
                if !st.server_hint_dismissed.contains(&key) {
                    st.server_hint_dismissed.push(key);
                }
            },
            cx,
        );
    }
}

#[cfg(test)]
mod heard_tests {
    use super::{Heard, PanelStats};
    use std::collections::HashMap;
    use std::path::PathBuf;

    #[test]
    fn stats_come_from_each_servers_own_panel_as_answers_arrive() {
        let [both, second, silent, remote, gone, hosted] = ["both", "second", "silent", "remote", "gone", "hosted"].map(PathBuf::from);
        let st = |players| PanelStats { online: players, ..Default::default() };
        let order = ["a".to_string(), "b".to_string()];
        let listed = [(&both, None), (&second, None), (&silent, None), (&remote, Some("h")), (&hosted, None)];
        let mut heard = Heard { local: vec![(hosted.clone(), st(9))], ..Default::default() };
        // Only the second panel has answered: its servers show already.
        heard.panels.insert("b".into(), vec![(both.clone(), Some(st(2))), (second.clone(), Some(st(3))), (silent.clone(), Some(st(4)))]);
        let (stats, on) = heard.stats(&order, listed.into_iter());
        assert_eq!(stats, HashMap::from([(both.clone(), st(2)), (second.clone(), st(3)), (silent.clone(), st(4)), (hosted.clone(), st(9))]));
        assert!(on.contains(&(both.clone(), "b".into())));
        // The first panel wins once it answers, even with no stats to give.
        heard.panels.insert("a".into(), vec![(both.clone(), Some(st(1))), (silent.clone(), None)]);
        heard.hopper.insert("h".into(), vec![(remote.clone(), st(5)), (gone, st(6))]);
        let (stats, on) = heard.stats(&order, listed.into_iter());
        assert_eq!(stats, HashMap::from([(both.clone(), st(1)), (second.clone(), st(3)), (remote, st(5)), (hosted, st(9))]));
        assert_eq!(on, [(both, "a".to_string()), (second, "b".to_string()), (silent, "a".to_string())]);
    }
}
