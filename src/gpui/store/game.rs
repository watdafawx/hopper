//! Playing: launch, running games, crashes and changes under them.

use super::{Msg, Store, StoreEvent};
use gpui_kit::*;
use hopper::game::Running;
use hopper::instances::{self, Instance};
use hopper::jobs::Job;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A running game's content when it started, and what changed since.
pub(super) struct StartedWith {
    pub(super) stamp: std::collections::BTreeSet<(String, u64)>,
    /// What was known of those files then, to name an update as the mod it was.
    pub(super) known: Vec<hopper::restart_list::Known>,
    /// When the stamp was taken (unix seconds): History is read from here, so
    /// nobody is named for a change from before Hopper looked.
    pub(super) at: i64,
    /// One row per mod or pack that loads differently now; empty when nothing does.
    pub(super) rows: Vec<hopper::restart_list::Row>,
    /// Who History says changed each file since `at`, by file name. It may
    /// arrive after the rows ([`Msg::Actors`]).
    pub(super) who: HashMap<String, String>,
    pub(super) dismissed: bool,
}

/// "NeoForge 21.1.256" from "neoforge-21.1.256".
/// Tells CurseForge's own file about a loader Hopper changed, so the
/// instance starts the same loader from CurseForge.
pub(crate) fn sync_cf_loader(inst: &mut hopper::instances::Instance, job: &Job) {
    use hopper::cf_instance::Synced;
    match hopper::cf_instance::write_loader(inst) {
        Ok(Synced::Written) => {
            if let Err(e) = inst.save() {
                log::warn!("saving {}: {e:#}", inst.name);
            }
            job.note(format!("CurseForge will start {} too.", loader_label(&inst.loader)));
        }
        Ok(Synced::CurseForgeOpen) => job.note(format!(
            "CurseForge is open, so it still starts its old loader. Close it, then use Update CurseForge in {}'s Settings.",
            inst.name
        )),
        Ok(Synced::Nothing) => {}
        Err(e) => job.note(format!("CurseForge's copy of the loader wasn't updated: {e:#}")),
    }
}

/// The instance as the game starts: `args` in place of its saved arguments
/// when some stay out of this start ([`Store::sync_launch_args`]).
fn started(inst: &Instance, args: Option<String>) -> std::borrow::Cow<'_, Instance> {
    match args {
        Some(args) => {
            let mut run = inst.clone();
            run.settings.java_args = args;
            std::borrow::Cow::Owned(run)
        }
        None => std::borrow::Cow::Borrowed(inst),
    }
}

/// What Play would install for `inst`'s loader, done ahead of time.
/// Writes the player's Minecraft settings (Settings > Minecraft) into the
/// instance's options.txt before it starts. A failure only goes to the
/// log: the game should still start with the pack's own options.
fn apply_mc_options(
    inst: &mut hopper::instances::Instance,
    opts: Option<&hopper::mcoptions::McOptions>,
    window: Option<hopper::instances::WindowSetting>,
    job: &Job,
) {
    if let Some(opts) = opts {
        match hopper::mcoptions::apply(&inst.root, &inst.game_version, &inst.loader, opts, &mut inst.applied_options) {
            Ok(r) if r.written > 0 => {
                job.detail(match r.written {
                    1 => "Set 1 of your Minecraft settings".to_string(),
                    n => format!("Set {n} of your Minecraft settings"),
                });
            }
            Ok(_) => {}
            Err(e) => log::warn!("Minecraft settings for {}: {e:#}", inst.name),
        }
    }
    // The instance's Window setting (or the default from Settings), with or without the player's options;
    // after them, so a freshly made options.txt gets it too.
    if let Err(e) = hopper::mcoptions::apply_window(&inst.root, inst.settings.effective_window(window).mode, &mut inst.applied_options) {
        log::warn!("window setting for {}: {e:#}", inst.name);
    }
}

pub(super) fn prepare_loader(
    inst: &hopper::instances::Instance,
    dir: &Path,
    defaults: &hopper::launch::Defaults,
    native: bool,
    job: &Job,
) -> anyhow::Result<()> {
    if native {
        hopper::launch_native::prepare(inst, dir, defaults, job)?;
    } else {
        hopper::launch::ensure_loader(inst, dir, job)?;
    }
    Ok(())
}

pub fn loader_label(loader: &str) -> String {
    hopper::groupkey::loader_label(loader)
}

/// "12h 5m" or "40m".
pub fn played(secs: u64) -> Option<String> {
    (secs >= 60).then(|| {
        let (h, m) = (secs / 3600, secs / 60 % 60);
        if h > 0 {
            format!("{h}h {m}m")
        } else {
            format!("{m}m")
        }
    })
}

impl Store {
    /// The instance's last game crash, until a game ends fine.
    pub fn crash(&mut self, root: &Path) -> Option<&hopper::crashdetect::Crash> {
        if !self.crashes.contains_key(root) {
            let saved = hopper::crashdetect::load(root);
            // A newer report than the saved one: the game crashed again
            // while Hopper wasn't watching. Read that one instead.
            let latest = hopper::logs::crash_reports(root).into_iter().next();
            let newer = match (&saved, &latest) {
                (Some(c), Some(l)) => hopper::crashdetect::is_newer(l, c),
                _ => false,
            };
            // Else read its report again in the background with today's
            // rules, so an older card doesn't keep an old guess.
            if let Some(c) = saved.clone().filter(|_| !newer)
                && let Some(i) = self.instance(root)
            {
                let (tx, wake, root, dir) = (self.tx.clone(), self.wake.clone(), root.to_path_buf(), i.mods_dir());
                std::thread::spawn(move || {
                    let mods: Vec<String> = std::fs::read_dir(&dir)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
                        .collect();
                    if let Some(fresh) =
                        hopper::crashdetect::reread(&root, &c, &mods, |f| hopper::deps::own_ids(&dir.join(f)).0)
                    {
                        let _ = tx.send(Msg::CrashReread(root, fresh));
                        wake();
                    }
                });
            }
            self.crashes.insert(root.to_path_buf(), saved);
            if let Some(l) = latest.filter(|_| newer) {
                self.newest_crash_report(root, &l);
            }
        }
        // A mod switched back on by anything but the card (History Undo, the toast, the Mods table)
        // is no longer "turned off" for the card and the banner.
        let mut back = self.crashes.get(root).and_then(Option::as_ref).filter(|c| !c.turned_off.is_empty()).cloned();
        // A switch waiting for the game to let go of a jar isn't on yet.
        let waiting = self.waiting.get(root);
        let changed = back.as_mut().zip(self.instance(root)).is_some_and(|(c, i)| {
            hopper::crashdetect::forget_turned_back_on(c, |f| {
                i.addons.iter().any(|a| a.enabled && a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(f))
                    && !waiting.is_some_and(|w| w.get(&f.to_lowercase()) == Some(&false))
            })
        });
        if let (true, Some(c)) = (changed, back) {
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        self.crashes.get(root).and_then(Option::as_ref)
    }

    /// The instance's newest crash report is `latest`: when it is newer than
    /// the saved crash (the game crashed again outside Hopper's watch), read
    /// it in the background so the card shows that crash, not the old one.
    pub fn newest_crash_report(&mut self, root: &Path, latest: &Path) {
        let Some(saved) = self.crash(root).cloned() else { return };
        if !hopper::crashdetect::is_newer(latest, &saved) {
            return;
        }
        let Some(i) = self.instance(root) else { return };
        let (tx, wake, root, dir, latest) = (self.tx.clone(), self.wake.clone(), root.to_path_buf(), i.mods_dir(), latest.to_path_buf());
        std::thread::spawn(move || {
            let mods: Vec<String> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
                .collect();
            if let Some(c) = hopper::crashdetect::from_report(&root, &latest, &mods, |f| hopper::deps::own_ids(&dir.join(f)).0) {
                let _ = tx.send(Msg::CrashReread(root, c));
                wake();
            }
        });
    }

    /// Says instance `root` crashed. The notification names a mod only when
    /// the crash card is sure of it (reading the card opens jars: off the UI
    /// thread).
    pub(super) fn tell_crash(&self, root: &Path, c: &hopper::crashdetect::Crash, open: bool, cx: &mut Context<Self>) {
        let Some(i) = self.instances.iter().find(|i| i.root == root) else { return };
        let (name, addons, mods, root, c) = (i.name.clone(), i.addons.clone(), i.mods_dir(), root.to_path_buf(), c.clone());
        let loading = c.source.to_string_lossy().ends_with(hopper::crashdetect::LOAD_REPORT_SUFFIX);
        cx.spawn(async move |this, cx| {
            let top = cx
                .background_spawn(async move {
                    let hopper::crashdetect::Verdict::Sure { suspect } = hopper::crashdetect::card(&root, &c).verdict else { return None };
                    let file = suspect.m.file_name;
                    let listed = addons.iter().find(|a| a.file_name.eq_ignore_ascii_case(file.trim_end_matches(".disabled"))).map(|a| a.name.clone());
                    Some(listed.filter(|n| !n.is_empty()).unwrap_or_else(|| hopper::crashdetect::jar_name(&mods, &file)))
                })
                .await;
            this.update(cx, |_, cx| cx.emit(StoreEvent::GameCrashed(name, top, open, loading))).ok();
        })
        .detach();
    }

    /// Mods whose mixins failed in the instance's current or last game.
    pub fn warnings(&self, root: &Path) -> &[hopper::crashdetect::Suspect] {
        self.warnings.get(root).map_or(&[], Vec::as_slice)
    }

    /// Turns off those of `only` that are on, and remembers them on the last
    /// crash to turn back on. The files turned off.
    pub fn crash_turn_off(&mut self, root: &Path, only: &[String]) -> Result<Vec<String>, String> {
        let inst = self.instance(root).ok_or("That instance is gone.")?;
        // The mods the card names (and their add-ons) that are on.
        let files: Vec<String> = only
            .iter()
            .filter_map(|f| {
                inst.addons.iter().find(|a| a.enabled && a.file_name.eq_ignore_ascii_case(f.trim_end_matches(".disabled"))).map(|a| a.file_name.clone())
            })
            .collect();
        self.set_enabled(root, &files, false)?;
        // Remembered on the last crash, so its card says they are off.
        if let Some(mut c) = self.crash(root).cloned() {
            for f in &files {
                if !c.turned_off.contains(f) {
                    c.turned_off.push(f.clone());
                }
            }
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        Ok(files)
    }

    /// Turns `files` back on (the crash card's Undo) and forgets them on
    /// the last crash.
    pub fn crash_turn_on(&mut self, root: &Path, files: &[String]) -> Result<(), String> {
        self.set_enabled(root, files, true)?;
        if let Some(mut c) = self.crash(root).cloned() {
            c.turned_off.retain(|f| !files.iter().any(|x| x.eq_ignore_ascii_case(f)));
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        Ok(())
    }

    /// Turns off the config switch `s` of the crash (its old config goes to
    /// backups) and drops it from the card.
    pub fn crash_switch_off(&mut self, root: &Path, s: &hopper::configswitch::Switch) -> Result<(), String> {
        hopper::configswitch::turn_off(root, s).map_err(|e| format!("{e:#}"))?;
        if let Some(mut c) = self.crash(root).cloned() {
            c.switches.retain(|x| x != s);
            if !c.switched_off.contains(s) {
                c.switched_off.push(s.clone());
            }
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        Ok(())
    }

    /// Undoes [`crash_switch_off`]: the setting goes back to true and the
    /// card offers it again.
    pub fn crash_switch_on(&mut self, root: &Path, s: &hopper::configswitch::Switch) -> Result<(), String> {
        hopper::configswitch::turn_on(root, s).map_err(|e| format!("{e:#}"))?;
        if let Some(mut c) = self.crash(root).cloned() {
            c.switched_off.retain(|x| x != s);
            if !c.switches.contains(s) {
                c.switches.push(s.clone());
            }
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        Ok(())
    }

    /// A config was saved: the crash's switches that are off now drop off
    /// its card.
    pub fn crash_config_saved(&mut self, root: &Path) {
        let Some(mut c) = self.crash(root).cloned() else { return };
        let n = c.switches.len();
        let (on, off): (Vec<_>, Vec<_>) = c.switches.drain(..).partition(|s| hopper::configswitch::is_on(root, s));
        c.switches = on;
        c.switched_off.extend(off);
        // Turned back on in the editor: offered again.
        let back: Vec<_> = c.switched_off.iter().filter(|s| hopper::configswitch::is_on(root, s)).cloned().collect();
        c.switched_off.retain(|s| !back.contains(s));
        let changed = c.switches.len() != n || !back.is_empty();
        c.switches.extend(back);
        if changed {
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
    }

    /// Forgets the instance's last crash (the player dismissed it).
    pub fn dismiss_crash(&mut self, root: &Path) {
        hopper::crashdetect::clear(root);
        self.crashes.insert(root.to_path_buf(), None);
    }

    pub fn running(&self, root: &Path) -> Option<&Running> {
        self.running.get(root)
    }

    /// Every instance with a game running.
    pub fn running_games(&self) -> impl Iterator<Item = (&PathBuf, &Running)> {
        self.running.iter()
    }

    /// Whether the instance's last game crashed, as far as already read
    /// (no disk access, unlike [`Store::crash`]).
    pub fn crashed(&self, root: &Path) -> bool {
        self.crashes.get(root).is_some_and(|c| c.is_some())
    }

    /// What changed under the running game, one row per mod or pack, so the
    /// Restart chip says what its next start loads. Not shown just because
    /// the game runs: players know that; only once something changed. Empty
    /// while nothing did, or once the player closed it.
    pub fn changes_while_running(&self, root: &Path) -> &[hopper::restart_list::Row] {
        self.started_with.get(root).filter(|s| !s.dismissed).map_or(&[], |s| &s.rows)
    }

    /// The player closed that note: it stays closed until the content
    /// changes again.
    pub fn dismiss_changed_while_running(&mut self, root: &Path) {
        if let Some(s) = self.started_with.get_mut(root) {
            s.dismissed = true;
        }
    }

    /// Mods or configs were synced to the server while it ran: it needs a
    /// restart to load them. `started`: when it started, if known.
    pub fn note_live_sync(&mut self, server: &Path, started: String) {
        self.live_syncs.entry(server.to_path_buf()).or_insert((started, std::time::Instant::now()));
    }

    /// Synced while running and not restarted since: when it had started,
    /// and when that sync was.
    pub fn live_sync(&self, server: &Path) -> Option<(&str, std::time::Instant)> {
        self.live_syncs.get(server).map(|(s, at)| (s.as_str(), *at))
    }

    /// The server stopped or restarted: what was synced has loaded.
    pub fn clear_live_sync(&mut self, server: &Path) {
        self.live_syncs.remove(server);
    }

    /// Compares a running game's content with what it started with, into
    /// rows. Changed back (a mod turned off and on again) leaves the list;
    /// a mod added or removed while turned off changes nothing the game
    /// loads, so it isn't one. `ask_who`: the change just ended an action
    /// whose History entry is written by now, so ask who made it (the rows
    /// that changed ask too).
    pub(crate) fn note_content(&mut self, root: &Path, ask_who: bool, cx: &mut Context<Self>) {
        let now_known = self.instance(root).map(|i| hopper::restart_list::known_of(&i.addons)).unwrap_or_default();
        let Some(s) = self.started_with.get_mut(root) else { return };
        let now = hopper::disk_watch::content_stamp(root);
        let mut known = s.known.clone();
        known.extend(now_known);
        let rows = hopper::restart_list::rows(&s.stamp, &now, &known, &s.who);
        let same = rows.len() == s.rows.len() && rows.iter().zip(&s.rows).all(|(a, b)| (a.kind, &a.file, &a.from, &a.to) == (b.kind, &b.file, &b.from, &b.to));
        if rows.is_empty() != s.rows.is_empty() {
            s.dismissed = false;
        }
        let icons: Vec<String> = rows.iter().map(|r| r.icon.clone()).filter(|i| !i.is_empty()).collect();
        let (at, ask) = (s.at, !rows.is_empty() && (ask_who || !same));
        s.rows = rows;
        for icon in &icons {
            self.want_image(icon);
        }
        if ask {
            // History's folders are read off the UI thread.
            let root = root.to_path_buf();
            self.spawn(move || Msg::Actors(root.clone(), hopper::restart_list::actors_since(&root, at)));
        }
        if !same {
            cx.notify();
        }
    }

    /// History named who made the changes under a running game.
    pub(super) fn on_actors(&mut self, root: &Path, who: HashMap<String, String>, cx: &mut Context<Self>) {
        let Some(s) = self.started_with.get_mut(root) else { return };
        if s.who == who {
            return;
        }
        s.who = who;
        let mut known = s.known.clone();
        known.extend(self.instance(root).map(|i| hopper::restart_list::known_of(&i.addons)).unwrap_or_default());
        let Some(s) = self.started_with.get_mut(root) else { return };
        s.rows = hopper::restart_list::rows(&s.stamp, &hopper::disk_watch::content_stamp(root), &known, &s.who);
        cx.notify();
    }

    /// Whether a job is changing this instance.
    /// Whether a Play on this instance is still starting the game.
    pub fn is_launching(&self, root: &Path) -> bool {
        self.launching.lock().unwrap_or_else(|e| e.into_inner()).contains(root)
    }

    /// Starts a game: a quiet job (not in the task list unless it fails),
    /// with the instance marked as launching until it ends.
    fn spawn_launch(
        &self,
        root: PathBuf,
        title: String,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) {
        let job = self.jobs.start_quiet(title);
        self.launching.lock().unwrap_or_else(|e| e.into_inner()).insert(root.clone());
        let (tx, wake, launching) = (self.tx.clone(), self.wake.clone(), self.launching.clone());
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&job)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Hopper hit a bug while starting the game.")));
            job.finish(&r);
            launching.lock().unwrap_or_else(|e| e.into_inner()).remove(&root);
            if let Ok(msg) = r {
                let _ = tx.send(msg);
            }
            wake();
        });
    }

    pub(super) fn launch_defaults(&self) -> hopper::launch::Defaults {
        hopper::launch::Defaults {
            memory_mb: self.settings.default_memory_mb,
            java_args: self.settings.default_java_args.clone(),
            java_path: self.settings.default_java_path.clone(),
            gc_log: self.settings.record_sessions,
            window: self.settings.default_window,
        }
    }

    /// Records how a game that just started runs, until it exits.
    pub(super) fn record_session(&self, root: &Path, r: &Running) {
        let Some(base) = hopper::perf::sessions_dir() else { return };
        let Some(inst) = self.instances.iter().find(|i| i.root == root) else { return };
        let d = self.launch_defaults();
        let mem = hopper::memory::effective_mb(inst, d.memory_mb);
        let xms = hopper::launch::initial_memory(&inst.settings.java_args, &d.java_args, mem);
        let custom = hopper::launch::custom_args(&inst.settings.java_args, &d.java_args);
        let start = hopper::perf::recorder::Start {
            pid: r.pid,
            started: r.started,
            instance: inst.name.clone(),
            root: inst.root.clone(),
            pack: inst
                .pack
                .as_ref()
                .map(|p| format!("{} {}", p.name, p.version).trim().to_string())
                .unwrap_or_default(),
            game_version: inst.game_version.clone(),
            loader: inst.loader.clone(),
            configured_args: format!("-Xms{xms}m -Xmx{mem}m {custom}"),
            overlay: false,
        };
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        hopper::perf::recorder::record(start, base, move |s| {
            let _ = tx.send(Msg::SessionSaved(PathBuf::from(s.instance_root)));
            wake();
        });
    }

    /// Starts the instance through Hopper with the saved Microsoft sign-in,
    /// or through Mojang's launcher. `Err` explains why it could not start.
    pub fn play(&mut self, root: &Path) -> Result<(), String> {
        // Old jars a previous game held open, so the new game doesn't load
        // two versions of a mod.
        // A queued switch also changed the instance's file: launch with that.
        if hopper::locked::flush(root) > 0 {
            if let Some(new) = instances::load(root) {
                self.put_instance(new);
            }
        }
        // Only an instance: `instance()` also finds a server's mod list.
        let Some(mut full) = self.instances.iter().find(|i| i.root == root).cloned() else {
            return Err("That instance is gone.".into());
        };
        // A world the power cut damaged would be covered up by playing.
        if self.running(root).is_none() {
            hopper::worldcheck::game_not_running(root);
        }
        if hopper::worldcheck::pending(root) {
            hopper::worldcheck::check_soon(root);
            return Err("Checking the world after a power cut. Press Play again in a few seconds.".into());
        }
        if let Some(why) = hopper::worldcheck::before_start(root) {
            return Err(why);
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let defaults = self.launch_defaults();
        let mc = full.settings.use_my_options.then(|| self.settings.mc_options.clone());
        // The first start of an instance this PC gives less memory than its
        // pack wants says so, once.
        let memory_note = hopper::memory::first_start_note(&full, hopper::memory::pc_mb()).map(|n| {
            let given = hopper::memory::effective_mb(&full, defaults.memory_mb);
            (format!("{} starts with {}", full.name, hopper::memory::gb(given)), format!("{n} Change it in the instance's settings."))
        });
        if memory_note.is_some() {
            full.settings.memory_told = true;
        }
        // Group arguments this Java can't use stay out of the start only.
        let args = self.sync_launch_args(&full);
        if self.settings.launch_native {
            if !hopper::msauth::has_saved_login() {
                return Err("Sign in with Microsoft in Settings first.".into());
            }
            self.spawn_launch(root.to_path_buf(), format!("Starting {}", full.name), move |job| {
                apply_mc_options(&mut full, mc.as_ref(), defaults.window, job);
                job.detail("Signing in");
                let session = hopper::msauth::session_from_saved()?;
                let player = hopper::launch_native::Player::from_session(&session);
                let child = hopper::launch_native::launch(&started(&full, args), &dir, &defaults, &player, job)?;
                job.detail(format!("Minecraft is starting (process {})", child.id()));
                if let Some((title, body)) = memory_note {
                    job.toast_info(title, body);
                }
                full.last_played = Some(hopper::time::now_iso());
                full.save()?;
                Ok(Msg::InstanceChanged(full.root.clone()))
            });
        } else {
            self.spawn_launch(root.to_path_buf(), format!("Launching {}", full.name), move |job| {
                apply_mc_options(&mut full, mc.as_ref(), defaults.window, job);
                hopper::launch::launch(&started(&full, args), &dir, &defaults, job)?;
                if let Some((title, body)) = memory_note {
                    job.toast_info(title, body);
                }
                full.last_played = Some(hopper::time::now_iso());
                full.save()?;
                Ok(Msg::InstanceChanged(full.root.clone()))
            });
        }
        Ok(())
    }

    /// Installs the instance's loader (and, launching through Hopper, the
    /// libraries and game files) now, so Play doesn't wait on it. Called
    /// when its loader or Minecraft version changes, as CurseForge does.
    pub fn install_loader(&self, inst: hopper::instances::Instance) {
        if inst.loader.is_empty() {
            return;
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let defaults = self.launch_defaults();
        let native = self.settings.launch_native;
        let title = format!("Installing {} for {}", loader_label(&inst.loader), inst.name);
        let root = inst.root.clone();
        self.spawn_instance_job(&root, title, move |job| {
            prepare_loader(&inst, &dir, &defaults, native, job)?;
            let mut inst = inst;
            crate::store::fresh(&mut inst);
            sync_cf_loader(&mut inst, job);
            job.detail("Ready to play");
            Ok(Msg::InstanceChanged(inst.root.clone()))
        });
    }

    /// After History put an instance's Minecraft version or loader back
    /// (`was`: what it had before): installs the loader now, as a change in
    /// Settings does, and looks for pack updates for that version.
    pub fn version_went_back(&mut self, root: &Path, was: Option<(String, String)>) {
        let Some(inst) = self.instance(root) else { return };
        if was.is_none_or(|was| was == (inst.game_version.clone(), inst.loader.clone())) {
            return;
        }
        // A server on this PC got its own version back already (`queue_undo`).
        if self.server(root).is_none() {
            self.install_loader(inst.clone());
        }
        self.recheck_pack(root);
    }

    /// Reads `root`'s power-cut notice again, after something was picked.
    pub fn world_checked(&mut self, root: &Path, cx: &mut Context<Self>) {
        match hopper::worldcheck::status(root) {
            Some(s) => self.world_checks.insert(root.to_path_buf(), s),
            None => self.world_checks.remove(root),
        };
        cx.notify();
    }

    /// Ends a running game.
    pub fn stop(&self, root: &Path) {
        if let Some(r) = self.running.get(root) {
            let pid = r.pid;
            self.spawn_job("Stopping Minecraft", move |_| {
                hopper::game::stop(pid)?;
                Ok(Msg::Nothing)
            });
        }
    }
}
