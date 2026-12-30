//! Building the store: its first state, watchers and start-up work.

use super::{Msg, Store, MsgTx, PollWake, JobTicks, TrTick, disk_sync};
use gpui_kit::*;
use hopper::jobs::Jobs;
use hopper::settings::Settings;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

impl Store {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut settings = Settings::load_or_default();
        // Signed in before sign-in switched this: start games directly.
        if !settings.launch_native
            && !settings.launch_picked
            && hopper::msauth::client_id().is_some()
            && !crate::accounts::mock()
            && hopper::msauth::has_saved_login()
        {
            settings.launch_native = true;
            if let Err(e) = settings.save() {
                log::warn!("saving settings: {e:#}");
            }
        }
        let (tx, rx) = channel();
        let (poll_wake, wake_rx) = PollWake::new();
        let tx = MsgTx::new(tx, poll_wake.signal());
        let dirty = poll_wake.dirty().clone();
        let ticked = poll_wake.ticked().clone();
        let wake: hopper::waker::Waker = poll_wake.full();
        crate::fetch_progress::set_waker(wake.clone());
        let tick: hopper::waker::Waker = poll_wake.tick();
        let watched = Arc::new(Mutex::new(Vec::new()));
        let stuck = crate::stuck::StuckState::default();
        hopper::stuckstart::set_secs(settings.stuck_start_secs);
        {
            let (watched, tx, wake) = (watched.clone(), tx.clone(), wake.clone());
            let (tx2, wake2) = (tx.clone(), wake.clone());
            // Running games' files: a crash report while the game is still
            // open, and mixin failures as they're logged.
            let live = Mutex::new(hopper::crashdetect::LiveWatch::default());
            let stuck_games = stuck.games.clone();
            let worlds = Mutex::new(hopper::worldcheck::Watch::default());
            let world_roots = watched.clone();
            hopper::game::watch(
                move || watched.lock().map(|w| w.clone()).unwrap_or_default(),
                move |r| {
                    let _ = tx.send(Msg::Running(r));
                    wake();
                },
                move |running| {
                    crate::stuck::look(&stuck_games, running, &tx2);
                    let roots = world_roots.lock().map(|w| w.clone()).unwrap_or_default();
                    let started = running.iter().map(|(r, g)| (r.clone(), g.started)).collect();
                    if let Some(changed) = worlds.lock().unwrap_or_else(|e| e.into_inner()).look(&roots, &started) {
                        let _ = tx2.send(Msg::WorldChecks(changed));
                        wake2();
                    }
                    let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
                    live.retain(&running.keys().cloned().collect::<Vec<_>>());
                    for (root, r) in running {
                        let dir = root.join("mods");
                        let mods: Vec<String> = std::fs::read_dir(&dir)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
                            .collect();
                        let news = live.look(root, r.started as i64, &mods, |f| hopper::deps::own_ids(&dir.join(f)).0);
                        if let Some(c) = news.crash {
                            let _ = tx2.send(Msg::LiveCrash(root.clone(), c));
                            wake2();
                        }
                        if !news.warnings.is_empty() {
                            let _ = tx2.send(Msg::LiveWarnings(root.clone(), news.warnings));
                            wake2();
                        }
                    }
                },
            );
        }
        {
            let (tx, wake) = (tx.clone(), wake.clone());
            hopper::links::listen(move |url| {
                let _ = tx.send(Msg::Link(url));
                wake();
            });
        }
        crate::hero_drift::set_still(settings.still_header);
        crate::smooth_scroll::set_enabled(settings.smooth_scroll);
        crate::clip_watch::set_enabled(settings.clip_links);
        let mut store = Self {
            saved_settings: serde_json::to_string(&settings).unwrap_or_default(),
            settings,
            instances: Vec::new(),
            inst_rev: 0,
            shared: Default::default(),
            server_insts: Vec::new(),
            server_mods_err: HashMap::new(),
            remote_loose: HashMap::new(),
            server_fetching: Default::default(),
            server_refetch: Default::default(),
            running: HashMap::new(),
            world_checks: HashMap::new(),
            crashes: HashMap::new(),
            live_told: HashMap::new(),
            stuck,
            joins: Default::default(),
            warnings: HashMap::new(),
            jobs: {
                let jobs = Jobs::with_ticker(wake.clone(), tick);
                // A task that finds a website-only file tells the store at once.
                let tx = tx.clone();
                jobs.on_web_file(Arc::new(move |root, url, name| {
                    let _ = tx.send(Msg::WebFile(root.to_path_buf(), url.to_string(), name.to_string()));
                }));
                jobs
            },
            job_ticks: cx.new(|_| JobTicks),
            images: HashMap::new(),
            anims: HashMap::new(),
            anims_ready: Default::default(),
            anim_sweep: false,
            image_notify_due: false,
            cats: None,
            cats_pending: Default::default(),
            updates: HashMap::new(),
            packs: HashMap::new(),
            breaks: HashMap::new(),
            betas: HashMap::new(),
            breaks_gen: HashMap::new(),
            pack_offers: HashMap::new(),
            archived: HashMap::new(),
            reverts: HashMap::new(),
            reverts_pending: HashSet::new(),
            updates_at: HashMap::new(),
            servers: Vec::new(),
            accounts: Default::default(),
            legacy_login: false,
            pack_updates: HashMap::new(),
            pack_pages: HashMap::new(),
            javas: None,
            javas_asked: false,
            statuses: HashMap::new(),
            pinging: HashSet::new(),
            panel_stats: HashMap::new(),
            folder_servers: Vec::new(),
            panel_servers: HashMap::new(),
            panel_last: HashMap::new(),
            panel_asked: HashMap::new(),
            node_heads: HashMap::new(),
            site_servers: HashMap::new(),
            started_with: HashMap::new(),
            live_syncs: HashMap::new(),
            lanes: Default::default(),
            preloaded: Default::default(),
            launching: Default::default(),
            update_queue: Default::default(),
            recent_updates: Default::default(),
            update_extras: Default::default(),
            java_jobs: HashMap::new(),
            translations: crate::translation::Translations::new({
                let (tx, wake) = (tx.clone(), wake.clone());
                Arc::new(move || {
                    let _ = tx.send(Msg::Translated);
                    wake();
                })
            }),
            tr_tick: cx.new(|_| TrTick),
            fetch_queue: Default::default(),
            fetching: Default::default(),
            pack_jobs: Default::default(),
            pack_shown: Vec::new(),
            pack_done: HashMap::new(),
            pack_ask: None,
            pending: HashMap::new(),
            local: Arc::new(hopper::hosting::LocalPanel::new()),
            making: Default::default(),
            scheduler: None,
            image_queue: Default::default(),
            self_update: None,
            _panel_poll: None,
            _download_watch: None,
            _update_watch: None,
            _ping_watch: None,
            _self_update_watch: None,
            server_rev: 0,
            server_revs: HashMap::new(),
            waiting: HashMap::new(),
            peer_hub: None,
            peer_error: None,
            shared_sig: 0,
            asked: None,
            pair_asked: false,
            mailbox: None,
            mailbox_error: None,
            mailbox_heard: false,
            mailbox_seq: 0,
            mailbox_friends: Vec::new(),
            mailbox_max: 0,
            mailbox_recipes: Vec::new(),
            mailbox_groups: Vec::new(),
            groups_due: true,
            groups_at: None,
            groups_reading: false,
            groups_failed: None,
            friend_reads: Default::default(),
            mailbox_invites: Vec::new(),
            mailbox_sig: 0,
            publish_failed_at: None,
            sent_sigs: HashMap::new(),
            sent_seeded: false,
            unsent: Vec::new(),
            publishing: false,
            publish_said: None,
            instance_homes: HashMap::new(),
            stale_held_at: None,
            auto_following: HashSet::new(),
            pack_offered: HashSet::new(),
            given_up_preview: Vec::new(),
            _mailbox_watch: None,
            _mailbox_publish: None,
            pending_follow: Default::default(),
            follow_applying: Default::default(),
            follow_retry: Default::default(),
            left_out_asked: Default::default(),
            sync: Default::default(),
            github_limit_told: None,
            group_pulling: Default::default(),
            group_pulled: Default::default(),
            push_now: Default::default(),
            to_push: Default::default(),
            to_push_busy: Default::default(),
            mailbox_checked: None,
            sync_chip_preview: None,
            group_needs: Default::default(),
            jar: Default::default(),
            group_strays: Default::default(),
            cfg: Default::default(),
            server_files_got: Default::default(),
            watched,
            disk: disk_sync::start(tx.clone()),
            disk_later: Vec::new(),
            tx,
            wake,
            _poll: Self::poll(rx, wake_rx, dirty, ticked, cx),
        };
        // Panels turned off are refused before anything asks them.
        hopper::panel::set_off(&store.settings);
        // Before refresh: its update checks skip mods from links while
        // this is off.
        hopper::sources::set_enabled(store.settings.allow_sources);
        hopper::time::timed("start-up: refresh", || store.refresh());
        // Note which instances have old backups to clean up (nothing goes
        // by itself at start).
        hopper::retention::set_policy(store.settings.backup_retention);
        hopper::retention::check_all_later(store.instances.iter().map(|i| i.root.clone()).collect());
        hopper::time::timed("start-up: accounts", || store.reload_accounts());
        // The panel poll and the Downloads watch run only while something
        // needs them; each store update re-checks (see `sync_timers`).
        store.sync_timers(cx);
        let me = cx.entity();
        cx.observe(&me, |this, _, cx| this.sync_timers(cx)).detach();
        store._update_watch = Some(Self::update_watch(cx));
        store._ping_watch = Some(Self::ping_watch(cx));
        // Hosted servers were found by refresh(): start their scheduler.
        let scheduler = hopper::time::timed("start-up: server scheduler", || {
            let s = hopper::hosting::Scheduler::start(store.local.clone());
            s.start_autostart(&store.local);
            s
        });
        store.scheduler = Some(scheduler);
        store.start_image_workers();
        hopper::selfupdate::clean_up();
        // Debug builds are dev copies: they don't nag about releases.
        if !cfg!(debug_assertions) {
            store.check_self_update();
        }
        store._self_update_watch = Self::self_update_watch(cx);
        store.jar_start(cx);
        if store.settings.peer_sync {
            store.start_peers();
            store.start_mailbox(cx);
        }
        // Packs kept from updates that weren't used for a while go.
        let keep = store.settings.pack_keep_days;
        std::thread::spawn(move || hopper::modpack::prune_packs_older_than(keep));
        // What waited its week in Recently deleted goes for good: now, then
        // every few hours while Hopper stays open.
        let beside = store.deleted_beside();
        std::thread::spawn(move || loop {
            let places = hopper::recently_deleted::known_places(&beside);
            let s = hopper::recently_deleted::sweep(&places, hopper::recently_deleted::now(), false);
            if s.count > 0 {
                log::info!("recently deleted: removed {} for good ({})", s.count, hopper::instance_ops::human_bytes(s.bytes));
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        });
        store
    }

    /// Starts the timers that only some setups need, when they are needed.
    /// Each stops itself once nothing needs it, so an idle Hopper wakes for
    /// neither: the panel poll runs with a paired panel, a Hopper Server or a
    /// hosted server; the Downloads watch with files to download by hand.
    /// Called on every store update, so turning one on starts it at once.
    fn sync_timers(&mut self, cx: &mut Context<Self>) {
        if self._panel_poll.is_none() && self.wants_panel_poll() {
            self._panel_poll = Some(Self::panel_poll(cx));
        }
        if self._download_watch.is_none() && !self.pending.is_empty() {
            self._download_watch = Some(Self::download_watch(cx));
        }
    }
}
