//! Worker messages: the channel, the poll loop and what each `Msg` does.

use super::{Msg, Store, StoreEvent, SelfUpdate, PackPage, StartedWith, Image, Anim, view_key, server_mods, images::VIEW_SUFFIX, modpack::merge_pack_offers};
use gpui_kit::*;
use hopper::file_age::Age;
use hopper::instances::{self, Instance};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

/// What wakes the store's poll loop when there is work. A worker thread that
/// wants a full redraw calls [`PollWake::full`], one that only moved a job's
/// progress calls [`PollWake::tick`]. Both set an [`AtomicBool`] so a burst of
/// updates collapses into one redraw, and push one token into an unbounded
/// channel the loop blocks on, so an idle Hopper never ticks.
pub(super) struct PollWake {
    dirty: Arc<AtomicBool>,
    ticked: Arc<AtomicBool>,
    signal: async_channel::Sender<()>,
}

impl PollWake {
    pub(super) fn new() -> (Self, async_channel::Receiver<()>) {
        let (signal, rx) = async_channel::unbounded();
        // The store starts dirty so its first pass refreshes and draws;
        // one token lets the loop's first wait return at once.
        let _ = signal.try_send(());
        (
            Self {
                dirty: Arc::new(AtomicBool::new(true)),
                ticked: Arc::new(AtomicBool::new(false)),
                signal,
            },
            rx,
        )
    }

    /// The waker for a full redraw (a job started or finished, a file
    /// changed, a message landed).
    pub(super) fn full(&self) -> hopper::waker::Waker {
        let dirty = self.dirty.clone();
        let signal = self.signal.clone();
        Arc::new(move || {
            dirty.store(true, Ordering::Relaxed);
            let _ = signal.try_send(());
        })
    }

    /// The waker for job progress only (the tasks list redraws; the rest
    /// of the UI needn't).
    pub(super) fn tick(&self) -> hopper::waker::Waker {
        let ticked = self.ticked.clone();
        let signal = self.signal.clone();
        Arc::new(move || {
            ticked.store(true, Ordering::Relaxed);
            let _ = signal.try_send(());
        })
    }

    pub(super) fn dirty(&self) -> &Arc<AtomicBool> {
        &self.dirty
    }

    pub(super) fn ticked(&self) -> &Arc<AtomicBool> {
        &self.ticked
    }

    /// The signal sender, for [`MsgTx`] to wake the loop when a message is
    /// sent (a message doesn't go through [`PollWake::full`] / [`PollWake::tick`]).
    pub(super) fn signal(&self) -> async_channel::Sender<()> {
        self.signal.clone()
    }
}

/// Sends a [`Msg`] to the store and wakes its poll loop, so a message is
/// always drained at once — never left to whatever else happens to wake the
/// loop. Every worker that reports back clones one of these instead of a bare
/// [`Sender`], so a send can't forget to wake.
#[derive(Clone)]
pub(crate) struct MsgTx {
    tx: Sender<Msg>,
    signal: async_channel::Sender<()>,
}

impl MsgTx {
    pub(super) fn new(tx: Sender<Msg>, signal: async_channel::Sender<()>) -> Self {
        Self { tx, signal }
    }

    /// Queues `msg` and wakes the poll loop. The wake fires even when the
    /// store is gone (the loop is shutting down too), so the send's result is
    /// the only thing worth reporting.
    pub(crate) fn send(&self, msg: Msg) -> Result<(), std::sync::mpsc::SendError<Msg>> {
        let r = self.tx.send(msg);
        let _ = self.signal.try_send(());
        r
    }
}

impl Store {
    /// Drains worker messages and redraws when anything changed. It blocks on
    /// [`PollWake`]'s channel instead of ticking on a timer, so an idle Hopper
    /// never wakes; each signal drains everything that arrived, so a burst of
    /// ticks is one redraw, as the old 50 ms timer made it.
    pub(super) fn poll(
        rx: Receiver<Msg>,
        wake_rx: async_channel::Receiver<()>,
        dirty: Arc<AtomicBool>,
        ticked: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                // Wait for work: a message, a full redraw, or a job tick. All
                // senders live as long as the store does, so this only ends
                // when the window closes (and `this.update` fails anyway).
                if wake_rx.recv().await.is_err() {
                    break;
                }
                // A burst of ticks: drain them so one redraw covers them all.
                while wake_rx.try_recv().is_ok() {}
                crate::wakes::hit(&crate::wakes::STORE_POLL);
                let msgs: Vec<Msg> = rx.try_iter().collect();
                let was_dirty = dirty.swap(false, Ordering::Relaxed);
                if msgs.is_empty() && !was_dirty {
                    if ticked.swap(false, Ordering::Relaxed) {
                        let alive = this.update(cx, |s, cx| {
                            s.job_ticks.update(cx, |_, cx| cx.notify());
                            // The instance's row and header say a pack
                            // update's percent: pages redraw when it changes.
                            let now = s.pack_percents();
                            if now != s.pack_shown {
                                s.pack_shown = now;
                                cx.notify();
                            }
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                    continue;
                }
                ticked.store(false, Ordering::Relaxed);
                // Background image downloads arrive one by one; coalescing
                // image-only batches avoids notifying every page 50 times per
                // Browse results page while keeping non-image updates instant.
                let images_only = !was_dirty
                    && !msgs.is_empty()
                    && msgs
                        .iter()
                        .all(|m| matches!(m, Msg::Image { .. } | Msg::ImagesProbed(_) | Msg::Anim { .. }));
                let alive = this.update(cx, |store, cx| {
                    for m in msgs {
                        store.handle(m, cx);
                    }
                    if images_only {
                        store.notify_images_soon(cx);
                        return;
                    }
                    store.image_notify_due = false;
                    store.retry_disk(cx);
                    store.peer_tick(cx);
                    // A sync, a mod change or a new server list may have
                    // changed what the pre-join banner says.
                    store.refresh_pre_joins();
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
    }

    /// Coalesces bursts of background image/anim arrivals into one `Store`
    /// notification (matching `thumbs::REDRAW_AFTER`) so scrolling Browse
    /// doesn't trigger a full redraw per downloaded thumbnail.
    fn notify_images_soon(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.image_notify_due, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(50)).await;
            this.update(cx, |store, cx| {
                if std::mem::take(&mut store.image_notify_due) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn handle(&mut self, msg: Msg, cx: &mut Context<Self>) {
        match msg {
            Msg::PackNote(root, mode, picks) => self.sync_note_pack_mode(&root, mode, picks),
            Msg::PackDone(root, done) => {
                // What was offered is in, or was for the version before.
                self.pack_updates.remove(&root);
                self.pack_done.insert(root, done);
            }
            Msg::UpdateDone(root, pid) => {
                self.drop_offers(&root, &[pid]);
                self.save_updates(&root);
            }
            Msg::Updated(root, done, pages, by) => {
                self.drop_offers(&root, &done);
                self.handle(Msg::InstanceChanged(root.clone()), cx);
                self.save_updates(&root);
                // Website-only files: the download window gets them, as the
                // user asked to update them. After the reload, so their
                // names and sizes are known.
                self.fetch_pages(&root, pages, by);
            }
            Msg::Added(inner, before) => {
                let root = match &*inner {
                    Msg::InstanceChanged(r) | Msg::Updated(r, ..) => Some(r.clone()),
                    _ => None,
                };
                self.handle(*inner, cx);
                if let (Some(root), Some(before)) = (root, before) {
                    self.ask_group_needs(&root, before);
                }
            }
            Msg::GroupNeeds(s) => self.on_group_needs(*s, cx),
            Msg::ServerJarsAsk(root, jars, added) => {
                self.handle(Msg::InstanceChanged(root.clone()), cx);
                cx.emit(StoreEvent::ServerJarsAsk { root, jars, added });
            }
            Msg::Jar(m) => self.on_jar_msg(*m, cx),
            Msg::Fetch(root, pages, by) => self.fetch_pages(&root, pages, by),
            Msg::WebFile(root, url, name) => {
                // Not waiting for the rest of the task: the window starts on
                // the file now, while the other downloads go on. Only for a
                // task that holds the instance (the download watcher then
                // leaves the saved file until the task ends, see `run_job`).
                // A task that was started (or accepted) already; nothing
                // opens on its own otherwise.
                if cfg!(windows) && self.is_busy(&root) {
                    self.jobs.mark_sent(std::slice::from_ref(&url));
                    self.fetch_pages(&root, vec![url.clone()], None);
                    for x in self.fetching.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().filter(|x| x.url == url && x.project_id == 0) {
                        x.name = name.clone();
                    }
                }
            }
            Msg::Reidentified(root) => {
                self.handle(Msg::InstanceChanged(root.clone()), cx);
                self.check_updates(&root, true);
            }
            Msg::Reverted(root, hold) => {
                self.hold_update(hold, cx);
                self.handle(Msg::InstanceChanged(root), cx);
            }
            Msg::OpenUrls(urls) => {
                for u in &urls {
                    cx.open_url(u);
                }
            }
            Msg::Followed(f) => self.on_followed(*f, cx),
            Msg::LeftOutNamed(root, names) => self.on_left_out_named(root, names, cx),
            Msg::FollowMade(f) => self.on_follow_made(*f, cx),
            Msg::RecipeApplied(r) => self.on_recipe_applied(*r, cx),
            Msg::RecipeFailed(root, code, e, job) => self.on_recipe_failed(root, code, e, job, cx),
            Msg::SyncApplied(a) => self.on_sync_applied(*a, cx),
            Msg::ConfigTicked(t) => self.on_config_ticked(*t, cx),
            Msg::ConfigHeld(h) => self.on_config_held(*h, cx),
            Msg::InstanceChanged(root) if server_mods::remote(&root).is_some() => {
                self.refetch_server_mods(&root);
                self.server_files_changed(&root);
            }
            Msg::InstanceChanged(root) => {
                // Only Hopper's own instances get an id written; a folder
                // it only looks at is read as it is.
                let managed = self.instance(&root).is_some() || root.parent() == Some(Path::new(&self.settings.instances_root));
                // The job that ended read it already, unless it changed since.
                let new = match self.preloaded.take(&root) {
                    Some(mut inst) => {
                        if managed {
                            instances::give_id(&mut inst);
                        }
                        Some(inst)
                    }
                    None if managed => instances::load_managed(&root),
                    None => instances::load(&root),
                };
                if let Some(new) = new {
                    self.put_instance(new);
                }
                if self.is_server_list(&root) {
                    self.server_files_changed(&root);
                }
                self.prune_fetches(&root);
                self.note_content(&root, true, cx);
                self.read_waiting(&root);
                self.want_group_needs(&root);
                self.tidy_left_out(&root);
            }
            Msg::Disk(changes) => self.disk_changed(changes, cx),
            Msg::DiskLoaded(root, new, area) => self.disk_loaded(root, new, area, cx),
            Msg::Refreshed(found) => {
                self.on_refreshed(found);
                cx.notify();
            }
            Msg::Link(url) => cx.emit(StoreEvent::Link(url)),
            Msg::WorldChecks(now) => {
                self.world_checks = now;
                cx.notify();
            }
            Msg::Running(now) => {
                if self.running.is_empty() && !now.is_empty() {
                    cx.emit(StoreEvent::GameStarted);
                } else if !self.running.is_empty() && now.is_empty() {
                    cx.emit(StoreEvent::GamesEnded);
                }
                for root in now.keys().filter(|k| !self.running.contains_key(*k)) {
                    self.warnings.remove(root);
                    let stamp = hopper::disk_watch::content_stamp(root);
                    let known = self.instance(root).map(|i| hopper::restart_list::known_of(&i.addons)).unwrap_or_default();
                    let at = hopper::time::now() as i64;
                    self.started_with.insert(root.clone(), StartedWith { stamp, known, at, rows: Vec::new(), who: HashMap::new(), dismissed: false });
                }
                self.started_with.retain(|k, _| now.contains_key(k));
                if self.settings.record_sessions {
                    for (root, r) in now.iter().filter(|(k, _)| !self.running.contains_key(*k)) {
                        self.record_session(root, r);
                    }
                }
                let ended: Vec<(PathBuf, u64)> = self
                    .running
                    .iter()
                    .filter(|(k, _)| !now.contains_key(*k))
                    .map(|(k, v)| (k.clone(), v.started))
                    .collect();
                self.running = now;
                self.stuck_ended(&ended.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(), cx);
                let secs_now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                for (root, started) in ended {
                    self.settings_game_closed(&root);
                    // Files the game held open during an update can go now.
                    if hopper::locked::flush(&root) > 0 {
                        self.handle(Msg::InstanceChanged(root.clone()), cx);
                    }
                    // Did it crash, and which mods does the crash name? Read
                    // in the background: crash reports and logs run to MBs.
                    if let Some(i) = self.instances.iter().find(|i| i.root == root) {
                        let mods: Vec<String> = std::fs::read_dir(i.mods_dir())
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
                            .collect();
                        let (tx, wake, root, dir) = (self.tx.clone(), self.wake.clone(), root.clone(), i.mods_dir());
                        std::thread::spawn(move || {
                            let c = hopper::crashdetect::detect(&root, started as i64, &mods, |f| {
                                hopper::deps::own_ids(&dir.join(f)).0
                            });
                            // No crash: did it fail to join a server, or to open a world?
                            let join = if c.is_none() { hopper::joinfail::detect(&root, started as i64) } else { None }.map(|mut j| {
                                j.match_jars(&mods, |f| hopper::deps::own_ids(&dir.join(f)).0);
                                j
                            });
                            let worked = c.is_none() && hopper::crashdetect::reached_title(&root, started as i64);
                            let _ = tx.send(Msg::Crashed(root.clone(), c, worked));
                            let _ = tx.send(Msg::JoinChecked(root, join));
                            wake();
                        });
                    }
                    // Count the session (sanity-capped at a day). Onto the
                    // instance as it is on disk: the copy here can be older
                    // than a change a task just saved (a friend's removal
                    // taken in while playing), and saving it whole would
                    // undo that change.
                    if self.instances.iter().any(|i| i.root == root) {
                        let played = secs_now.saturating_sub(started).min(86_400);
                        let at = hopper::time::now_iso();
                        match Instance::update_on_disk(&root, |i| {
                            i.play_seconds += played;
                            i.last_played = Some(at);
                        }) {
                            Ok(saved) => self.put_instance(saved),
                            Err(e) => log::warn!("saving play time: {e:#}"),
                        }
                    }
                }
            }
            Msg::LiveCrash(root, c) => {
                hopper::crashdetect::save(&root, &c);
                self.live_told.insert(root.clone(), c.source.clone());
                self.tell_crash(&root, &c, true, cx);
                self.crashes.insert(root, Some(c));
                cx.notify();
            }
            Msg::JoinChecked(root, j) => self.join_checked(root, j, cx),
            Msg::PreJoin(root, server, key, p) => self.pre_join_done(root, server, key, p, cx),
            Msg::Stuck(root, r) => self.stuck_found(root, r, cx),
            Msg::LiveWarnings(root, w) => {
                let list = self.warnings.entry(root).or_default();
                list.extend(w);
                cx.notify();
            }
            Msg::Actors(root, who) => self.on_actors(&root, who, cx),
            // A saved crash read again: no news, just a better guess.
            Msg::CrashReread(root, c) => {
                hopper::crashdetect::save(&root, &c);
                self.crashes.insert(root, Some(c));
                cx.notify();
            }
            Msg::Crashed(root, c, worked) => {
                // Told already while the game was open: just keep it.
                let told = self.live_told.remove(&root);
                match &c {
                    Some(c) => hopper::crashdetect::save(&root, c),
                    // A game that ended fine clears the last crash, and is
                    // the last game that worked.
                    None if worked => {
                        hopper::crashdetect::clear(&root);
                        hopper::crashdetect::mark_good_run(&root);
                    }
                    // Closed or stuck before the title screen: says nothing
                    // either way, so the last crash stays.
                    None => {}
                }
                if let Some(c) = &c
                    && told.as_ref() != Some(&c.source)
                {
                    self.tell_crash(&root, c, false, cx);
                }
                if c.is_some() || worked {
                    self.crashes.insert(root, c);
                }
                cx.notify();
            }
            Msg::Categories(found) => {
                for k in found.keys() {
                    self.cats_pending.remove(k);
                }
                self.cats.get_or_insert_default().extend(found);
            }
            Msg::ImagesProbed(found) => {
                for (url, path) in found {
                    // Only the keys held back for this lookup.
                    if !matches!(self.images.get(&url), Some(Image::Loading)) {
                        continue;
                    }
                    match path.filter(|p| !hopper::imgcache::maybe_animated(p)) {
                        Some(p) => {
                            crate::img_log::mark("disk", &url);
                            hopper::imgcache::touch(&p);
                            self.images.insert(url, Image::Ready(p));
                        }
                        None => {
                            self.images.remove(&url);
                            self.want_image(&url);
                        }
                    }
                }
            }
            Msg::Image { url, path } => {
                let ok = path.is_some();
                crate::img_log::mark(if ok { "ready" } else { "failed" }, &url);
                self.images
                    .insert(url.clone(), path.map_or(Image::Failed, Image::Ready));
                for key in [view_key(&url), url] {
                    if matches!(self.anims.get(&key), Some(Anim::Waiting)) {
                        if ok {
                            self.decode_anim(key);
                        } else {
                            self.anims.insert(key, Anim::Still);
                        }
                    }
                }
            }
            Msg::Anim { key, clip } => {
                // Forgotten while it decoded (the viewer moved on).
                if !matches!(self.anims.get(&key), Some(Anim::Decoding)) {
                    for f in clip.iter().flat_map(|c| c.frames()) {
                        cx.drop_image(f, None);
                    }
                    return;
                }
                let Some(clip) = clip else {
                    self.anims.insert(key, Anim::Still);
                    return;
                };
                self.anims.insert(key.clone(), Anim::Ready(clip));
                // The viewer's clip is its own to let go (see `forget_anim`).
                if !key.ends_with(VIEW_SUFFIX) {
                    self.anims_ready.push_back(key);
                }
                self.trim_anims(cx);
                if !self.anim_sweep {
                    self.anim_sweep = true;
                    Self::sweep_anims(cx);
                }
            }
            Msg::Updates { root, result, prev } => {
                let result = result.map(|mut u| {
                    // CurseForge answers from cached copies of a project, and
                    // a stale copy hides a fresh file: what an earlier check
                    // (or `note_update`) found stays listed until installed,
                    // and the newer of two offers wins.
                    if let Some(inst) = self.instance(&root) {
                        for o in &prev {
                            let current = inst
                                .addons
                                .iter()
                                .any(|a| a.project_id == o.project_id && !a.locked && o.file.age().newer_than(&Age::of_addon(a)));
                            if !current {
                                continue;
                            }
                            match u.iter_mut().find(|n| n.project_id == o.project_id) {
                                Some(n) if o.file.newer_than(&n.file) => *n = o.clone(),
                                Some(_) => {}
                                None => u.push(o.clone()),
                            }
                        }
                    }
                    u
                });
                // The new answer replaces the list in one go; a failed check
                // keeps the old one. Files changed while it ran drop out.
                let state = self.updates.entry(root.clone()).or_default();
                state.finish(result);
                if let Some(inst) = self.instances.iter().chain(&self.server_insts).find(|i| i.root == root) {
                    state.keep_current(&inst.addons);
                }
                self.save_updates(&root);
                self.refresh_breaks(&root);
                self.refresh_betas(&root);
                // Nothing found, but CurseForge's mods weren't checked: no
                // list, or the Mods tab would say "Up to date". (A Hopper
                // Server checks with its own key.)
                if server_mods::remote(&root).is_none()
                    && self.instance(&root).is_some_and(|i| hopper::install::unchecked_without_key(&i.addons, hopper::cf::api_key().is_some()))
                    && let Some(u) = self.updates.get_mut(&root)
                {
                    u.list.take_if(|l| l.is_empty());
                }
            }
            Msg::Betas(root, list) => {
                self.betas.insert(root, list);
            }
            Msg::Breaks(root, run, map) => {
                if self.breaks_gen.get(&root) == Some(&run) {
                    self.breaks.insert(root, map);
                }
            }
            Msg::Archived(root, set) => {
                self.archived.insert(root, set);
            }
            Msg::Reverts(root, cached) => {
                self.reverts_pending.remove(&root);
                self.reverts.insert(root, cached);
            }
            Msg::SyncedLive(root, started) => {
                self.note_live_sync(&root, started);
                self.handle(Msg::ServersChanged, cx);
            }
            Msg::Status { key, status } => {
                self.pinging.remove(&key);
                self.statuses.insert(key, status);
            }
            Msg::ServersChanged => {
                self.discover_servers();
                self.server_rev += 1;
                self.settle_server_tools(cx);
            }
            Msg::ServerMade { server, instance } => {
                self.handle(Msg::ServersChanged, cx);
                self.set_pairing(&server, &instance, cx);
            }
            Msg::Javas(j) => {
                // A group copy waiting for this Java moves on the next sync
                // tick, after the player's own saves have been read.
                self.javas = Some(j);
            }
            Msg::SelfUpdate(u) => self.self_update = Some(u),
            // A manual check or an install may have started meanwhile.
            Msg::SelfUpdateRecheck(u) => match (&self.self_update, &u) {
                (None | Some(SelfUpdate::UpToDate | SelfUpdate::Failed(_)), _) => self.self_update = Some(u),
                // A newer release than the one already offered.
                (Some(SelfUpdate::Available(old)), SelfUpdate::Available(new))
                    if hopper::selfupdate::is_newer(&new.version, &old.version) =>
                {
                    self.self_update = Some(u)
                }
                _ => {}
            },
            Msg::PackUpdates(u) => self.pack_updates = merge_pack_offers(std::mem::take(&mut self.pack_updates), u),
            Msg::Translated => self.tr_tick.update(cx, |_, cx| cx.notify()),
            Msg::TrDownloaded(code) => {
                self.translations.jobs.remove(code);
                if let (Some(texts), Some(lang)) = (self.translations.after.remove(code), hopper::translate::by_code(code)) {
                    self.translations.request(texts, lang);
                }
                self.tr_tick.update(cx, |_, cx| cx.notify());
            }
            Msg::PackPage(id, r) => {
                let page = match r {
                    Ok((m, md, images)) => {
                        if let Some(u) = m.icon() {
                            self.want_image(&u.to_string());
                        }
                        // The description's GIFs play (see `widgets::DescView`).
                        for u in &images {
                            self.want_anim(u);
                        }
                        PackPage::Ready(m, md, images)
                    }
                    Err(e) => PackPage::Failed(e),
                };
                self.pack_pages.insert(id, page);
            }
            Msg::Forget(root) => self.forget(&root),
            Msg::RigServers(rig) => {
                self.folder_servers = rig;
                self.merge_servers(cx);
            }
            Msg::PanelEvents(panel, changes) => self.panel_changed(panel, changes, cx),
            Msg::NodeHeads(panel, heads) => {
                match heads {
                    Some(h) => self.node_heads.insert(panel, h),
                    None => self.node_heads.remove(&panel),
                };
                cx.notify();
            }
            Msg::NodeUpdateAsked(panel, heads, refused) => {
                if let Some(e) = refused {
                    cx.emit(StoreEvent::Notice(e, true));
                }
                if let Some(h) = heads {
                    self.node_heads.insert(panel, h);
                }
                cx.notify();
            }
            Msg::PanelServers(panel, list) => {
                if let Err(e) = &list {
                    log::warn!("Hopper Server {panel:?}: {e}");
                }
                self.panel_asked.remove(&panel);
                // A panel turned off while it was asked: its answer is dropped.
                if self.settings.hopper_panels_on().any(|p| p.id == panel) {
                    if let Ok(list) = &list {
                        self.panel_last.insert(panel.clone(), list.clone());
                    }
                    self.panel_servers.insert(panel, list);
                }
                self.merge_servers(cx);
            }
            Msg::SiteServers(id, r) => {
                self.save_learned_pins(cx);
                let r = match r {
                    Ok((list, key)) => {
                        // The first connect pins the server's SSH key.
                        if let Some(key) = key {
                            self.update_settings_quietly(|st| {
                                if let Some(site) = st.file_sites.iter_mut().find(|x| x.id == id && x.host_key.is_empty()) {
                                    site.host_key = key;
                                }
                            });
                        }
                        Ok(list)
                    }
                    Err(e) => {
                        log::warn!("server files {id:?}: {e}");
                        Err(e)
                    }
                };
                self.site_servers.insert(id, r);
                self.merge_servers(cx);
            }
            Msg::SessionSaved(root) => cx.emit(StoreEvent::SessionSaved(root)),
            Msg::Nothing => {}
            Msg::ServerMods(root, res) => self.server_mods_arrived(root, res),
            Msg::ServerModsKept(root, f) => self.server_mods_kept(root, f),
            Msg::RemoteFailed(root, why) => self.remote_failed(root, why, cx),
            Msg::RemoteUpdates(root, u) => {
                let server_mods::RemoteUpdates { list, pack, betas, archived, breaks, pack_newer } = *u;
                self.betas.insert(root.clone(), betas);
                self.archived.insert(root.clone(), archived);
                self.breaks.insert(root.clone(), breaks);
                self.pack_offers.insert(root.clone(), (pack, pack_newer));
                let state = self.updates.entry(root.clone()).or_default();
                state.finish(Ok(list));
                if let Some(inst) = self.server_insts.iter().find(|i| i.root == root) {
                    state.keep_current(&inst.addons);
                }
            }
        }
    }
}

#[cfg(test)]
mod poll_wake_tests {
    use super::PollWake;
    use std::sync::atomic::Ordering;

    #[test]
    fn full_and_tick_set_their_flag_and_signal_once() {
        let (w, rx) = PollWake::new();
        // The seed token from new(): lets the first wait return at once.
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());

        let full = w.full();
        full();
        assert!(w.dirty().swap(false, Ordering::Relaxed), "full() must set dirty");
        assert!(rx.try_recv().is_ok(), "full() must signal");
        assert!(rx.try_recv().is_err());

        let tick = w.tick();
        tick();
        assert!(w.ticked().swap(false, Ordering::Relaxed), "tick() must set ticked");
        assert!(!w.dirty().swap(false, Ordering::Relaxed), "tick() must not set dirty");
        assert!(rx.try_recv().is_ok(), "tick() must signal");
        assert!(rx.try_recv().is_err());
    }
}

#[cfg(test)]
mod msg_tx_tests {
    use super::MsgTx;
    use std::sync::mpsc::channel;

    #[test]
    fn send_delivers_the_message_and_signals_the_poll_loop() {
        let (tx, rx) = channel();
        let (signal_tx, signal_rx) = async_channel::unbounded();
        let msg_tx = MsgTx::new(tx, signal_tx);

        msg_tx.send(super::Msg::ServersChanged).unwrap();

        // The message lands in the worker channel.
        assert!(matches!(rx.try_recv().unwrap(), super::Msg::ServersChanged));
        // And the poll loop got exactly one wake-up for it.
        assert!(signal_rx.try_recv().is_ok());
        assert!(signal_rx.try_recv().is_err());
    }
}
