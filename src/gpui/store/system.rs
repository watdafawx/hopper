//! Hopper itself and this PC: self-update, peers, Java, translations, opening folders.

use super::{Msg, Store, StoreEvent, SelfUpdate, SELF_UPDATE_EVERY};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub fn open_path(path: &Path) {
    // A server on a Hopper Server: open the spot in the panel's web UI.
    if let Some(url) = hopper::hopperd::web_url(path) {
        open_with_system(std::ffi::OsStr::new(&url));
        return;
    }
    open_with_system(clean_path(path).as_os_str());
}

/// Opens a folder, making it first when it isn't there yet (a Paxi folder
/// the mod hasn't created), so the button never lands somewhere else.
pub fn open_folder(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    open_path(dir);
}

/// The path with one kind of separator. Joining "config/paxi/resourcepacks"
/// onto an instance folder leaves both, and Explorer answers a mixed path by
/// opening Documents instead.
fn clean_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Opens a folder, file or URL in the app the system picks for it.
fn open_with_system(target: &std::ffi::OsStr) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(target).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(target).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(target).spawn();
}

/// Explorer's `/select,"<path>"` argument. The quotes go around the path only:
/// when Rust quotes a whole argument that has spaces it produces
/// `"/select,C:\a b\c.jar"`, which Explorer can't read, so it opens Documents.
/// Also drops a `\\?\` prefix, which Explorer's `/select` doesn't accept.
#[cfg_attr(not(windows), allow(dead_code))]
fn select_arg(path: &Path) -> String {
    let p = clean_path(path).to_string_lossy().replace('/', "\\");
    let p = p.strip_prefix(r"\\?\").unwrap_or(&p);
    format!("/select,\"{p}\"")
}

/// Opens the folder holding `path` with `path` selected ("Show in folder").
pub fn reveal_path(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer").raw_arg(select_arg(path)).spawn();
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    // xdg-open can't select a file, so open the folder it's in.
    #[cfg(not(any(windows, target_os = "macos")))]
    if let Some(dir) = path.parent() {
        open_with_system(dir.as_os_str());
    }
}

/// Notified when a translation finishes (see `Store::tr_tick`).
pub struct TrTick;

impl Store {
    /// Looks for a newer Hopper every [`SELF_UPDATE_EVERY`] while Hopper
    /// stays open, so a release cut mid-session shows up in the title bar.
    /// `HOPPER_SELF_UPDATE_EVERY` (seconds) overrides the interval and also
    /// turns it on in debug builds, for testing.
    pub(super) fn self_update_watch(cx: &mut Context<Self>) -> Option<Task<()>> {
        let every = std::env::var("HOPPER_SELF_UPDATE_EVERY")
            .ok()
            .and_then(|v| v.parse().ok())
            .map(Duration::from_secs);
        if every.is_none() && cfg!(debug_assertions) {
            return None;
        }
        let every = every.unwrap_or(SELF_UPDATE_EVERY);
        Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(every).await;
                if this.update(cx, |s, _| s.recheck_self_update()).is_err() {
                    return;
                }
            }
        }))
    }

    pub fn javas(&self) -> Option<&[hopper::java::JavaInstall]> {
        self.javas.as_deref()
    }

    /// Looks for Java installs once.
    pub fn want_javas(&mut self) {
        if std::mem::replace(&mut self.javas_asked, true) {
            return;
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        self.spawn(move || Msg::Javas(hopper::java::detect(&dir)));
    }

    pub fn peer_hub(&self) -> Option<std::sync::Arc<hopper::peer::Hub>> {
        self.peer_hub.clone()
    }

    pub fn peer_error(&self) -> Option<String> {
        self.peer_error.clone()
    }

    pub fn set_peer_sync(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|st| st.peer_sync = on, cx);
        if on {
            self.start_peers();
            self.start_mailbox(cx);
        } else {
            if let Some(h) = self.peer_hub.take() {
                h.stop();
            }
            self.stop_mailbox();
        }
        cx.notify();
    }

    pub(super) fn start_peers(&mut self) {
        if self.peer_hub.is_some() {
            return;
        }
        match hopper::peer::Hub::start(self.wake.clone()) {
            Ok(h) => {
                self.peer_hub = Some(h);
                self.peer_error = None;
                self.shared_sig = 0;
            }
            Err(e) => self.peer_error = Some(format!("{e:#}")),
        }
    }

    /// Keeps the hub's instance list current and surfaces pair requests.
    pub(super) fn peer_tick(&mut self, cx: &mut Context<Self>) {
        self.follow_tick(cx);
        let Some(hub) = self.peer_hub.clone() else { return };
        let sig = self.instances.iter().fold(self.instances.len() as u64, |a, i| {
            a.wrapping_mul(31)
                .wrapping_add(i.addons.len() as u64 + i.name.len() as u64)
        });
        if sig != self.shared_sig {
            self.shared_sig = sig;
            let list = self.instances.iter().map(hopper::peer::SharedInst::of).collect();
            let names = self
                .instances
                .iter()
                .map(|i| {
                    let m = i
                        .addons
                        .iter()
                        .map(|a| (a.file_name.to_lowercase(), a.name.clone()))
                        .collect();
                    (hopper::peer::SharedInst::of(i).key, m)
                })
                .collect();
            hub.set_shared(list, names);
        }
        match hub.pending() {
            Some(req) if self.asked.as_deref() != Some(req.code.as_str()) => {
                self.asked = Some(req.code.clone());
                self.pair_asked = true;
                cx.emit(StoreEvent::PairRequest(req));
            }
            None => self.asked = None,
            _ => {}
        }
    }

    pub fn self_update(&self) -> Option<&SelfUpdate> {
        self.self_update.as_ref()
    }

    /// Looks for a newer Hopper in the update repository.
    pub fn check_self_update(&mut self) {
        let repo = self.update_repo();
        self.self_update = Some(SelfUpdate::Checking);
        self.spawn(move || {
            Msg::SelfUpdate(match hopper::selfupdate::check(&repo) {
                Ok(Some(r)) => SelfUpdate::Available(r),
                Ok(None) => SelfUpdate::UpToDate,
                Err(e) => SelfUpdate::Failed(format!("{e:#}")),
            })
        });
    }

    /// The quiet background check: skipped while a check or install is
    /// under way; a found update is checked again, so a release cut since
    /// replaces it. A failure (offline, rate limit) leaves the last state
    /// alone rather than showing an error.
    fn recheck_self_update(&mut self) {
        if matches!(
            self.self_update,
            Some(SelfUpdate::Checking | SelfUpdate::Installing(_) | SelfUpdate::Ready(_))
        ) {
            return;
        }
        let repo = self.update_repo();
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let found = match hopper::selfupdate::check(&repo) {
                Ok(Some(r)) => SelfUpdate::Available(r),
                Ok(None) => SelfUpdate::UpToDate,
                Err(_) => return,
            };
            let _ = tx.send(Msg::SelfUpdateRecheck(found));
            wake();
        });
    }

    pub fn update_repo(&self) -> String {
        Some(self.settings.update_repo.trim().to_string())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| hopper::settings::DEFAULT_UPDATE_REPO.to_string())
    }

    /// Downloads and installs the available update.
    pub fn install_self_update(&mut self) {
        let Some(SelfUpdate::Available(r)) = self.self_update.clone() else {
            return;
        };
        self.self_update = Some(SelfUpdate::Installing(r.version.clone()));
        let tx = self.tx.clone();
        let repo = self.update_repo();
        self.spawn_job(format!("Updating Hopper to {}", r.version), move |job| {
            // Straight to the newest release, even one cut after the
            // update was found, rather than one version at a time.
            let r = match hopper::selfupdate::check(&repo) {
                Ok(Some(latest)) if hopper::selfupdate::is_newer(&latest.version, &r.version) => latest,
                _ => r,
            };
            match hopper::selfupdate::install(&r, job) {
                Ok(_) => Ok(Msg::SelfUpdate(SelfUpdate::Ready(r.version.clone()))),
                Err(e) => {
                    let _ = tx.send(Msg::SelfUpdate(SelfUpdate::Failed(format!("{e:#}"))));
                    Err(e)
                }
            }
        });
    }

    /// What a fresh read of every release says about updates: the newest,
    /// if newer than this build, is on offer; otherwise this is up to date.
    /// Leaves an install under way (or done) alone.
    pub fn saw_releases(&mut self, newest: Option<&hopper::selfupdate::Release>) {
        if matches!(self.self_update, Some(SelfUpdate::Installing(_) | SelfUpdate::Ready(_))) {
            return;
        }
        self.self_update = Some(match newest {
            Some(r) if hopper::selfupdate::is_newer(&r.version, hopper::selfupdate::CURRENT) => {
                SelfUpdate::Available(r.clone())
            }
            _ => SelfUpdate::UpToDate,
        });
    }

    /// Installs one chosen release, older or newer: it runs from the next
    /// start, like an update.
    pub fn install_hopper_version(&mut self, r: hopper::selfupdate::Release) {
        if matches!(self.self_update, Some(SelfUpdate::Installing(_))) {
            return;
        }
        self.self_update = Some(SelfUpdate::Installing(r.version.clone()));
        let tx = self.tx.clone();
        let verb = if hopper::selfupdate::is_newer(&r.version, hopper::selfupdate::CURRENT) {
            "Updating"
        } else {
            "Rolling back"
        };
        self.spawn_job(format!("{verb} Hopper to {}", r.version), move |job| {
            match hopper::selfupdate::install(&r, job) {
                Ok(_) => Ok(Msg::SelfUpdate(SelfUpdate::Ready(r.version.clone()))),
                Err(e) => {
                    let _ = tx.send(Msg::SelfUpdate(SelfUpdate::Failed(format!("{e:#}"))));
                    Err(e)
                }
            }
        });
    }

    /// Downloads Java `major` (Temurin) into Hopper's runtimes, then looks
    /// for Java again.
    pub fn download_java(&mut self, major: u32) {
        if self.java_download(&format!("java-{major}")).is_some() {
            return;
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let id = self.spawn_job_id(format!("Downloading Java {major}"), move |job| {
            hopper::javadl::install_temurin(major, hopper::javadl::Package::Jre, job)?;
            Ok(Msg::Javas(hopper::java::detect(&dir)))
        });
        self.java_jobs.insert(format!("java-{major}"), id);
    }

    pub fn translations(&self) -> &crate::translation::Translations {
        &self.translations
    }

    pub fn tr_tick(&self) -> &Entity<TrTick> {
        &self.tr_tick
    }

    /// The download of `lang`'s model, while it runs or after it failed.
    pub fn tr_download(&self, lang: &hopper::translate::Lang) -> Option<hopper::jobs::JobState> {
        self.job_state(*self.translations.jobs.get(lang.code)?)
            .filter(|j| !j.done || j.error.is_some())
    }

    /// Translates `texts` from `lang`, downloading its model first when
    /// needed (the user asked, with the size in front of them).
    pub fn tr_start(&mut self, texts: Vec<String>, lang: &'static hopper::translate::Lang, cx: &mut Context<Self>) {
        self.translations.jobs.remove(lang.code);
        if hopper::translate::installed(lang) {
            self.translations.request(texts, lang);
        } else {
            self.translations.after.insert(lang.code, texts);
            let notify = self.translations.notifier();
            let id = self.spawn_job_id(format!("Downloading the {} translation model", lang.name), move |job| {
                job.detail(format!("{} MB, once. Translation runs on this PC.", lang.download >> 20));
                // The bar shows the percentage: redraw it at each new one.
                let mut shown = u64::MAX;
                hopper::translate::download(lang, Some(job), |done, total| {
                    job.progress((done >> 10) as usize, (total >> 10).max(1) as usize);
                    let pct = done * 100 / total.max(1);
                    if pct != shown {
                        shown = pct;
                        notify();
                    }
                })?;
                Ok(Msg::TrDownloaded(lang.code))
            });
            self.translations.jobs.insert(lang.code, id);
        }
        cx.notify();
    }

    /// Deletes `lang`'s model and what was translated with it.
    pub fn tr_remove(&mut self, lang: &'static hopper::translate::Lang, cx: &mut Context<Self>) {
        if let Err(e) = hopper::translate::remove(lang) {
            log::warn!("removing the {} model: {e:#}", lang.name);
        }
        self.translations.forget_all();
        self.update_settings(|st| st.translate_always.retain(|c| c != lang.code), cx);
    }

    /// A Java download running now ("java-21", "graalvm-25"): its job.
    pub fn java_download(&self, key: &str) -> Option<hopper::jobs::JobState> {
        self.job_state(*self.java_jobs.get(key)?).filter(|j| !j.done)
    }

    /// Downloads Oracle GraalVM `major` (21 or 25) into Hopper's runtimes.
    pub fn download_graalvm(&mut self, major: u32) {
        if self.java_download(&format!("graalvm-{major}")).is_some() {
            return;
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let id = self.spawn_job_id(format!("Downloading GraalVM {major}"), move |job| {
            hopper::javadl::install_graalvm(major, job)?;
            Ok(Msg::Javas(hopper::java::detect(&dir)))
        });
        self.java_jobs.insert(format!("graalvm-{major}"), id);
    }
}

#[cfg(test)]
mod select_arg_tests {
    use super::select_arg;
    use std::path::Path;

    #[test]
    fn quotes_only_the_path_and_cleans_it() {
        let a = select_arg(Path::new(r"G:\Games\TNP Limitless 8\mods/Ars Nouveau, 1.jar"));
        assert_eq!(a, r#"/select,"G:\Games\TNP Limitless 8\mods\Ars Nouveau, 1.jar""#);
        let b = select_arg(Path::new(r"\\?\G:\x y\a.jar"));
        assert_eq!(b, r#"/select,"G:\x y\a.jar""#);
    }
}
