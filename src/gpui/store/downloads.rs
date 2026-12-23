//! Website-only files: the download window and the Downloads watch.

use super::{Msg, Store, fresh};
use gpui_kit::*;
use hopper::instances::Instance;
use hopper::jobs::Job;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Puts the instance's website-only files in place as Hopper's download
/// window saves them (the job holds the instance, so the download watcher
/// leaves it alone), with the window's step as the job's detail. Gives up
/// on files the window failed or that never turn up. Returns the ones
/// still missing.
pub(super) fn wait_for_fetched(
    inst: &mut hopper::instances::Instance,
    fetching: &Arc<Mutex<Vec<crate::fetch_progress::FetchFile>>>,
    job: &Job,
) -> anyhow::Result<Vec<hopper::modpack::Pending>> {
    use hopper::webfetch::Step;
    let started = std::time::Instant::now();
    let still = |left: &[hopper::modpack::Pending]| {
        let f = fetching.lock().unwrap_or_else(|e| e.into_inner());
        let mine: Vec<&crate::fetch_progress::FetchFile> = f.iter().filter(|x| left.iter().any(|p| p.url == x.url)).collect();
        if let Some(v) = crate::fetch_progress::FetchView::of(mine.iter().copied()) {
            job.detail(v.detail());
            job.progress(v.done, v.total);
        }
        if mine.is_empty() {
            // The window's queue hasn't picked them up yet (or there is no
            // window and the browser has them): a short grace.
            return started.elapsed() < Duration::from_secs(15);
        }
        mine.iter().any(|x| {
            let s = x.shown_step();
            s.is_open() || s == Step::Done
        })
    };
    hopper::modpack::place_fetched(inst, &hopper::modpack::landing_dirs(), &still, job, Duration::from_secs(1))
}

impl Store {
    /// While any instance waits on files to download by hand, looks in
    /// Downloads every few seconds and puts each one in place as it lands
    /// (like Prism), then deletes it from Downloads.
    pub(super) fn download_watch(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                crate::wakes::hit(&crate::wakes::DOWNLOADS);
                let Ok(roots) = this.update(cx, |s, _| {
                    if s.pending.is_empty() {
                        // Nothing waits any more: stop (sync_timers starts
                        // it again when something does).
                        s._download_watch = None;
                        return Vec::new();
                    }
                    s.pending
                        .keys()
                        .filter(|r| s.hold_reason(r).is_none() && !s.is_busy(r))
                        .cloned()
                        .collect::<Vec<_>>()
                }) else {
                    return;
                };
                if roots.is_empty() {
                    if this.update(cx, |s, _| s._download_watch.is_none()).unwrap_or(true) {
                        return;
                    }
                    continue;
                }
                let ready = cx
                    .background_spawn(async move {
                        let dirs = hopper::modpack::landing_dirs();
                        roots
                            .into_iter()
                            .filter(|r| dirs.iter().any(|d| !hopper::modpack::ready_downloads(r, d).is_empty()))
                            .collect::<Vec<_>>()
                    })
                    .await;
                if ready.is_empty() {
                    continue;
                }
                let ok = this.update(cx, |s, _| {
                    for root in ready {
                        let Some(mut inst) = s.instance(&root).cloned() else { continue };
                        s.spawn_instance_job(&root, format!("Adding downloaded files to {}", inst.name), move |job| {
                            fresh(&mut inst);
                            let mut placed = Vec::new();
                            for d in hopper::modpack::landing_dirs() {
                                placed.extend(hopper::modpack::place_downloads(&mut inst, &d)?);
                            }
                            let left = hopper::modpack::pending_downloads(&inst).len();
                            job.detail(if left == 0 {
                                format!("Added {}. Every file is in place", placed.join(", "))
                            } else {
                                format!("Added {}. {left} still to download", placed.join(", "))
                            });
                            Ok(Msg::InstanceChanged(inst.root.clone()))
                        });
                    }
                });
                if ok.is_err() {
                    return;
                }
            }
        })
    }

    pub(super) fn read_pending(&mut self, inst: &Instance) {
        let p = hopper::modpack::pending_downloads(inst);
        if p.is_empty() {
            self.pending.remove(&inst.root);
        } else {
            self.pending.insert(inst.root.clone(), p);
        }
    }

    /// Stops waiting for an instance's files to download by hand.
    pub fn forget_pending(&mut self, root: &Path) {
        if let Some(inst) = self.instance(root).cloned() {
            let _ = hopper::modpack::clear_pending(&inst);
        }
        self.pending.remove(root);
        self.prune_fetches(root);
    }

    /// Pack files still to download by hand.
    pub fn pending(&self, root: &Path) -> &[hopper::modpack::Pending] {
        self.pending.get(root).map_or(&[], Vec::as_slice)
    }

    /// Runs the installed pack version's update again: picks up files the
    /// user downloaded by hand into Downloads.
    pub fn finish_pack(&self, root: &Path) {
        let Some(mut inst) = self.instance(root).cloned() else { return };
        let Some(pack) = inst.pack.clone() else { return };
        self.spawn_instance_job(root, format!("Finishing {}", inst.name), move |job| {
            fresh(&mut inst);
            let file = hopper::cf::file(pack.project_id, pack.file_id)?;
            hopper::modpack::update_any(&mut inst, pack.project_id, &file, None, job)?;
            let left = hopper::modpack::pending_downloads(&inst).len();
            job.detail(if left == 0 {
                "Every file is in place".to_string()
            } else {
                format!("{left} still to download")
            });
            // Website-only files: the download window gets them.
            let pages = hopper::modpack::pending_urls_at(&inst.root);
            Ok(Msg::Updated(inst.root.clone(), Vec::new(), pages, Some(pack.project_id)))
        });
    }

    /// Gets website-only files for the instance at `root` through Hopper's
    /// download window, one page after another; pages asked for while it's
    /// open go next. `by` is the project whose install asked for them, when
    /// they're not its own files. Each file's step is kept for the buttons
    /// waiting on it. Without WebView2 the pages open in the browser.
    pub fn fetch_pages(&self, root: &Path, urls: Vec<String>, by: Option<u64>) {
        use crate::fetch_progress::FetchFile;
        use hopper::webfetch::Step;
        let urls: Vec<String> = urls.into_iter().filter(|u| !u.is_empty()).collect();
        if urls.is_empty() {
            return;
        }
        {
            let pending = self.pending(root);
            let mut f = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
            for u in &urls {
                let p = pending.iter().find(|p| &p.url == u);
                // A retry takes over the file's old entry.
                let by = by.or_else(|| f.iter().find(|x| &x.url == u).and_then(|x| x.by));
                f.retain(|x| &x.url != u);
                f.push(FetchFile {
                    url: u.clone(),
                    root: root.to_path_buf(),
                    by,
                    project_id: p.map_or(0, |p| p.project_id),
                    file_id: p.map_or(0, |p| p.file_id),
                    name: p.map_or_else(|| "the file".to_string(), |p| p.name.clone()),
                    size: p.map_or(0, |p| p.size),
                    step: Step::Queued,
                    done_at: None,
                });
            }
        }
        let mut q = self.fetch_queue.lock().unwrap_or_else(|e| e.into_inner());
        for u in urls {
            if !q.1.contains(&u) {
                q.1.push(u);
            }
        }
        if q.0 || q.1.is_empty() {
            return;
        }
        q.0 = true;
        drop(q);
        let (queue, fetching, tx, wake) = (self.fetch_queue.clone(), self.fetching.clone(), self.tx.clone(), self.wake.clone());
        let (jobs, parallel) = (self.jobs.clone(), self.settings.web_downloads());
        std::thread::spawn(move || loop {
            let urls = {
                let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                if q.1.is_empty() {
                    q.0 = false;
                    return;
                }
                std::mem::take(&mut q.1)
            };
            // The download window is WebView2 (Windows); elsewhere the browser
            // downloads them and the download watcher picks them up.
            let (true, Some(dir)) = (cfg!(windows), hopper::modpack::fetch_dir()) else {
                fetching.lock().unwrap_or_else(|e| e.into_inner()).retain(|f| !urls.contains(&f.url));
                // The browser has them now; the jobs that asked are done.
                for u in &urls {
                    jobs.settle(u, true);
                }
                let _ = tx.send(Msg::OpenUrls(urls));
                wake();
                continue;
            };
            // Each step the window reports goes to the file it's about.
            let mut run = hopper::webfetch::Run::new(urls.len());
            let copy = |run: &hopper::webfetch::Run| {
                let mut f = fetching.lock().unwrap_or_else(|e| e.into_inner());
                for (u, step) in urls.iter().zip(&run.steps) {
                    if let Some(x) = f.iter_mut().find(|x| &x.url == u) {
                        if *step == Step::Done && x.done_at.is_none() {
                            x.done_at = Some(std::time::Instant::now());
                        }
                        x.step = *step;
                    }
                }
                drop(f);
                // A job that waits for a file (the install that asked for
                // it) hears when it came or won't.
                for (u, step) in urls.iter().zip(&run.steps) {
                    match step {
                        Step::Done => jobs.settle(u, true),
                        Step::Failed | Step::Closed => jobs.settle(u, false),
                        _ => {}
                    }
                }
            };
            let code = crate::fetch_progress::run_window(&dir, &urls, parallel, |e| {
                run.apply(e);
                copy(&run);
                wake();
            });
            if matches!(code, Some(0 | 1)) {
                // Pages it left unfinished didn't come.
                run.end(Step::Failed);
                copy(&run);
                // A saved file the watcher never takes turns unusable after a
                // while; look again then, even if nothing else redraws.
                if run.steps.contains(&Step::Done) {
                    let wake = wake.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(crate::fetch_progress::PLACE_WITHIN + Duration::from_secs(1));
                        wake();
                    });
                }
            } else {
                log::warn!("download window: {code:?}");
                fetching.lock().unwrap_or_else(|e| e.into_inner()).retain(|f| !urls.contains(&f.url));
                for u in &urls {
                    jobs.settle(u, false);
                }
                let _ = tx.send(Msg::OpenUrls(urls));
            }
            wake();
        });
    }

    /// The download window's progress for `project`: its own website-only
    /// file, or the ones its install asked for. Only in the instance at
    /// `root` when given (a pack's files are in the instance it made).
    pub fn fetch_view(&self, root: Option<&Path>, project: u64) -> Option<crate::fetch_progress::FetchView> {
        let f = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
        crate::fetch_progress::FetchView::of(f.iter().filter(|x| {
            root.is_none_or(|r| x.root == r) && project != 0 && (x.project_id == project || x.by == Some(project))
        }))
    }

    /// The download window's progress for every file of the instance at
    /// `root`, and each file.
    pub fn fetch_files(&self, root: &Path) -> (Option<crate::fetch_progress::FetchView>, Vec<crate::fetch_progress::FetchFile>) {
        let f = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
        let mine: Vec<_> = f.iter().filter(|x| x.root == root).cloned().collect();
        (crate::fetch_progress::FetchView::of(&mine), mine)
    }

    /// Files whose page waits for the player to tick CurseForge's "not a
    /// bot" box: (instance root, url, file name). The window sits behind
    /// Hopper, so the app says so once per file.
    /// Where the download window is on each page it has, by page (a task's
    /// list of website-only mods says which are in the window).
    pub fn fetch_steps(&self) -> HashMap<String, hopper::webfetch::Step> {
        self.fetching.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|f| (f.url.clone(), f.shown_step())).collect()
    }

    pub fn fetches_waiting_on_player(&self) -> Vec<(PathBuf, String, String)> {
        let f = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
        f.iter()
            .filter(|x| x.step == hopper::webfetch::Step::Check)
            .map(|x| (x.root.clone(), x.url.clone(), x.name.clone()))
            .collect()
    }

    /// The player gets these files from their pages in the browser: the
    /// pages open and the buttons go back to waiting for Downloads.
    pub fn fetch_by_hand(&mut self, root: &Path, urls: &[String], cx: &mut Context<Self>) {
        for u in urls {
            cx.open_url(u);
        }
        self.fetching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|f| !(f.root == root && urls.contains(&f.url)));
        cx.notify();
    }

    /// Lets go of finished or failed files the instance no longer waits
    /// for (they're in place, or the player dismissed them).
    pub(super) fn prune_fetches(&mut self, root: &Path) {
        let still: Vec<String> = self.pending(root).iter().map(|p| p.url.clone()).collect();
        self.fetching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|f| f.root != root || f.step.is_open() || still.contains(&f.url));
    }
}
