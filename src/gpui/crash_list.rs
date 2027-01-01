//! The parts of Logs & crashes an instance and a server share: the tab bar
//! (Crash reports · latest.log · debug.log · Older logs), the list of crash
//! reports with the same failure and its follow-ups folded under one row,
//! the older logs, deleting, sharing on mclo.gs and the card's frame. Each
//! view keeps a [`CrashList`] and says how to show a report ([`Host`]); the
//! card inside the frame is its own.

use crate::log_files;
use crate::selection::{self, KeyAct, Selection};
use crate::widgets;
use crate::widgets::Clickable as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::crashgroup::Role;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How many of the newest reports get a verdict in the list (as Hopper
/// Server does): reading a report means reading the mods too.
const WITH_VERDICT: usize = 25;
/// New verdicts worked out per pass on this PC (each reads a report).
const VERDICTS_PER_PASS: usize = 3;
/// Crashes older than this fold away under "Older crashes" (seconds).
const OLDER_AFTER: i64 = 7 * 86_400;

/// The tab's own tabs, the same for instances and servers (but for
/// Performance).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Crashes,
    Latest,
    Debug,
    /// The older logs in logs/ (packed away by later starts), to delete.
    Older,
    /// How each recorded run went. Instances only.
    Performance,
}

impl Pane {
    pub const ALL: [Pane; 4] = [Pane::Crashes, Pane::Latest, Pane::Debug, Pane::Older];

    /// The log it shows, relative to the game's or server's folder.
    pub fn log(self) -> Option<&'static str> {
        match self {
            Pane::Crashes | Pane::Older | Pane::Performance => None,
            Pane::Latest => Some("logs/latest.log"),
            Pane::Debug => Some("logs/debug.log"),
        }
    }
}

/// A crash report in the list.
#[derive(Clone)]
pub struct Report {
    /// "crash-reports/crash-….txt"
    pub rel: String,
    /// Written, in seconds since the epoch.
    pub modified: i64,
    /// Hopper's one line on it (the newest few only).
    pub verdict: Option<String>,
    /// Its text says it only followed from an earlier error.
    pub follow_up: bool,
    /// A few words beside its time: "after updating Large Meals".
    pub context: Option<String>,
    /// How sure the crash card is, and of how many mods (this PC's reports).
    pub sure: Option<(hopper::crashdetect::Sureness, usize)>,
}

/// A report's row line, context and card sureness, worked out once.
pub(crate) type Verdicts = (String, Option<String>, Option<(hopper::crashdetect::Sureness, usize)>);

/// What a game's or server's crash list holds; each view keeps one.
pub struct CrashList {
    /// A server's (else a game's): how reports are read.
    server: bool,
    /// Crash reports, newest first; `None` while the first list loads.
    pub reports: Option<Result<Vec<Report>, String>>,
    /// Verdicts on this PC's reports already worked out, by report and
    /// time (a report doesn't change once written).
    verdicts: HashMap<(String, i64), Verdicts>,
    /// The report shown beside the list.
    pub picked: Option<String>,
    /// The reports picked with Ctrl / Shift (the shown one alone else).
    pub sel: Selection,
    /// Rows whose folded reports show.
    folds_open: HashSet<String>,
    /// "Older crashes" is open.
    older_open: bool,
    pub focus: FocusHandle,
    /// The older logs; `None` until the pane first opens.
    pub old: Option<Result<Vec<log_files::OldLog>, String>>,
    old_sel: Selection,
    old_focus: FocusHandle,
    /// mclo.gs links by file; `None` while uploading.
    shared: HashMap<String, Option<Result<String, String>>>,
    /// Share with the user and player name left in.
    pub keep_names: bool,
    /// The log pane's toolbar fitted to its room (see [`log_toolbar`]).
    pub log_fit: widgets::Fit,
    /// How many times each list row's failure came, and the first time
    /// (for the card's header).
    times: HashMap<String, (usize, i64)>,
    _list: Option<Task<()>>,
}

impl CrashList {
    pub fn new(server: bool, cx: &mut App) -> Self {
        Self {
            server,
            reports: None,
            verdicts: HashMap::new(),
            picked: None,
            sel: Selection::new(),
            folds_open: HashSet::new(),
            older_open: false,
            focus: cx.focus_handle(),
            old: None,
            old_sel: Selection::new(),
            old_focus: cx.focus_handle(),
            shared: HashMap::new(),
            keep_names: false,
            log_fit: Default::default(),
            times: HashMap::new(),
            _list: None,
        }
    }

    /// Another game or server: forget everything.
    pub fn reset(&mut self) {
        self.reports = None;
        self.verdicts.clear();
        self.picked = None;
        self.sel.clear();
        self.folds_open.clear();
        self.older_open = false;
        self.old = None;
        self.old_sel.clear();
        self.shared.clear();
        self.times.clear();
        self._list = None;
    }

    /// The tab went away: stop looking.
    pub fn stop(&mut self) {
        self._list = None;
    }

    pub fn count(&self) -> usize {
        match &self.reports {
            Some(Ok(l)) => l.len(),
            _ => 0,
        }
    }

    /// The newest report's path under the folder.
    pub fn newest(&self) -> Option<&str> {
        match &self.reports {
            Some(Ok(l)) => l.first().map(|r| r.rel.as_str()),
            _ => None,
        }
    }

    pub fn report(&self, rel: &str) -> Option<&Report> {
        match &self.reports {
            Some(Ok(l)) => l.iter().find(|r| r.rel == rel),
            _ => None,
        }
    }

    /// How many times the shown row's failure came and the first time,
    /// when more than once.
    pub fn times(&self, rel: &str) -> Option<(usize, i64)> {
        self.times.get(rel).copied().filter(|(n, _)| *n > 1)
    }

    /// Files went: forget them.
    pub fn forget(&mut self, rels: &[String]) {
        for r in rels {
            self.shared.remove(r);
            self.sel.keys_mut().remove(r);
            self.old_sel.keys_mut().remove(r);
        }
        if let Some(Ok(l)) = &mut self.reports {
            l.retain(|r| !rels.contains(&r.rel));
        }
        if self.picked.as_ref().is_some_and(|p| rels.contains(p)) {
            self.picked = None;
        }
        self.old_sel.clear();
        self.old = None;
    }
}

/// A view that shows a [`CrashList`].
pub trait Host: Sized + 'static {
    fn list(&self) -> &CrashList;
    fn list_mut(&mut self) -> &mut CrashList;
    fn root(&self) -> Option<PathBuf>;
    /// Shows report `rel` beside the list (reading it the first time).
    fn pick(&mut self, rel: String, cx: &mut Context<Self>);
    /// The game or server runs (the log it writes can't be deleted).
    fn running(&self, cx: &App) -> bool;
    /// Files went (`rels`, or a whole kind when empty): look again.
    fn after_delete(&mut self, rels: &[String], cx: &mut Context<Self>);
    /// The player's name, hidden when sharing.
    fn player(&self, _cx: &App) -> Option<String> {
        None
    }
    /// The share row's tick box: what it keeps.
    fn keep_label(&self) -> &'static str {
        "Keep my user and player name"
    }
}

/// "crash-2026-11-04_14.54.48-server.txt" from its relative path.
pub fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// The tab bar: "Crash reports 17 · latest.log · debug.log · Older logs" (and
/// "Performance" with `perf`), in the house underline tabs (the kit's small
/// tab bar cut the labels' descenders off at a big zoom).
#[allow(clippy::too_many_arguments)]
pub fn tabs<V: Host>(id: &'static str, pane: Pane, count: usize, live: bool, perf: bool, cx: &mut Context<V>, on: impl Fn(&mut V, Pane, &mut Context<V>) + 'static) -> AnyElement {
    let mut panes = Pane::ALL.to_vec();
    let mut tabs = vec![
        (SharedString::from("Crash reports"), (count > 0).then_some(count)),
        (SharedString::from(if live { "latest.log · live" } else { "latest.log" }), None),
        (SharedString::from("debug.log"), None),
        (SharedString::from("Older logs"), None),
    ];
    if perf {
        panes.push(Pane::Performance);
        tabs.push((SharedString::from("Performance"), None));
    }
    let ix = panes.iter().position(|p| *p == pane).unwrap_or(0);
    let view = cx.entity();
    let on = std::rc::Rc::new(on);
    widgets::underline_tabs(id, tabs, ix, move |&i: &usize, _, cx| {
        let on = on.clone();
        view.update(cx, |this, cx| on(this, panes[i], cx));
    }, cx)
    .into_any_element()
}

// ---- Reading, off the UI thread ------------------------------------------

/// Lists the crash reports now and every few seconds while shown. A new
/// list keeps the report shown when it is still there, else shows the
/// newest one that isn't folded away.
pub fn watch<V: Host>(this: &mut V, cx: &mut Context<V>) {
    let Some(root) = this.root() else { return };
    let server = this.list().server;
    let task = cx.spawn(async move |view: WeakEntity<V>, cx: &mut AsyncApp| {
        loop {
            let Ok(known) = view.update(cx, |this, _| this.list().verdicts.clone()) else { return };
            let r = root.clone();
            let got = cx.background_spawn(async move { list_reports(&r, known, server) }).await;
            let alive = view.update(cx, |this, cx| {
                if this.root().as_ref() != Some(&root) {
                    return false;
                }
                let l = this.list_mut();
                let list = match got {
                    Ok((list, verdicts)) => {
                        l.verdicts = verdicts;
                        Ok(list)
                    }
                    Err(e) => Err(e),
                };
                // A failed poll keeps the list already shown.
                if list.is_err() && matches!(l.reports, Some(Ok(_))) {
                    return true;
                }
                let pick = match (&list, &l.reports) {
                    (Ok(v), Some(Ok(old))) => pick_after_poll(Some(old), v, l.picked.as_deref()),
                    (Ok(v), _) => pick_after_poll(None, v, l.picked.as_deref()),
                    _ => None,
                };
                l.reports = Some(list);
                if let Some(p) = pick {
                    this.pick(p, cx);
                }
                cx.notify();
                true
            });
            if !matches!(alive, Ok(true)) {
                return;
            }
            // Verdicts still to work out: the next pass right away.
            let more = view
                .update(cx, |this, _| {
                    let l = this.list();
                    matches!(&l.reports, Some(Ok(v)) if v.iter().take(WITH_VERDICT).any(|r| !l.verdicts.contains_key(&(r.rel.clone(), r.modified))))
                })
                .unwrap_or(false);
            let wait = if more && !hopper::hopperd::is_remote_root(&root) { 0 } else { 10 };
            cx.background_executor().timer(Duration::from_secs(wait)).await;
        }
    });
    this.list_mut()._list = Some(task);
}

/// Opening the crash reports (the tab, or its sub-tab): forget what an
/// earlier visit left picked and show the newest row, so a player never
/// lands on an older crash than the one at the top. Before the first list
/// is in, nothing is picked and the first poll picks the newest.
pub fn open_newest<V: Host>(this: &mut V, cx: &mut Context<V>) {
    let l = this.list_mut();
    l.picked = None;
    l.sel.clear();
    let pick = match &l.reports {
        Some(Ok(v)) => first_shown(v),
        _ => None,
    };
    if let Some(p) = pick {
        this.pick(p, cx);
    }
}

/// What a new list picks. The report shown stays while it is still there
/// (the player's own choice sticks), unless a report that wasn't in the
/// last list is now the newest row: then the crash that just came shows.
/// Picks by file, not by position, so a new row above can't shift it.
fn pick_after_poll(old: Option<&[Report]>, new: &[Report], picked: Option<&str>) -> Option<String> {
    let top = first_shown(new)?;
    if !picked.is_some_and(|p| new.iter().any(|r| r.rel == p)) {
        return Some(top);
    }
    // The first list isn't "new": nothing was there to compare with.
    let arrived = old.is_some_and(|o| !o.iter().any(|r| r.rel == top));
    (arrived && picked != Some(top.as_str())).then_some(top)
}

/// The report a list opens on: the newest row (a folded report's row is
/// the one that explains it).
fn first_shown(list: &[Report]) -> Option<String> {
    let roles = roles(list);
    let i = (0..list.len()).find(|&i| matches!(roles[i], Role::Plain | Role::Lead(_)))?;
    Some(list[i].rel.clone())
}

fn roles(list: &[Report]) -> Vec<Role> {
    let items: Vec<hopper::crashgroup::Item> =
        list.iter().map(|r| hopper::crashgroup::Item { modified: r.modified, follow_up: r.follow_up, verdict: r.verdict.as_deref() }).collect();
    hopper::crashgroup::group(&items)
}

/// The newest `n` crashes of the server in `root`, for its Overview: reports
/// that only follow from an earlier one are left out. `known` as for
/// [`list_reports`]: the first call only lists them.
pub(crate) fn newest(root: &Path, known: HashMap<(String, i64), Verdicts>, n: usize) -> Result<(Vec<Report>, HashMap<(String, i64), Verdicts>), String> {
    let (mut list, known) = list_reports(root, known, true)?;
    list.sort_by_key(|r| std::cmp::Reverse(r.modified));
    list.retain(|r| !r.follow_up);
    list.truncate(n);
    Ok((list, known))
}

/// The crash reports of a game or server, newest first, the newest few with
/// a verdict. On this PC the verdicts are worked out here (`known` has the
/// ones already done, returned with the new ones); Hopper Server sends its
/// own.
#[allow(clippy::type_complexity)]
fn list_reports(root: &Path, mut known: HashMap<(String, i64), Verdicts>, server: bool) -> Result<(Vec<Report>, HashMap<(String, i64), Verdicts>), String> {
    if let Some(l) = hopper::hopperd::locate(root) {
        let (c, id, _) = l.map_err(|e| format!("{e:#}"))?;
        let list = c.crashes(&id).map_err(|e| format!("{e:#}"))?;
        let reports = list.into_iter().map(|(rel, modified, verdict, follow_up, context)| Report { rel, modified: modified as i64, verdict, follow_up, context, sure: None }).collect();
        return Ok((reports, known));
    }
    // Over SFTP / FTP: fetch what changed into Hopper's copy first.
    let _ = hopper::remotefs::refresh_path(&root.join("crash-reports"));
    let mods = root.join("mods");
    // Crash reports and stuck starts' saved dumps, each once.
    let mut files = hopper::logs::crash_reports(root);
    files.extend(hopper::stuckfile::dumps(root));
    files.sort();
    files.dedup();
    let mut reports: Vec<Report> = files
        .into_iter()
        .filter(|p| p.is_file())
        .map(|p| {
            let modified = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            Report { rel: format!("crash-reports/{}", p.file_name().unwrap_or_default().to_string_lossy()), modified, verdict: None, follow_up: false, context: None, sure: None }
        })
        .collect();
    reports.sort_by(|a, b| b.modified.cmp(&a.modified).then(b.rel.cmp(&a.rel)));
    // A few new verdicts per pass, so the list shows at once and fills in.
    // The first pass only lists them (the first verdict reads every jar).
    let mut budget = if known.is_empty() { 0 } else { VERDICTS_PER_PASS };
    for r in reports.iter_mut().take(WITH_VERDICT) {
        r.follow_up = r.rel.ends_with(".txt") && hopper::crashgroup::is_follow_up_text(&hopper::logs::tail(&root.join(&r.rel), 2 << 20));
        let key = (r.rel.clone(), r.modified);
        let v = match known.get(&key) {
            Some(v) => v.clone(),
            None if budget == 0 => continue,
            None => {
                budget -= 1;
                let path = root.join(&r.rel);
                let c = if server { hopper::crashdetect::server_report(root, &path) } else { hopper::crashdetect::game_report(root, &path) };
                let v = c
                    .map(|c| {
                        // The card's sureness, for the row's chip (the card's words).
                        // Out of memory has none: the cause is known, and it's no mod.
                        let card = hopper::crashdetect::card(root, &c);
                        let sure = (!card.memory).then(|| (card.verdict.sureness(), card.verdict.candidates().len()));
                        (hopper::crashdetect::verdict(&c, &|s| hopper::crashdetect::jar_name(&mods, &s.file_name)), hopper::crashdetect::row_context(&c), sure)
                    })
                    .unwrap_or_default();
                known.insert(key, v.clone());
                v
            }
        };
        r.verdict = Some(v.0).filter(|v| !v.is_empty());
        r.context = v.1;
        r.sure = v.2;
    }
    // Marks the first pass done (no report has an empty path).
    known.entry((String::new(), 0)).or_default();
    Ok((reports, known))
}

// ---- Deleting ------------------------------------------------------------

/// "Delete" on crash reports `rels` (one, or a row with what folds under
/// it); `picked` when they are the rows picked in the list.
pub fn ask_delete<V: Host>(this: &mut V, rels: Vec<String>, picked: bool, window: &mut Window, cx: &mut Context<V>) {
    let Some(root) = this.root() else { return };
    let n = rels.len();
    let (title, what) = if n == 1 {
        ("Delete this crash report?".to_string(), "It".to_string())
    } else if picked {
        (format!("Delete these {n} crash reports?"), "They (with the reports folded under the ones picked)".to_string())
    } else {
        (format!("Delete these {n} crash reports?"), "They are the report and the ones folded under it; they".to_string())
    };
    let body = format!("{what} go to {}, where you can get {} back.", log_files::trash_name(&root), if n == 1 { "it" } else { "them" });
    let running = this.running(cx);
    let view = cx.entity();
    log_files::confirm(window, cx, title, body, move |window, cx| {
        let view = view.clone();
        let (root, rels, shown) = (root.clone(), rels.clone(), rels.clone());
        log_files::run(window, cx, move || log_files::delete(&root, &rels, running), move |cx| {
            view.update(cx, |this, cx| this.after_delete(&shown, cx));
        });
    });
}

/// "Clear all" for crash reports, or the older logs.
pub fn ask_clear<V: Host>(this: &mut V, kind: hopper::crashfiles::Kind, window: &mut Window, cx: &mut Context<V>) {
    let Some(root) = this.root() else { return };
    let crashes = kind == hopper::crashfiles::Kind::Crashes;
    let l = this.list();
    let n = if crashes {
        l.count()
    } else {
        match &l.old {
            Some(Ok(v)) => v.len(),
            _ => 0,
        }
    };
    if n == 0 {
        return;
    }
    let (title, what) = if crashes {
        (format!("Delete all {n} crash reports?"), "They")
    } else {
        (format!("Delete {n} older logs?"), "They (not latest.log or debug.log)")
    };
    let body = format!("{what} go to {}, where you can get them back.", log_files::trash_name(&root));
    let view = cx.entity();
    log_files::confirm(window, cx, title, body, move |window, cx| {
        let view = view.clone();
        let root = root.clone();
        log_files::run(window, cx, move || log_files::clear(&root, kind), move |cx| {
            view.update(cx, |this, cx| this.after_delete(&[], cx));
        });
    });
}

/// "Delete" on older logs `rels` (the one pressed, or those picked).
fn ask_delete_logs<V: Host>(this: &mut V, rels: Vec<String>, window: &mut Window, cx: &mut Context<V>) {
    let Some(root) = this.root() else { return };
    let (title, body) = match rels.as_slice() {
        [one] => ("Delete this log?".to_string(), format!("{} goes to {}, where you can get it back.", file_name(one), log_files::trash_name(&root))),
        _ => (format!("Delete these {} logs?", rels.len()), format!("They go to {}, where you can get them back.", log_files::trash_name(&root))),
    };
    let running = this.running(cx);
    let view = cx.entity();
    log_files::confirm(window, cx, title, body, move |window, cx| {
        let view = view.clone();
        let (root, rels, shown) = (root.clone(), rels.clone(), rels.clone());
        log_files::run(window, cx, move || log_files::delete(&root, &rels, running), move |cx| {
            view.update(cx, |this, cx| this.after_delete(&shown, cx));
        });
    });
}

/// The picked rows with what folds under them, each once, in list order.
fn picked_groups(picked: &[String], groups: &HashMap<String, Vec<String>>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in picked {
        for r in groups.get(p).cloned().unwrap_or_else(|| vec![p.clone()]) {
            if !out.contains(&r) {
                out.push(r);
            }
        }
    }
    out
}

// ---- The list ------------------------------------------------------------

/// The list of crash reports (the left column): Clear all, a row per
/// failure with how many times it came and its follow-ups folded under it,
/// Ctrl / Shift picking, Delete and right-click. `stacked`: it sits above
/// the card on a narrow page and takes the full width.
pub fn list_column<V: Host>(this: &mut V, stacked: bool, cx: &mut Context<V>) -> AnyElement {
    let theme = cx.theme().clone();
    let Some(Ok(list)) = this.list().reports.clone() else { return div().into_any_element() };
    let picked = this.list().picked.clone();
    let roles = roles(&list);
    let folds_open = this.list().folds_open.clone();
    // Folded reports show only when their row is open, or one is the
    // report shown.
    let shown = |i: usize| match &roles[i] {
        Role::FollowUp(Some(lead)) | Role::Repeat(lead) => picked.as_ref() == Some(&list[i].rel) || folds_open.contains(&list[*lead].rel),
        _ => true,
    };
    // Each row's group: deleting a row takes what folds under it.
    let group_of = |i: usize| {
        let mut g = vec![list[i].rel.clone()];
        if let Role::Lead(f) = &roles[i] {
            g.extend(f.iter().map(|&j| list[j].rel.clone()));
        }
        g
    };
    let order: Vec<String> = (0..list.len()).filter(|&i| shown(i)).map(|i| list[i].rel.clone()).collect();
    let groups: HashMap<String, Vec<String>> = (0..list.len()).map(|i| (list[i].rel.clone(), group_of(i))).collect();
    // The card's "4 times since 03:49", for each row and what folds under it.
    let mut times = HashMap::new();
    for i in 0..list.len() {
        if let Role::Lead(f) = &roles[i] {
            let n = hopper::crashgroup::times(&roles, i);
            let first = f.iter().filter(|&&j| matches!(roles[j], Role::Repeat(_))).map(|&j| list[j].modified).min().unwrap_or(list[i].modified);
            for r in std::iter::once(i).chain(f.iter().copied()) {
                times.insert(list[r].rel.clone(), (n, first));
            }
        }
    }
    let l = this.list_mut();
    l.times = times;
    l.sel.retain(&order);
    let many = l.sel.many();
    let sel_order = l.sel.in_order(&order);
    let is_sel = |rel: &str| l.sel.contains(rel);
    // Crashes whose newest report is over a week old fold away at the
    // bottom (only out of sight: nothing is deleted).
    let cutoff = hopper::time::now() - OLDER_AFTER;
    let top = |i: usize| match roles[i] {
        Role::FollowUp(Some(l)) | Role::Repeat(l) => l,
        _ => i,
    };
    let is_old = |i: usize| list[top(i)].modified < cutoff;
    let older_groups = (0..list.len()).filter(|&i| top(i) == i && is_old(i)).count();
    let older_open = l.older_open || picked.as_ref().is_some_and(|p| list.iter().position(|r| &r.rel == p).is_some_and(is_old));
    let this_week = list.iter().filter(|r| r.modified >= cutoff).count();
    let latest = first_shown(&list);
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut old_rows: Vec<AnyElement> = Vec::new();
    for (i, r) in list.iter().enumerate().filter(|(i, _)| shown(*i)) {
        let rows = if is_old(i) { &mut old_rows } else { &mut rows };
        let sel = if many { is_sel(&r.rel) } else { picked.as_ref() == Some(&r.rel) };
        let folded = matches!(roles[i], Role::FollowUp(Some(_)) | Role::Repeat(_));
        let newest = latest.as_ref() == Some(&r.rel);
        // A few words beside the time: what the crash followed, or how often.
        let n = hopper::crashgroup::times(&roles, i);
        let context = r.context.clone().filter(|_| !folded).or_else(|| (n > 1).then(|| format!("happened {n} times")));
        // The row names the mod it blames, with how sure Hopper is beside
        // the time (the same chip words as the card's).
        let (title, sure) = match &roles[i] {
            Role::FollowUp(lead) => (hopper::crashgroup::follow_up_title(lead.and_then(|l| list[l].verdict.as_deref())), None),
            _ => match r.verdict.as_deref() {
                Some(v) => {
                    let rv = hopper::crashgroup::row_verdict(v);
                    (rv.title, rv.certainty)
                }
                None => (file_name(&r.rel).to_string(), None),
            },
        };
        let rel = r.rel.clone();
        // Right-click on a picked row acts on every picked row.
        let menu_group = if many && sel { picked_groups(&sel_order, &groups) } else { group_of(i) };
        let menu_many = many && sel;
        let (menu_view, click_order) = (cx.entity(), order.clone());
        rows.push(
            v_flex()
                .id(("crash-row", i))
                .gap_1()
                .px_2p5()
                .py_2()
                .when(folded, |d| d.pl_6())
                .rounded(theme.radius)
                .clickable(cx)
                .map(|d| if sel { widgets::row_selected(d, cx) } else { d.hover(|s| widgets::row_hover(s, cx)) })
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_sm()
                        .font_semibold()
                        .when(folded || r.verdict.is_none(), |d| d.font_medium().text_color(theme.muted_foreground))
                        .line_clamp(2)
                        .child(title),
                )
                .child(
                    // Time and context are one text that wraps inside itself,
                    // so a narrow list never starts a line with a lone "·".
                    h_flex()
                        .gap_2()
                        .items_start()
                        .when(newest, |d| d.child(div().flex_none().child(widgets::chip(theme.primary).child("Latest"))))
                        .child(
                            div()
                                .child(match context {
                                    Some(t) => format!("{} · {t}", log_files::when(r.modified)),
                                    None => log_files::when(r.modified),
                                })
                                .text_color(theme.muted_foreground)
                                .id(("crash-when", i))
                                .flex_1()
                                .min_w_0()
                                .tooltip({
                                    let full = hopper::time::exact_full(r.modified);
                                    move |w, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(w, cx)
                                })
                                .text_xs(),
                        )
                        .children(match r.sure {
                            Some((s, n)) if r.verdict.is_some() && !matches!(roles[i], Role::FollowUp(_)) => Some(div().flex_none().child(sure_chip(s, n, cx))),
                            _ => sure.map(|c| div().flex_none().child(certainty_chip(c, cx))),
                        }),
                )
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    window.focus(&this.list().focus, cx);
                    if this.list_mut().sel.click(&rel, e.modifiers(), &click_order) {
                        this.pick(rel.clone(), cx);
                    }
                    cx.notify();
                }))
                .context_menu(move |m, _, _| {
                    let (v, g) = (menu_view.clone(), menu_group.clone());
                    let label = if menu_many {
                        format!("Delete {} reports…", g.len())
                    } else if g.len() > 1 {
                        format!("Delete with the {} folded under it…", g.len() - 1)
                    } else {
                        "Delete report…".to_string()
                    };
                    m.item(PopupMenuItem::new(label).icon(IconName::Trash).on_click(move |_, window, cx| {
                        let g = g.clone();
                        v.update(cx, |this, cx| ask_delete(this, g, menu_many, window, cx));
                    }))
                })
                .into_any_element(),
        );
        if let Some(label) = hopper::crashgroup::fold_text(&roles, i) {
            let open = folds_open.contains(&r.rel);
            let lead = r.rel.clone();
            rows.push(
                h_flex()
                    .id(("crash-fold", i))
                    .gap_1()
                    .px_2()
                    .py_1()
                    .pl_5()
                    .rounded(theme.radius)
                    .clickable(cx)
                    .hover(|s| widgets::row_hover(s, cx))
                    .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(theme.muted_foreground))
                    .child(widgets::caption(if open { "Hide them".to_string() } else { label }, cx).text_xs())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let f = &mut this.list_mut().folds_open;
                        if !f.remove(&lead) {
                            f.insert(lead.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
    }
    let bar = many.then(|| {
        let (o, g) = (order.clone(), groups.clone());
        let del = cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
            let rels = picked_groups(&this.list().sel.in_order(&o), &g);
            ask_delete(this, rels, true, window, cx)
        });
        let n = this.list().sel.len();
        let bar = selection::bar(
            "crash-bulk",
            n,
            Vec::new(),
            Some(("Delete".into(), Box::new(del))),
            cx.listener(|this: &mut V, _: &ClickEvent, _, cx| {
                let l = this.list_mut();
                match l.picked.clone() {
                    Some(p) => l.sel.set_one(p),
                    None => l.sel.clear(),
                }
                cx.notify();
            }),
            cx,
        );
        selection::floating("crash-bulk", bar)
    });
    let key_order = order.clone();
    let side = div()
        .id("crash-list")
        .size_full()
        .child(
            v_flex()
                .gap_0p5()
                .pr_3()
                .child(
                    h_flex()
                        .px_2()
                        .pb_1()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .font_semibold()
                                .text_color(theme.muted_foreground)
                                .child(match this_week {
                                    0 => "None this week".to_string(),
                                    1 => "This week · 1 crash".to_string(),
                                    n => format!("This week · {n} crashes"),
                                }),
                        )
                        .child(
                        Button::new("crash-clear")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Trash)
                            .label("Clear all")
                            .tooltip("Deletes every crash report")
                            .on_click(cx.listener(|this, _, window, cx| ask_clear(this, hopper::crashfiles::Kind::Crashes, window, cx))),
                    ),
                )
                .children(rows)
                .when(older_groups > 0, |d| {
                    d.child(
                        h_flex()
                            .id("crash-older")
                            .mt_2()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .rounded(theme.radius)
                            .clickable(cx)
                            .hover(|s| widgets::row_hover(s, cx))
                            .child(Icon::new(if older_open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(theme.muted_foreground))
                            .child(div().text_xs().font_semibold().text_color(theme.muted_foreground).child(format!("Older crashes ({older_groups})")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let l = this.list_mut();
                                l.older_open = !l.older_open;
                                cx.notify();
                            })),
                    )
                    .when(older_open, |d| {
                        d.child(
                            // Not `caption`: it truncates, and this note wraps.
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .px_2()
                                .pb_1()
                                .child("Crashes older than 7 days fold away here. They come back up if they happen again."),
                        )
                        .children(old_rows)
                    })
                })
                // Room under the last row for the bulk bar.
                .when(many, |d| d.pb(rems(4.))),
        )
        .overflow_y_scrollbar();
    div()
        .relative()
        .map(|d| if stacked { d.w_full().border_b_1() } else { d.w(rems(20.)).border_r_1() })
        .border_color(theme.border)
        .flex_none()
        .h_full()
        .track_focus(&this.list().focus)
        .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
            match selection::on_key(&mut this.list_mut().sel, e, &key_order, cx) {
                KeyAct::None => return,
                KeyAct::Delete => {
                    let l = this.list();
                    let rels = picked_groups(&l.sel.in_order(&key_order), &groups);
                    let many = l.sel.many();
                    ask_delete(this, rels, many, window, cx)
                }
                KeyAct::Moved(k) => this.pick(k, cx),
                KeyAct::Changed => {
                    let l = this.list();
                    if let Some(c) = l.sel.cursor().map(str::to_string).filter(|c| l.sel.len() == 1 && l.sel.contains(c)) {
                        this.pick(c, cx);
                    }
                }
            }
            cx.notify();
        }))
        .child(side)
        .children(bar)
        .into_any_element()
}

/// The list beside the card, or what to say instead (loading, can't read,
/// none). `none` is the empty state's line. `report`, the picked report's
/// own text, fills the room under the card.
pub fn split<V: Host>(this: &mut V, card: AnyElement, report: Option<AnyElement>, none: &'static str, cx: &mut Context<V>) -> AnyElement {
    match &this.list().reports {
        None => return widgets::skeleton_rows(6, rems(2.75), cx).into_any_element(),
        Some(Err(e)) => {
            return widgets::empty_state(IconName::TriangleAlert, "Can't read the crash reports", Some(e.clone().into()), cx).into_any_element();
        }
        Some(Ok(l)) if l.is_empty() => {
            return widgets::empty_state(IconName::CircleCheck, "No crash reports", Some(none.into()), cx).into_any_element();
        }
        Some(Ok(_)) => {}
    }
    // Beside a side panel or at a big zoom the card would get a sliver and
    // cut its text off: it goes under a short list instead, and the page
    // scrolls with the report at a fixed height.
    let rem: f32 = cx.theme().font_size.into();
    let stacked = widgets::page_room_px().is_some_and(|room| room < 55. * rem);
    let side = list_column(this, stacked, cx);
    if stacked {
        return v_flex()
            .id("crash-card")
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(div().h(rems(14.)).w_full().flex_none().child(side))
            .child(div().w_full().min_w_0().child(card))
            .children(report.map(|r| v_flex().h(rems(26.)).w_full().flex_none().child(r)))
            .child(div().h_2().flex_none())
            .overflow_y_scrollbar()
            .into_any_element();
    }
    let has_report = report.is_some();
    h_flex()
        .flex_1()
        .min_h_0()
        // Stretched, not `h_full`: on the Servers page the height above is
        // only a least one, a share of it is unknown, and the card grew past
        // the page with no way to scroll it.
        .items_stretch()
        .gap_4()
        .child(side)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .gap_3()
                .child(
                    div()
                        .id("crash-card")
                        .w_full()
                        // With the report under it, the card takes what it
                        // needs up to most of the page and scrolls past that.
                        // A plain scroll, not the scrollbar wrapper: that one
                        // fills its whole max height and leaves a gap above
                        // the report.
                        .map(|d| if has_report { d.flex_none().max_h(relative(0.62)).overflow_y_scroll() } else { d.flex_1().overflow_y_scroll() })
                        .child(div().w_full().child(card)),
                )
                .children(report),
        )
        .into_any_element()
}

// ---- The older logs --------------------------------------------------------

/// Reads the older logs off the UI thread.
pub fn load_old<V: Host>(this: &mut V, cx: &mut Context<V>) {
    let Some(root) = this.root() else { return };
    cx.spawn(async move |view: WeakEntity<V>, cx: &mut AsyncApp| {
        let r = root.clone();
        let got = cx.background_spawn(async move { log_files::old_logs(&r) }).await;
        view.update(cx, |this, cx| {
            if this.root().as_ref() == Some(&root) {
                this.list_mut().old = Some(got);
                cx.notify();
            }
        })
        .ok();
    })
    .detach();
}

/// The older logs, each with its time and size and a delete.
pub fn older_pane<V: Host>(this: &mut V, none: &'static str, cx: &mut Context<V>) -> AnyElement {
    let list = match &this.list().old {
        None => return widgets::skeleton_rows(4, rems(2.), cx).into_any_element(),
        Some(Err(e)) => {
            return widgets::empty_state(IconName::TriangleAlert, "Can't read the logs", Some(e.clone().into()), cx).into_any_element();
        }
        Some(Ok(l)) if l.is_empty() => {
            return widgets::empty_state(IconName::CircleCheck, "No older logs", Some(none.into()), cx).into_any_element();
        }
        Some(Ok(l)) => l.iter().map(|f| (f.rel.clone(), f.modified, f.size)).collect::<Vec<_>>(),
    };
    let radius = cx.theme().radius;
    let order: Vec<String> = list.iter().map(|f| f.0.clone()).collect();
    this.list_mut().old_sel.retain(&order);
    let rows: Vec<AnyElement> = list
        .iter()
        .enumerate()
        .map(|(i, (rel, modified, size))| {
            let (del_rel, click_rel) = (rel.clone(), rel.clone());
            let sel = this.list().old_sel.contains(rel);
            let order = order.clone();
            h_flex()
                .id(("old-log", i))
                .gap_3()
                .px_2()
                .py_1p5()
                .rounded(radius)
                .clickable(cx)
                .map(|d| if sel { widgets::row_selected(d, cx) } else { d.hover(|s| widgets::row_hover(s, cx)) })
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    this.list_mut().old_sel.click(&click_rel, e.modifiers(), &order);
                    window.focus(&this.list().old_focus, cx);
                    cx.notify();
                }))
                .child(div().flex_1().min_w_0().truncate().text_sm().child(file_name(rel).to_string()))
                .child(
                    widgets::caption(log_files::when(*modified), cx)
                        .id(("old-log-when", i))
                        .tooltip({
                            let full = hopper::time::exact_full(*modified);
                            move |w, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(w, cx)
                        })
                        .text_xs(),
                )
                .child(widgets::caption(log_files::size(*size), cx).text_xs().w(rems(5.)))
                .child(
                    Button::new(("old-log-del", i))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Trash)
                        .tooltip("Delete this log")
                        .on_click(cx.listener(move |this, _, window, cx| ask_delete_logs(this, vec![del_rel.clone()], window, cx))),
                )
                .into_any_element()
        })
        .collect();
    let bar = this.list().old_sel.many().then(|| {
        let o = order.clone();
        let del = cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
            let rels = this.list().old_sel.in_order(&o);
            ask_delete_logs(this, rels, window, cx)
        });
        let bar = selection::bar(
            "old-bulk",
            this.list().old_sel.len(),
            Vec::new(),
            Some(("Delete".into(), Box::new(del))),
            cx.listener(|this: &mut V, _: &ClickEvent, _, cx| {
                this.list_mut().old_sel.clear();
                cx.notify();
            }),
            cx,
        );
        selection::floating("old-bulk", bar)
    });
    let key_order = order.clone();
    v_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap_2()
        .child(
            h_flex().child(div().flex_1()).child(
                Button::new("old-clear")
                    .small()
                    .outline()
                    .icon(IconName::Trash)
                    .label("Clear old logs")
                    .tooltip("Deletes every older log; latest.log, debug.log and logs still being written stay")
                    .on_click(cx.listener(|this, _, window, cx| ask_clear(this, hopper::crashfiles::Kind::Logs, window, cx))),
            ),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .track_focus(&this.list().old_focus)
                .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                    match selection::on_key(&mut this.list_mut().old_sel, e, &key_order, cx) {
                        KeyAct::None => return,
                        KeyAct::Delete => {
                            let rels = this.list().old_sel.in_order(&key_order);
                            ask_delete_logs(this, rels, window, cx)
                        }
                        KeyAct::Changed | KeyAct::Moved(_) => {}
                    }
                    cx.notify();
                }))
                .child(div().id("old-logs").size_full().child(v_flex().gap_0p5().children(rows)).overflow_y_scrollbar())
                .children(bar),
        )
        .into_any_element()
}

// ---- Sharing -------------------------------------------------------------

/// Uploads file `rel` to mclo.gs, cleaned first (IPs and secrets always;
/// user folders and the player's name unless `keep`). Hopper Server does
/// it on its side.
pub(crate) fn share_file(root: &Path, rel: &str, keep: bool, player: Option<&str>) -> anyhow::Result<String> {
    if let Some(l) = hopper::hopperd::locate(root) {
        let (c, id, _) = l?;
        // A main doesn't share a node's logs for it (the main would post
        // the node's file to the web): this PC reads the file through the
        // main and shares it itself, as for a server on this PC.
        if hopper::hopperd::node_of(&id).is_some() {
            anyhow::ensure!(!rel.split(['/', '\\']).any(|p| p == ".." || p.is_empty()), "That isn't one of this server's logs.");
            // Same place under a temp folder, so it's read as a log there.
            let tmp = std::env::temp_dir().join(format!("hopper-share-{}", std::process::id()));
            let read = c.download(&id, rel, &tmp.join(rel)).and_then(|_| hopper::hosting::logshare::read(&tmp, rel));
            let _ = std::fs::remove_dir_all(&tmp);
            return hopper::mclogs::upload(&hopper::hosting::logshare::for_share(&read?, Some(root), keep, player));
        }
        let v = c.post(&format!("/servers/{}/logs/share", hopper::hopperd::enc(&id)), serde_json::json!({ "path": rel, "keep_names": keep }))?;
        return v["url"].as_str().map(str::to_string).ok_or_else(|| anyhow::anyhow!("Hopper Server didn't send a link."));
    }
    let _ = hopper::remotefs::refresh_path(&root.join(rel));
    // A game's crash can come from a file beside the logs (Java's
    // hs_err_pid….log in the instance folder): on this PC, read it as is.
    let text = match hopper::hosting::logshare::read(root, rel) {
        Ok(t) => t,
        Err(_) if !rel.contains("..") && root.join(rel).is_file() => String::from_utf8_lossy(&std::fs::read(root.join(rel))?).into_owned(),
        Err(e) => return Err(e),
    };
    hopper::mclogs::upload(&hopper::hosting::logshare::for_share(&text, Some(root), keep, player))
}

fn share<V: Host>(this: &mut V, rel: String, cx: &mut Context<V>) {
    let Some(root) = this.root() else { return };
    let keep = this.list().keep_names;
    let player = this.player(cx);
    this.list_mut().shared.insert(rel.clone(), None);
    cx.spawn(async move |view: WeakEntity<V>, cx: &mut AsyncApp| {
        let (r, p) = (root.clone(), rel.clone());
        let got = cx.background_spawn(async move { share_file(&r, &p, keep, player.as_deref()) }).await.map_err(|e| format!("{e:#}"));
        view.update(cx, |this, cx| {
            if this.root().as_ref() == Some(&root) {
                this.list_mut().shared.insert(rel, Some(got));
                cx.notify();
            }
        })
        .ok();
    })
    .detach();
    cx.notify();
}

/// A log pane's toolbar, the same for a game's and a server's logs: the
/// search, which lines show (All, Warnings, Errors), "Jump to the first
/// error", how many lines show, then following, line wrap, copy, the Share
/// menu and the folder button. It gives way step by step (levels in
/// [`LOG_BAR_FIT_MAX`]) instead of wrapping on its own; only the last level
/// puts the buttons on a second row.
pub struct LogBar {
    /// Element id prefix, so a game's and a server's panes stay apart.
    pub id: &'static str,
    pub query: Entity<gpui_kit::component::input::InputState>,
    pub show: hopper::logs::Show,
    /// "12 of 3,400 lines" while a filter hides some.
    pub shown: Option<String>,
    pub loading: bool,
    /// The file shown, under the game's or server's folder.
    pub rel: String,
    pub folder_tip: String,
    pub folder: PathBuf,
    /// Keeping to the end as lines come (`None` for a file that doesn't grow).
    pub following: Option<bool>,
    pub wrap: bool,
    /// The log has an error to jump to.
    pub has_error: bool,
}

/// What a log toolbar asks of its view.
#[derive(Clone, Copy)]
pub enum LogAct {
    Show(hopper::logs::Show),
    JumpError,
    Follow(bool),
    Wrap(bool),
    Copy,
}

type ActFn<V> = std::rc::Rc<dyn Fn(&mut V, LogAct, &mut Context<V>)>;

fn act_listener<V: 'static>(on: &ActFn<V>, a: LogAct, cx: &mut Context<V>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let on = on.clone();
    cx.listener(move |this: &mut V, _: &ClickEvent, _, cx| on(this, a, cx))
}

/// The log toolbar's levels for a narrow page (`widgets::Fit`): 1 the
/// jump, follow and wrap buttons as icons, 2 "Share" as its icon and a
/// narrower search, 3 the narrowest search, 4 two rows (search and levels
/// over the buttons), for a big zoom where even the icons don't fit one row.
pub const LOG_BAR_FIT_MAX: usize = 4;

pub fn log_toolbar<V: Host>(this: &V, bar: LogBar, on: impl Fn(&mut V, LogAct, &mut Context<V>) + 'static, cx: &mut Context<V>) -> AnyElement {
    use hopper::logs::Show;
    let lv = this.list().log_fit.level();
    let on: ActFn<V> = std::rc::Rc::new(on);
    let share = share_menu(this, &bar.rel, None, lv >= 2, cx);
    let dir = bar.folder;
    let key = widgets::fit_key([bar.rel.as_str(), bar.shown.as_deref().unwrap_or("")]);
    let view = cx.entity();
    let seg_on = on.clone();
    let shows = [Show::All, Show::Warnings, Show::Errors];
    let levels = widgets::Segmented::new(SharedString::from(format!("{}log-show", bar.id)))
        .child(widgets::SegItem::new().label("All"))
        .child(widgets::SegItem::new().label("Warnings"))
        .child(widgets::SegItem::new().label("Errors"))
        .selected_index(shows.iter().position(|s| *s == bar.show).unwrap_or(0))
        .on_click(move |&i: &usize, _, cx| {
            let on = seg_on.clone();
            view.update(cx, |this, cx| on(this, LogAct::Show(shows[i]), cx));
        });
    let icons = lv >= 1;
    let two_rows = lv >= 4;
    let search = div()
        .map(|d| match lv {
            0 | 1 => d.flex_none().w(rems(16.)),
            2 => d.flex_none().w(rems(12.)),
            3 => d.flex_none().w(rems(9.)),
            _ => d.flex_1().min_w(rems(6.)),
        })
        .child(widgets::search_input(&bar.query).small().cleanable(true));
    let levels = div().flex_none().child(levels);
    let mut head = Some((search, levels));
    let row = h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .when(!two_rows, |r| match head.take() {
            Some((s, l)) => r.child(s).child(l),
            None => r,
        })
        .child(widgets::fit_label(
            Button::new(SharedString::from(format!("{}log-jump", bar.id)))
                .small()
                .outline()
                .icon(IconName::ArrowDown)
                .disabled(!bar.has_error)
                .on_click(act_listener(&on, LogAct::JumpError, cx)),
            "Jump to the first error",
            icons,
        ))
        .when_some(bar.shown, |r, s| r.child(widgets::caption(s, cx).text_xs().flex_none()))
        .when(bar.loading, |r| r.child(Spinner::new().xsmall()))
        .child(div().flex_1())
        .when_some(bar.following, |r, f| {
            r.child(
                widgets::toggle_chip_fit(SharedString::from(format!("{}log-follow", bar.id)), if f { "Following" } else { "Paused" }, (!icons).then_some(if f { "Following" } else { "Paused" }), if f { IconName::Play } else { IconName::Pause }, f, cx)
                    .tooltip(if f { "New lines keep the view at the end. Click to pause." } else { "Paused: new lines don't move the view. Click to follow them." })
                    .on_click(act_listener(&on, LogAct::Follow(!f), cx)),
            )
        })
        .child(
            widgets::toggle_chip_fit(SharedString::from(format!("{}log-wrap", bar.id)), "Wrap lines", (!icons).then_some("Wrap"), IconName::CornerDownLeft, bar.wrap, cx)
                .on_click(act_listener(&on, LogAct::Wrap(!bar.wrap), cx)),
        )
        .child(
            Button::new(SharedString::from(format!("{}log-copy", bar.id)))
                .small()
                .ghost()
                .icon(IconName::Copy)
                .tooltip("Copy the lines shown")
                .on_click(act_listener(&on, LogAct::Copy, cx)),
        )
        .child(share)
        .child(
            Button::new(SharedString::from(format!("{}logs-folder", bar.id)))
                .small()
                .ghost()
                .icon(IconName::FolderOpen)
                .tooltip(bar.folder_tip)
                .on_click(move |_, _, _| crate::store::open_path(&dir)),
        );
    // The search and levels get their own row above the buttons; both rows
    // are filled from the room Fit gives its last level.
    let row = match head {
        Some((search, levels)) => v_flex().w_full().gap_2().child(h_flex().w_full().items_center().gap_2().child(search).child(levels)).child(row).into_any_element(),
        None => row.into_any_element(),
    };
    this.list().log_fit.wrap(SharedString::from(format!("{}log-bar-fit", bar.id)), row, LOG_BAR_FIT_MAX, key, cx.entity_id()).into_any_element()
}

/// "Share ▾" for file `rel`: upload to mclo.gs, whether to keep names, and
/// for a crash report (`report`: its headline) "Report a wrong cause",
/// which opens Hopper's bug form titled "Crash: <headline>" (nothing is
/// attached: the form asks for the mclo.gs link). Once shared, the link
/// and a copy button sit beside it. `icon_only` for a narrow toolbar.
pub fn share_menu<V: Host>(this: &V, rel: &str, report: Option<&str>, icon_only: bool, cx: &mut Context<V>) -> AnyElement {
    share_button(this, rel, report, (!icon_only).then_some("Share"), true, cx)
}

/// [`share_menu`] with its own words, as a quiet button (the crash card's
/// "Share with someone who can help").
pub fn share_menu_labeled<V: Host>(this: &V, rel: &str, report: Option<&str>, label: &'static str, cx: &mut Context<V>) -> AnyElement {
    share_button(this, rel, report, Some(label), false, cx)
}

/// A share's outcome beside its button: uploading, the link and Copy, or
/// why it failed. `None` outside: nothing shared yet.
pub fn share_status(shared: Option<&Option<Result<String, String>>>, cx: &App) -> Option<AnyElement> {
    match shared {
        Some(None) => Some(h_flex().gap_2().child(Spinner::new().small()).child(widgets::caption("Uploading", cx)).into_any_element()),
        Some(Some(Ok(url))) => {
            let (u1, u2) = (url.clone(), url.clone());
            Some(
                h_flex()
                    .gap_1()
                    .min_w_0()
                    .child(Button::new("shared-link").link().small().label(url.clone()).on_click(move |_, _, cx| cx.open_url(&u1)))
                    .child(
                        Button::new("shared-copy")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .tooltip("Copy link")
                            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(u2.clone()))),
                    )
                    .into_any_element(),
            )
        }
        Some(Some(Err(e))) => Some(div().text_sm().text_color(cx.theme().danger).line_clamp(2).child(e.clone()).into_any_element()),
        None => None,
    }
}

/// The share menu's items: share, the tick box for what's kept, and what
/// becomes of the file.
pub fn share_items(
    menu: PopupMenu,
    keep: bool,
    keep_label: &'static str,
    share: impl Fn(&mut App) + 'static,
    set_keep: impl Fn(bool, &mut App) + 'static,
) -> PopupMenu {
    menu.item(PopupMenuItem::new("Share on mclo.gs").icon(IconName::Share2).on_click(move |_, _, cx| share(cx)))
        .item(PopupMenuItem::new(keep_label).checked(keep).on_click(move |_, _, cx| set_keep(!keep, cx)))
        .label("It becomes public. IPs and passwords are always hidden first.")
}

fn share_button<V: Host>(this: &V, rel: &str, report: Option<&str>, label: Option<&'static str>, outline: bool, cx: &mut Context<V>) -> AnyElement {
    let icon_only = label.is_none();
    let status = share_status(this.list().shared.get(rel), cx);
    let view = cx.entity();
    let (p, keep, keep_label) = (rel.to_string(), this.list().keep_names, this.keep_label());
    let title = report.map(|h| {
        let h = h.trim();
        format!("Crash: {}", if h.is_empty() { "the game or server crashed" } else { h })
    });
    let button = Button::new(SharedString::from(format!("share-menu:{rel}")))
        .when(outline, |b| b.small().outline())
        .when(!outline, |b| b.ghost())
        .icon(IconName::Share2)
        .when_some(label, |b, l| b.label(l))
        .tooltip("Share this file on mclo.gs, or report a crash Hopper read wrong")
        // The kit squares an icon-only button, which cut the caret in half.
        .dropdown_caret(!icon_only)
        .dropdown_menu(move |menu, _, _| {
            let (v1, v2, p1) = (view.clone(), view.clone(), p.clone());
            let menu = share_items(
                menu,
                keep,
                keep_label,
                move |cx| {
                    let p = p1.clone();
                    v1.update(cx, |this, cx| share(this, p, cx));
                },
                move |keep, cx| {
                    v2.update(cx, |this, cx| {
                        this.list_mut().keep_names = keep;
                        cx.notify();
                    })
                },
            );
            match title.clone() {
                Some(t) => menu.separator().item(PopupMenuItem::new("Report a wrong cause to Hopper").icon(IconName::Bug).on_click(move |_, _, cx| {
                    use hopper::report::{App, issue_url};
                    cx.open_url(&issue_url(App::Hopper, hopper::selfupdate::CURRENT, Some(&t)))
                })),
                None => menu,
            }
        });
    h_flex().gap_2().min_w_0().items_center().children(status).child(button).into_any_element()
}

// ---- The card's frame -------------------------------------------------------

/// A crash card's box: a plain bordered panel. The danger colour is only on
/// the head's chip, so the words, not a red frame, say what happened.
pub fn frame(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex().w_full().gap_3().p_5().rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.background)
}

/// The card's first line: a "The server crashed" chip, the time and "4
/// times since 03:49", then `buttons` on the right.
pub fn card_head(title: impl Into<SharedString>, when: i64, times: Option<(usize, i64)>, buttons: Vec<AnyElement>, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .gap_2()
        .flex_wrap()
        .items_center()
        .child(
            h_flex()
                .flex_none()
                .gap_1p5()
                .px_2()
                .py_0p5()
                .rounded(crate::theme::radius_sm())
                .bg(theme.danger.opacity(widgets::alpha::TINT))
                .text_color(crate::theme::chip_ink(theme.danger))
                .text_sm()
                .font_semibold()
                .child(Icon::new(IconName::TriangleAlert).xsmall())
                .child(title.into()),
        )
        .when(when > 0, |d| {
            d.child(
                widgets::caption(log_files::when(when), cx)
                    .id("crash-head-when")
                    .tooltip({
                        let full = hopper::time::exact_full(when);
                        move |w, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(w, cx)
                    }),
            )
        })
        .when_some(times, |d, (n, first)| {
            d.child(widgets::chip(theme.danger).child(format!("{n} times since {}", hopper::time::exact(first).trim_start_matches("Today · "))))
        })
        .child(div().flex_1())
        .children(buttons)
}

/// A row's chip in the crash card's words: "Sure", "Most likely", "One of
/// 3", "Not sure" (as Hopper Server's list).
fn sure_chip(s: hopper::crashdetect::Sureness, n: usize, cx: &App) -> AnyElement {
    use hopper::crashdetect::Sureness;
    let theme = cx.theme();
    let color = match s {
        Sureness::Sure => theme.success,
        Sureness::Narrowed => theme.warning,
        Sureness::Unsure => theme.muted_foreground,
    };
    widgets::chip(color).child(sure_word(s, n)).into_any_element()
}

fn sure_word(s: hopper::crashdetect::Sureness, n: usize) -> String {
    use hopper::crashdetect::Sureness;
    match s {
        Sureness::Sure => "Sure".to_string(),
        Sureness::Narrowed if n <= 1 => "Most likely".to_string(),
        Sureness::Narrowed => format!("One of {n}"),
        Sureness::Unsure => "Not sure".to_string(),
    }
}

/// How sure Hopper is of a report's cause, in the words of its list chip.
pub fn sure_text(r: &Report) -> Option<String> {
    let verdict = r.verdict.as_deref()?;
    match r.sure {
        Some((s, n)) => Some(sure_word(s, n)),
        None => hopper::crashgroup::row_verdict(verdict).certainty.map(|c| c.word().to_string()),
    }
}

/// How sure Hopper is of a list row's cause (a Hopper Server's list).
fn certainty_chip(c: hopper::crashdetect::Certainty, cx: &App) -> AnyElement {
    use hopper::crashdetect::Certainty;
    let theme = cx.theme();
    let color = match c {
        Certainty::Certain => theme.success,
        Certainty::Likely => theme.warning,
        Certainty::Possible => theme.muted_foreground,
    };
    widgets::chip(color).child(c.word()).into_any_element()
}

/// "Open report" for a crash report file.
pub fn open_button(path: PathBuf) -> AnyElement {
    Button::new("crash-open-report")
        .small()
        .outline()
        .icon(IconName::FileText)
        .label("Open report")
        .tooltip("Opens the crash report file")
        .on_click(move |_, _, _| crate::store::open_path(&path))
        .into_any_element()
}

/// The quiet line under a card whose report only has a follow-up error:
/// where the cause shown came from.
pub fn follow_up_note(c: &hopper::crashdetect::Crash, cx: &App) -> Option<AnyElement> {
    let n = hopper::crashdetect::follow_up_note(c)?;
    let theme = cx.theme();
    Some(
        h_flex()
            .gap_2()
            .items_start()
            .child(Icon::new(IconName::Info).xsmall().mt_0p5().text_color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().text_xs().text_color(theme.muted_foreground).whitespace_normal().child(n))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    // Named, not `*`: the glob would bring in gpui's own `test` macro.
    use super::{Report, pick_after_poll};

    fn rep(rel: &str, modified: i64) -> Report {
        Report { rel: rel.into(), modified, verdict: None, follow_up: false, context: None, sure: None }
    }

    #[test]
    fn nothing_shown_yet_shows_the_newest() {
        let new = [rep("crash-reports/b.txt", 20), rep("crash-reports/a.txt", 10)];
        assert_eq!(pick_after_poll(None, &new, None).as_deref(), Some("crash-reports/b.txt"));
    }

    #[test]
    fn the_players_choice_sticks_while_the_list_is_the_same() {
        let list = [rep("crash-reports/b.txt", 20), rep("crash-reports/a.txt", 10)];
        assert_eq!(pick_after_poll(Some(&list), &list, Some("crash-reports/a.txt")), None);
    }

    #[test]
    fn a_crash_that_just_came_shows_even_over_an_older_pick() {
        // The report: the list led with the 02:35 one, the 02:33 one stayed shown.
        let old = [rep("crash-reports/a.txt", 10)];
        let new = [rep("crash-reports/b.txt", 20), rep("crash-reports/a.txt", 10)];
        assert_eq!(pick_after_poll(Some(&old), &new, Some("crash-reports/a.txt")).as_deref(), Some("crash-reports/b.txt"));
    }

    #[test]
    fn a_deleted_pick_falls_back_to_the_newest() {
        let old = [rep("crash-reports/b.txt", 20), rep("crash-reports/a.txt", 10)];
        let new = [rep("crash-reports/b.txt", 20)];
        assert_eq!(pick_after_poll(Some(&old), &new, Some("crash-reports/a.txt")).as_deref(), Some("crash-reports/b.txt"));
    }

    #[test]
    fn a_pick_is_kept_by_file_when_a_row_is_deleted_above_it() {
        let old = [rep("crash-reports/c.txt", 30), rep("crash-reports/b.txt", 20), rep("crash-reports/a.txt", 10)];
        let new = [rep("crash-reports/b.txt", 20), rep("crash-reports/a.txt", 10)];
        assert_eq!(pick_after_poll(Some(&old), &new, Some("crash-reports/a.txt")), None);
    }
}
