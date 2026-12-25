//! Running work on threads: jobs, per-instance lanes and reloads after them.

use super::{Msg, MsgTx, Store, server_mods};
use gpui_kit::*;
use hopper::instances::{self, Instance};
use hopper::jobs::{Job, Jobs};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

thread_local! {
    /// Set on a job's thread when the job waited for another one on the
    /// same instance (see [`fresh`]).
    static WAITED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a [`Store::queue_work`] job handed back, once its thread let go of
/// it: `None` when it ended without running (cancelled while it waited).
pub async fn work_done<T>(exec: gpui::BackgroundExecutor, slot: Arc<std::sync::Mutex<Option<T>>>) -> Option<T> {
    // The job holds the other handle until its work ran or was dropped.
    // Looked at often: a removal's toast says "Removing…" till then.
    while Arc::strong_count(&slot) > 1 {
        exec.timer(Duration::from_millis(30)).await;
    }
    slot.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Tells the store about a job that ended without its own message: cancelled
/// while it waited its turn (its work never ran), or stopped by a bug. Made
/// before the job is spawned and moved into its work, for a job whose start
/// marks something the message clears.
pub(super) struct IfStopped(Option<(MsgTx, Msg)>);

impl IfStopped {
    pub(super) fn new(tx: MsgTx, msg: Msg) -> Self {
        Self(Some((tx, msg)))
    }

    /// The work got to its end: its own message goes out instead.
    pub(super) fn ended(mut self) {
        self.0 = None;
    }
}

impl Drop for IfStopped {
    fn drop(&mut self) {
        if let Some((tx, msg)) = self.0.take() {
            let _ = tx.send(msg);
        }
    }
}

/// A job's copy of its instance, read again from disk when the job waited
/// its turn behind another: it was taken when the job was asked for, and
/// the job before it has changed the instance since.
pub fn fresh(inst: &mut Instance) {
    if WAITED.with(|w| w.get()) {
        hopper::instances::reload(inst);
    }
}

/// Instances read in a job's thread, by folder ([`preload`]).
#[derive(Clone, Default)]
pub(super) struct Preloaded(Arc<Mutex<HashMap<PathBuf, Preload>>>);

struct Preload {
    /// The instance's files as they were when it was read.
    stamp: DiskStamp,
    inst: Instance,
    /// Reloads on their way that may take it (two jobs can end at once).
    waiting: usize,
}

pub(super) type DiskStamp = Vec<Option<(std::time::SystemTime, u64)>>;

impl Preloaded {
    fn put(&self, root: &Path, stamp: DiskStamp, inst: Instance) {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let waiting = m.get(root).map_or(0, |p| p.waiting) + 1;
        m.insert(root.to_path_buf(), Preload { stamp, inst, waiting });
    }

    /// The instance as read for a reload, while its files are still as they
    /// were then.
    pub(super) fn take(&self, root: &Path) -> Option<Instance> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let p = m.get_mut(root)?;
        p.waiting = p.waiting.saturating_sub(1);
        let same = p.stamp == disk_stamp(root);
        if same && p.waiting > 0 {
            return Some(p.inst.clone());
        }
        m.remove(root).map(|p| p.inst).filter(|_| same)
    }
}

/// The website pages a job's result still waits for.
fn website_pages(msg: &mut Msg) -> Option<&mut Vec<String>> {
    match msg {
        Msg::Updated(_, _, pages, _) => Some(pages),
        Msg::Added(inner, _) => website_pages(inner),
        _ => None,
    }
}

/// The folder a job's result has the store read again.
fn reloads(msg: &Msg) -> Option<&Path> {
    match msg {
        Msg::InstanceChanged(r) | Msg::Updated(r, ..) | Msg::Reidentified(r) | Msg::Reverted(r, _) => Some(r),
        Msg::Added(inner, _) => reloads(inner),
        _ => None,
    }
}

/// Reads the instance a job changed in the job's thread, so the UI thread
/// takes it as it is rather than reading it (a big pack's file runs to
/// megabytes). Not a Hopper Server's: the store fetches those.
fn preload(preloaded: &Preloaded, root: &Path) {
    if !root.is_dir() || server_mods::remote(root).is_some() {
        return;
    }
    // Plain `load`: the UI thread knows whether it's one of Hopper's own
    // and gives it an id then.
    if let Some(inst) = instances::load(root) {
        let stamp = disk_stamp(root);
        preloaded.put(root, stamp, inst);
    }
}

/// What a change to the files [`instances::load`] reads shows in: the
/// instance's own file, CurseForge's and the pack's, and its folders.
pub(super) fn disk_stamp(root: &Path) -> DiskStamp {
    ["", instances::HOPPER_FILE, "minecraftinstance.json", "manifest.json", "mods", "resourcepacks", "shaderpacks"]
        .iter()
        .map(|p| std::fs::metadata(root.join(p)).ok().and_then(|m| Some((m.modified().ok()?, m.len()))))
        .collect()
}

/// Notified as running jobs' detail and progress move (see `Store::job_ticks`).
pub struct JobTicks;

impl Store {
    /// What keeps Hopper from restarting by itself now: running tasks.
    /// `None` when it's idle.
    pub fn busy_reason(&self) -> Option<String> {
        let tasks = self.jobs.snapshot().iter().filter(|j| !j.done).count();
        if tasks > 0 {
            return Some(format!("{tasks} task{} running", if tasks == 1 { "" } else { "s" }));
        }
        // Games and servers hosted here aren't in this list: they run on
        // their own and a restarted Hopper finds them again.
        None
    }

    pub fn jobs(&self) -> &Jobs {
        &self.jobs
    }

    /// See [`Store::job_ticks`](Self#structfield.job_ticks): observe it to
    /// follow running jobs' progress.
    pub fn job_ticks(&self) -> &Entity<JobTicks> {
        &self.job_ticks
    }

    /// Runs `work` on a thread and handles the message it returns.
    pub fn spawn(&self, work: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, wake, preloaded) = (self.tx.clone(), self.wake.clone(), self.preloaded.clone());
        std::thread::spawn(move || {
            let msg = work();
            if let Some(root) = reloads(&msg) {
                preload(&preloaded, root);
            }
            let _ = tx.send(msg);
            wake();
        });
    }

    /// Runs `work` with a progress job, then handles the message it returns.
    pub fn spawn_job(
        &self,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) {
        let _ = self.run_job(None, title.into(), false, work);
    }

    /// Reads an instance again after a change made outside a job (History's
    /// Undo).
    pub fn reload_instance(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.handle(Msg::InstanceChanged(root.to_path_buf()), cx);
        cx.notify();
    }

    /// [`spawn_job`] for work that changes an instance: it counts as busy
    /// until the job ends, so the UI holds off other changes to it.
    pub fn spawn_instance_job(
        &self,
        root: &Path,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) {
        let _ = self.run_job(Some(root.to_path_buf()), title.into(), false, work);
    }

    /// [`spawn_instance_job`] kept off the task list unless it fails or
    /// shows itself (`Job::show`).
    pub fn spawn_instance_job_quiet(
        &self,
        root: &Path,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) -> u64 {
        self.run_job(Some(root.to_path_buf()), title.into(), true, work)
    }

    /// [`spawn_job`], returning the job's id (to follow its progress).
    pub fn spawn_job_id(
        &self,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) -> u64 {
        self.run_job(None, title.into(), false, work)
    }

    /// [`spawn_instance_job`], returning the job's id.
    pub fn spawn_instance_job_id(
        &self,
        root: &Path,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) -> u64 {
        self.run_job(Some(root.to_path_buf()), title.into(), false, work)
    }

    /// A progress job the caller runs and finishes itself (shows in Tasks).
    pub fn start_job(&self, title: impl Into<String>) -> Job {
        self.jobs.start(title)
    }

    /// [`Self::start_job`] kept off the task list unless it fails.
    pub fn start_quiet_job(&self, title: impl Into<String>) -> Job {
        self.jobs.start_quiet(title)
    }

    /// A job's progress (0..=1, when known) and whether it ended (and how).
    pub fn job_state(&self, id: u64) -> Option<hopper::jobs::JobState> {
        self.jobs.get(id)
    }

    fn run_job(
        &self,
        root: Option<PathBuf>,
        title: String,
        quiet: bool,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) -> u64 {
        let job = if quiet { self.jobs.start_quiet(title.clone()) } else { self.jobs.start(title.clone()) };
        let id = job.id();
        crate::hero_drift::job_started();
        // Another job is changing this instance: this one waits its turn
        // (in the task list, where it can be cancelled), in order.
        let queued = root.as_ref().and_then(|r| self.lanes.join(r, id, &title));
        if let Some(ahead) = &queued {
            job.queued(true);
            job.detail(hopper::lanes::waiting_text(ahead));
            job.show();
        }
        let (tx, wake, lanes, preloaded) = (self.tx.clone(), self.wake.clone(), self.lanes.clone(), self.preloaded.clone());
        let fetching = self.fetching.clone();
        std::thread::spawn(move || {
            if queued.is_some()
                && let Some(r) = &root
            {
                let w = wake.clone();
                let turn = lanes.wait_turn(r, id, || job.is_cancelled(), |ahead| {
                    job.detail(hopper::lanes::waiting_text(ahead));
                    w();
                });
                if !turn {
                    // Lets go of what was set for it when it was asked for
                    // (see `IfStopped`), before the screens look again.
                    drop(work);
                    job.finish::<()>(&Err(anyhow::anyhow!("Cancelled")));
                    crate::hero_drift::job_ended();
                    wake();
                    return;
                }
                job.queued(false);
                job.detail(String::new());
                WAITED.with(|w| w.set(true));
            }
            // A bug in the work must still end the job, not leave it spinning.
            let mut r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&job)))
                .unwrap_or_else(|p| {
                    let why = p
                        .downcast_ref::<&str>()
                        .map(|s| s.to_string())
                        .or_else(|| p.downcast_ref::<String>().cloned())
                        .unwrap_or_default();
                    Err(anyhow::anyhow!("Hopper hit a bug and stopped this task. {why}"))
                });
            // Website-only files go to the download window after this: the
            // install or update isn't done until they're in.
            if let Some(pages) = r.as_mut().ok().and_then(website_pages) {
                let all: Vec<String> = pages.iter().filter(|u| !u.is_empty()).cloned().collect();
                job.wait_for(&all);
                // The ones the window got while the task ran aren't sent twice.
                pages.retain(|u| !job.web_sent(u));
            }
            // While this job still holds the instance's lane.
            if let Ok(msg) = &r
                && let Some(root) = reloads(msg)
            {
                preload(&preloaded, root);
            }
            job.finish(&r);
            crate::hero_drift::job_ended();
            // Fine or failed, the next job in line may start.
            if let Some(r) = &root {
                lanes.leave(r, id);
                // Files the window saved while this task held the instance
                // weren't put in place; they have their time now.
                let now = std::time::Instant::now();
                for x in fetching.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().filter(|x| &x.root == r && x.done_at.is_some()) {
                    x.done_at = Some(now);
                }
            }
            if let Ok(msg) = r {
                let _ = tx.send(msg);
            }
            wake();
        });
        id
    }

    /// Whether a job is changing this instance or waits to.
    pub fn is_busy(&self, root: &Path) -> bool {
        self.lanes.busy(root)
    }

    /// How the task running on `root` is doing, "Downloading 42% · 60/143",
    /// while it counts files.
    pub fn counting(&self, root: &Path) -> Option<String> {
        let j = self.job_state(*self.lanes.line(root).first()?).filter(|j| !j.done)?;
        j.count()?;
        Some(crate::widgets::job_label(&j.busy_detail(), j.progress))
    }

    /// Why the instance can't be changed right now, if it can't. Another
    /// job on it is no reason: the change waits its turn behind it.
    pub fn hold_reason(&self, root: &Path) -> Option<&'static str> {
        self.running(root).is_some().then_some("Close the game first")
    }

    /// Runs `work` as a quiet instance job (in the task list only while it
    /// waits for another job on the instance, or when it fails) and hands
    /// back what it returned, for a view to pick up with [`work_done`].
    pub fn queue_work<T: Send + 'static>(
        &self,
        root: &Path,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> T + Send + 'static,
    ) -> Arc<std::sync::Mutex<Option<T>>> {
        let slot = Arc::new(std::sync::Mutex::new(None));
        let (out, preloaded, at) = (slot.clone(), self.preloaded.clone(), root.to_path_buf());
        self.run_job(Some(root.to_path_buf()), title.into(), true, move |job| {
            let v = work(job);
            // Its caller reads the instance again once it has the result.
            preload(&preloaded, &at);
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
            Ok(Msg::Nothing)
        });
        slot
    }
}

#[cfg(test)]
mod if_stopped_tests {
    use super::{IfStopped, Msg, MsgTx};

    #[test]
    fn only_a_job_that_never_got_to_its_end_sends_it() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = MsgTx::new(tx, async_channel::unbounded().0);
        let stopped = IfStopped::new(tx.clone(), Msg::Nothing);
        let work = move || stopped.ended();
        // Cancelled while it waited: the work is dropped unrun.
        drop(work);
        assert!(matches!(rx.try_recv(), Ok(Msg::Nothing)));
        let stopped = IfStopped::new(tx, Msg::Nothing);
        let work = move || stopped.ended();
        work();
        assert!(rx.try_recv().is_err());
    }
}

#[cfg(test)]
mod preload_tests {
    use super::{Msg, preload, reloads, website_pages};
    use std::path::Path;

    #[test]
    fn a_preload_counts_only_while_the_instance_is_as_read() {
        let root = std::env::temp_dir().join(format!("hopper-preload-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let mut inst = hopper::instances::Instance { name: "Test".into(), root: root.clone(), loader: "neoforge".into(), ..Default::default() };
        inst.save().unwrap();
        let msg = Msg::Added(Box::new(Msg::Updated(root.clone(), Vec::new(), Vec::new(), None)), None);
        assert_eq!(reloads(&msg), Some(root.as_path()));
        // An install the player started waits for its website files too.
        let mut added = Msg::Added(Box::new(Msg::Updated(root.clone(), Vec::new(), vec!["page".into()], None)), None);
        assert_eq!(website_pages(&mut added).map(|p| p.len()), Some(1));
        assert_eq!(reloads(&Msg::Reverted(root.clone(), Default::default())), Some(root.as_path()));
        assert_eq!(reloads(&Msg::OpenUrls(Vec::new())), None::<&Path>);
        let preloaded = super::Preloaded::default();
        // Two jobs ended at once: each reload takes it, then it's gone.
        preload(&preloaded, &root);
        preload(&preloaded, &root);
        assert_eq!(preloaded.take(&root).unwrap().name, "Test");
        assert!(preloaded.take(&root).is_some());
        assert!(preloaded.take(&root).is_none());
        // A jar dropped in, or the instance saved again: read it anew.
        preload(&preloaded, &root);
        std::fs::write(root.join("mods").join("a.jar"), b"x").unwrap();
        assert!(preloaded.take(&root).is_none());
        preload(&preloaded, &root);
        inst.loader = "fabric".into();
        inst.save().unwrap();
        assert!(preloaded.take(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
