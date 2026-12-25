//! Background work with progress the UI can show.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct JobState {
    pub id: u64,
    pub title: String,
    pub detail: String,
    /// 0..=1, or `None` while the total is unknown.
    pub progress: Option<f32>,
    pub done: bool,
    pub error: Option<String>,
    /// Lines the user should act on (e.g. files to download by hand).
    pub notes: Vec<String>,
    /// Worth a Windows notification when it finishes fine (a modpack
    /// download); failures always get one.
    pub announce: bool,
    /// Kept out of the task list (a game launch): it only shows up if it
    /// fails, so the error isn't lost.
    pub quiet: bool,
    /// Files it still waits for after its own work ended (website-only
    /// downloads that Hopper's download window gets, keyed by page): it
    /// counts as finished only once they're in. See [`Job::wait_for`].
    pub waits: Vec<String>,
    /// How many it waited for in all, and how many of those didn't come.
    pub waited: usize,
    pub waits_failed: usize,
    /// Its work ended fine while [`JobState::waits`] remained.
    held: bool,
    /// A modpack being installed (false) or updated (true), by name, for
    /// what Discord shows (see [`Job::presence`]).
    pub presence: Option<(String, bool)>,
    /// Stopped because the user cancelled it: `error` is just "Cancelled",
    /// and lists show it as a quiet grey line, not a failure.
    pub cancelled: bool,
    /// Waiting its turn behind another job on the same instance (see
    /// [`crate::lanes`]); its detail says which.
    pub queued: bool,
    /// What a running job is on right now, shown on a line of its own
    /// under the detail: a mod by name (with its icon) and how far it is.
    pub item: Option<JobItem>,
    /// Shown in the app when it ends, whether or not the app is in front
    /// (see [`Job::toast`]).
    pub toast: Option<Toast>,
    /// How far a job with many files is in all: "37 / 214 mods". Once set,
    /// `progress` is this, and per-file progress goes to `file_progress`.
    pub overall: Option<Overall>,
    /// The file it is on now, 0..=1 (a job without `overall` shows that
    /// file as its one bar, so this stays `None` there).
    pub file_progress: Option<f32>,
    /// Files only the CurseForge website gives, in the order they came up
    /// (see [`Job::web_file`]).
    pub web: Vec<WebFile>,
}

/// What a job counts: mods, or files of other kinds too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Unit {
    #[default]
    Mods,
    Files,
    /// A sync's changes: some add a mod, some turn one off or take it out.
    Changes,
}

impl Unit {
    /// Counting both: two different kinds make the count "files".
    fn with(self, other: Unit) -> Unit {
        if self == other { self } else { Unit::Files }
    }
}

/// How far a job with many files is. Files count when they are in place
/// (or need nothing), fail, or wait for the player; the bar counts all
/// three, so a file the player must fetch never makes it look stuck.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overall {
    pub total: usize,
    /// In place, or needing nothing.
    pub done: usize,
    pub failed: usize,
    /// Handed to the player (website-only files, see [`WebFile`]).
    pub waiting: usize,
    pub unit: Unit,
    /// Bytes of the files whose size is known; 0 when it isn't.
    pub bytes_total: u64,
    pub bytes_done: u64,
}

impl Overall {
    /// Files with an outcome, never more than the total.
    pub fn handled(&self) -> usize {
        (self.done + self.failed + self.waiting).min(self.total)
    }

    /// 0..=1 for the bar; `None` while the total is unknown.
    pub fn fraction(&self) -> Option<f32> {
        (self.total > 0).then(|| self.handled() as f32 / self.total as f32)
    }

    /// "mods" or "files".
    pub fn noun(&self) -> &'static str {
        match self.unit {
            Unit::Mods => "mods",
            Unit::Files => "files",
            Unit::Changes => "changes",
        }
    }

    /// "37 / 214 mods". Counts what is in place (not what waits or failed).
    pub fn line(&self) -> String {
        format!("{} / {} {}", self.done.min(self.total), self.total, self.noun())
    }

    /// What the count leaves out: "2 failed", "3 waiting for you".
    pub fn extras(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.failed > 0 {
            v.push(format!("{} failed", self.failed));
        }
        if self.waiting > 0 {
            v.push(format!("{} waiting for you", self.waiting));
        }
        v
    }

    /// "412 MB of 1.1 GB" once sizes are known.
    pub fn bytes_line(&self) -> Option<String> {
        (self.bytes_total > 0).then(|| format!("{} of {}", crate::instance_ops::human_bytes(self.bytes_done.min(self.bytes_total)), crate::instance_ops::human_bytes(self.bytes_total)))
    }
}

/// A file only the CurseForge website gives: the author allows no other
/// download. Hopper's download window gets it, or the player does.
#[derive(Clone, Debug, PartialEq)]
pub struct WebFile {
    /// The mod's name.
    pub name: String,
    /// Its page on CurseForge.
    pub url: String,
    /// Its CurseForge project, to open it beside the card; 0 when unknown.
    pub project: u64,
    /// Its icon's address ("" when unknown).
    pub icon: String,
    /// The instance it goes into.
    pub root: std::path::PathBuf,
    pub state: WebState,
    /// Already handed to the download window (so the end of the job doesn't
    /// hand it over a second time).
    pub sent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebState {
    Waiting,
    Done,
    Failed,
}

impl JobState {
    /// The count to show on the card: only a job with two or more files
    /// has one ("1 / 1" never shows).
    pub fn count(&self) -> Option<&Overall> {
        self.overall.as_ref().filter(|o| o.total >= 2)
    }

    /// The detail for a button that has room for little: a counting task
    /// says "Downloading (37/214)" (its own detail is the file it's on),
    /// which the button's label turns into "Downloading 17% · 37/214".
    pub fn busy_detail(&self) -> String {
        // Waiting for the website: the count stands still meanwhile.
        if self.detail.contains("from the CurseForge website") {
            return self.detail.clone();
        }
        // Once the last file is here it's on to something else.
        match self.count().filter(|o| !self.done && (o.done < o.total || self.detail.starts_with("Downloading"))) {
            Some(o) => format!("{} ({}/{})", if o.unit == Unit::Changes { "Applying" } else { "Downloading" }, o.done.min(o.total), o.total),
            None => self.detail.clone(),
        }
    }

    /// Website-only files still to get.
    pub fn web_waiting(&self) -> usize {
        self.web.iter().filter(|w| w.state == WebState::Waiting).count()
    }

    /// The pages of the website-only files still to get.
    pub fn web_pages(&self) -> Vec<String> {
        self.web.iter().filter(|w| w.state == WebState::Waiting).map(|w| w.url.clone()).collect()
    }

    /// The one line for all website-only files: "5 mods need the CurseForge
    /// website", or, once the window gave up on some, "2 mods didn't come
    /// from the CurseForge website". `None` when none is left to deal with.
    pub fn web_title(&self) -> Option<String> {
        let noun = |n: usize| match (self.overall.as_ref().map(|o| o.unit), n) {
            (Some(Unit::Files), 1) => "file".to_string(),
            (Some(Unit::Files), _) => "files".to_string(),
            (_, 1) => "mod".to_string(),
            _ => "mods".to_string(),
        };
        let (waiting, failed) = (self.web_waiting(), self.web.iter().filter(|w| w.state == WebState::Failed).count());
        match (waiting, failed) {
            (0, 0) => None,
            (0, f) => Some(format!("{f} {} didn't come from the CurseForge website", noun(f))),
            (1, _) => Some(format!("1 {} needs the CurseForge website", noun(1))),
            (n, _) => Some(format!("{n} {} need the CurseForge website", noun(n))),
        }
    }

    /// What a finished count adds under the task's own summary: how far a
    /// stopped task got, or how many files failed.
    pub fn count_summary(&self) -> Option<String> {
        let o = self.count()?;
        if self.cancelled {
            return Some(format!("Stopped after {} of {} {}", o.done.min(o.total), o.total, o.noun()));
        }
        (o.failed > 0 && self.error.is_none()).then(|| format!("{} of {} {} failed", o.failed, o.total, o.noun()))
    }

    /// What Hopper Server sends the web UI, in the words the desktop shows.
    pub fn wire(&self) -> serde_json::Value {
        let o = self.count().map(|o| {
            serde_json::json!({
                "done": o.done, "total": o.total, "failed": o.failed, "waiting": o.waiting,
                "line": o.line(), "extras": o.extras(), "bytes": o.bytes_line(),
            })
        });
        let state = |s: WebState| match s {
            WebState::Waiting => "waiting",
            WebState::Done => "added",
            WebState::Failed => "failed",
        };
        serde_json::json!({
            "overall": o,
            "file_progress": self.file_progress,
            "summary": self.count_summary(),
            "web": self.web_title().map(|title| serde_json::json!({
                "title": title,
                "items": self.web.iter().map(|w| serde_json::json!({
                    "name": w.name, "url": w.url, "state": state(w.state),
                    "project": w.project.to_string(), "icon": w.icon,
                })).collect::<Vec<_>>(),
            })),
        })
    }
}

/// What a job's end says in the app's corner (see [`Job::toast`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toast {
    /// The title when it worked: "TNP Limitless 8 updated to 1.80.0".
    pub done: String,
    /// The title when it failed: "TNP Limitless 8 didn't update".
    pub failed: String,
    /// The line under a done one ("15 of your edits were kept."), or empty.
    pub body: String,
    /// The instance whose website-only files a Retry gets again.
    pub root: Option<std::path::PathBuf>,
    /// Something to know rather than a result: shown as information.
    pub info: bool,
    /// Files in the instance's mods folder this job added: the toast's Undo
    /// takes them out again, together (see [`Job::toast_undo`]).
    pub undo: Vec<String>,
}

/// How a finished job's toast looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Done,
    /// Done, but files from the CurseForge website are missing.
    Missing,
    Failed,
    /// Worked, with something the player should know (see [`Job::toast_info`]).
    Info,
}

/// The title of a pack update's "done" toast: "Pack updated to 2",
/// "Pack reinstalled at 2" for the same file again, "Pack rolled back to 1"
/// for an older one. CurseForge file ids only grow, so a lower one is an
/// older version. `was` is the file the pack is on now (0: not known, which
/// reads as an update). Shared by the desktop's pack and server pack updates
/// and Hopper Server, so all of them say it the same way.
pub fn pack_done_title(name: &str, shown: &str, was: u64, now: u64) -> String {
    pack_title(name, shown, was != 0 && now == was, was != 0 && now < was)
}

/// [`pack_done_title`] where the caller knows which it was: Modrinth's ids
/// say nothing about age.
pub fn pack_title(name: &str, shown: &str, again: bool, back: bool) -> String {
    if again {
        format!("{name} reinstalled at {shown}")
    } else if back {
        format!("{name} rolled back to {shown}")
    } else {
        format!("{name} updated to {shown}")
    }
}

/// The toast a job that ended shows: kind, title and body. `None` while it
/// runs, when it asked for none, or when the player cancelled it.
pub fn toast_of(j: &JobState) -> Option<(ToastKind, String, String)> {
    let t = j.toast.as_ref().filter(|_| j.done && !j.cancelled)?;
    if let Some(e) = &j.error {
        // An information toast has no failure title: the error shows elsewhere.
        if t.info && t.failed.is_empty() {
            return None;
        }
        return Some((ToastKind::Failed, t.failed.clone(), crate::plain_error::plain(e)));
    }
    let mut body = vec![t.body.clone()];
    let kind = match (j.waited, j.waits_failed) {
        (0, _) if t.info => ToastKind::Info,
        (0, _) => ToastKind::Done,
        (1, 0) => {
            body.push("1 file came from the CurseForge website.".into());
            ToastKind::Done
        }
        (n, 0) => {
            body.push(format!("{n} files came from the CurseForge website."));
            ToastKind::Done
        }
        (1, _) => {
            body.push("The file from the CurseForge website didn't download.".into());
            ToastKind::Missing
        }
        // "2 of 2 didn't download" reads like a sum; say "none of them".
        (n, f) if f >= n => {
            body.push(format!("None of the {n} files from the CurseForge website downloaded."));
            ToastKind::Missing
        }
        (n, f) => {
            body.push(format!("{f} of {n} files from the CurseForge website didn't download."));
            ToastKind::Missing
        }
    };
    let body = body.into_iter().filter(|b| !b.is_empty()).collect::<Vec<_>>().join(" ");
    Some((kind, t.done.clone(), body))
}

/// The thing a running job is busy with (see [`Job::item`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JobItem {
    /// The mod's name, or the file's when the mod isn't known.
    pub name: String,
    /// The mod's icon (a URL the image cache keys by), or empty.
    pub icon: String,
    /// Its CurseForge / Modrinth project, or 0.
    pub project: u64,
    /// After the name: "18 MB of 42 MB · 2 MB/s · about 10 s left", or the file.
    pub info: String,
}

#[derive(Clone, Default)]
pub struct Jobs {
    inner: Arc<Mutex<(u64, Vec<JobState>)>>,
    waker: Option<crate::waker::Waker>,
    /// Wakes the UI for a running job's detail or progress only, which
    /// just the tasks list shows: pages needn't redraw for it.
    ticker: Option<crate::waker::Waker>,
    /// Cancel flags of jobs still listed, by id.
    cancels: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>,
    /// Told when a job finds a file only the website gives, so the app can
    /// open its download window at once (see [`Jobs::on_web_file`]).
    web_sink: Arc<Mutex<Option<WebSink>>>,
}

/// Called with the instance folder, the page and the mod's name of a
/// website-only file.
pub type WebSink = Arc<dyn Fn(&std::path::Path, &str, &str) + Send + Sync>;

/// A handle a worker thread updates.
#[derive(Clone)]
pub struct Job {
    id: u64,
    jobs: Jobs,
    cancelled: Arc<AtomicBool>,
}

impl Jobs {
    pub fn new(waker: crate::waker::Waker) -> Self {
        Self {
            inner: Default::default(),
            waker: Some(waker),
            ticker: None,
            cancels: Default::default(),
            web_sink: Default::default(),
        }
    }

    /// Like [`Jobs::new`], with detail and progress waking `ticker` instead.
    pub fn with_ticker(waker: crate::waker::Waker, ticker: crate::waker::Waker) -> Self {
        Self {
            ticker: Some(ticker),
            ..Self::new(waker)
        }
    }

    pub fn start(&self, title: impl Into<String>) -> Job {
        self.start_with(title.into(), false)
    }

    /// A job left out of [`Jobs::snapshot`] unless it fails (see [`JobState::quiet`]).
    pub fn start_quiet(&self, title: impl Into<String>) -> Job {
        self.start_with(title.into(), true)
    }

    fn start_with(&self, title: String, quiet: bool) -> Job {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.0 += 1;
        let id = g.0;
        g.1.push(JobState {
            id,
            title,
            detail: String::new(),
            progress: None,
            done: false,
            error: None,
            notes: Vec::new(),
            announce: false,
            quiet,
            waits: Vec::new(),
            waited: 0,
            waits_failed: 0,
            held: false,
            presence: None,
            cancelled: false,
            queued: false,
            item: None,
            toast: None,
            overall: None,
            file_progress: None,
            web: Vec::new(),
        });
        drop(g);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, cancelled.clone());
        self.repaint();
        Job {
            id,
            jobs: self.clone(),
            cancelled,
        }
    }

    /// Asks job `id` to stop. Work that checks [`Job::is_cancelled`] ends
    /// with the error "Cancelled"; other work runs to the end.
    pub fn cancel(&self, id: u64) {
        if let Some(c) = self
            .cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
        {
            c.store(true, Ordering::Relaxed);
        }
    }

    fn forget_cancels(&self) {
        let live: Vec<u64> = self.snapshot().iter().map(|j| j.id).collect();
        self.cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| live.contains(id));
    }

    /// The jobs the task list shows (quiet ones only once they fail).
    pub fn snapshot(&self) -> Vec<JobState> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .iter()
            .filter(|j| !j.quiet)
            .cloned()
            .collect()
    }

    /// One job by its id, quiet ones too: whoever started it may follow it.
    pub fn get(&self, id: u64) -> Option<JobState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).1.iter().find(|j| j.id == id).cloned()
    }

    /// Quiet jobs that ended with a toast to show (a game start that says
    /// how much memory it got): not in the task list, still in the corner.
    pub fn quiet_toasts(&self) -> Vec<JobState> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .iter()
            .filter(|j| j.quiet && j.done && j.toast.is_some())
            .cloned()
            .collect()
    }

    pub fn dismiss(&self, id: u64) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .retain(|j| j.id != id);
        self.forget_cancels();
    }

    /// Removes every finished job, failed ones and ones with notes too:
    /// the user is looking at them when they clear. Running jobs stay
    /// (their X cancels them).
    pub fn clear_finished(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .retain(|j| !j.done);
        self.forget_cancels();
    }

    /// A file job(s) waited for ([`Job::wait_for`]) came (`ok`) or won't.
    /// A job whose work already ended finishes with its last one, with a
    /// note for the ones that didn't come.
    pub fn settle(&self, key: &str, ok: bool) {
        let mut changed = false;
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            // The card's own list of website files hears first, held or not.
            for j in g.1.iter_mut() {
                if let Some(w) = j.web.iter_mut().find(|w| w.url == key && w.state == WebState::Waiting) {
                    changed = true;
                    w.state = if ok { WebState::Done } else { WebState::Failed };
                    if let Some(o) = j.overall.as_mut() {
                        o.waiting = o.waiting.saturating_sub(1);
                        if ok {
                            o.done += 1;
                        } else {
                            o.failed += 1;
                        }
                    }
                }
            }
            for j in g.1.iter_mut().filter(|j| j.waits.iter().any(|w| w == key)) {
                changed = true;
                j.waits.retain(|w| w != key);
                if !ok {
                    j.waits_failed += 1;
                }
                let got = j.waited - j.waits.len();
                if !j.held {
                    continue;
                }
                if j.waits.is_empty() {
                    j.held = false;
                    j.done = true;
                    j.progress = Some(1.0);
                    j.detail = waited_line(j.waited, j.waits_failed);
                    if j.waits_failed > 0 {
                        j.notes.push(format!(
                            "{} of {} files from the CurseForge website didn't download. Retry them from the instance's Mods tab.",
                            j.waits_failed, j.waited
                        ));
                    }
                } else {
                    j.progress = Some(got as f32 / j.waited as f32);
                    j.detail = format!("Getting files from the CurseForge website: {got} of {}", j.waited);
                }
            }
        }
        if changed {
            self.repaint();
        }
    }

    fn repaint(&self) {
        if let Some(w) = &self.waker {
            w();
        }
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut JobState)) {
        self.change(id, f);
        self.repaint();
    }

    /// An update only the tasks list shows.
    fn tick(&self, id: u64, f: impl FnOnce(&mut JobState)) {
        self.change(id, f);
        match &self.ticker {
            Some(t) => t(),
            None => self.repaint(),
        }
    }

    /// [`Jobs::tick`], returning what `f` says (`None`: no such job).
    fn tick_with<T>(&self, id: u64, f: impl FnOnce(&mut JobState) -> T) -> Option<T> {
        let out = self.inner.lock().unwrap_or_else(|e| e.into_inner()).1.iter_mut().find(|j| j.id == id).map(f);
        match &self.ticker {
            Some(t) => t(),
            None => self.repaint(),
        }
        out
    }

    /// Tells `sink` about each website-only file a job finds ([`Job::web_file`]).
    pub fn on_web_file(&self, sink: WebSink) {
        *self.web_sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    }

    /// The download window has these pages: the jobs that found them
    /// needn't hand them over again.
    pub fn mark_sent(&self, urls: &[String]) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for w in g.1.iter_mut().flat_map(|j| j.web.iter_mut()).filter(|w| urls.contains(&w.url)) {
            w.sent = true;
        }
    }

    fn change(&self, id: u64, f: impl FnOnce(&mut JobState)) {
        if let Some(j) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .iter_mut()
            .find(|j| j.id == id)
        {
            f(j);
        }
    }
}

impl Job {
    /// The job's id, as [`JobState::id`] lists it.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Asks this job to stop (see [`Jobs::cancel`]).
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// `Err("Cancelled")` once the job was cancelled.
    pub fn check_cancelled(&self) -> anyhow::Result<()> {
        if self.is_cancelled() {
            anyhow::bail!("Cancelled");
        }
        Ok(())
    }

    /// A better title, once the job knows it (the mod's name, not its number).
    pub fn title(&self, t: impl Into<String>) {
        let t = t.into();
        self.jobs.update(self.id, |j| j.title = t);
    }

    pub fn detail(&self, d: impl Into<String>) {
        let d = d.into();
        self.jobs.tick(self.id, |j| j.detail = d);
    }

    /// Waiting its turn behind another job (`true`), or started (`false`).
    pub fn queued(&self, waiting: bool) {
        self.jobs.update(self.id, |j| j.queued = waiting);
    }

    /// How far the thing it's on goes. The job's one bar, unless it counts
    /// its files ([`Job::expect`]): then the bar is the count and this is
    /// the current file's own progress.
    pub fn progress(&self, done: usize, total: usize) {
        let p = if total == 0 {
            None
        } else {
            Some(done as f32 / total as f32)
        };
        self.jobs.tick(self.id, |j| {
            if j.overall.is_some() {
                j.file_progress = p;
            } else {
                j.progress = p;
            }
        });
    }

    /// "`done` of `total`" for a loop that counts its own files. With two
    /// or more it's the job's count ("12 / 40 files"); one alone just
    /// moves the bar.
    pub fn counted(&self, done: usize, total: usize, unit: Unit) {
        if total < 2 {
            self.progress(done, total);
            return;
        }
        self.jobs.tick(self.id, |j| {
            let o = j.overall.get_or_insert_with(Overall::default);
            o.total = total;
            o.unit = unit;
            o.done = done.min(total);
            // A count of its own: the downloads' sizes don't belong to it.
            (o.bytes_total, o.bytes_done) = (0, 0);
            j.file_progress = None;
            sync_bar(j);
        });
    }

    /// `n` more files to get, `bytes` of them in all (0: not known). Called
    /// as soon as the number is known, and again when a later step adds
    /// more (a pack's mods, then the ones on top). The bar then counts
    /// files instead of showing the file it's on.
    pub fn expect(&self, n: usize, unit: Unit, bytes: u64) {
        self.jobs.tick(self.id, |j| {
            let waiting = j.web.iter().filter(|w| w.state == WebState::Waiting).count();
            let o = j.overall.get_or_insert_with(|| Overall { waiting, ..Default::default() });
            o.unit = if o.total == 0 { unit } else { o.unit.with(unit) };
            o.total += n;
            o.bytes_total += bytes;
            j.file_progress = None;
            sync_bar(j);
        });
    }

    /// Whether this job counts its files already (see [`Job::expect`]).
    pub fn counting(&self) -> bool {
        self.jobs.snapshot().iter().find(|j| j.id == self.id).is_some_and(|j| j.overall.is_some())
    }

    /// A file is in place (or needed nothing): `bytes` of it.
    pub fn file_done(&self, bytes: u64) {
        self.count(|o| {
            o.done += 1;
            o.bytes_done += bytes;
        });
    }

    /// A file didn't come.
    pub fn file_failed(&self) {
        self.count(|o| o.failed += 1);
    }

    /// A file that failed before came after all (a retry): it counts once.
    pub fn file_recovered(&self, bytes: u64) {
        self.count(|o| {
            o.failed = o.failed.saturating_sub(1);
            o.done += 1;
            o.bytes_done += bytes;
        });
    }

    fn count(&self, f: impl FnOnce(&mut Overall)) {
        self.jobs.tick(self.id, |j| {
            if let Some(o) = j.overall.as_mut() {
                f(o);
            }
            // The next file starts from nothing.
            j.file_progress = None;
            sync_bar(j);
        });
    }

    /// A file only the CurseForge website gives: the player (or Hopper's
    /// download window) gets it. It counts as waiting, not as stuck, and
    /// the card lists it once with the rest. The app is told at once, so
    /// the window can start while the other files still download.
    pub fn web_file(&self, root: &std::path::Path, p: &crate::modpack::Pending) {
        self.add_web(root, p, true);
    }

    /// [`Job::web_file`] for a job that records its files only when it
    /// ends (a pack changes all at once): listed now, handed to the
    /// download window with the rest at the end.
    pub fn web_file_later(&self, root: &std::path::Path, p: &crate::modpack::Pending) {
        self.add_web(root, p, false);
    }

    fn add_web(&self, root: &std::path::Path, p: &crate::modpack::Pending, early: bool) {
        if p.url.is_empty() {
            return;
        }
        let (root, name, url) = (root.to_path_buf(), p.name.clone(), p.url.clone());
        let (project, icon) = (p.project_id, p.addon.as_ref().map(|a| a.icon.clone()).unwrap_or_default());
        let shown = name.clone();
        let fresh = self.jobs.tick_with(self.id, |j| {
            if j.web.iter().any(|w| w.url == url) {
                return false;
            }
            j.web.push(WebFile { name, url: url.clone(), project, icon, root: root.clone(), state: WebState::Waiting, sent: false });
            if let Some(o) = j.overall.as_mut() {
                o.waiting += 1;
            }
            sync_bar(j);
            true
        });
        if fresh == Some(true) && early {
            let sink = self.jobs.web_sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(sink) = sink {
                sink(&root, &url, &shown);
            }
        }
    }

    /// The page the download window now has (see [`Jobs::mark_sent`]).
    pub fn web_sent(&self, url: &str) -> bool {
        self.jobs.snapshot().iter().find(|j| j.id == self.id).is_some_and(|j| j.web.iter().any(|w| w.url == url && w.sent))
    }

    /// What it's on now, under its detail; `None` drops the line.
    pub fn item(&self, item: Option<JobItem>) {
        self.jobs.tick(self.id, |j| j.item = item);
    }

    /// Marks the job as installing (or updating) the named modpack, which
    /// Discord shows while it runs.
    pub fn presence(&self, pack: impl Into<String>, update: bool) {
        let pack = pack.into();
        self.jobs.update(self.id, |j| j.presence = Some((pack, update)));
    }

    /// Asks for a Windows notification when it finishes fine too.
    pub fn announce(&self) {
        self.jobs.update(self.id, |j| j.announce = true);
    }

    /// Shows a toast in the app when it ends: `done` or `failed` as the
    /// title. Called again, it replaces the titles and keeps the body.
    pub fn toast(&self, done: impl Into<String>, failed: impl Into<String>) {
        let (done, failed) = (done.into(), failed.into());
        self.jobs.update(self.id, |j| {
            let t = j.toast.get_or_insert_with(Toast::default);
            t.done = done;
            t.failed = failed;
        });
    }

    /// Records website-only files the work waited for itself (rather than
    /// through [`Job::wait_for`]): `n` in all, `failed` of them didn't come.
    /// Its toast says so like any other.
    pub fn waited(&self, n: usize, failed: usize) {
        self.jobs.update(self.id, |j| {
            j.waited = n;
            j.waits_failed = failed;
        });
    }

    /// The line under the toast when it worked, and the instance a Retry of
    /// its website-only files goes to.
    pub fn toast_body(&self, body: impl Into<String>, root: Option<std::path::PathBuf>) {
        let body = body.into();
        self.jobs.update(self.id, |j| {
            let t = j.toast.get_or_insert_with(Toast::default);
            t.body = body;
            t.root = root;
        });
    }

    /// Lets the toast offer Undo: these files of the instance `root` (the
    /// ones this job added) are taken out again, together.
    pub fn toast_undo(&self, root: std::path::PathBuf, files: Vec<String>) {
        self.jobs.update(self.id, |j| {
            let t = j.toast.get_or_insert_with(Toast::default);
            t.root = Some(root);
            t.undo = files;
        });
    }

    /// Shows `title` and `body` as information when the job works (nothing
    /// when it fails: its error says enough).
    pub fn toast_info(&self, title: impl Into<String>, body: impl Into<String>) {
        let (title, body) = (title.into(), body.into());
        self.jobs.update(self.id, |j| {
            let t = j.toast.get_or_insert_with(Toast::default);
            t.done = title;
            t.body = body;
            t.info = true;
        });
    }

    /// What [`Job::note`] said so far.
    pub fn notes(&self) -> Vec<String> {
        self.jobs.get(self.id).map(|j| j.notes).unwrap_or_default()
    }

    pub fn note(&self, n: impl Into<String>) {
        let n = n.into();
        self.jobs.update(self.id, |j| j.notes.push(n));
    }

    /// A quiet job that turned out to change something joins the task
    /// list, so the player sees what happened.
    pub fn show(&self) {
        self.jobs.update(self.id, |j| j.quiet = false);
    }

    /// A quiet job that is still running once `grace` has passed joins the
    /// task list then: work that finishes at once never flashes a card, work
    /// that takes a while shows what it is doing. The returned handle ends
    /// when the wait does (tests join it).
    pub fn show_after(&self, grace: std::time::Duration) -> std::thread::JoinHandle<()> {
        let job = self.clone();
        std::thread::spawn(move || {
            // A debounce timer, not a wait for readiness: nothing to poll,
            // the point is to let quick work finish unseen.
            std::thread::sleep(grace);
            if job.is_running() {
                job.show();
            }
        })
    }

    /// Whether the job hasn't finished.
    fn is_running(&self) -> bool {
        self.jobs.inner.lock().unwrap_or_else(|e| e.into_inner()).1.iter().any(|j| j.id == self.id && !j.done)
    }

    /// How many notes the job has, for [`Job::drop_notes_from`].
    pub fn note_count(&self) -> usize {
        self.jobs.snapshot().iter().find(|j| j.id == self.id).map_or(0, |j| j.notes.len())
    }

    /// Forgets the notes added since there were `n`.
    pub fn drop_notes_from(&self, n: usize) {
        self.jobs.update(self.id, |j| j.notes.truncate(n));
    }

    /// The job isn't finished until these files came (or failed): each
    /// key is settled by [`Jobs::settle`]. Called before [`Job::finish`].
    pub fn wait_for(&self, keys: &[String]) {
        self.jobs.update(self.id, |j| {
            for k in keys {
                // One the download window already got (or gave up on) while
                // the work ran is counted there, not waited for again.
                let settled = j.web.iter().any(|w| &w.url == k && w.state != WebState::Waiting);
                if !j.waits.contains(k) && !settled {
                    j.waits.push(k.clone());
                    j.waited += 1;
                }
            }
        });
    }

    /// Marks the job finished with `result`. Work that ended fine while
    /// files it waits for are still coming stays open until they're in.
    pub fn finish<T>(&self, result: &anyhow::Result<T>) {
        // A cancel surfaces as whatever step noticed it ("download https://…:
        // Cancelled"); the player only needs to know they stopped it.
        let cancelled = result.is_err() && self.is_cancelled();
        let err = match result {
            Err(_) if cancelled => Some("Cancelled".to_string()),
            Err(e) => Some(format!("{e:#}")),
            Ok(_) => None,
        };
        let failed = err.is_some() && !cancelled;
        self.jobs.update(self.id, |j| {
            if !failed && !j.waits.is_empty() {
                j.held = true;
                let got = j.waited - j.waits.len();
                j.progress = Some(got as f32 / j.waited as f32);
                j.detail = format!("Getting files from the CurseForge website: {got} of {}", j.waited);
                return;
            }
            j.waits.clear();
            j.item = None;
            j.done = true;
            j.progress = Some(1.0);
            j.error = err;
            j.cancelled = cancelled;
            // A quiet job that failed joins the list, with its error.
            if failed {
                j.quiet = false;
            }
        });
        // One that went fine leaves no trace, once its toast (if any) is
        // shown: the app dismisses those ([`Jobs::quiet_toasts`]).
        let gone = self.jobs.inner.lock().unwrap_or_else(|e| e.into_inner()).1.iter().any(|j| j.id == self.id && j.quiet && j.done && j.toast.is_none());
        if gone {
            self.jobs.dismiss(self.id);
        }
    }
}

/// The bar follows the count once a job has one.
fn sync_bar(j: &mut JobState) {
    if let Some(p) = j.overall.as_ref().and_then(Overall::fraction) {
        j.progress = Some(p);
    }
}

/// A held job's last line once its files are in.
fn waited_line(n: usize, failed: usize) -> String {
    match (n, failed) {
        (1, 0) => "Done, with 1 file from the CurseForge website".to_string(),
        (n, 0) => format!("Done, with {n} files from the CurseForge website"),
        (n, f) => format!("Done; {f} of {n} files from the CurseForge website didn't download"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A website-only file as the code that finds it records it.
    fn wp(name: &str, url: &str) -> crate::modpack::Pending {
        crate::modpack::Pending { name: name.into(), url: url.into(), ..Default::default() }
    }

    #[test]
    fn a_website_file_keeps_its_project_and_icon_for_the_card_and_the_wire() {
        let jobs = Jobs::default();
        let job = jobs.start("Following a pack");
        let root = std::path::Path::new("C:/g/i");
        let p = crate::modpack::Pending {
            project_id: 238222,
            addon: Some(crate::instances::Addon { icon: "https://x/i.png".into(), ..Default::default() }),
            ..wp("Create", "https://www.curseforge.com/create")
        };
        job.web_file(root, &p);
        let s = &jobs.snapshot()[0];
        assert_eq!((s.web[0].project, s.web[0].icon.as_str()), (238222, "https://x/i.png"));
        let item = &s.wire()["web"]["items"][0];
        assert_eq!((item["project"].as_str(), item["icon"].as_str()), (Some("238222"), Some("https://x/i.png")));
    }

    #[test]
    fn a_job_waits_for_its_web_downloads() {
        let jobs = Jobs::default();
        let job = jobs.start("Installing a pack");
        job.wait_for(&["a".into(), "b".into()]);
        // One came before the install's own work ended.
        jobs.settle("a", true);
        assert!(!jobs.snapshot()[0].done);
        job.finish(&anyhow::Ok(()));
        let s = &jobs.snapshot()[0];
        assert!(!s.done, "still getting b");
        assert_eq!(s.detail, "Getting files from the CurseForge website: 1 of 2");
        jobs.settle("other", true);
        assert!(!jobs.snapshot()[0].done);
        jobs.settle("b", false);
        let s = &jobs.snapshot()[0];
        assert!(s.done && s.error.is_none());
        assert_eq!(s.detail, "Done; 1 of 2 files from the CurseForge website didn't download");
        assert_eq!(s.notes.len(), 1);
        // A failed job doesn't wait.
        let bad = jobs.start("bad");
        bad.wait_for(&["c".into()]);
        bad.finish::<()>(&Err(anyhow::anyhow!("boom")));
        assert!(jobs.snapshot().iter().any(|j| j.title == "bad" && j.done));
    }

    #[test]
    fn a_pack_update_toast_says_updated_reinstalled_or_rolled_back() {
        assert_eq!(pack_done_title("P", "2", 10, 20), "P updated to 2");
        assert_eq!(pack_done_title("P", "2", 20, 20), "P reinstalled at 2");
        assert_eq!(pack_done_title("P", "1", 20, 10), "P rolled back to 1");
        // Not known which one it was on: an update.
        assert_eq!(pack_done_title("P", "1", 0, 10), "P updated to 1");
        assert_eq!(pack_done_title("P", "1", 0, 0), "P updated to 1");
    }

    #[test]
    fn a_finished_job_says_how_it_went_in_its_toast() {
        let jobs = Jobs::default();
        let quiet = jobs.start("No toast");
        quiet.finish(&anyhow::Ok(()));
        assert_eq!(toast_of(&jobs.snapshot()[0]), None);

        let job = jobs.start("Pack");
        job.toast("Pack updated to 2", "Pack didn't update");
        job.toast_body("15 of your edits were kept.", None);
        assert_eq!(toast_of(&jobs.snapshot()[1]), None, "not while it runs");
        job.wait_for(&["a".into(), "b".into()]);
        job.finish(&anyhow::Ok(()));
        jobs.settle("a", true);
        jobs.settle("b", true);
        assert_eq!(
            toast_of(&jobs.snapshot()[1]),
            Some((ToastKind::Done, "Pack updated to 2".into(), "15 of your edits were kept. 2 files came from the CurseForge website.".into()))
        );

        let missing = jobs.start("Missing");
        missing.toast("M updated", "M didn't update");
        missing.wait_for(&["c".into()]);
        missing.finish(&anyhow::Ok(()));
        jobs.settle("c", false);
        assert_eq!(
            toast_of(&jobs.snapshot()[2]),
            Some((ToastKind::Missing, "M updated".into(), "The file from the CurseForge website didn't download.".into()))
        );

        let bad = jobs.start("Bad");
        bad.toast("B updated", "B didn't update");
        bad.finish::<()>(&Err(anyhow::anyhow!("GET x: http status: 404")));
        assert_eq!(toast_of(&jobs.snapshot()[3]), Some((ToastKind::Failed, "B didn't update".into(), crate::plain_error::plain("GET x: http status: 404"))));
        assert!(!toast_of(&jobs.snapshot()[3]).unwrap().2.contains("http"), "the raw error never reaches the toast");

        let stopped = jobs.start("Stopped");
        stopped.toast("S updated", "S didn't update");
        stopped.cancel();
        stopped.finish::<()>(&Err(anyhow::anyhow!("Cancelled")));
        assert_eq!(toast_of(&jobs.snapshot()[4]), None, "the player stopped it");
    }

    #[test]
    fn a_toast_can_carry_the_files_its_undo_takes_out() {
        let jobs = Jobs::default();
        let job = jobs.start("Installing Sodium");
        job.toast("Installed Sodium and 1 it needs.", "Sodium didn't install");
        job.toast_undo("C:/g".into(), vec!["sodium.jar".into(), "lib.jar".into()]);
        job.finish(&anyhow::Ok(()));
        let j = &jobs.snapshot()[0];
        assert_eq!(toast_of(j), Some((ToastKind::Done, "Installed Sodium and 1 it needs.".into(), String::new())));
        let t = j.toast.as_ref().unwrap();
        assert_eq!(t.undo, ["sodium.jar", "lib.jar"]);
        assert_eq!(t.root.as_deref(), Some(std::path::Path::new("C:/g")));
    }

    #[test]
    fn an_info_toast_shows_only_when_it_worked() {
        let jobs = Jobs::default();
        let ok = jobs.start_quiet("Starting A");
        ok.toast_info("A starts with 11 GB", "This pack asks for 12 GB.");
        assert!(jobs.quiet_toasts().is_empty(), "not while it runs");
        ok.finish(&anyhow::Ok(()));
        // Not in the task list, but its toast shows.
        assert!(jobs.snapshot().is_empty());
        assert_eq!(toast_of(&jobs.quiet_toasts()[0]), Some((ToastKind::Info, "A starts with 11 GB".into(), "This pack asks for 12 GB.".into())));
        let bad = jobs.start_quiet("Starting B");
        bad.toast_info("B starts with 11 GB", "This pack asks for 12 GB.");
        bad.finish::<()>(&Err(anyhow::anyhow!("no Java")));
        // A failed quiet job joins the list with its error; no toast from it.
        assert_eq!(toast_of(&jobs.snapshot()[0]), None);
    }

    #[test]
    fn a_cancelled_job_says_cancelled_not_the_step_that_noticed() {
        let jobs = Jobs::default();
        let job = jobs.start("Making a server");
        job.cancel();
        job.finish::<()>(&Err(anyhow::anyhow!("Cancelled").context("download https://edge.forgecdn.net/x.zip")));
        let s = &jobs.snapshot()[0];
        assert!(s.done && s.cancelled);
        assert_eq!(s.error.as_deref(), Some("Cancelled"));
        // A failure that wasn't a cancel keeps its reason.
        let bad = jobs.start("bad");
        bad.finish::<()>(&Err(anyhow::anyhow!("disk full")));
        let s = jobs.snapshot().into_iter().find(|j| j.title == "bad").unwrap();
        assert!(!s.cancelled);
        assert_eq!(s.error.as_deref(), Some("disk full"));
    }

    #[test]
    fn the_file_a_job_is_on_goes_when_it_ends() {
        let jobs = Jobs::default();
        let job = jobs.start("Updating dg");
        job.item(Some(JobItem { name: "Create".into(), info: "3 MB of 8 MB".into(), ..Default::default() }));
        assert_eq!(jobs.snapshot()[0].item.as_ref().map(|i| i.name.as_str()), Some("Create"));
        job.finish(&anyhow::Ok(()));
        assert!(jobs.snapshot()[0].item.is_none());
    }

    #[test]
    fn a_quiet_job_joins_the_list_only_if_it_outlasts_its_grace() {
        use std::time::Duration;
        let jobs = Jobs::default();
        // Done before the grace is up: never listed, not even for a moment.
        let quick = jobs.start_quiet("quick");
        let wait = quick.show_after(Duration::from_millis(60));
        quick.finish(&anyhow::Ok(()));
        wait.join().unwrap();
        assert!(jobs.snapshot().is_empty());
        // Still running when it is up: listed while it runs, then finished.
        let slow = jobs.start_quiet("slow");
        slow.show_after(Duration::from_millis(10)).join().unwrap();
        let s = jobs.snapshot();
        assert_eq!((s.len(), s[0].title.as_str(), s[0].done), (1, "slow", false));
        slow.finish(&anyhow::Ok(()));
        assert!(jobs.snapshot()[0].done);
    }

    #[test]
    fn quiet_jobs_show_only_when_they_fail() {
        let jobs = Jobs::default();
        let ok = jobs.start_quiet("launch");
        assert!(jobs.snapshot().is_empty());
        ok.finish(&anyhow::Ok(()));
        assert!(jobs.snapshot().is_empty());
        let bad = jobs.start_quiet("launch");
        bad.finish::<()>(&Err(anyhow::anyhow!("no Java")));
        let s = jobs.snapshot();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].error.as_deref(), Some("no Java"));
    }

    #[test]
    fn clear_removes_every_finished_job_and_keeps_running_ones() {
        let jobs = Jobs::default();
        let ok = jobs.start("ok");
        ok.finish(&anyhow::Ok(()));
        let failed = jobs.start("failed");
        failed.finish::<()>(&Err(anyhow::anyhow!("boom")));
        let noted = jobs.start("noted");
        noted.note("download these by hand");
        noted.finish(&anyhow::Ok(()));
        let running = jobs.start("running");
        running.note("still going");
        jobs.clear_finished();
        let left: Vec<String> = jobs.snapshot().into_iter().map(|j| j.title).collect();
        assert_eq!(left, ["running"]);
        // The running job can still be cancelled.
        jobs.cancel(running_id(&jobs));
        assert!(running.is_cancelled());
    }

    #[test]
    fn progress_wakes_the_ticker_and_the_rest_wake_the_page() {
        use std::sync::atomic::AtomicUsize;
        let (woke, ticked) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (w, t) = (woke.clone(), ticked.clone());
        let jobs = Jobs::with_ticker(
            Arc::new(move || {
                w.fetch_add(1, Ordering::Relaxed);
            }),
            Arc::new(move || {
                t.fetch_add(1, Ordering::Relaxed);
            }),
        );
        let job = jobs.start("download");
        job.progress(1, 4);
        job.detail("1 of 4");
        job.finish(&anyhow::Ok(()));
        assert_eq!((woke.load(Ordering::Relaxed), ticked.load(Ordering::Relaxed)), (2, 2));
        assert_eq!(jobs.snapshot()[0].detail, "1 of 4");
    }

    fn running_id(jobs: &Jobs) -> u64 {
        jobs.snapshot()[0].id
    }

    fn overall(jobs: &Jobs) -> Overall {
        jobs.snapshot()[0].overall.clone().expect("the job counts its files")
    }

    #[test]
    fn the_total_can_come_late_and_grow() {
        let jobs = Jobs::default();
        let job = jobs.start("Following a pack");
        // Nothing known yet: no count, an unsure bar, and early files change nothing.
        job.file_done(5);
        assert!(jobs.snapshot()[0].overall.is_none() && jobs.snapshot()[0].progress.is_none());
        // The pack's mods first, then the ones on top of it.
        job.expect(150, Unit::Mods, 3_000);
        assert_eq!(jobs.snapshot()[0].progress, Some(0.0));
        for _ in 0..75 {
            job.file_done(20);
        }
        assert_eq!(overall(&jobs).line(), "75 / 150 mods");
        assert_eq!(jobs.snapshot()[0].progress, Some(0.5));
        job.expect(64, Unit::Mods, 0);
        let o = overall(&jobs);
        assert_eq!((o.line(), o.noun()), ("75 / 214 mods".into(), "mods"));
        assert_eq!(o.bytes_line().as_deref(), Some("1 KB of 3 KB"));
        // Other kinds of file turn "mods" into "files".
        job.expect(2, Unit::Files, 0);
        assert_eq!(overall(&jobs).noun(), "files");
    }

    #[test]
    fn files_finishing_in_any_order_each_count_once() {
        let jobs = Jobs::default();
        let job = jobs.start("Updating mods");
        job.expect(64, Unit::Mods, 0);
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let job = job.clone();
                std::thread::spawn(move || {
                    for _ in 0..8 {
                        job.file_done(1);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let o = overall(&jobs);
        assert_eq!((o.done, o.bytes_done, o.fraction()), (64, 64, Some(1.0)));
        // Counting past the total (a step reported twice) never shows more than the total.
        job.file_done(0);
        assert_eq!(overall(&jobs).line(), "64 / 64 mods");
        assert_eq!(jobs.snapshot()[0].progress, Some(1.0));
    }

    #[test]
    fn a_retried_file_counts_once_and_failures_are_said() {
        let jobs = Jobs::default();
        let job = jobs.start("Updating mods");
        job.expect(4, Unit::Mods, 0);
        job.file_done(0);
        job.file_failed();
        job.file_failed();
        let o = overall(&jobs);
        assert_eq!((o.line(), o.extras()), ("1 / 4 mods".into(), vec!["2 failed".to_string()]));
        // The bar counts the failed ones too: they are over, not pending.
        assert_eq!(jobs.snapshot()[0].progress, Some(0.75));
        job.file_recovered(0);
        let o = overall(&jobs);
        assert_eq!((o.done, o.failed, o.handled()), (2, 1, 3));
    }

    #[test]
    fn files_waiting_for_the_website_count_without_sticking_the_bar() {
        let jobs = Jobs::default();
        let job = jobs.start("Following a pack");
        job.expect(4, Unit::Mods, 0);
        job.file_done(0);
        let root = std::path::Path::new("C:/g/inst");
        job.web_file(root, &wp("Cool Rain", "https://www.curseforge.com/a"));
        job.web_file(root, &wp("Miner's of Luck", "https://www.curseforge.com/b"));
        // The same page twice is one file.
        job.web_file(root, &wp("Cool Rain", "https://www.curseforge.com/a"));
        let s = &jobs.snapshot()[0];
        let o = s.overall.clone().unwrap();
        assert_eq!((o.line(), o.extras()), ("1 / 4 mods".into(), vec!["2 waiting for you".to_string()]));
        assert_eq!(s.progress, Some(0.75), "the two the player must fetch are not holding the bar");
        assert_eq!(s.web.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["Cool Rain", "Miner's of Luck"]);
        // The download window gets one, and gives up on the other.
        jobs.settle("https://www.curseforge.com/a", true);
        jobs.settle("https://www.curseforge.com/b", false);
        let s = &jobs.snapshot()[0];
        let o = s.overall.clone().unwrap();
        assert_eq!((o.done, o.failed, o.waiting), (2, 1, 0));
        assert_eq!(s.web.iter().map(|w| w.state).collect::<Vec<_>>(), [WebState::Done, WebState::Failed]);
        // A page that is settled is not waited for again when the job ends.
        job.wait_for(&["https://www.curseforge.com/a".into(), "https://www.curseforge.com/c".into()]);
        assert_eq!(jobs.snapshot()[0].waits, ["https://www.curseforge.com/c"]);
    }

    #[test]
    fn files_found_before_the_total_still_count_as_waiting_once_it_comes() {
        let jobs = Jobs::default();
        let job = jobs.start("Installing a mod");
        job.web_file(std::path::Path::new("C:/g/i"), &wp("Create", "https://www.curseforge.com/create"));
        assert!(jobs.snapshot()[0].overall.is_none());
        job.expect(3, Unit::Mods, 0);
        assert_eq!(overall(&jobs).waiting, 1);
    }

    #[test]
    fn the_download_window_hears_about_a_website_file_once_and_only_when_asked() {
        let jobs = Jobs::default();
        let told = Arc::new(Mutex::new(Vec::new()));
        let t = told.clone();
        jobs.on_web_file(Arc::new(move |root, url, name| t.lock().unwrap().push((root.to_path_buf(), url.to_string(), name.to_string()))));
        let job = jobs.start("Updating mods");
        let root = std::path::Path::new("C:/g/i");
        job.web_file(root, &wp("A", "https://x/a"));
        job.web_file(root, &wp("A", "https://x/a"));
        // A pack that records its files only at the end lists, not hands over.
        job.web_file_later(root, &wp("B", "https://x/b"));
        // No page, nothing to hand over.
        job.web_file(root, &wp("C", ""));
        assert_eq!(told.lock().unwrap().iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["https://x/a"]);
        assert_eq!(jobs.snapshot()[0].web.len(), 2);
        assert!(!job.web_sent("https://x/a"));
        jobs.mark_sent(&["https://x/a".into()]);
        assert!(job.web_sent("https://x/a") && !job.web_sent("https://x/b"));
    }

    #[test]
    fn a_single_file_keeps_its_own_bar_and_a_counted_job_keeps_the_count() {
        let jobs = Jobs::default();
        let one = jobs.start("Installing Sodium");
        one.progress(30, 100);
        assert_eq!(jobs.snapshot()[0].progress, Some(0.3));
        one.counted(0, 1, Unit::Mods);
        assert!(jobs.snapshot()[0].overall.is_none(), "one file is no \"1 / 1\"");
        let many = jobs.start("Updating mods");
        many.expect(10, Unit::Mods, 0);
        many.file_done(0);
        // The file's own bytes move its thin bar, not the count's.
        many.progress(50, 100);
        let s = &jobs.snapshot()[1];
        assert_eq!((s.progress, s.file_progress), (Some(0.1), Some(0.5)));
        // The next file starts from nothing.
        many.file_done(0);
        assert_eq!(jobs.snapshot()[1].file_progress, None);
        // A loop that counts for itself sets the count outright.
        let loopy = jobs.start("Backing up");
        loopy.counted(12, 40, Unit::Files);
        loopy.counted(13, 40, Unit::Files);
        assert_eq!(jobs.snapshot()[2].overall.as_ref().unwrap().line(), "13 / 40 files");
        // After downloads, the loop's count carries no download sizes.
        loopy.expect(2, Unit::Files, 1000);
        loopy.counted(1, 3, Unit::Mods);
        assert_eq!(jobs.snapshot()[2].overall.as_ref().unwrap().bytes_line(), None);
    }

    #[test]
    fn the_card_words_say_how_many_need_the_website_and_how_far_a_stopped_task_got() {
        let jobs = Jobs::default();
        let job = jobs.start("Following a pack");
        let root = std::path::Path::new("C:/g/i");
        assert_eq!(jobs.snapshot()[0].web_title(), None);
        job.web_file(root, &wp("Cool Rain", "https://x/1"));
        assert_eq!(jobs.snapshot()[0].web_title().as_deref(), Some("1 mod needs the CurseForge website"));
        job.expect(214, Unit::Mods, 0);
        for i in 2..=5 {
            job.web_file(root, &wp(&format!("Mod {i}"), &format!("https://x/{i}")));
        }
        assert_eq!(jobs.snapshot()[0].web_title().as_deref(), Some("5 mods need the CurseForge website"));
        assert_eq!(jobs.snapshot()[0].busy_detail(), "Downloading (0/214)");
        // The window gets some and gives up on the rest.
        jobs.settle("https://x/1", true);
        for i in 2..=5 {
            jobs.settle(&format!("https://x/{i}"), i < 4);
        }
        assert_eq!(jobs.snapshot()[0].web_title().as_deref(), Some("2 mods didn't come from the CurseForge website"));
        for _ in 0..30 {
            job.file_done(0);
        }
        job.cancel();
        job.finish::<()>(&Err(anyhow::anyhow!("Cancelled")));
        let s = &jobs.snapshot()[0];
        assert_eq!(s.count_summary().as_deref(), Some("Stopped after 33 of 214 mods"));
        let w = s.wire();
        assert_eq!(w["overall"]["line"], "33 / 214 mods");
        assert_eq!(w["web"]["items"][3]["state"], "failed");
        // A single file has no count and no summary.
        let one = jobs.start("Installing Sodium");
        one.finish(&anyhow::Ok(()));
        let s = &jobs.snapshot()[1];
        assert!(s.count().is_none() && s.count_summary().is_none() && s.wire()["overall"].is_null());
    }

    #[test]
    fn a_cancelled_count_keeps_how_far_it_got() {
        let jobs = Jobs::default();
        let job = jobs.start("Updating mods");
        job.expect(214, Unit::Mods, 0);
        for _ in 0..37 {
            job.file_done(0);
        }
        job.cancel();
        job.finish::<()>(&Err(anyhow::anyhow!("Cancelled")));
        let s = &jobs.snapshot()[0];
        assert!(s.done && s.cancelled);
        assert_eq!(s.overall.as_ref().unwrap().line(), "37 / 214 mods");
    }

    #[test]
    fn files_counted_by_the_parallel_downloader_come_out_right_whatever_the_order() {
        use crate::modpack::{Counting, Outcome};
        let jobs = Jobs::default();
        let job = jobs.start("Updating the pack");
        let items: Vec<u32> = (0..40).collect();
        let counting = Counting {
            unit: Unit::Mods,
            bytes: 400,
            name: &|i: &u32| format!("mod-{i}.jar"),
            outcome: &|r: &u32| match r % 10 {
                3 => Outcome::Failed,
                7 => Outcome::Waiting,
                9 => Outcome::Skipped,
                _ => Outcome::Done(10),
            },
        };
        let out = crate::modpack::parallel(&items, &job, counting, |_, i| {
            // The first ones take longest, so they finish last.
            std::thread::sleep(std::time::Duration::from_millis(u64::from(40 - i) / 4));
            if i % 10 == 7 {
                job.web_file(std::path::Path::new("C:/g/i"), &wp("Waits", &format!("https://x/{i}")));
            }
            *i
        });
        assert_eq!(out, items, "results keep the items' order");
        let o = overall(&jobs);
        // 4 failed, 4 waiting, the rest in place (the skipped ones count as in place).
        assert_eq!((o.total, o.done, o.failed, o.waiting), (40, 32, 4, 4));
        assert_eq!(o.bytes_done, 280);
        assert_eq!(jobs.snapshot()[0].progress, Some(1.0));
        // One item alone shows no count.
        let one = jobs.start("One file");
        let c = Counting { unit: Unit::Mods, bytes: 0, name: &|i: &u32| i.to_string(), outcome: &|_: &u32| Outcome::Done(0) };
        crate::modpack::parallel(&[1u32], &one, c, |_, i| *i);
        assert!(jobs.snapshot()[1].overall.is_none());
    }
}
