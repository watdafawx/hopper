//! A Hopper Server server's Backups tab, like the panel's: make a backup,
//! look inside one and what changed since, restore all or some of it,
//! download it as a zip, delete it; the keep rules, off-site copies, and
//! turning old zips into the new format.

use super::{Load, Target, bytes, get, job, load_state, q};
use crate::selection::{self, KeyAct, Selection};
use crate::store::Store;
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Clone)]
struct Backup {
    name: String,
    at: u64,
    size: u64,
    full: bool,
    kind: String,
    note: String,
    /// Made by an older Hopper Server: a whole zip, not sharing data.
    zip: bool,
    pinned: bool,
    warnings: Vec<String>,
}

/// Per-server backup exclusions.
#[derive(Clone)]
struct Excludes {
    exclude_caches: bool,
    patterns: Vec<String>,
}

impl Default for Excludes {
    fn default() -> Self {
        Excludes { exclude_caches: true, patterns: Vec::new() }
    }
}

/// A place the panel copies backups to (another panel, a folder, SFTP),
/// and how this server's copies there stand.
#[derive(Clone)]
struct Place {
    id: String,
    name: String,
    enabled: bool,
    /// This server's backups are copied there.
    on: bool,
    /// The backups copied there, by name.
    done: Vec<String>,
    last_ok: u64,
    last_error: String,
    pending: u64,
    /// The backup being copied now.
    working: String,
}

/// How many scheduled backups clean up keeps.
#[derive(Clone, Copy)]
struct Keep {
    last: u64,
    daily_days: u64,
    weekly_weeks: u64,
}

struct Data {
    backups: Vec<Backup>,
    total: u64,
    free: u64,
    /// Bytes the old zips take (0: none left).
    zips: u64,
    keep: Keep,
    excludes: Excludes,
    places: Vec<Place>,
    /// The places can be changed (owners only).
    can_edit_places: bool,
}

/// What changed on the server since a backup: what a whole restore would
/// put back (the panel's "Since then").
#[derive(Clone)]
struct Changes {
    changed: Vec<String>,
    removed: Vec<String>,
    added: Vec<String>,
    /// Files the restore this "Before restoring" copy was made for added, not
    /// touched since: restoring the copy moves them to the trash.
    to_trash: Vec<String>,
    /// Those that changed since: they stay.
    kept: Vec<String>,
}

impl Changes {
    fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty() && self.added.is_empty() && self.to_trash.is_empty()
    }
}

/// Changes listed under an open backup before "Show all", as desktop's
/// instance backups and the panel show them.
const SHOWN: usize = 8;

/// A top-level folder or file inside a backup.
#[derive(Clone)]
struct Item {
    /// What to restore: `world/` for a folder, the path for a file.
    path: String,
    files: usize,
    size: u64,
}

/// What a backup row folds away as its list gets narrower (beside the
/// "Inside the backup" panel, at a big zoom), in this order. Every level
/// keeps the row two lines high, so a long list's rows stay one height.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct RowFit {
    /// "Restore" has its word, else it's an icon.
    restore_word: bool,
    /// The size sits before the buttons, else it joins the second line.
    size_beside: bool,
    /// The off-site copies chip has its words, else it's an icon.
    copies_words: bool,
    /// "Everything" / "Worlds only" and the kind chips, else the icon in
    /// front says which (tooltip) and the kind joins the second line.
    chips: bool,
    /// Download and Delete sit behind a ⋯ menu.
    menu: bool,
}

const ROW_LEVELS: [RowFit; 5] = [
    RowFit { restore_word: true, size_beside: true, copies_words: true, chips: true, menu: false },
    RowFit { restore_word: false, size_beside: true, copies_words: true, chips: true, menu: false },
    RowFit { restore_word: false, size_beside: false, copies_words: false, chips: true, menu: false },
    RowFit { restore_word: false, size_beside: false, copies_words: false, chips: false, menu: false },
    RowFit { restore_word: false, size_beside: false, copies_words: false, chips: false, menu: true },
];

/// The text of a backup row, as lengths, to work out how wide it needs to be.
#[derive(Clone, Copy, Default, Debug)]
struct RowParts {
    /// Characters of the time ("31 min ago", "2026-11-12 14:30").
    time: usize,
    /// Characters of the kind chip ("auto"); 0 for none.
    kind: usize,
    zip: bool,
    /// Characters of the copies chip; 0 for none.
    copies: usize,
    /// Characters of the size ("19 KB").
    size: usize,
}

/// The chip on a backup Hopper made itself, as on Hopper Server.
const AUTO: &str = "auto";
/// Under the header while the server runs.
pub(crate) const RESTORE_WAITS: &str = "Stop the server to restore a backup.";

fn automatic(kind: &str) -> bool {
    !kind.is_empty() && kind != "manual"
}

/// What a backup without a note is called, in Hopper Server's words.
fn kind_title(kind: &str) -> &'static str {
    match kind {
        "scheduled" => "Scheduled backup",
        "safety" => "Before a change",
        _ => "Backup",
    }
}

/// What a whole restore does, in the words Hopper Server's dialog uses.
/// `full`: the backup holds everything, not just the worlds. `trashes`:
/// files an earlier restore added go, so only the "other" ones stay.
fn restore_text(full: bool, trashes: bool) -> String {
    let mut t = "Files in the backup replace the ones on the server. Worlds in it are replaced whole; the current ones are moved aside, not deleted. The server has to be stopped.".to_string();
    if full {
        t.push_str(if trashes { " Other files added since then outside the worlds stay." } else { " Files added since then outside the worlds stay." });
    }
    t
}

/// Whether a page `room` rem wide (None: not known yet) is too narrow for
/// the open backup's contents beside the list: the side panel takes up to
/// 380 px or half the page, and what is left must still hold the most
/// folded row with a long date, with a margin for the page's padding.
fn stacked_at(room: Option<f32>, rem: f32) -> bool {
    let Some(room) = room else { return false };
    let panel = 380. / rem;
    let beside = room - panel.min(room * 0.5) - 1.5;
    let narrowest = RowParts { time: 16, kind: 0, zip: false, copies: 0, size: 8 };
    beside < row_need(ROW_LEVELS.len() - 1, &narrowest)
}

/// Room a row needs at `level` (rem), counted generously: a row that
/// turns out narrower only has a little more room than it needs.
fn row_need(level: usize, p: &RowParts) -> f32 {
    let f = ROW_LEVELS[level.min(ROW_LEVELS.len() - 1)];
    // Measured on screen (text_sm: 0.4 rem a character; an icon button 1.4
    // rem; "Restore" with its icon 4.9), with a tenth to spare.
    const GAP: f32 = 0.75;
    const BUTTON: f32 = 2.0;
    const RESTORE_WORD: f32 = 5.4;
    const CH: f32 = 0.45;
    let chip = |chars: usize| chars as f32 * 0.32 + 1.0;
    let mut line = p.time as f32 * CH;
    if f.chips {
        line += 0.5 + chip(11);
        if p.kind > 0 {
            line += 0.5 + chip(p.kind);
        }
        if p.zip {
            line += 0.5 + chip(3);
        }
    }
    // Row padding, the icon in front, and at least a little of the second line.
    let mut need = 1.5 + 1.0 + GAP + line.max(5.0);
    if p.copies > 0 {
        need += GAP + if f.copies_words { chip(p.copies) + 1.0 } else { 2.0 };
    }
    if f.size_beside {
        need += GAP + p.size as f32 * CH;
    }
    // Pin, Verify, Download and Delete, or the one ⋯ that holds them; then Restore.
    need += if f.menu { GAP + BUTTON } else { 4. * (GAP + BUTTON) };
    need += GAP + if f.restore_word { RESTORE_WORD } else { BUTTON };
    // The list's scrollbar and a margin.
    need + 1.0
}

/// The first level whose row fits `room` rem (the last when none does);
/// 0 when the room isn't known yet.
fn row_level(room: f32, p: &RowParts) -> usize {
    if room <= 0. {
        return 0;
    }
    (0..ROW_LEVELS.len()).find(|&l| row_need(l, p) <= room).unwrap_or(ROW_LEVELS.len() - 1)
}

pub struct BackupsTab {
    store: Entity<Store>,
    /// How wide the backups list is now (px), measured as it's drawn: the
    /// rows fold by it.
    list_w: std::rc::Rc<std::cell::Cell<f32>>,
    target: Option<Target>,
    /// The server is up: a restore waits for it to stop.
    running: bool,
    data: Load<Data>,
    note: Entity<InputState>,
    /// What the panel is doing (making or restoring), while it does it.
    busy: Option<String>,
    error: Option<String>,
    status: Option<String>,
    open: Option<Backup>,
    items: Load<Vec<Item>>,
    /// What changed since the open backup, by its name.
    since: Option<(String, Load<Changes>)>,
    since_all: bool,
    /// Newest, days, weeks: the keep rules while they're edited.
    keep_inputs: [Entity<InputState>; 3],
    keep_edit: bool,
    /// Custom exclude patterns input while exclusions are edited.
    excludes_input: Entity<InputState>,
    /// `Some(include_caches)` while exclusions are edited.
    excludes_edit: Option<bool>,
    /// The places ticked while the off-site copies are edited.
    copies_edit: Option<BTreeSet<String>>,
    /// The ticked items of the open backup.
    picked: Selection,
    /// Backups picked in the list, by name (Ctrl / Shift clicks).
    sel: Selection,
    focus: FocusHandle,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn parse(v: &Value) -> Data {
    let backups = v
        .get("backups")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|b| Backup {
                    name: s(b, "name"),
                    at: n(b, "at"),
                    size: n(b, "size"),
                    full: s(b, "scope") == "full",
                    kind: s(b, "kind"),
                    note: s(b, "note"),
                    zip: s(b, "name").ends_with(".zip"),
                    pinned: b["pinned"].as_bool().unwrap_or(false),
                    warnings: strings(b, "warnings"),
                })
                .collect()
        })
        .unwrap_or_default();
    let places = v
        .get("targets")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|t| Place {
                    id: s(t, "id"),
                    name: s(t, "name"),
                    enabled: t["enabled"].as_bool().unwrap_or(false),
                    on: t["on"].as_bool().unwrap_or(false),
                    done: strings(t, "done"),
                    last_ok: n(t, "last_ok"),
                    last_error: s(t, "last_error"),
                    pending: n(t, "pending"),
                    working: s(t, "working"),
                })
                .collect()
        })
        .unwrap_or_default();
    let k = &v["keep"];
    let ex = &v["excludes"];
    Data {
        backups,
        total: n(v, "total_size"),
        free: n(v, "disk_free"),
        zips: n(v, "zips_size"),
        keep: Keep { last: n(k, "last").max(1), daily_days: n(k, "daily_days"), weekly_weeks: n(k, "weekly_weeks") },
        excludes: Excludes {
            exclude_caches: ex["exclude_caches"].as_bool().unwrap_or(true),
            patterns: strings(ex, "patterns"),
        },
        places,
        can_edit_places: v["can_edit_targets"].as_bool().unwrap_or(false),
    }
}

fn strings(v: &Value, k: &str) -> Vec<String> {
    v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn changes(v: &Value) -> Changes {
    Changes {
        changed: strings(v, "changed"),
        removed: strings(v, "removed"),
        added: strings(v, "added"),
        to_trash: strings(v, "to_trash"),
        kept: strings(v, "kept"),
    }
}

fn plural(n: usize, one: &str) -> String {
    hopper::words::count(n, one)
}

/// What deleting `n` backups does, in the panel's words: they go to the
/// server's trash.
fn delete_text(n: usize, off_site: bool) -> String {
    let (moves, it, of) = if n == 1 { ("It moves", "it", "it") } else { ("They move", "them", "them") };
    let mut t = format!("{moves} to the server's trash (Files › Trash) for 30 days, where you can restore {it}. The server itself isn't touched.");
    if off_site {
        t.push_str(&format!(" Off-site copies of {of} go once a newer backup is copied."));
    }
    t
}

/// What a finished restore says: the files put back, what undoing it moved to
/// the trash or left, and how to undo this one (when it made a copy first).
fn restored_text(j: &Value) -> String {
    let mut t = format!("Restored {}.", plural(n(j, "files") as usize, "file"));
    if n(j, "trashed") > 0 {
        t.push_str(&format!(" {} the earlier restore added moved to the server's trash.", plural(n(j, "trashed") as usize, "file")));
    }
    if n(j, "kept") > 0 {
        t.push_str(&format!(" {} changed since stayed.", plural(n(j, "kept") as usize, "file")));
    }
    if let Some(s) = j["safety_note"].as_str() {
        t.push_str(&format!(" To undo, restore \"{s}\": files this restore added then go to the trash, unless they changed."));
    }
    t
}

/// "Latest 12 · 1 a day for 7 days · 1 a week for 4 weeks", as the panel says the keep rules.
fn keep_text(k: Keep) -> String {
    let mut t = format!("Latest {}", k.last);
    if k.daily_days > 0 {
        t.push_str(&format!(" · 1 a day for {} days", k.daily_days));
    }
    if k.weekly_weeks > 0 {
        t.push_str(&format!(" · 1 a week for {} weeks", k.weekly_weeks));
    }
    t
}

/// How one place's copies of this server stand, in the panel's words.
fn place_status(p: &Place) -> String {
    if !p.last_error.is_empty() {
        p.last_error.clone()
    } else if !p.working.is_empty() {
        "Copying now".into()
    } else if p.pending > 0 {
        format!("{} waiting", p.pending)
    } else if p.last_ok > 0 {
        format!("Up to date · {}", when(p.last_ok).to_lowercase())
    } else {
        "Waiting".into()
    }
}

/// The entries of a backup grouped by top-level folder or file.
fn group(v: &Value) -> Vec<Item> {
    let mut by: BTreeMap<String, Item> = BTreeMap::new();
    for e in v.get("entries").and_then(Value::as_array).into_iter().flatten() {
        let (Some(p), size) = (e.get(0).and_then(Value::as_str), e.get(1).and_then(Value::as_u64).unwrap_or(0)) else {
            continue;
        };
        let path = match p.split_once('/') {
            Some((top, _)) => format!("{top}/"),
            None => p.to_string(),
        };
        let it = by.entry(path.clone()).or_insert(Item { path, files: 0, size: 0 });
        it.files += 1;
        it.size += size;
    }
    by.into_values().collect()
}


/// "2026-10-25 14:03" (UTC) from unix seconds, with how long ago when recent.
fn when(at: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(at);
    let ago = now.saturating_sub(at);
    if ago < 60 {
        return "Just now".into();
    }
    if ago < 3600 {
        return format!("{} min ago", ago / 60);
    }
    if ago < 86400 {
        let h = ago / 3600;
        return format!("{h} hour{} ago", if h == 1 { "" } else { "s" });
    }
    let days = (at / 86400) as i64;
    let rem = at % 86400;
    // Days since 1970-01-01 to a civil date.
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y}-{m:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

impl BackupsTab {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let note = cx.new(|cx| InputState::new(window, cx).placeholder("Note (optional), e.g. Before the update"));
        let keep_inputs = ["12", "7", "4"].map(|ph| cx.new(|cx| InputState::new(window, cx).placeholder(ph)));
        let excludes_input = cx.new(|cx| InputState::new(window, cx).placeholder("Extra globs, comma-separated (e.g. bluemap/web/**)"));
        Self {
            store,
            list_w: Default::default(),
            target: None,
            running: false,
            data: Load::Waiting,
            note,
            busy: None,
            error: None,
            status: None,
            open: None,
            items: Load::Waiting,
            since: None,
            since_all: false,
            keep_inputs,
            keep_edit: false,
            excludes_input,
            excludes_edit: None,
            copies_edit: None,
            picked: Selection::new(),
            sel: Selection::new(),
            focus: cx.focus_handle(),
        }
    }

    /// The backups' names in the order the list shows them.
    fn order(&self) -> Vec<String> {
        self.data.ready().map(|d| d.backups.iter().map(|b| b.name.clone()).collect()).unwrap_or_default()
    }

    /// The open backup's items in the order they're shown.
    fn item_order(&self) -> Vec<String> {
        self.items.ready().map(|l| l.iter().map(|i| i.path.clone()).collect()).unwrap_or_default()
    }

    fn picked_backups(&self) -> Vec<Backup> {
        self.data.ready().map(|d| d.backups.iter().filter(|b| self.sel.contains(&b.name)).cloned().collect()).unwrap_or_default()
    }

    /// Shows `target`'s Backups (again when it's the same server: a refresh).
    pub fn show(&mut self, target: Target, _window: &mut Window, cx: &mut Context<Self>) {
        if self.target.as_ref() != Some(&target) {
            self.data = Load::Waiting;
            self.open = None;
            self.since = None;
            self.busy = None;
            self.status = None;
            self.keep_edit = false;
            self.excludes_edit = None;
            self.copies_edit = None;
        }
        self.error = None;
        self.target = Some(target);
        self.reload(cx);
        cx.notify();
    }

    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        if self.running != running {
            self.running = running;
            cx.notify();
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let id = t.id().to_string();
        get(cx, &t, t.sp("/backups"), move |v, r, _| {
            // A reply for a server that's no longer shown.
            if v.target.as_ref().map(|t| t.id()) != Some(id.as_str()) {
                return;
            }
            match r {
                Ok(j) => v.data = Load::Ready(parse(&j)),
                Err(e) => v.data = Load::Failed(e),
            }
            let order = v.order();
            v.sel.retain(&order);
        });
    }

    fn make(&mut self, worlds: bool, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let note = self.note.read(cx).value().trim().to_string();
        self.busy = Some("Backing up".into());
        self.error = None;
        self.status = None;
        let title = if worlds { "Backing up the worlds" } else { "Backing up everything" };
        job(cx, &self.store.clone(), &t, title, t.sp("/backups"), json!({ "worlds_only": worlds, "note": note }), |v, r, cx| {
            v.busy = None;
            match r {
                Ok(b) => v.status = Some(format!("Backed up: {}, {} files.", bytes(n(&b, "size")), n(&b, "files"))),
                Err(e) => v.error = Some(e),
            }
            v.reload(cx);
        });
        cx.notify();
    }

    fn browse(&mut self, b: Backup, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let name = b.name.clone();
        self.open = Some(b);
        self.items = Load::Waiting;
        self.picked.clear();
        self.since_all = false;
        self.compare(name.clone(), cx);
        get(cx, &t, t.sp(&format!("/backups/{}/entries", q(&name))), move |v, r, _| {
            if v.open.as_ref().map(|o| o.name.as_str()) != Some(name.as_str()) {
                return;
            }
            v.items = match r {
                Ok(j) => Load::Ready(group(&j)),
                Err(e) => Load::Failed(e),
            };
        });
        cx.notify();
    }

    /// Looks again at what changed since the backup `name` (a running
    /// server keeps changing).
    fn compare(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else {
            self.since = None;
            return;
        };
        self.since = Some((name.clone(), Load::Waiting));
        get(cx, &t, t.sp(&format!("/backups/{}/changes", q(&name))), move |v, r, _| {
            if v.since.as_ref().map(|s| s.0.as_str()) != Some(name.as_str()) {
                return;
            }
            v.since = Some((name, Load::from(r.map(|j| changes(&j)))));
        });
    }

    fn restore(&mut self, b: Backup, paths: Vec<String>, backup_first: bool, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        self.busy = Some("Restoring".into());
        self.error = None;
        self.status = None;
        job(
            cx,
            &self.store.clone(),
            &t,
            "Restoring a backup",
            t.sp(&format!("/backups/{}/restore", q(&b.name))),
            json!({ "paths": paths, "backup_first": backup_first }),
            |v, r, _| {
                v.busy = None;
                match r {
                    Ok(j) => {
                        v.status = Some(restored_text(&j));
                        v.open = None;
                        v.since = None;
                    }
                    Err(e) => v.error = Some(e),
                }
            },
        );
        cx.notify();
    }

    fn delete(&mut self, b: Backup, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        self.error = None;
        if self.open.as_ref().is_some_and(|o| o.name == b.name) {
            self.open = None;
            self.since = None;
        }
        let path = t.sp(&format!("/backups/{}", q(&b.name)));
        super::call(cx, &t, move |c| c.delete(&path), |v, r, cx| {
            if let Err(e) = r {
                v.error = Some(e);
            }
            v.reload(cx);
        });
        cx.notify();
    }

    /// A whole restore compares with now first, as the panel does: when
    /// nothing differs there's nothing to ask about.
    fn ask_restore(&mut self, b: Backup, paths: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        if !paths.is_empty() {
            return self.confirm_restore(b, paths, None, window, cx);
        }
        self.busy = Some("Comparing with now…".into());
        self.error = None;
        self.status = None;
        let path = t.sp(&format!("/backups/{}/changes", q(&b.name)));
        super::call_in(window, cx, &t, move |c| c.get(&path), move |v, r, window, cx| {
            v.busy = None;
            // Couldn't compare: ask anyway, without the list of changes.
            let ch = r.ok().map(|j| changes(&j));
            if ch.as_ref().is_some_and(Changes::is_empty) {
                v.status = Some("Nothing to restore: the server is the same as this backup.".into());
                return;
            }
            v.confirm_restore(b, paths, ch, window, cx)
        });
        cx.notify();
    }

    fn confirm_restore(&mut self, b: Backup, paths: Vec<String>, ch: Option<Changes>, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        let what = if paths.is_empty() {
            format!("Restore everything in the backup from {}?", when(b.at))
        } else {
            format!("Restore {} item{} from the backup?", paths.len(), if paths.len() == 1 { "" } else { "s" })
        };
        let body = if paths.is_empty() {
            restore_text(b.full, ch.as_ref().is_some_and(|c| !c.to_trash.is_empty()))
        } else {
            "Those files replace the ones on the server. The server has to be stopped.".to_string()
        };
        // What goes back, in the panel's words, when it was compared.
        let what_changes = ch.map(|c| {
            let mut out = Vec::new();
            if !c.changed.is_empty() {
                out.push(format!("{} back to the old copy", plural(c.changed.len(), "file")));
            }
            if !c.removed.is_empty() {
                out.push(format!("{} put back", c.removed.len()));
            }
            // Moving an earlier restore's files to the trash is a change too.
            let nothing_else = out.is_empty() && !c.to_trash.is_empty();
            let mut t = if nothing_else { String::new() } else { format!("Files: {}.", if out.is_empty() { "No changes".to_string() } else { out.join(", ") }) };
            if !c.added.is_empty() {
                t.push_str(&format!(" {} made since in its worlds are moved aside with them.", plural(c.added.len(), "file")));
            }
            if !c.to_trash.is_empty() {
                t.push_str(&format!("{}{} the earlier restore added move to the server's trash.", if t.is_empty() { "" } else { " " }, plural(c.to_trash.len(), "file")));
            }
            if !c.kept.is_empty() {
                t.push_str(&format!(" {} the earlier restore added changed since, so they stay.", plural(c.kept.len(), "file")));
            }
            t
        });
        // "Back up first" is off unless ticked: backups are the player's to make.
        let first = std::rc::Rc::new(std::cell::Cell::new(false));
        // Focus starts on the text, not on Restore, and the text takes Enter
        // (the dialog would read it as OK): a stray Enter restores nothing.
        let safe = cx.focus_handle();
        let safe_here = safe.clone();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let safe = safe_here.clone();
            let (this, b, paths) = (this.clone(), b.clone(), paths.clone());
            let (f2, f3) = (first.clone(), first.clone());
            alert
                .title(what.clone())
                .description(
                    v_flex()
                        .id("restore-text")
                        .track_focus(&safe)
                        .on_action(|_: &gpui_kit::component::dialog::Confirm, _, _| {})
                        .gap_2()
                        .child(body.clone())
                        .children(what_changes.clone())
                        .child(
                            Checkbox::new("restore-backup-first")
                                .label("Back up first, so this can be undone")
                                .checked(f2.get())
                                .on_click(move |v: &bool, window, _| {
                                    f3.set(*v);
                                    window.refresh();
                                }),
                        )
                        // Wraps (a caption truncates): the first line is long.
                        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(if f2.get() {
                            "To undo, restore that copy. Files this restore adds then move to the trash, unless they changed by then."
                        } else {
                            "Without a backup, a restore can't be undone."
                        })),
                )
                .confirm()
                .ok_text("Restore")
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let (b, paths, first) = (b.clone(), paths.clone(), f2.get());
                    this.update(cx, |t, cx| t.restore(b, paths, first, cx));
                    true
                })
        });
        window.defer(cx, move |window, cx| safe.focus(window, cx));
    }

    fn ask_delete(&mut self, b: Backup, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_delete_all(vec![b], window, cx)
    }

    /// One question for one backup or several, then each goes the way
    /// a single Delete does.
    fn ask_delete_all(&mut self, list: Vec<Backup>, window: &mut Window, cx: &mut Context<Self>) {
        let list: Vec<Backup> = list.into_iter().filter(|b| !b.pinned).collect();
        let Some(first) = list.first() else {
            self.error = Some("Unpin a backup before deleting it.".into());
            cx.notify();
            return;
        };
        let n = list.len();
        let title = if n == 1 { format!("Delete the backup from {}?", when(first.at)) } else { format!("Delete {n} backups?") };
        // Off-site copies only matter where there are places to copy to.
        let body = delete_text(n, self.data.ready().is_some_and(|d| !d.places.is_empty()));
        let this = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, list) = (this.clone(), list.clone());
            alert
                .title(title.clone())
                .description(body.clone())
                .confirm()
                .ok_text("Delete")
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let list = list.clone();
                    this.update(cx, |t, cx| {
                        for b in list {
                            t.delete(b, cx);
                        }
                    });
                    true
                })
        });
    }

    /// Asks where to save the backup as a zip (the Downloads folder first),
    /// then downloads it as a job in Tasks, as the Files tab does.
    fn download(&mut self, b: Backup, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let dir = directories::UserDirs::new().and_then(|u| u.download_dir().map(|d| d.to_path_buf())).unwrap_or_default();
        // The panel's name for it: the server, then the backup's own name.
        let server = match &t.local {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "server".into()),
            None => t.id().to_string(),
        };
        let file = format!("{server}-{}.zip", b.name.trim_end_matches(".zip").trim_end_matches(".snap"));
        let rx = cx.prompt_for_new_path(&dir, Some(file.as_str()));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(local))) = rx.await else { return };
            this.update(cx, |this, cx| this.save_zip(b, local, cx)).ok();
        })
        .detach();
    }

    fn save_zip(&mut self, b: Backup, local: PathBuf, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let job = self.store.read(cx).start_job(format!("Downloading the backup from {}", when(b.at)));
        let path = t.sp(&format!("/backups/{}/download", q(&b.name)));
        let shown = local.display().to_string();
        self.error = None;
        self.status = None;
        super::call(
            cx,
            &t,
            move |c| {
                let r = c.save(&path, &local);
                job.finish(&r);
                r
            },
            move |v, r, _| match r {
                Ok(()) => v.status = Some(format!("Saved the backup to {shown}")),
                Err(e) => v.error = Some(e),
            },
        );
        cx.notify();
    }

    /// Old zips into the new format, one after another, after one question.
    fn ask_convert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names: Vec<String> =
            self.data.ready().map(|d| d.backups.iter().filter(|b| b.zip).map(|b| b.name.clone()).collect()).unwrap_or_default();
        if names.is_empty() {
            return;
        }
        let body = if names.len() == 1 {
            "It then shares its data with the other backups (taking less space) and can be copied off-site. The zip goes once that is done."
        } else {
            "They then share their data with the other backups (taking less space) and can be copied off-site. Each zip goes once that is done."
        };
        let this = cx.entity();
        super::confirm(
            window,
            cx,
            "Convert to the new format?".into(),
            body.into(),
            "Convert",
            false,
            move |_, cx| {
                let names = names.clone();
                this.update(cx, |t, cx| t.convert(names, cx));
            },
            None,
        );
    }

    fn convert(&mut self, mut names: Vec<String>, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        if names.is_empty() {
            return;
        }
        let name = names.remove(0);
        self.busy = Some("Converting".into());
        self.error = None;
        self.status = None;
        let path = t.sp(&format!("/backups/{}/convert", q(&name)));
        job(cx, &self.store.clone(), &t, "Converting a backup", path, Value::Null, move |v, r, cx| {
            match r {
                Ok(_) if !names.is_empty() => return v.convert(names, cx),
                Ok(_) => v.status = Some("Converted".into()),
                Err(e) => v.error = Some(e),
            }
            v.busy = None;
            v.reload(cx);
        });
        cx.notify();
    }

    fn edit_keep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(k) = self.data.ready().map(|d| d.keep) else { return };
        for (input, v) in self.keep_inputs.iter().zip([k.last, k.daily_days, k.weekly_weeks]) {
            input.update(cx, |st, cx| st.set_value(v.to_string(), window, cx));
        }
        self.keep_edit = true;
        cx.notify();
    }

    fn save_keep(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        // As the panel: an empty or bad number is the lowest it can be.
        let [last, daily, weekly] = self.keep_inputs.each_ref().map(|i| i.read(cx).value().trim().parse::<u32>().unwrap_or(0));
        let body = json!({ "last": last.max(1), "daily_days": daily, "weekly_weeks": weekly });
        let path = t.sp("/backups/keep");
        self.error = None;
        super::call(cx, &t, move |c| c.put(&path, body), |v, r, cx| {
            match r {
                Ok(_) => {
                    v.keep_edit = false;
                    v.status = Some("Saved. Applies when the next scheduled backup is made.".into());
                }
                Err(e) => v.error = Some(e),
            }
            v.reload(cx);
        });
    }

    fn toggle_pin(&mut self, b: Backup, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let next = !b.pinned;
        let path = t.sp(&format!("/backups/{}/pin", q(&b.name)));
        self.error = None;
        super::call(cx, &t, move |c| c.put(&path, json!({ "pinned": next })), move |v, r, cx| {
            match r {
                Ok(_) => {
                    v.status = Some(if next {
                        "Pinned backup (protected from pruning and deletion).".into()
                    } else {
                        "Unpinned backup.".into()
                    });
                }
                Err(e) => v.error = Some(e),
            }
            v.reload(cx);
        });
    }

    fn verify(&mut self, b: Backup, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        self.busy = Some("Verifying".into());
        self.error = None;
        self.status = None;
        let path = t.sp(&format!("/backups/{}/verify", q(&b.name)));
        job(cx, &self.store.clone(), &t, "Verifying a backup", path, Value::Null, |v, r, _| {
            v.busy = None;
            match r {
                Ok(j) => {
                    let ok = j["ok"].as_bool().unwrap_or(false);
                    let files = n(&j, "files") as usize;
                    let chunks = n(&j, "chunks");
                    let warns = strings(&j, "warnings");
                    if ok && warns.is_empty() {
                        let extra = if chunks > 0 { format!(" ({chunks} chunks)") } else { String::new() };
                        v.status = Some(format!("Verified: {}{extra} OK.", plural(files, "file")));
                    } else if ok {
                        v.error = Some(format!("Verified chunks OK, with warnings: {}", warns.join(" ")));
                    } else {
                        let miss = strings(&j, "missing").len();
                        let corr = strings(&j, "corrupt").len();
                        v.error = Some(format!("Backup damaged: {miss} missing, {corr} corrupt chunks."));
                    }
                }
                Err(e) => v.error = Some(e),
            }
        });
        cx.notify();
    }

    fn edit_excludes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ex) = self.data.ready().map(|d| d.excludes.clone()) else { return };
        let joined = ex.patterns.join(", ");
        self.excludes_input.update(cx, |st, cx| st.set_value(joined, window, cx));
        self.excludes_edit = Some(!ex.exclude_caches);
        cx.notify();
    }

    fn save_excludes(&mut self, cx: &mut Context<Self>) {
        let (Some(t), Some(include_caches)) = (self.target.clone(), self.excludes_edit) else { return };
        let patterns: Vec<String> = self
            .excludes_input
            .read(cx)
            .value()
            .split([',', '\n', '\r'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let path = t.sp("/backups/excludes");
        self.error = None;
        super::call(
            cx,
            &t,
            move |c| c.put(&path, json!({ "exclude_caches": !include_caches, "patterns": patterns })),
            |v, r, cx| {
                match r {
                    Ok(_) => {
                        v.excludes_edit = None;
                        v.status = Some("Backup rules saved. Applies to the next backup.".into());
                    }
                    Err(e) => v.error = Some(e),
                }
                v.reload(cx);
            },
        );
    }

    fn save_copies(&mut self, cx: &mut Context<Self>) {
        let (Some(t), Some(on)) = (self.target.clone(), self.copies_edit.clone()) else { return };
        let path = t.sp("/backups/copies");
        let body = json!({ "targets": on.into_iter().collect::<Vec<_>>() });
        self.error = None;
        super::call(cx, &t, move |c| c.put(&path, body), |v, r, cx| {
            match r {
                Ok(_) => v.copies_edit = None,
                Err(e) => v.error = Some(e),
            }
            v.reload(cx);
        });
    }

    /// The icon, colour and words of a backup's copies chip; none when it
    /// isn't copied anywhere (or is an old zip, which isn't).
    fn copies_state(&self, b: &Backup, cx: &App) -> Option<(IconName, Hsla, String)> {
        let theme = cx.theme();
        let d = self.data.ready()?;
        let on: Vec<&Place> = d.places.iter().filter(|p| p.on && p.enabled).collect();
        if b.zip || on.is_empty() {
            return None;
        }
        let done = on.iter().filter(|p| p.done.contains(&b.name)).count();
        let failing = on.iter().any(|p| !p.last_error.is_empty() && !p.done.contains(&b.name));
        Some(if done == on.len() {
            (IconName::Check, theme.success, if on.len() == 1 { "Copied".to_string() } else { format!("{} copies", on.len()) })
        } else if failing {
            (IconName::TriangleAlert, theme.danger, format!("{done} of {}", on.len()))
        } else {
            (IconName::RefreshCw, theme.warning, format!("{done} of {}", on.len()))
        })
    }

    /// Where one backup's off-site copies stand, as a chip: none when it
    /// isn't copied anywhere (or is an old zip, which isn't copied).
    fn copies_chip(&self, b: &Backup, i: usize, words: bool, cx: &App) -> Option<AnyElement> {
        let (icon, color, text) = self.copies_state(b, cx)?;
        let d = self.data.ready()?;
        let on: Vec<&Place> = d.places.iter().filter(|p| p.on && p.enabled).collect();
        let names = on
            .iter()
            .map(|p| {
                let st = if p.done.contains(&b.name) {
                    "copied".to_string()
                } else if !p.last_error.is_empty() {
                    p.last_error.clone()
                } else if p.working == b.name {
                    "copying now".into()
                } else {
                    "waiting".into()
                };
                format!("{}: {st}", p.name)
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(
            div()
                .id(("copies", i))
                .flex_none()
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(names.clone()).build(w, cx))
                .child(widgets::chip(color).child(h_flex().gap_1().items_center().child(Icon::new(icon).xsmall()).when(words, |r| r.child(text))))
                .into_any_element(),
        )
    }

    /// The keep rules, off-site copies and old zips, under the buttons: the
    /// panel's side cards, as lines.
    fn rules(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.data.ready()?;
        let theme = cx.theme().clone();
        let busy = self.busy.is_some();
        let remote = self.target.as_ref().is_some_and(|t| t.local.is_none());
        let line = || h_flex().gap_2().items_center().flex_wrap().text_xs().text_color(theme.muted_foreground);
        let link = |id: &'static str, label: &'static str| Button::new(id).link().xsmall().label(label);
        let keep = if self.keep_edit {
            let field = |label: &'static str, input: &Entity<InputState>, unit: Option<&'static str>, lo: f64, hi: f64| {
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(label)
                    .child(widgets::wheel_number(input, Some(lo), Some(hi), 1., true, Input::new(input).small()).w_16())
                    .children(unit)
            };
            line()
                .child("Keep")
                .child(field("Latest", &self.keep_inputs[0], None, 1., 500.))
                .child(field("Daily", &self.keep_inputs[1], Some("days"), 0., 366.))
                .child(field("Weekly", &self.keep_inputs[2], Some("weeks"), 0., 520.))
                .child(
                    Button::new("keep-cancel").outline().xsmall().label("Cancel").on_click(cx.listener(|t, _, _, cx| {
                        t.keep_edit = false;
                        cx.notify();
                    })),
                )
                .child(Button::new("keep-save").primary().xsmall().label("Save").on_click(cx.listener(|t, _, _, cx| t.save_keep(cx))))
                .child(
                    div()
                        .w_full()
                        .child("Daily and Weekly keep 1 backup per day/week in case a bug shows up days later (0 = off). Unchanged chunks share space; manual, safety, and pinned backups stay."),
                )
        } else {
            // The sentence wraps inside the page (max_w_full), not past its edge.
            line()
                .child(div().max_w_full().child(format!(
                    "Keep: {}. Only scheduled backups are thinned (unchanged chunks share space). Manual, safety, and pinned backups stay until you delete them.",
                    keep_text(d.keep)
                )))
                .child(link("keep-edit", "Edit").on_click(cx.listener(|t, _, w, cx| t.edit_keep(w, cx))))
        };
        // Off-site copies are the panel's (a server on this PC has none).
        let copies = remote.then(|| match &self.copies_edit {
            Some(on) => line()
                .child("Copies off-site:")
                .children(d.places.iter().enumerate().map(|(i, p)| {
                    let id = p.id.clone();
                    Checkbox::new(("copy-to", i))
                        .label(if p.enabled { p.name.clone() } else { format!("{} (off)", p.name) })
                        .checked(on.contains(&p.id))
                        .on_click(cx.listener(move |t, v: &bool, _, cx| {
                            if let Some(s) = t.copies_edit.as_mut() {
                                if *v {
                                    s.insert(id.clone());
                                } else {
                                    s.remove(&id);
                                }
                            }
                            cx.notify();
                        }))
                }))
                .child(
                    Button::new("copies-cancel").outline().xsmall().label("Cancel").on_click(cx.listener(|t, _, _, cx| {
                        t.copies_edit = None;
                        cx.notify();
                    })),
                )
                .child(Button::new("copies-save").primary().xsmall().label("Save").on_click(cx.listener(|t, _, _, cx| t.save_copies(cx))))
                .child(
                    div()
                        .w_full()
                        .child("New backups are copied within a few minutes; old ones too, newest first. Old zips aren't copied (convert them first)."),
                ),
            None => {
                let on: Vec<&Place> = d.places.iter().filter(|p| p.on).collect();
                let text = if on.is_empty() {
                    if d.places.is_empty() {
                        if d.can_edit_places {
                            "Copies off-site: no places to copy to yet. Add one in Hopper Server's Access & devices.".to_string()
                        } else {
                            "Copies off-site: no places to copy to yet.".to_string()
                        }
                    } else {
                        "Copies off-site: not copied anywhere yet.".to_string()
                    }
                } else {
                    let each: Vec<String> = on
                        .iter()
                        .map(|p| format!("{}{}: {}", p.name, if p.enabled { "" } else { " (off)" }, place_status(p)))
                        .collect();
                    format!("Copies off-site: {}", each.join(" · "))
                };
                let failing = on.iter().any(|p| !p.last_error.is_empty());
                line()
                    .child(div().max_w_full().when(failing, |d| d.text_color(theme.danger)).child(text))
                    .when(d.can_edit_places && !d.places.is_empty(), |r| {
                        r.child(link("copies-edit", "Edit").on_click(cx.listener(|t, _, _, cx| {
                            let on = t.data.ready().map(|d| d.places.iter().filter(|p| p.on).map(|p| p.id.clone()).collect()).unwrap_or_default();
                            t.copies_edit = Some(on);
                            cx.notify();
                        })))
                    })
            }
        });
        let excludes = match self.excludes_edit {
            Some(inc_caches) => line()
                .child("Exclusions:")
                .child(
                    Checkbox::new("excl-caches")
                        .label("Include Distant Horizons (whole world folder)")
                        .checked(inc_caches)
                        .on_click(cx.listener(|t, v: &bool, _, cx| {
                            t.excludes_edit = Some(*v);
                            cx.notify();
                        })),
                )
                .child(div().w_64().child(Input::new(&self.excludes_input).small()))
                .child(
                    Button::new("excl-cancel").outline().xsmall().label("Cancel").on_click(cx.listener(|t, _, _, cx| {
                        t.excludes_edit = None;
                        cx.notify();
                    })),
                )
                .child(Button::new("excl-save").primary().xsmall().label("Save").on_click(cx.listener(|t, _, _, cx| t.save_excludes(cx))))
                .child(
                    div()
                        .w_full()
                        .child("Keeps LOD databases so the server doesn't have to regenerate them (only session.lock stays skipped). Extra patterns skip matching files."),
                ),
            None => {
                let mut desc = if d.excludes.exclude_caches {
                    "Skipping Distant Horizons caches in world folder".to_string()
                } else {
                    "Backing up whole world folder (including Distant Horizons)".to_string()
                };
                if !d.excludes.patterns.is_empty() {
                    desc.push_str(&format!(" · {} custom", d.excludes.patterns.len()));
                }
                line()
                    .child(div().max_w_full().child(format!("Exclusions: {desc}.")))
                    .child(link("excl-edit", "Edit").on_click(cx.listener(|t, _, w, cx| t.edit_excludes(w, cx))))
            }
        };
        let zips = (d.zips > 0).then(|| {
            line()
                .child(div().max_w_full().child(format!("Old zips from an older Hopper Server: {}.", bytes(d.zips))))
                .child(link("convert-zips", "Convert").disabled(busy).on_click(cx.listener(|t, _, w, cx| t.ask_convert(w, cx))))
        });
        Some(v_flex().gap_1().child(keep).child(excludes).children(copies).children(zips).into_any_element())
    }

    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.busy.is_some();
        let theme = cx.theme().clone();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().flex_1().child(Input::new(&self.note).disabled(busy)))
                    // Two buttons, as the web panel's Backups tab has them.
                    .child(
                        Button::new("back-up-worlds")
                            .outline()
                            .icon(IconName::Plus)
                            .label("Back up worlds")
                            .disabled(busy)
                            .on_click(cx.listener(|t, _, _, cx| t.make(true, cx))),
                    )
                    .child(
                        Button::new("back-up-everything")
                            .primary()
                            .icon(IconName::Plus)
                            .label("Back up everything")
                            .disabled(busy)
                            .on_click(cx.listener(|t, _, _, cx| t.make(false, cx))),
                    ),
            )
            .child({
                let mut info = Vec::new();
                if let Some(d) = self.data.ready() {
                    info.push(format!("{} backup{}", d.backups.len(), if d.backups.len() == 1 { "" } else { "s" }));
                    // Backups share unchanged files, so this is less than
                    // the rows' sizes added up.
                    info.push(format!("{} on disk", bytes(d.total)));
                    if d.free > 0 {
                        info.push(format!("{} free on the drive", bytes(d.free)));
                    }
                }
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .when_some(self.busy.clone(), |r, b| r.child(Spinner::new().xsmall()).child(b))
                    .when(self.busy.is_none(), |r| r.child(info.join(" · ")))
            })
            // The greyed Restore buttons, explained without a hover.
            .when(self.running && self.data.ready().is_some_and(|d| !d.backups.is_empty()), |c| {
                c.child(div().text_sm().text_color(crate::theme::ink(theme.warning)).child(RESTORE_WAITS))
            })
            .when_some(self.status.clone(), |c, st| c.child(div().text_sm().text_color(theme.success).child(st)))
            .when_some(self.error.clone(), |c, e| c.child(div().text_sm().text_color(theme.danger).child(e)))
            .into_any_element()
    }

    /// What of row `b` the list's width lets it show (see [`RowFit`]).
    fn row_fit(&self, b: &Backup, cx: &App) -> RowFit {
        let rem: f32 = cx.theme().font_size.into();
        let copies = self.copies_state(b, cx).map_or(0, |(_, _, t)| t.chars().count());
        let parts = RowParts {
            time: when(b.at).chars().count(),
            kind: if automatic(&b.kind) { AUTO.len() } else { 0 },
            zip: b.zip,
            copies,
            size: bytes(b.size).chars().count(),
        };
        ROW_LEVELS[row_level(self.list_w.get() / rem, &parts)]
    }

    /// One backup of the list (row `i`), read from the loaded data.
    fn backup_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let busy = self.busy.is_some();
        let open = self.open.as_ref().map(|o| o.name.clone());
        let many = self.sel.many();
        let Some(b) = self.data.ready().and_then(|d| d.backups.get(i)) else { return div().into_any_element() };
        // Several picked show as picked; else the one open does.
        let sel = if many { self.sel.contains(&b.name) } else { open.as_deref() == Some(b.name.as_str()) };
        let (b1, b2, b3, b4, b5, b6) = (b.clone(), b.clone(), b.clone(), b.clone(), b.clone(), b.clone());
        let fit = self.row_fit(b, cx);
        let copies = self.copies_chip(b, i, fit.copies_words, cx);
        let mode = if b.full { "Everything" } else { "Worlds only" };
        let kind = automatic(&b.kind).then_some(AUTO);
        let size = bytes(b.size);
        let warn_text = (!b.warnings.is_empty()).then(|| b.warnings.join("\n"));
        let pinned = b.pinned;
        // The second line: the note (or what made the backup); with no room
        // for the chips or the size beside the buttons, they join it here.
        let mut second = Vec::new();
        // Without a note the words below already say what made it.
        if !fit.chips && !b.note.is_empty() {
            second.extend(kind.map(str::to_string));
        }
        if !fit.size_beside {
            second.push(size.clone());
        }
        second.push(if b.note.is_empty() { kind_title(&b.kind).to_string() } else { b.note.clone() });
        let (v1, v2, v3, v4) = (cx.entity(), cx.entity(), cx.entity(), cx.entity());
        let row = h_flex()
            .id(("backup", i))
            .gap_3()
            .items_center()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .clickable(cx)
            // A click opens it; Ctrl and Shift pick several.
            .on_click(cx.listener(move |t, e: &ClickEvent, _, cx| {
                let order = t.order();
                if t.sel.click(&b1.name, e.modifiers(), &order) {
                    t.browse(b1.clone(), cx)
                } else {
                    cx.notify()
                }
            }))
            .child(
                div()
                    .id(("mode", i))
                    .flex_none()
                    // Without its chip the icon says which it is.
                    .when(!fit.chips, |d| {
                        d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(mode).build(w, cx))
                    })
                    .child(
                        Icon::new(if b.full { IconName::Database } else { IconName::Archive }).text_color(theme.muted_foreground),
                    ),
            )
            .child(
                // The words take what the buttons leave; nothing in here can
                // spill over them (a part that doesn't fit is cut, not drawn
                // on top).
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().flex_none().text_sm().whitespace_nowrap().child(when(b.at)))
                            .when(fit.chips, |r| {
                                r.child(widgets::chip(theme.muted_foreground).child(mode)).children(
                                    kind.map(|k| {
                                        let tip = if b.kind == "safety" {
                                            "Made before a reset, restore or update; stays until you delete it"
                                        } else {
                                            "Made on the schedule; the keep rules thin these out"
                                        };
                                        div()
                                            .id(("kind", i))
                                            .flex_none()
                                            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
                                            .child(widgets::chip(theme.muted_foreground).child(k))
                                    }),
                                )
                            })
                            .when(fit.chips && b.zip, |r| {
                                r.child(
                                    div()
                                        .id(("zip", i))
                                        .flex_none()
                                        .tooltip(|w, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new("Made by an older Hopper Server: a full zip").build(w, cx)
                                        })
                                        .child(widgets::chip(theme.muted_foreground).child("zip")),
                                )
                            })
                            .when_some(warn_text.clone(), |r, wt| {
                                r.child(
                                    div()
                                        .id(("warn", i))
                                        .flex_none()
                                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(wt.clone()).build(w, cx))
                                        .child(
                                            widgets::chip(theme.warning).child(
                                                h_flex().gap_1().items_center().child(Icon::new(IconName::TriangleAlert).xsmall()).child("Warning"),
                                            ),
                                        ),
                                )
                            })
                            .when(pinned, |r| {
                                r.child(
                                    div()
                                        .id(("pinned", i))
                                        .flex_none()
                                        .tooltip(|w, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new("Pinned: protected from pruning and deletion").build(w, cx)
                                        })
                                        .child(
                                            widgets::chip(theme.primary).child(
                                                h_flex().gap_1().items_center().child(Icon::new(IconName::Pin).xsmall()).child("Pinned"),
                                            ),
                                        ),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            // Why it warned, on the row itself: the chip's
                            // tooltip alone went unseen.
                            .children(hopper::hosting::backup::warning_line(&b.warnings).map(|w| {
                                div().min_w_0().truncate().text_color(crate::theme::ink(theme.warning)).child(w)
                            }))
                            .child(div().min_w_0().truncate().child(second.join(" · "))),
                    ),
            )
            .children(copies)
            .when(fit.size_beside, |r| r.child(div().flex_none().text_sm().whitespace_nowrap().text_color(theme.muted_foreground).child(size)))
            .when(!fit.menu, |r| {
                r.child(
                    Button::new(("pin", i))
                        .ghost()
                        .small()
                        .icon(IconName::Pin)
                        .tooltip(if pinned { "Unpin" } else { "Pin (protect from pruning & deletion)" })
                        .disabled(busy)
                        .on_click(cx.listener(move |t, _, _, cx| t.toggle_pin(b5.clone(), cx))),
                )
                .child(
                    Button::new(("verify", i))
                        .ghost()
                        .small()
                        .icon(IconName::ShieldCheck)
                        .tooltip("Verify backup integrity")
                        .disabled(busy)
                        .on_click(cx.listener(move |t, _, _, cx| t.verify(b6.clone(), cx))),
                )
                .child(
                    Button::new(("download", i))
                        .ghost()
                        .small()
                        .icon(IconName::Download)
                        .tooltip("Download as a zip")
                        .on_click(cx.listener(move |t, _, w, cx| t.download(b4.clone(), w, cx))),
                )
            })
            .child(
                Button::new(("restore-all", i))
                    .outline()
                    .small()
                    .icon(IconName::RotateCcw)
                    .when(fit.restore_word, |b| b.label("Restore"))
                    .when(!fit.restore_word && !self.running, |b| b.tooltip("Restore"))
                    .when(self.running, |b| b.tooltip("Stop the server first"))
                    .disabled(busy || self.running)
                    .on_click(cx.listener(move |t, _, w, cx| t.ask_restore(b2.clone(), vec![], w, cx))),
            )
            .map(|r| {
                if fit.menu {
                    // Pin, Verify, Download and Delete, folded into one button.
                    let (bm1, bm2, bm3, bm4) = (b.clone(), b.clone(), b.clone(), b.clone());
                    r.child(
                        Button::new(("more", i))
                            .ghost()
                            .small()
                            .icon(IconName::Ellipsis)
                            .tooltip("More")
                            .dropdown_menu(move |menu, _, _| {
                                let (v1, v2, v3, v4) = (v1.clone(), v2.clone(), v3.clone(), v4.clone());
                                let (bm1, bm2, bm3, bm4) = (bm1.clone(), bm2.clone(), bm3.clone(), bm4.clone());
                                let m = menu
                                    .item(PopupMenuItem::new(if pinned { "Unpin" } else { "Pin (protect)" }).icon(IconName::Pin).on_click(move |_, _, cx| {
                                        let b = bm3.clone();
                                        v3.update(cx, |t, cx| t.toggle_pin(b, cx))
                                    }))
                                    .item(PopupMenuItem::new("Verify integrity").icon(IconName::ShieldCheck).on_click(move |_, _, cx| {
                                        let b = bm4.clone();
                                        v4.update(cx, |t, cx| t.verify(b, cx))
                                    }))
                                    .item(PopupMenuItem::new("Download as a zip").icon(IconName::Download).on_click(move |_, w, cx| {
                                        let b = bm1.clone();
                                        v1.update(cx, |t, cx| t.download(b, w, cx))
                                    }));
                                if pinned {
                                    m
                                } else {
                                    m.item(PopupMenuItem::new("Delete").icon(IconName::Trash).on_click(move |_, w, cx| {
                                        let b = bm2.clone();
                                        v2.update(cx, |t, cx| t.ask_delete(b, w, cx))
                                    }))
                                }
                            }),
                    )
                } else {
                    r.child(
                        Button::new(("delete", i))
                            .ghost()
                            .small()
                            .icon(IconName::Trash)
                            .tooltip(if pinned { "Unpin first to delete" } else { "Delete" })
                            .disabled(busy || pinned)
                            .on_click(cx.listener(move |t, _, w, cx| t.ask_delete(b3.clone(), w, cx))),
                    )
                }
            });
        if sel { widgets::row_selected(row, cx).into_any_element() } else { widgets::row_hover(row, cx).into_any_element() }
    }

    /// The backups, one under another with the list's gap. Hundreds of
    /// scheduled backups are normal, so a long list builds only the rows in view.
    fn backup_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(d) = self.data.ready() else { return div().into_any_element() };
        let n = d.backups.len();
        if !crate::lazy_rows::is_long(n) {
            return v_flex().gap_1().children((0..n).map(|i| self.backup_row(i, cx))).into_any_element();
        }
        // The copies chip, the "zip" chip and the kind chip set a row's height.
        let copies = d.places.iter().any(|p| p.on && p.enabled);
        let kinds = crate::lazy_rows::gap_kinds(n, |i| {
            let b = &d.backups[i];
            crate::lazy_rows::Kind::from(copies && !b.zip)
                | crate::lazy_rows::Kind::from(b.zip) << 1
                | crate::lazy_rows::Kind::from(automatic(&b.kind)) << 2
        });
        let last = n - 1;
        crate::lazy_rows::lazy_rows(
            std::rc::Rc::new(kinds),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                // The list's gap, as room under each row.
                range.map(|i| if i < last { div().pb_1().child(this.backup_row(i, cx)).into_any_element() } else { this.backup_row(i, cx) }).collect()
            }),
        )
        .into_any_element()
    }

    fn list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let Some(d) = self.data.ready() else {
            return load_state(&self.data, cx).unwrap_or_else(|| div().into_any_element());
        };
        if d.backups.is_empty() {
            return widgets::empty_state(IconName::Archive, "No backups yet", Some("Back up worlds or Back up everything makes the first one.".into()), cx)
                .into_any_element();
        }
        let many = self.sel.many();
        let bar = many.then(|| {
            let view = cx.entity();
            let v2 = view.clone();
            selection::floating(
                "backups-bar",
                selection::bar(
                    "backups-bar",
                    self.sel.len(),
                    Vec::new(),
                    Some((
                        "Delete".into(),
                        Box::new(move |_, window, cx| {
                            view.update(cx, |t, cx| {
                                let list = t.picked_backups();
                                t.ask_delete_all(list, window, cx)
                            })
                        }),
                    )),
                    move |_, _, cx| {
                        v2.update(cx, |t, cx| {
                            t.sel.clear();
                            cx.notify();
                        })
                    },
                    cx,
                ),
            )
        });
        div()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|t, e: &KeyDownEvent, window, cx| {
                let order = t.order();
                match selection::on_key(&mut t.sel, e, &order, cx) {
                    KeyAct::None => return,
                    KeyAct::Delete => {
                        let list = t.picked_backups();
                        t.ask_delete_all(list, window, cx)
                    }
                    // The arrows show the backup they land on.
                    KeyAct::Moved(name) if !t.sel.many() => {
                        if let Some(b) = t.data.ready().and_then(|d| d.backups.iter().find(|b| b.name == name).cloned()) {
                            t.browse(b, cx)
                        }
                    }
                    KeyAct::Changed | KeyAct::Moved(_) => {}
                }
                cx.notify();
            }))
            .child(v_flex().id("backup-list").size_full().overflow_y_scrollbar().child(self.backup_rows(cx)))
            .child(widgets::width_probe(self.list_w.clone(), cx.entity_id()))
            .children(bar)
            .into_any_element()
    }

    /// One item of the open backup (row `i`).
    fn item_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(it) = self.items.ready().and_then(|l| l.get(i)) else { return div().into_any_element() };
        let (path, p2) = (it.path.clone(), it.path.clone());
        let ticked = self.picked.contains(&it.path);
        let row = h_flex()
            .id(("pick-row", i))
            .gap_2()
            .items_center()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .clickable(cx)
            // A tick list: a click ticks or unticks the row,
            // Shift ticks the rows from the last one to here.
            .on_click(cx.listener(move |t, e: &ClickEvent, _, cx| {
                let order = t.item_order();
                t.picked.click(&p2, tick_click(e.modifiers()), &order);
                cx.notify();
            }))
            .child(
                Checkbox::new(("pick", i))
                    .checked(ticked)
                    .on_click(cx.listener(move |t, _: &bool, window, cx| {
                        // The row's own click would tick it a second time.
                        cx.stop_propagation();
                        let order = t.item_order();
                        t.picked.click(&path, tick_click(window.modifiers()), &order);
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_w_0().truncate().text_sm().child(it.path.clone()))
            .child(
                div()
                    // The count and size stay on one line (the name gives way, not this).
                    .flex_none()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{} · {}", if it.files == 1 { "1 file".into() } else { format!("{} files", it.files) }, bytes(it.size))),
            );
        if ticked { widgets::row_selected(row, cx) } else { row.hover(|s| widgets::row_hover(s, cx)) }.into_any_element()
    }

    /// The open backup's items, one under another; a long list builds only the rows in view.
    fn item_rows(&self, n: usize, cx: &mut Context<Self>) -> AnyElement {
        if !crate::lazy_rows::is_long(n) {
            return v_flex().children((0..n).map(|i| self.item_row(i, cx))).into_any_element();
        }
        crate::lazy_rows::lazy_rows(
            std::rc::Rc::new(vec![0; n]),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| range.map(|i| this.item_row(i, cx)).collect()),
        )
        .into_any_element()
    }

    /// Whether the open backup's contents go under the list instead of
    /// beside it: the list beside them would be too narrow for even its
    /// most folded row (a date, Restore, ⋯), which would cut the date off.
    fn stacked(&self, cx: &App) -> bool {
        let rem: f32 = cx.theme().font_size.into();
        stacked_at(widgets::page_room_px().map(|px| px / rem), rem)
    }

    fn entries(&mut self, stacked: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let b = self.open.clone()?;
        let theme = cx.theme().clone();
        let busy = self.busy.is_some();
        let picked = self.picked.len();
        let body = match load_state(&self.items, cx) {
            Some(el) => el,
            None => {
                let items = self.items.ready().map(Vec::as_slice).unwrap_or_default();
                if items.is_empty() {
                    widgets::empty_state(IconName::FolderOpen, "Nothing in this backup", None, cx).into_any_element()
                } else {
                    let rows = self.item_rows(items.len(), cx);
                    v_flex()
                        .id("backup-entries")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        // Ctrl+A ticks every item, Esc unticks them.
                        .on_key_down(cx.listener(|t, e: &KeyDownEvent, _, cx| {
                            let m = &e.keystroke.modifiers;
                            match e.keystroke.key.as_str() {
                                "a" if (m.control || m.platform) && !m.shift && !m.alt => {
                                    let order = t.item_order();
                                    t.picked.select_all(&order);
                                }
                                "escape" if !t.picked.is_empty() => t.picked.clear(),
                                _ => return,
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(rows)
                        .into_any_element()
                }
            }
        };
        let b2 = b.clone();
        let since = self.since_view(&b.name, cx);
        let warn_box = (!b.warnings.is_empty()).then(|| {
            v_flex()
                .gap_1()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.warning.opacity(0.14))
                .text_xs()
                .text_color(theme.warning)
                .child(h_flex().gap_1().items_center().font_semibold().child(Icon::new(IconName::TriangleAlert).xsmall()).child("Backup warnings (older backups were kept)"))
                .children(b.warnings.iter().map(|w| div().child(format!("• {w}"))))
                .into_any_element()
        });
        Some(
            v_flex()
                .map(|d| {
                    if stacked {
                        // Under the list, which then has the whole width.
                        d.w_full().h(relative(0.45)).pt_2().border_t_1()
                    } else {
                        // Never more than half the page: the list beside it folds its rows to what is left.
                        d.w(px(380.)).max_w(relative(0.5)).h_full().pl_3().border_l_1()
                    }
                })
                .flex_none()
                .gap_2()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().min_w_0().truncate().font_semibold().child(format!("Inside the backup from {}", when(b.at))))
                        .child(
                            Button::new("close-entries")
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .on_click(cx.listener(|t, _, _, cx| {
                                    t.open = None;
                                    cx.notify();
                                })),
                        ),
                )
                .children(warn_box)
                .children(since)
                .child(
                    Button::new("restore-picked")
                        .primary()
                        .small()
                        .icon(IconName::RotateCcw)
                        .label(if picked == 0 { "Restore selected".to_string() } else { format!("Restore selected ({picked})") })
                        .disabled(picked == 0 || busy || self.running)
                        .when(self.running, |b| b.tooltip("Stop the server first"))
                        .on_click(cx.listener(move |t, _, w, cx| {
                            let mut paths: Vec<String> = t.picked.keys().iter().cloned().collect();
                            paths.sort();
                            t.ask_restore(b2.clone(), paths, w, cx)
                        })),
                )
                .child(body)
                .into_any_element(),
        )
    }
}

impl BackupsTab {
    /// What changed on the server since the open backup, as desktop's
    /// instance backups show it: counts, then up to SHOWN lines.
    fn since_view(&self, name: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (n0, l) = self.since.as_ref()?;
        if n0 != name {
            return None;
        }
        let theme = cx.theme().clone();
        let c = match l {
            Load::Waiting => {
                return Some(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Spinner::new().xsmall())
                        .child(widgets::caption("Comparing with now…", cx).text_xs())
                        .into_any_element(),
                );
            }
            Load::Failed(e) => {
                return Some(div().text_xs().text_color(theme.danger).child(format!("Couldn't compare with now: {}", hopper::plain_error::plain(format!("{e}")))).into_any_element());
            }
            Load::Ready(c) => c,
        };
        if c.is_empty() {
            return Some(widgets::caption("Same as now.", cx).text_xs().into_any_element());
        }
        // Changed, then removed (put back), then added.
        let mut lines: Vec<(&'static str, Hsla, &str, &'static str)> = c.changed.iter().map(|p| ("~", theme.warning, p.as_str(), "changed")).collect();
        lines.extend(c.removed.iter().map(|p| ("−", theme.danger, p.as_str(), "removed")));
        lines.extend(c.added.iter().map(|p| ("+", theme.success, p.as_str(), "added")));
        lines.extend(c.to_trash.iter().map(|p| ("−", theme.danger, p.as_str(), "moves to the trash")));
        lines.extend(c.kept.iter().map(|p| ("=", theme.muted_foreground, p.as_str(), "stays, changed since")));
        let more = lines.len().saturating_sub(SHOWN);
        if !self.since_all {
            lines.truncate(SHOWN);
        }
        let mono = theme.mono_font_family.clone();
        let muted = theme.muted_foreground;
        // "Show all" can list thousands of files: a long list builds only
        // the lines in view.
        let rows = if crate::lazy_rows::is_long(lines.len()) {
            let lines: std::rc::Rc<Vec<(&'static str, Hsla, String, &'static str)>> =
                std::rc::Rc::new(lines.into_iter().map(|(m, c, p, w)| (m, c, p.to_string(), w)).collect());
            // The column has no gap between lines: they all share a height.
            crate::lazy_rows::lazy_rows(std::rc::Rc::new(vec![0; lines.len()]), move |range, _, _| {
                range
                    .map(|i| {
                        let (mark, color, path, what) = &lines[i];
                        since_row(mark, *color, path, what, &mono, muted)
                    })
                    .collect()
            })
            .into_any_element()
        } else {
            v_flex().children(lines.into_iter().map(|(mark, color, path, what)| since_row(mark, color, path, what, &mono, muted))).into_any_element()
        };
        Some(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .child(widgets::caption("Since then:", cx).text_xs())
                        .when(!c.changed.is_empty(), |r| r.child(widgets::chip(theme.warning).child(format!("~{} changed", c.changed.len()))))
                        .when(!c.added.is_empty(), |r| r.child(widgets::chip(theme.success).child(format!("+{} added", c.added.len()))))
                        .when(!c.removed.is_empty(), |r| r.child(widgets::chip(theme.danger).child(format!("−{} removed", c.removed.len()))))
                        .when(!c.to_trash.is_empty(), |r| r.child(widgets::chip(theme.danger).child(format!("−{} to the trash", c.to_trash.len())))),
                )
                // Many changes scroll here, so the files below stay in view.
                .child(v_flex().id("since-lines").max_h(px(220.)).overflow_y_scroll().child(rows))
                .when(more > 0, |col| {
                    col.child(
                        div()
                            .id("since-all")
                            .text_xs()
                            .text_color(theme.primary)
                            .clickable(cx)
                            .on_click(cx.listener(|t, _, _, cx| {
                                t.since_all = !t.since_all;
                                cx.notify();
                            }))
                            .child(if self.since_all { "Show fewer".to_string() } else { format!("Show all changes ({more} more)") }),
                    )
                })
                .into_any_element(),
        )
    }
}

/// A click in a tick list adds or takes away (as Ctrl does in a plain
/// list), and Shift adds the range rather than replacing the ticks.
fn tick_click(m: Modifiers) -> Modifiers {
    Modifiers { control: true, platform: false, ..m }
}

impl Render for BackupsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.header(cx);
        let rules = self.rules(cx);
        let list = self.list(window, cx);
        let stacked = self.open.is_some() && self.stacked(cx);
        let entries = self.entries(stacked, cx);
        let body = if stacked {
            v_flex()
                .flex_1()
                .min_h_0()
                .gap_2()
                .child(div().flex_1().min_h_0().min_w_0().w_full().child(list))
                .children(entries)
                .into_any_element()
        } else {
            h_flex().flex_1().min_h_0().items_start().child(div().flex_1().min_w_0().h_full().child(list)).children(entries).into_any_element()
        };
        v_flex().size_full().gap_3().child(header).children(rules).child(body)
    }
}

/// One line of what changed since an open backup: a mark, the path, what happened.
fn since_row(mark: &str, color: Hsla, path: &str, what: &str, mono: &SharedString, muted: Hsla) -> AnyElement {
    h_flex()
        .gap_2()
        .text_xs()
        .child(div().w(rems(0.75)).flex_none().text_color(color).child(mark.to_string()))
        .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).child(path.to_string()))
        .child(div().flex_none().text_color(muted).child(what.to_string()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{ROW_LEVELS, RowParts, kind_title, restore_text, row_level, row_need, stacked_at};

    #[::core::prelude::v1::test]
    fn a_backup_is_named_in_plain_words() {
        assert_eq!(kind_title("manual"), "Backup");
        assert_eq!(kind_title(""), "Backup");
        assert_eq!(kind_title("scheduled"), "Scheduled backup");
        assert_eq!(kind_title("safety"), "Before a change");
    }

    #[::core::prelude::v1::test]
    fn only_a_full_restore_says_newer_files_stay() {
        assert!(restore_text(true, false).ends_with("Files added since then outside the worlds stay."));
        assert!(restore_text(true, true).ends_with("Other files added since then outside the worlds stay."));
        assert!(!restore_text(false, false).contains("stay"));
    }

    fn worst() -> RowParts {
        RowParts { time: 16, kind: 9, zip: true, copies: 8, size: 9 }
    }

    #[test]
    fn a_wide_row_shows_everything() {
        assert_eq!(row_level(200., &worst()), 0);
        assert_eq!(row_level(200., &RowParts { time: 10, size: 5, ..Default::default() }), 0);
    }

    #[test]
    fn an_unknown_width_shows_everything() {
        assert_eq!(row_level(0., &worst()), 0);
    }

    #[test]
    fn each_level_needs_less_than_the_one_before() {
        for p in [worst(), RowParts { time: 10, size: 5, ..Default::default() }] {
            let needs: Vec<f32> = (0..ROW_LEVELS.len()).map(|l| row_need(l, &p)).collect();
            assert!(needs.windows(2).all(|w| w[1] < w[0] || (w[0] - w[1]).abs() < 0.01), "{needs:?}");
        }
    }

    #[test]
    fn a_narrower_row_folds_one_part_at_a_time() {
        let p = worst();
        let mut last = 0;
        let mut w = 120.;
        while w > 0.5 {
            let l = row_level(w, &p);
            // Never more than the next level, and never back up as it narrows.
            assert!(l >= last && l <= last + 1, "{w}: {l} after {last}");
            last = l;
            w -= 0.25;
        }
        assert_eq!(last, ROW_LEVELS.len() - 1);
    }

    #[test]
    fn the_fit_found_really_fits_unless_nothing_does() {
        let p = worst();
        for w in [20., 28., 34., 40., 60.] {
            let l = row_level(w, &p);
            assert!(row_need(l, &p) <= w || l == ROW_LEVELS.len() - 1, "{w} -> {l}");
        }
    }

    #[test]
    fn the_last_level_keeps_everything_reachable() {
        let f = ROW_LEVELS[ROW_LEVELS.len() - 1];
        // Download and Delete moved into the menu, not dropped.
        assert!(f.menu && !f.restore_word && !f.chips);
    }

    #[::core::prelude::v1::test]
    fn a_wide_page_keeps_the_contents_beside_the_list() {
        // 960 px window at 100 % zoom: the detail pane is about 49 rem.
        assert!(!stacked_at(Some(49.), 14.));
        assert!(!stacked_at(None, 14.));
    }

    #[::core::prelude::v1::test]
    fn a_narrow_page_puts_the_contents_under_the_list() {
        // The same window at 150 % zoom: about 32 rem of 21 px.
        assert!(stacked_at(Some(32.), 21.));
        assert!(stacked_at(Some(24.), 14.));
    }

    #[::core::prelude::v1::test]
    fn beside_the_list_has_room_for_the_most_folded_row() {
        let narrowest = RowParts { time: 16, kind: 0, zip: false, copies: 0, size: 8 };
        for rem in [14., 21., 28.] {
            for room in (20..80).map(|r| r as f32) {
                if !stacked_at(Some(room), rem) {
                    let beside = room - (380. / rem).min(room * 0.5) - 1.5;
                    assert!(beside >= row_need(ROW_LEVELS.len() - 1, &narrowest), "room {room} rem {rem}");
                }
            }
        }
    }
}
