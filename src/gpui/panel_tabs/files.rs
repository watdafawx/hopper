//! A Hopper Server server's Files tab: browse the server folder, edit text
//! files, upload files and folders, download, rename, move, copy, cut and
//! paste, make files and folders, search inside files, and the trash
//! (restore or delete for good). Like the panel's Files page.

use super::{Load, Target, bytes, call_in, confirm, q};
use crate::selection::{self, KeyAct, Selection};
use crate::store::Store;
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::configdiff::{self, LineKind};
use serde_json::{Value, json};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

/// A row of a folder (`GET /fs/{id}/list`).
#[derive(Clone)]
struct Entry {
    name: String,
    dir: bool,
    size: u64,
    modified: u64,
}

/// Something in the trash (`GET /fs/{id}/trash`).
#[derive(Clone)]
struct TrashItem {
    id: String,
    path: String,
    /// "deleted", or "saved-over" for a file's previous version.
    kind: String,
    at: u64,
    size: u64,
    dir: bool,
}

/// A search match (`GET /fs/{id}/search`); line 0 is a name match.
#[derive(Clone)]
struct Hit {
    path: String,
    line: usize,
    text: String,
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

fn u(v: &Value, k: &str) -> u64 {
    v[k].as_u64().unwrap_or(0)
}

/// The objects in `v[key]`, each read by `f`.
fn list_of<T>(v: &Value, key: &str, f: impl Fn(&Value) -> T) -> Vec<T> {
    v[key].as_array().map(|a| a.iter().map(f).collect()).unwrap_or_default()
}

fn entry(v: &Value) -> Entry {
    Entry { name: s(v, "name"), dir: v["dir"].as_bool().unwrap_or(false), size: u(v, "size"), modified: u(v, "modified") }
}

fn trash_item(v: &Value) -> TrashItem {
    TrashItem {
        id: s(v, "id"),
        path: s(v, "path"),
        kind: s(v, "kind"),
        at: u(v, "at"),
        size: u(v, "size"),
        dir: v["dir"].as_bool().unwrap_or(false),
    }
}

fn hit(v: &Value) -> Hit {
    Hit { path: s(v, "path"), line: u(v, "line") as usize, text: s(v, "text") }
}

/// What the main area shows.
#[derive(Clone, Copy, PartialEq)]
enum View {
    List,
    Trash,
    Search,
}

/// A text file open in the editor pane.
struct Open {
    path: String,
    /// The modified time it was loaded with (the save checks it).
    modified: Option<u64>,
    saved: String,
    state: Entity<EditorState>,
    dirty: bool,
    saving: bool,
    /// The file's History, shown in place of the editor while open.
    history: Option<History>,
    _sub: Subscription,
}

/// A file's earlier versions (`GET /fs/{id}/history`), one of them compared
/// with the editor's text. Like the panel's History in its editor.
struct History {
    versions: Load<Vec<TrashItem>>,
    /// The version compared, by id.
    picked: Option<String>,
    /// Its whole text, and its lines against the editor's.
    old: Load<(String, Vec<configdiff::Line>)>,
}

/// What the name bar is asking for.
#[derive(Clone)]
enum Naming {
    File,
    Folder,
    Rename(String),
    /// The folder to move (or, with `copy`, copy) `names` to.
    To { copy: bool, names: Vec<String> },
}

/// Files cut or copied, to paste into a folder of the same server.
struct Clip {
    copy: bool,
    on: Target,
    from: String,
    paths: Vec<String>,
}

pub struct FilesTab {
    store: Entity<Store>,
    target: Option<Target>,
    /// The folder shown, relative to the server folder ("" is the top).
    path: String,
    entries: Load<Vec<Entry>>,
    /// Picked rows of the folder, by name.
    sel: Selection,
    /// Picked rows of the trash, by id.
    trash_sel: Selection,
    /// The list's keys (Ctrl+A, Delete, arrows) work while it has focus.
    focus: FocusHandle,
    filter: Entity<InputState>,
    /// The toolbar fitted to its room: level 1 Upload as its icon, 2 the
    /// top folder as its icon too, 3 the folders between fold into "…", 4 a
    /// narrower search box.
    bar_fit: widgets::Fit,
    query: String,
    view: View,
    trash: Load<Vec<TrashItem>>,
    /// Search matches and whether there were more.
    found: Load<(Vec<Hit>, bool)>,
    open: Option<Open>,
    naming: Option<Naming>,
    name_input: Entity<InputState>,
    clip: Option<Clip>,
    /// The last action's outcome.
    note: Option<Result<String, String>>,
    list_scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}

/// Files the editor opens (the rest download).
fn is_text(name: &str) -> bool {
    const EXT: [&str; 30] = [
        "toml", "json", "json5", "properties", "txt", "cfg", "conf", "ini", "yml", "yaml", "js", "ts", "mcmeta", "snbt",
        "log", "md", "mcfunction", "csv", "bat", "sh", "cmd", "ps1", "xml", "zs", "lang", "secret", "list", "nfo", "env",
        "html",
    ];
    let lower = name.to_lowercase();
    lower.rsplit_once('.').is_some_and(|(_, x)| EXT.contains(&x))
}

/// The editor's highlighting for a file name.
fn language(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    match lower.rsplit_once('.').map(|(_, x)| x).unwrap_or("") {
        "toml" => "toml",
        "json" | "json5" | "mcmeta" => "json",
        "yml" | "yaml" => "yaml",
        "js" | "zs" => "javascript",
        "ts" => "typescript",
        "md" => "markdown",
        "sh" => "bash",
        "xml" | "html" => "html",
        _ => "text",
    }
}

fn icon(e: &Entry) -> IconName {
    let lower = e.name.to_lowercase();
    if e.dir {
        IconName::Folder
    } else if is_text(&e.name) {
        IconName::FileText
    } else if [".zip", ".jar", ".mrpack", ".gz", ".7z", ".rar"].iter().any(|x| lower.ends_with(x)) {
        IconName::FileArchive
    } else if [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|x| lower.ends_with(x)) {
        IconName::Image
    } else {
        IconName::File
    }
}


fn when(t: u64) -> String {
    if t == 0 { String::new() } else { hopper::time::relative_secs(t as i64) }
}

fn name_of(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn parent_of(path: &str) -> String {
    path.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default()
}

/// What was typed as a path in the server folder: `/` between parts, none
/// at the ends.
fn typed_path(s: &str) -> String {
    s.trim().replace('\\', "/").trim_matches('/').to_string()
}

/// The files to upload for what was picked or dropped, each with its path
/// under the folder they go into: a folder keeps its name and layout. Links
/// inside a folder are left out (they can loop back).
fn upload_items(picked: &[PathBuf]) -> Vec<(PathBuf, String)> {
    fn walk(path: PathBuf, rel: String, out: &mut Vec<(PathBuf, String)>) {
        if !path.is_dir() {
            out.push((path, rel));
            return;
        }
        let Ok(rd) = std::fs::read_dir(&path) else { return };
        let mut entries: Vec<_> = rd.flatten().filter(|e| e.file_type().is_ok_and(|t| !t.is_symlink())).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            walk(e.path(), format!("{rel}/{}", e.file_name().to_string_lossy()), out);
        }
    }
    let mut out = Vec::new();
    for p in picked {
        if let Some(name) = p.file_name() {
            walk(p.clone(), name.to_string_lossy().into_owned(), &mut out);
        }
    }
    out
}

/// What Replace says it does. A folder is merged: only the files of the
/// same name are replaced, the rest in it stay.
fn replace_text(list: &str, clash: &[String], items: &[(PathBuf, String)]) -> String {
    let folder = items.iter().any(|(_, rel)| rel.split_once('/').is_some_and(|(top, _)| clash.iter().any(|c| c == top)));
    format!(
        "{list} already {} there. {}",
        if clash.len() == 1 { "exists" } else { "exist" },
        if folder { "Files with the same name are replaced and the old ones go to the trash. Other files in a folder stay." } else { "The old copies go to the trash." }
    )
}

/// The top names of `items` that are already among `there`, each once.
fn clashes(items: &[(PathBuf, String)], there: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, rel) in items {
        let top = rel.split('/').next().unwrap_or(rel);
        if there.iter().any(|n| n == top) && !out.iter().any(|n| n == top) {
            out.push(top.to_string());
        }
    }
    out
}


impl FilesTab {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter · Enter searches inside"));
        let name_input = cx.new(|cx| InputState::new(window, cx));
        let subs = vec![
            cx.subscribe_in(&filter, window, |this, state, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    this.query = state.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.search(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&name_input, window, |this, _, e: &InputEvent, window, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    this.submit_name(window, cx);
                }
            }),
        ];
        Self {
            store,
            target: None,
            path: String::new(),
            entries: Load::Waiting,
            sel: Selection::new(),
            trash_sel: Selection::new(),
            focus: cx.focus_handle(),
            filter,
            bar_fit: Default::default(),
            query: String::new(),
            view: View::List,
            trash: Load::Waiting,
            found: Load::Waiting,
            open: None,
            naming: None,
            name_input,
            clip: None,
            note: None,
            list_scroll: UniformListScrollHandle::new(),
            _subs: subs,
        }
    }

    /// Shows `target`'s Files (again when it's the same server: a refresh).
    pub fn show(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if self.target.as_ref() != Some(&target) {
            self.target = Some(target);
            self.open = None;
            self.note = None;
            self.go(String::new(), window, cx);
        } else {
            self.target = Some(target);
            match self.view {
                View::Trash => self.load_trash(cx),
                _ => self.load(cx),
            }
        }
        cx.notify();
    }

    /// Shows `target`'s Files at folder `path` (from a world's Open folder).
    pub fn show_at(&mut self, target: Target, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.target = Some(target);
        self.open = None;
        self.note = None;
        self.go(path, window, cx);
    }

    fn join(&self, name: &str) -> String {
        if self.path.is_empty() { name.to_string() } else { format!("{}/{name}", self.path) }
    }

    // ---- loading -----------------------------------------------------------

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let path = self.path.clone();
        super::get(cx, &t, t.fp(&format!("/list?path={}", q(&path))), move |this, r, _| {
            if this.path != path {
                return;
            }
            let r = r.map(|v| list_of(&v, "entries", entry));
            if let Ok(list) = &r {
                let names: Vec<String> = list.iter().map(|e| e.name.clone()).collect();
                this.sel.retain(&names);
            }
            this.entries = Load::from(r);
        });
    }

    fn go(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.path = path;
        self.sel = Selection::new();
        self.entries = Load::Waiting;
        self.view = View::List;
        self.naming = None;
        self.query.clear();
        self.filter.update(cx, |s, cx| s.set_value("", window, cx));
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        // The row that had focus is gone with the old folder; keys (Ctrl+V)
        // go to the list.
        window.focus(&self.focus, cx);
        self.load(cx);
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        match self.view {
            View::Trash => self.load_trash(cx),
            _ => self.load(cx),
        }
    }

    fn shown(&self) -> Vec<Entry> {
        let Some(all) = self.entries.ready() else { return Vec::new() };
        if self.query.is_empty() {
            return all.clone();
        }
        all.iter().filter(|e| hopper::fuzzy::words_match(&self.query, &[&e.name])).cloned().collect()
    }

    /// The names the list shows, in order (after the filter).
    fn order(&self) -> Vec<String> {
        self.shown().into_iter().map(|e| e.name).collect()
    }

    fn trash_order(&self) -> Vec<String> {
        self.trash.ready().map(|l| l.iter().map(|t| t.id.clone()).collect()).unwrap_or_default()
    }

    // ---- opening -----------------------------------------------------------

    fn open_entry(&mut self, e: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let p = self.join(&e.name);
        if e.dir {
            self.go(p, window, cx);
        } else if is_text(&e.name) || e.size < 64 * 1024 {
            self.edit(p, window, cx);
        } else {
            self.sel.set_one(e.name.clone());
            self.download(p, window, cx);
        }
    }

    fn edit(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        if self.open.as_ref().is_some_and(|o| o.dirty && o.path != path) {
            let view = cx.entity();
            let now = self.open.as_ref().map(|o| name_of(&o.path)).unwrap_or_default();
            confirm(
                window,
                cx,
                format!("Close {now} without saving?"),
                "Your changes to it are lost.".into(),
                "Close",
                true,
                move |w, cx| {
                    let path = path.clone();
                    view.update(cx, |this, cx| {
                        this.open = None;
                        this.edit(path, w, cx);
                    })
                },
                None,
            );
            return;
        }
        let url = t.fp(&format!("/text?path={}", q(&path)));
        call_in(window, cx, &t, move |c| c.get(&url), move |this, r, window, cx| {
            match r {
                Ok(v) => {
                    let content = v["content"].as_str().unwrap_or("").to_string();
                    let lang = language(&path);
                    let state = cx.new(|cx| EditorState::new(window, cx).language(lang).default_value(content));
                    let saved = state.read(cx).value().to_string();
                    let sub = cx.subscribe(&state, |this, state, e: &InputEvent, cx| {
                        if matches!(e, InputEvent::Change)
                            && let Some(o) = this.open.as_mut()
                            && o.state == state
                        {
                            let dirty = state.read(cx).value().as_ref() != o.saved.as_str();
                            if dirty != o.dirty {
                                o.dirty = dirty;
                                cx.notify();
                            }
                        }
                    });
                    this.sel.set_one(name_of(&path));
                    this.open = Some(Open {
                        path,
                        modified: v["modified"].as_u64(),
                        saved,
                        state,
                        dirty: false,
                        saving: false,
                        history: None,
                        _sub: sub,
                    });
                }
                Err(e) => this.note = Some(Err(e)),
            }
        });
    }

    fn save(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let Some(o) = self.open.as_mut() else { return };
        if o.saving {
            return;
        }
        o.saving = true;
        let content = o.state.read(cx).value().to_string();
        let path = o.path.clone();
        let body = json!({ "path": path, "content": content, "modified": o.modified, "force": force });
        let url = t.fp("/text");
        call_in(window, cx, &t, move |c| c.put(&url, body), move |this, r, window, cx| {
            let Some(o) = this.open.as_mut().filter(|o| o.path == path) else { return };
            o.saving = false;
            let name = name_of(&path);
            let v = match r {
                Ok(v) => v,
                Err(e) => {
                    this.note = Some(Err(e));
                    return;
                }
            };
            let view = cx.entity();
            let again = move |w: &mut Window, cx: &mut App| view.update(cx, |this, cx| this.save(true, w, cx));
            match v["result"].as_str().unwrap_or("") {
                "saved" => {
                    o.modified = v["modified"].as_u64();
                    o.dirty = o.state.read(cx).value().as_ref() != content.as_str();
                    o.saved = content;
                    this.note = Some(Ok(format!("Saved {name}")));
                    // The save put a new version in History.
                    if o.history.is_some() {
                        this.load_history(cx);
                    }
                    this.load(cx);
                }
                "invalid" => confirm(
                    window,
                    cx,
                    "Save with this error?".into(),
                    v["error"].as_str().unwrap_or("The file has a syntax error.").to_string(),
                    "Save anyway",
                    true,
                    again,
                    None,
                ),
                "conflict" => confirm(
                    window,
                    cx,
                    format!("{name} changed on the server"),
                    "Someone or something saved it after you opened it. Save yours over it? The other version goes to the trash."
                        .into(),
                    "Save over it",
                    true,
                    again,
                    None,
                ),
                other => this.note = Some(Err(format!("Hopper Server answered \"{other}\"."))),
            }
        });
        cx.notify();
    }

    fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.open.as_ref() else { return };
        if !o.dirty {
            self.open = None;
            cx.notify();
            return;
        }
        let view = cx.entity();
        confirm(
            window,
            cx,
            format!("Close {} without saving?", name_of(&o.path)),
            "Your changes are lost.".into(),
            "Close",
            true,
            move |_, cx| {
                view.update(cx, |this, cx| {
                    this.open = None;
                    cx.notify();
                })
            },
            None,
        );
    }

    // ---- history -----------------------------------------------------------

    /// Opens the open file's History, or closes it.
    fn toggle_history(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.open.as_mut() else { return };
        if o.history.take().is_none() {
            o.history = Some(History { versions: Load::Waiting, picked: None, old: Load::Waiting });
            self.load_history(cx);
        }
        cx.notify();
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let Some(o) = self.open.as_ref() else { return };
        let path = o.path.clone();
        super::get(cx, &t, t.fp(&format!("/history?path={}", q(&path))), move |this, r, cx| {
            let Some(h) = this.open.as_mut().filter(|o| o.path == path).and_then(|o| o.history.as_mut()) else { return };
            let r = r.map(|v| list_of(&v, "versions", trash_item));
            // The newest version is compared first, as the panel does; a
            // reload keeps the one picked while it's still there.
            let pick = r.as_ref().ok().and_then(|l| {
                l.iter().find(|v| h.picked.as_ref() == Some(&v.id)).or(l.first()).map(|v| v.id.clone())
            });
            h.versions = Load::from(r);
            h.picked = None;
            if let Some(id) = pick {
                this.show_version(id, cx);
            }
        });
    }

    /// Compares version `id` with the editor's text.
    fn show_version(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let Some(h) = self.open.as_mut().and_then(|o| o.history.as_mut()) else { return };
        if h.picked.as_ref() == Some(&id) {
            return;
        }
        h.picked = Some(id.clone());
        h.old = Load::Waiting;
        cx.notify();
        let path = t.fp(&format!("/version-text?version={}", q(&id)));
        super::get(cx, &t, path, move |this, r, cx| {
            let Some(o) = this.open.as_mut() else { return };
            let now = o.state.read(cx).value().replace("\r\n", "\n");
            let Some(h) = o.history.as_mut().filter(|h| h.picked.as_ref() == Some(&id)) else { return };
            h.old = Load::from(r.map(|v| {
                let old = v["content"].as_str().unwrap_or("").to_string();
                let rows = configdiff::line_diff(&old, &now);
                (old, rows)
            }));
        });
    }

    /// Puts the picked version's text in the editor. Nothing changes on the
    /// server until Save, which keeps the text there now as a version too.
    fn use_version(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.open.as_mut() else { return };
        let Some((old, _)) = o.history.as_ref().and_then(|h| h.old.ready()) else { return };
        let old = old.clone();
        o.state.update(cx, |s, cx| s.replace_all(old, window, cx));
        o.dirty = o.state.read(cx).value().as_ref() != o.saved.as_str();
        o.history = None;
        self.note = Some(Ok("Loaded the old version. Save to keep it.".into()));
        cx.notify();
    }

    // ---- operations --------------------------------------------------------

    fn ops(&mut self, ops: Value, message: String, cx: &mut Context<Self>) {
        self.ops_cut(ops, message, None, cx);
    }

    /// [`Self::ops`] for a paste of `cut`: it's still cut if that fails.
    fn ops_cut(&mut self, ops: Value, message: String, cut: Option<Clip>, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let url = t.fp("/ops");
        super::call(cx, &t, move |c| c.post(&url, json!({ "ops": ops })), move |this, r, cx| {
            if r.is_err() && this.clip.is_none() {
                this.clip = cut;
            }
            this.note = Some(r.map(|_| message));
            this.load(cx);
        });
    }

    fn start_naming(&mut self, n: Naming, window: &mut Window, cx: &mut Context<Self>) {
        let (value, placeholder) = match &n {
            Naming::File => (String::new(), "name.toml"),
            Naming::Folder => (String::new(), "Folder name"),
            Naming::Rename(name) => (name.clone(), "New name"),
            Naming::To { .. } => (self.path.clone(), "Server folder"),
        };
        self.name_input.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
            s.set_value(value, window, cx);
            s.focus(window, cx);
        });
        self.naming = Some(n);
        cx.notify();
    }

    fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.naming.clone() else { return };
        let name = self.name_input.read(cx).value().trim().to_string();
        // An empty destination is the server folder.
        if name.is_empty() && !matches!(n, Naming::To { .. }) {
            return;
        }
        self.naming = None;
        cx.notify();
        match n {
            Naming::File => self.new_file(typed_path(&name), window, cx),
            Naming::Folder => {
                let p = self.join(&name);
                self.ops(json!([{ "op": "mkdir", "path": p }]), format!("Made {name}"), cx);
            }
            Naming::Rename(old) => {
                if old == name {
                    return;
                }
                let p = self.join(&old);
                if self.open.as_ref().is_some_and(|o| o.path == p && !o.dirty) {
                    self.open = None;
                }
                self.ops(json!([{ "op": "rename", "path": p, "name": name }]), format!("Renamed to {name}"), cx);
            }
            Naming::To { copy, names } => {
                let paths = names.iter().map(|n| self.join(n)).collect();
                self.move_or_copy(copy, paths, typed_path(&name), None, cx);
            }
        }
    }

    /// Makes empty file `rel` (from the folder shown) and opens it. A name
    /// that's taken opens that file; it's never emptied.
    fn new_file(&mut self, typed: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        if typed.is_empty() {
            return;
        }
        let rel = self.join(&typed);
        let (dir, leaf) = (parent_of(&rel), name_of(&rel));
        let list = t.fp(&format!("/list?path={}", q(&dir)));
        let text = t.fp(&format!("/text?path={}", q(&rel)));
        let save = t.fp("/text");
        let path = rel.clone();
        call_in(
            window,
            cx,
            &t,
            move |c| {
                // Some(true): a folder has the name; Some(false): a file.
                let there = match c.get(&list) {
                    Ok(v) => list_of(&v, "entries", entry)
                        .iter()
                        .find(|e| e.name.to_lowercase() == leaf.to_lowercase())
                        .map(|e| e.dir),
                    // No such folder yet, unless the file reads after all.
                    Err(_) => c.get(&text).is_ok().then_some(false),
                };
                if there.is_none() {
                    // Empty text isn't valid JSON or TOML yet, hence force.
                    c.put(&save, json!({ "path": path, "content": "", "force": true }))?;
                }
                Ok(there)
            },
            move |this, r, window, cx| match r {
                Ok(Some(true)) => this.note = Some(Ok(format!("{} is a folder.", name_of(&rel)))),
                Ok(there) => {
                    this.note = there.map(|_| Ok(format!("{} already exists, so it opened as it is.", name_of(&rel))));
                    this.load(cx);
                    this.edit(rel, window, cx);
                }
                Err(e) => this.note = Some(Err(e)),
            },
        );
    }

    /// Moves (or copies) `paths` into folder `to`.
    fn move_or_copy(&mut self, copy: bool, paths: Vec<String>, to: String, cut: Option<Clip>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        // A moved file's editor would save it back where it was.
        if !copy
            && self.open.as_ref().is_some_and(|o| {
                !o.dirty && paths.iter().any(|p| o.path == *p || o.path.starts_with(&format!("{p}/")))
            })
        {
            self.open = None;
        }
        let (op, done) = if copy { ("copy", "Copied") } else { ("move", "Moved") };
        let message = format!("{done} {}", paths.len());
        self.ops_cut(json!([{ "op": op, "paths": paths, "to": to }]), message, cut, cx);
    }

    // ---- cut, copy, paste --------------------------------------------------

    fn cut_copy(&mut self, copy: bool, names: Vec<String>, cx: &mut Context<Self>) {
        let Some(on) = self.target.clone() else { return };
        if names.is_empty() {
            return;
        }
        let what = if copy { "Copied" } else { "Cut" };
        self.note = Some(Ok(format!("{what} {}: paste into another folder with Ctrl+V.", names.len())));
        let paths = names.iter().map(|n| self.join(n)).collect();
        self.clip = Some(Clip { copy, on, from: self.path.clone(), paths });
        cx.notify();
    }

    /// What's on the clipboard for the server shown.
    fn clip(&self) -> Option<&Clip> {
        self.clip.as_ref().filter(|c| self.target.as_ref() == Some(&c.on))
    }

    fn paste(&mut self, to: String, cx: &mut Context<Self>) {
        let Some(c) = self.clip() else { return };
        if !c.copy && c.from == to {
            self.note = Some(Ok("They are in this folder already.".into()));
            cx.notify();
            return;
        }
        let (copy, paths) = (c.copy, c.paths.clone());
        // Kept back if the move fails (the name is taken there).
        let cut = if copy { None } else { self.clip.take() };
        self.move_or_copy(copy, paths, to, cut, cx);
    }

    fn trash_entry(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.trash_entries(vec![name], window, cx)
    }

    /// Moves files of the folder shown to the panel's trash, after one
    /// question for all of them.
    fn trash_entries(&mut self, names: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let n = names.len();
        if n == 0 {
            return;
        }
        let paths: Vec<String> = names.iter().map(|name| self.join(name)).collect();
        let (title, body, done) = if n == 1 {
            (
                format!("Move {} to the trash?", names[0]),
                "You can restore it from the trash for 30 days.",
                format!("Moved {} to the trash", names[0]),
            )
        } else {
            (
                format!("Move {n} items to the trash?"),
                "You can restore them from the trash for 30 days.",
                format!("Moved {n} items to the trash"),
            )
        };
        let view = cx.entity();
        confirm(
            window,
            cx,
            title,
            body.into(),
            "Move to trash",
            true,
            move |_, cx| {
                let (paths, done) = (paths.clone(), done.clone());
                view.update(cx, |this, cx| {
                    if this.open.as_ref().is_some_and(|o| paths.iter().any(|p| o.path == *p || o.path.starts_with(&format!("{p}/")))) {
                        this.open = None;
                    }
                    this.ops(json!([{ "op": "trash", "paths": paths }]), done, cx);
                })
            },
            None,
        );
    }

    // ---- transfers ---------------------------------------------------------

    /// Picks files, or with `folders` whole folders, to upload.
    fn pick_upload(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            this.update_in(cx, |this, window, cx| this.upload(paths, window, cx)).ok();
        })
        .detach();
    }

    /// Files and folders dropped on the window while this tab is open go into
    /// the folder shown, as with Upload. Only with that folder on screen and
    /// listed, so nothing is replaced without asking.
    pub fn drop_files(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != View::List || self.entries.ready().is_none() {
            window.push_notification(Notification::info("Open a folder first, then drop the files."), cx);
            return;
        }
        self.upload(paths, window, cx);
    }

    /// Uploads `picked` into the folder shown, asking first before replacing.
    fn upload(&mut self, picked: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if picked.is_empty() {
            return;
        }
        let dir = self.path.clone();
        let there: Vec<String> = self.entries.ready().map(|l| l.iter().map(|e| e.name.clone()).collect()).unwrap_or_default();
        // A big folder takes a moment to read.
        cx.spawn_in(window, async move |this, cx| {
            let items = cx.background_spawn(async move { upload_items(&picked) }).await;
            this.update_in(cx, |this, window, cx| this.upload_asking(items, dir, there, window, cx)).ok();
        })
        .detach();
    }

    fn upload_asking(&mut self, items: Vec<(PathBuf, String)>, dir: String, there: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if items.is_empty() {
            self.note = Some(Err("There are no files to upload there.".into()));
            cx.notify();
            return;
        }
        let clash = clashes(&items, &there);
        if clash.is_empty() {
            self.start_upload(items, dir, cx);
            return;
        }
        let view = cx.entity();
        let title = if clash.len() == 1 { format!("Replace {}?", clash[0]) } else { format!("Replace {} items?", clash.len()) };
        let mut list = clash.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        if clash.len() > 5 {
            list.push('…');
        }
        let rest: Vec<(PathBuf, String)> = items
            .iter()
            .filter(|(_, rel)| !clash.iter().any(|c| rel.split('/').next() == Some(c.as_str())))
            .cloned()
            .collect();
        let body = replace_text(&list, &clash, &items);
        let dir2 = dir.clone();
        let replace = move |_: &mut Window, cx: &mut App| {
            let (items, dir) = (items.clone(), dir2.clone());
            view.update(cx, |this, cx| this.start_upload(items, dir, cx))
        };
        // Cancel (or Esc) uploads nothing, so leaving just the clashing
        // files out has its own button when there are others.
        if rest.is_empty() {
            confirm(window, cx, title, body, "Replace", false, replace, None);
            return;
        }
        let (view, replace) = (cx.entity(), Rc::new(replace));
        window.open_dialog(cx, move |dialog, window, _| {
            let (view, rest, dir, replace) = (view.clone(), rest.clone(), dir.clone(), replace.clone());
            let skip = Button::new("upload-skip").outline().label("Skip these").on_click(move |_, window, cx| {
                window.close_dialog(cx);
                let (rest, dir) = (rest.clone(), dir.clone());
                view.update(cx, |this, cx| this.start_upload(rest, dir, cx))
            });
            dialog
                .title(title.clone())
                .w(rems(32.).to_pixels(window.rem_size()))
                .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(window.rem_size()))
                .child(div().text_sm().child(body.clone()))
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("upload-cancel").outline().label("Cancel")))
                        .child(div().size_full().child(skip))
                        .child(DialogAction::new().child(Button::new("upload-replace").primary().label("Replace"))),
                )
                .on_ok(move |_, window, cx| {
                    replace(window, cx);
                    true
                })
        });
    }

    fn start_upload(&mut self, items: Vec<(PathBuf, String)>, dir: String, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        if items.is_empty() {
            return;
        }
        let n = items.len();
        let title = if n == 1 { format!("Uploading {}", name_of(&items[0].1)) } else { format!("Uploading {n} files") };
        let job = self.store.read(cx).start_job(title);
        let id = t.id().to_string();
        let to = dir.clone();
        super::call(
            cx,
            &t,
            move |c| {
                let r: anyhow::Result<()> = (|| {
                    for (i, (f, rel)) in items.iter().enumerate() {
                        job.check_cancelled()?;
                        job.detail(rel.clone());
                        job.counted(i, n, hopper::jobs::Unit::Files);
                        let rel = if to.is_empty() { rel.clone() } else { format!("{to}/{rel}") };
                        c.upload(&id, f, &rel)?;
                    }
                    job.progress(n, n);
                    Ok(())
                })();
                job.finish(&r);
                r
            },
            move |this, r, cx| {
                this.note = Some(r.map(|_| if n == 1 { "Uploaded 1 file".to_string() } else { format!("Uploaded {n} files") }));
                if this.path == dir {
                    this.load(cx);
                }
            },
        );
    }

    fn download(&mut self, rel: String, window: &mut Window, cx: &mut Context<Self>) {
        let dir = directories::UserDirs::new().and_then(|u| u.download_dir().map(|d| d.to_path_buf())).unwrap_or_default();
        let name = name_of(&rel);
        let rx = cx.prompt_for_new_path(&dir, Some(name.as_str()));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(local))) = rx.await else { return };
            this.update(cx, |this, cx| this.start_download(rel, local, cx)).ok();
        })
        .detach();
    }

    fn start_download(&mut self, rel: String, local: PathBuf, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let name = name_of(&rel);
        let job = self.store.read(cx).start_job(format!("Downloading {name}"));
        let id = t.id().to_string();
        let shown = local.display().to_string();
        super::call(
            cx,
            &t,
            move |c| {
                let r = c.download(&id, &rel, &local);
                job.finish(&r);
                r
            },
            move |this, r, _| this.note = Some(r.map(|_| format!("Saved {name} to {shown}"))),
        );
    }

    /// Asks where to save `rels` (folders and files in the server folder) as
    /// one zip, `suggest` being the file name offered, then saves it as a
    /// job in Tasks. Hopper Server and a server on this PC both answer
    /// `/fs/{id}/zip`.
    fn download_zip(&mut self, rels: Vec<String>, suggest: String, window: &mut Window, cx: &mut Context<Self>) {
        if rels.is_empty() {
            return;
        }
        let dir = directories::UserDirs::new().and_then(|u| u.download_dir().map(|d| d.to_path_buf())).unwrap_or_default();
        let rx = cx.prompt_for_new_path(&dir, Some(format!("{suggest}.zip").as_str()));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(local))) = rx.await else { return };
            this.update(cx, |this, cx| this.start_zip(rels, suggest, local, cx)).ok();
        })
        .detach();
    }

    fn start_zip(&mut self, rels: Vec<String>, name: String, local: PathBuf, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let job = self.store.read(cx).start_job(format!("Downloading {name}"));
        let query: Vec<String> = rels.iter().map(|r| format!("path={}", q(r))).collect();
        let path = t.fp(&format!("/zip?{}", query.join("&")));
        let shown = local.display().to_string();
        super::call(
            cx,
            &t,
            move |c| {
                let r = c.save(&path, &local);
                job.finish(&r);
                r
            },
            move |this, r, _| this.note = Some(r.map(|_| format!("Saved {name} to {shown}"))),
        );
    }

    /// The zip's suggested name for several picked rows: the open folder's
    /// name, or the server's name at the top (as the web UI's default).
    fn zip_name(&self, cx: &App) -> String {
        if !self.path.is_empty() {
            return name_of(&self.path);
        }
        let store = self.store.read(cx);
        self.target
            .as_ref()
            .and_then(|t| {
                store.servers().iter().find(|s| match (&s.remote, &t.local) {
                    (Some(r), _) => r.id == t.id() && r.base == t.remote.base,
                    (None, Some(root)) => &s.root == root,
                    _ => false,
                })
            })
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "files".to_string())
    }

    // ---- trash -------------------------------------------------------------

    fn open_trash(&mut self, cx: &mut Context<Self>) {
        self.view = View::Trash;
        self.trash = Load::Waiting;
        self.load_trash(cx);
        cx.notify();
    }

    fn load_trash(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        super::get(cx, &t, t.fp("/trash"), |this, r, _| {
            this.trash = Load::from(r.map(|v| list_of(&v, "items", trash_item)));
            let order = this.trash_order();
            this.trash_sel.retain(&order);
        });
    }

    fn restore(&mut self, item: TrashItem, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let url = t.fp("/trash/restore");
        let id = item.id.clone();
        super::call(cx, &t, move |c| c.post(&url, json!({ "id": id })), move |this, r, cx| {
            this.note = Some(r.map(|v| {
                let p = v["path"].as_str().unwrap_or(&item.path).to_string();
                if item.kind == "saved-over" { format!("Restored the older {p}") } else { format!("Restored {p}") }
            }));
            this.load_trash(cx);
            this.load(cx);
        });
    }

    /// Deletes trash items for good (all of them when `ids` is empty).
    fn purge(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let all = ids.is_empty();
        let count = self.trash.ready().map_or(0, |l| l.len());
        let view = cx.entity();
        confirm(
            window,
            cx,
            if all { "Empty the trash?".into() } else { "Delete this for good?".into() },
            if all { format!("{count} items are deleted for good. This can't be undone.") } else { "This can't be undone.".into() },
            "Delete for good",
            true,
            move |_, cx| {
                let ids = ids.clone();
                view.update(cx, |this, cx| {
                    let Some(t) = this.target.clone() else { return };
                    let url = t.fp("/trash/purge");
                    super::call(cx, &t, move |c| c.post(&url, json!({ "ids": ids })), |this, r, cx| {
                        this.note = Some(r.map(|v| format!("Deleted {}", v["removed"].as_u64().unwrap_or(0))));
                        this.load_trash(cx);
                    });
                })
            },
            None,
        );
    }

    // ---- search ------------------------------------------------------------

    fn search(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let query = self.filter.read(cx).value().trim().to_string();
        if query.chars().count() < 2 {
            self.note = Some(Err("Search for at least 2 characters.".into()));
            cx.notify();
            return;
        }
        self.view = View::Search;
        self.found = Load::Waiting;
        let url = t.fp(&format!("/search?path={}&q={}", q(&self.path), q(&query)));
        super::get(cx, &t, url, |this, r, _| {
            this.found = Load::from(r.map(|v| (list_of(&v, "hits", hit), v["more"].as_bool().unwrap_or(false))));
        });
        cx.notify();
    }

    // ---- drawing -----------------------------------------------------------

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let lv = self.bar_fit.level();
        let crumb = |id: ElementId, label: SharedString, to: String, current: bool, cx: &mut Context<Self>| {
            let theme = cx.theme();
            div()
                .id(id)
                .clickable(cx)
                // The folder shown ends in "…" when even the fit can't
                // give its name room; the ones before it keep theirs.
                .map(|d| if current { d.min_w_0().truncate() } else { d.flex_none().whitespace_nowrap() })
                .px_1p5()
                .py_0p5()
                .rounded(theme.radius)
                .text_color(if current { theme.foreground } else { theme.muted_foreground })
                .when(current, |d| d.font_semibold())
                .hover(|s| widgets::row_hover(s, cx))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| this.go(to.clone(), window, cx)))
        };
        let segs: Vec<String> = if self.path.is_empty() { Vec::new() } else { self.path.split('/').map(String::from).collect() };
        let n = segs.len();
        // The top folder's name; squeezed, the drive icon alone says it.
        let named = lv < 2;
        let mut crumbs = h_flex()
            // Sized by what it shows, so the fit below sees its real width.
            .flex_auto()
            .min_w_0()
            .overflow_x_hidden()
            .gap_0p5()
            .px_1()
            .h_8()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .text_sm()
            .child(Icon::new(IconName::HardDrive).small().flex_none().text_color(theme.muted_foreground).ml_1());
        if named {
            crumbs = crumbs.child(crumb("crumb-root".into(), "Server folder".into(), String::new(), n == 0, cx));
        }
        // Squeezed, only the folder shown is named: "…" goes to the top one
        // (Up already goes to the parent).
        let from = if lv >= 3 && n > 1 { n - 2 } else { 0 };
        for (i, s) in segs.iter().enumerate().skip(from) {
            let folded = lv >= 3 && i + 1 < n;
            let to = if folded { String::new() } else { segs[..=i].join("/") };
            let name = if folded { "…".into() } else { s.clone().into() };
            if named || i > from {
                crumbs = crumbs.child(Icon::new(IconName::ChevronRight).xsmall().flex_none().text_color(cx.theme().muted_foreground));
            }
            crumbs = crumbs.child(crumb(("crumb", i).into(), name, to, i + 1 == n, cx));
        }
        let trash = self.view == View::Trash;
        let row = h_flex()
            .w_full()
            .gap_1()
            .child(
                Button::new("files-up")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowUp)
                    .tooltip("Up")
                    .disabled(self.path.is_empty() && !trash)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.view != View::List {
                            this.view = View::List;
                            cx.notify();
                        } else {
                            let p = parent_of(&this.path);
                            this.go(p, window, cx);
                        }
                    })),
            )
            .child(crumbs)
            .child(div().map(|d| if lv >= 4 { d.w(rems(13.)) } else { d.w_56() }).flex_none().child(widgets::search_input(&self.filter).small().cleanable(true)))
            .child(
                Button::new("files-search")
                    .ghost()
                    .small()
                    .icon(IconName::TextSearch)
                    .tooltip("Search inside files here and below")
                    .on_click(cx.listener(|this, _, window, cx| this.search(window, cx))),
            )
            .child(
                Button::new("files-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("files-new")
                    .ghost()
                    .small()
                    .icon(IconName::FilePlus)
                    .tooltip("New file")
                    .on_click(cx.listener(|this, _, window, cx| this.start_naming(Naming::File, window, cx))),
            )
            .child(
                Button::new("files-mkdir")
                    .ghost()
                    .small()
                    .icon(IconName::FolderPlus)
                    .tooltip("New folder")
                    .on_click(cx.listener(|this, _, window, cx| this.start_naming(Naming::Folder, window, cx))),
            )
            .child(
                Button::new("files-upload-folder")
                    .ghost()
                    .small()
                    .icon(IconName::FolderUp)
                    .tooltip("Upload a folder")
                    .on_click(cx.listener(|this, _, window, cx| this.pick_upload(true, window, cx))),
            )
            .child(
                widgets::fit_label(Button::new("files-upload").primary().small().icon(IconName::Upload), "Upload", lv >= 1)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_upload(false, window, cx))),
            )
            .child(
                Button::new("files-trash")
                    .ghost()
                    .small()
                    .icon(IconName::Trash)
                    .tooltip("Trash")
                    .when(trash, |b| b.outline())
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.view == View::Trash {
                            this.view = View::List;
                            cx.notify();
                        } else {
                            this.open_trash(cx);
                        }
                    })),
            );
        let key = widgets::fit_key([self.path.as_str()]);
        self.bar_fit.wrap("files-bar-fit", row, 4, key, cx.entity_id())
    }

    fn name_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let n = self.naming.as_ref()?;
        let (label, action) = match n {
            Naming::File => ("New file in this folder".to_string(), "Create"),
            Naming::Folder => ("New folder in this folder".to_string(), "Create"),
            Naming::Rename(name) => (format!("Rename {name}"), "Rename"),
            Naming::To { copy, names } => {
                let verb = if *copy { "Copy" } else { "Move" };
                let what = match names.as_slice() {
                    [one] => one.clone(),
                    many => format!("{} items", many.len()),
                };
                (format!("{verb} {what} to…"), verb)
            }
        };
        let hint = matches!(n, Naming::To { .. })
            .then(|| "A folder in this server, like mods/disabled. Leave empty for the server folder.");
        Some(
            h_flex()
                .flex_wrap()
                .gap_2()
                .child(widgets::caption(label, cx))
                .child(div().w_64().child(Input::new(&self.name_input).small()))
                .child(
                    Button::new("name-ok")
                        .small()
                        .outline()
                        .label(action)
                        .on_click(cx.listener(|this, _, window, cx| this.submit_name(window, cx))),
                )
                .child(Button::new("name-cancel").small().ghost().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                    this.naming = None;
                    cx.notify();
                })))
                .when_some(hint, |r, h| r.child(widgets::caption(h, cx).text_xs())),
        )
    }

    fn rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let shown = self.shown();
        let order: Vec<String> = shown.iter().map(|e| e.name.clone()).collect();
        let picked = self.sel.in_order(&order);
        let view = cx.entity();
        let zip_name = self.zip_name(cx);
        let cut: Vec<String> = self.clip().filter(|c| !c.copy).map(|c| c.paths.clone()).unwrap_or_default();
        let can_paste = self.clip().is_some();
        range
            .filter_map(|i| shown.get(i).cloned().map(|e| (i, e)))
            .map(|(i, e)| {
                let theme = cx.theme();
                let selected = self.sel.contains(&e.name);
                let (e1, v, zip_name) = (e.clone(), view.clone(), zip_name.clone());
                // Right-clicking one of several picked rows acts on them all.
                let group = (picked.len() > 1 && selected).then(|| picked.clone());
                h_flex()
                    .id(("file", i))
                    .clickable(cx)
                    .w_full()
                    .h(rems(2.25))
                    .px_3()
                    .gap_3()
                    .text_sm()
                    .rounded(theme.radius)
                    .when(selected, |r| widgets::row_selected(r, cx))
                    .when(!selected, |r| r.hover(|s| widgets::row_hover(s, cx)))
                    .when(cut.contains(&self.join(&e.name)), |r| r.opacity(0.5))
                    .child(
                        Icon::new(icon(&e))
                            .small()
                            .flex_none()
                            .text_color(if e.dir { theme.primary } else { theme.muted_foreground }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(e.name.clone()))
                    .child(div().w_32().flex_none().text_color(theme.muted_foreground).child(when(e.modified)))
                    .child(
                        div()
                            .w_20()
                            .flex_none()
                            .text_right()
                            .text_color(theme.muted_foreground)
                            .child(if e.dir { String::new() } else { bytes(e.size) }),
                    )
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        let e = e1.clone();
                        // A folder or text file opens on a click; other
                        // files select, and download on a double-click.
                        // Ctrl and Shift only pick.
                        let order = this.order();
                        if this.sel.click(&e.name, ev.modifiers(), &order)
                            && (e.dir || is_text(&e.name) || ev.click_count() >= 2)
                        {
                            this.open_entry(&e, window, cx);
                        }
                        cx.notify();
                    }))
                    .context_menu(move |menu, _, _| {
                        if let Some(names) = group.clone() {
                            let (v, v_zip) = (v.clone(), v.clone());
                            let n = names.len();
                            let (zip_names, zip_name) = (names.clone(), zip_name.clone());
                            let menu = menu.item(
                                    PopupMenuItem::new(format!("Download {n} as zip"))
                                        .icon(IconName::Download)
                                        .on_click(move |_, w, cx| {
                                            let (names, zip_name) = (zip_names.clone(), zip_name.clone());
                                            v_zip.update(cx, |this, cx| {
                                                let rels = names.iter().map(|n| this.join(n)).collect();
                                                this.download_zip(rels, zip_name, w, cx)
                                            })
                                        }),
                                )
                                .separator();
                            return clip_items(menu, &v, &names)
                                .item(
                                    PopupMenuItem::new(format!("Move {n} to trash"))
                                        .icon(IconName::Trash)
                                        .on_click(move |_, w, cx| {
                                            let names = names.clone();
                                            v.update(cx, |this, cx| this.trash_entries(names, w, cx))
                                        }),
                                );
                        }
                        let e = e.clone();
                        let (v1, v2, v3, v4) = (v.clone(), v.clone(), v.clone(), v.clone());
                        let (e1, e2, e3, e4) = (e.clone(), e.clone(), e.clone(), e.clone());
                        let menu = menu.item(
                            PopupMenuItem::new(if e.dir { "Open" } else if is_text(&e.name) || e.size < 64 * 1024 { "Edit" } else { "Open" })
                                .icon(if e.dir { IconName::FolderOpen } else { IconName::Pencil })
                                .on_click(move |_, w, cx| v1.update(cx, |this, cx| this.open_entry(&e1, w, cx))),
                        )
                        .item(
                            PopupMenuItem::new(if e.dir { "Download as zip" } else { "Download" })
                                .icon(IconName::Download)
                                .on_click(move |_, w, cx| {
                                    v2.update(cx, |this, cx| {
                                        let p = this.join(&e2.name);
                                        if e2.dir {
                                            this.download_zip(vec![p], e2.name.clone(), w, cx)
                                        } else {
                                            this.download(p, w, cx)
                                        }
                                    })
                                }),
                        )
                        .separator();
                        let mut menu = clip_items(menu, &v, std::slice::from_ref(&e.name));
                        if e.dir && can_paste {
                            let (v, name) = (v.clone(), e.name.clone());
                            menu = menu.item(
                                PopupMenuItem::new(format!("Paste into {}", e.name))
                                    .icon(IconName::ClipboardPaste)
                                    .on_click(move |_, _, cx| {
                                        v.update(cx, |this, cx| {
                                            let to = this.join(&name);
                                            this.paste(to, cx)
                                        })
                                    }),
                            );
                        }
                        menu.item(PopupMenuItem::new("Rename").icon(IconName::Pencil).on_click(move |_, w, cx| {
                            v3.update(cx, |this, cx| {
                                this.sel.set_one(e3.name.clone());
                                this.start_naming(Naming::Rename(e3.name.clone()), w, cx)
                            })
                        }))
                        .separator()
                        .item(
                            PopupMenuItem::new("Move to trash")
                                .icon(IconName::Trash)
                                .on_click(move |_, w, cx| v4.update(cx, |this, cx| this.trash_entry(e4.name.clone(), w, cx))),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(el) = super::load_state(&self.entries, cx) {
            return el;
        }
        let n = self.shown().len();
        let theme = cx.theme();
        let body = if n == 0 {
            let (title, body) = if self.query.is_empty() {
                ("This folder is empty", Some("Upload files into it, or make a new file or folder.".into()))
            } else {
                ("Nothing matches", Some("Press Enter to search inside the files too.".into()))
            };
            widgets::empty_state(IconName::FolderOpen, title, body, cx).into_any_element()
        } else {
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .px_3()
                        .gap_3()
                        .h_7()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(div().w_4().flex_none())
                        .child(div().flex_1().child("Name"))
                        .child(div().w_32().flex_none().child("Changed"))
                        .child(div().w_20().flex_none().text_right().child("Size")),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(
                            uniform_list("files-list", n, cx.processor(|this, range: Range<usize>, _, cx| this.rows(range, cx)))
                                .track_scroll(&self.list_scroll)
                                .size_full(),
                        )
                        .vertical_scrollbar(&self.list_scroll)
                        .children(self.files_bar(cx)),
                )
                .into_any_element()
        };
        let view = cx.entity();
        let pasting = self.clip().map(|c| c.paths.len());
        div()
            .id("files-pane")
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let order = this.order();
                if e.keystroke.modifiers.secondary() {
                    match e.keystroke.key.as_str() {
                        k @ ("x" | "c") => {
                            let names = this.sel.in_order(&order);
                            return this.cut_copy(k == "c", names, cx);
                        }
                        "v" => return this.paste(this.path.clone(), cx),
                        _ => {}
                    }
                }
                match selection::on_key(&mut this.sel, e, &order, cx) {
                    KeyAct::None => return,
                    KeyAct::Delete => {
                        let names = this.sel.in_order(&order);
                        this.trash_entries(names, window, cx)
                    }
                    KeyAct::Moved(name) => {
                        if let Some(ix) = order.iter().position(|n| *n == name) {
                            this.list_scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
                        }
                    }
                    KeyAct::Changed => {}
                }
                cx.notify();
            }))
            .child(body)
            // Right-click off the rows (a row's own menu wins on it).
            .context_menu(move |menu, _, _| {
                let item = |label: String, icon: IconName, run: fn(&mut FilesTab, &mut Window, &mut Context<FilesTab>)| {
                    let v = view.clone();
                    PopupMenuItem::new(label).icon(icon).on_click(move |_, w, cx| v.update(cx, |this, cx| run(this, w, cx)))
                };
                let paste = match pasting {
                    Some(n) => format!("Paste {n}"),
                    None => "Paste".into(),
                };
                menu.item(
                    item(paste, IconName::ClipboardPaste, |this, _, cx| this.paste(this.path.clone(), cx))
                        .disabled(pasting.is_none()),
                )
                .separator()
                .item(item("New file".into(), IconName::FilePlus, |this, w, cx| this.start_naming(Naming::File, w, cx)))
                .item(item("New folder".into(), IconName::FolderPlus, |this, w, cx| this.start_naming(Naming::Folder, w, cx)))
                .item(item("Upload files".into(), IconName::Upload, |this, w, cx| this.pick_upload(false, w, cx)))
                .item(item("Upload a folder".into(), IconName::FolderUp, |this, w, cx| this.pick_upload(true, w, cx)))
                .separator()
                .item(item("Refresh".into(), IconName::RefreshCw, |this, _, cx| this.refresh(cx)))
            })
            .into_any_element()
    }

    /// Asks where to move or copy the picked rows.
    fn ask_to(&mut self, copy: bool, window: &mut Window, cx: &mut Context<Self>) {
        let names = self.sel.in_order(&self.order());
        self.start_naming(Naming::To { copy, names }, window, cx);
    }

    /// The bulk bar over the folder list, with several rows picked.
    fn files_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.sel.many() {
            return None;
        }
        let view = cx.entity();
        let v2 = view.clone();
        Some(selection::floating(
            "files-bar",
            selection::bar(
                "files-bar",
                self.sel.len(),
                vec![
                    Button::new("files-bar-zip")
                        .small()
                        .ghost()
                        .icon(IconName::Download)
                        .label("Download as zip")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let order = this.order();
                            let rels = this.sel.in_order(&order).iter().map(|n| this.join(n)).collect();
                            let name = this.zip_name(cx);
                            this.download_zip(rels, name, window, cx)
                        }))
                        .into_any_element(),
                    Button::new("files-bar-copy")
                        .small()
                        .ghost()
                        .icon(IconName::Copy)
                        .label("Copy to…")
                        .on_click(cx.listener(|this, _, window, cx| this.ask_to(true, window, cx)))
                        .into_any_element(),
                    Button::new("files-bar-move")
                        .small()
                        .ghost()
                        .icon(IconName::Scissors)
                        .label("Move to…")
                        .on_click(cx.listener(|this, _, window, cx| this.ask_to(false, window, cx)))
                        .into_any_element(),
                ],
                Some((
                    "Move to trash".into(),
                    Box::new(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            let names = this.sel.in_order(&this.order());
                            this.trash_entries(names, window, cx)
                        })
                    }),
                )),
                move |_, _, cx| {
                    v2.update(cx, |this, cx| {
                        this.sel.clear();
                        cx.notify();
                    })
                },
                cx,
            ),
        ))
    }

    /// The bulk bar over the trash, with several items picked. No bulk
    /// "delete for good": that stays one item at a time, or Empty trash.
    fn trash_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.trash_sel.many() {
            return None;
        }
        let v2 = cx.entity();
        Some(selection::floating(
            "trash-bar",
            selection::bar(
                "trash-bar",
                self.trash_sel.len(),
                vec![
                    Button::new("trash-bar-restore")
                        .small()
                        .ghost()
                        .icon(IconName::RotateCcw)
                        .label("Restore")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let items: Vec<TrashItem> = this
                                .trash
                                .ready()
                                .map(|l| l.iter().filter(|t| this.trash_sel.contains(&t.id)).cloned().collect())
                                .unwrap_or_default();
                            this.trash_sel.clear();
                            for it in items {
                                this.restore(it, cx);
                            }
                        }))
                        .into_any_element(),
                ],
                None,
                move |_, _, cx| {
                    v2.update(cx, |this, cx| {
                        this.trash_sel.clear();
                        cx.notify();
                    })
                },
                cx,
            ),
        ))
    }

    /// One thing in the trash (row `i`).
    fn trash_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(it) = self.trash.ready().and_then(|l| l.get(i)).cloned() else { return div().into_any_element() };
        let (icon, color) = if it.dir {
            (IconName::Folder, theme.primary)
        } else if it.kind == "saved-over" {
            (IconName::FileClock, theme.info)
        } else {
            (IconName::File, theme.muted_foreground)
        };
        let what = if it.kind == "saved-over" { "Version before a save" } else { "Deleted" };
        let detail = format!("{what} · {} · {}", when(it.at), bytes(it.size));
        let (i1, id, key) = (it.clone(), it.id.clone(), it.id.clone());
        let picked = self.trash_sel.contains(&it.id);
        h_flex()
            .id(("trash", i))
            .px_3()
            .py_1p5()
            .gap_3()
            .rounded(theme.radius)
            .clickable(cx)
            .when(picked, |r| widgets::row_selected(r, cx))
            .when(!picked, |r| r.hover(|s| widgets::row_hover(s, cx)))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                let order = this.trash_order();
                this.trash_sel.click(&key, e.modifiers(), &order);
                cx.notify();
            }))
            .child(Icon::new(icon).small().flex_none().text_color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(it.path.clone()))
                    .child(widgets::caption(detail, cx)),
            )
            .child(
                Button::new(("restore", i))
                    .small()
                    .outline()
                    .icon(IconName::RotateCcw)
                    .label("Restore")
                    .on_click(cx.listener(move |this, _, _, cx| this.restore(i1.clone(), cx))),
            )
            .child(
                Button::new(("purge", i))
                    .small()
                    .ghost()
                    .icon(IconName::Trash)
                    .tooltip("Delete for good")
                    .on_click(cx.listener(move |this, _, window, cx| this.purge(vec![id.clone()], window, cx))),
            )
            .into_any_element()
    }

    /// The trash's rows, one under another. Thirty days of deleted files can
    /// be hundreds, so a long list builds only the rows in view.
    fn trash_rows(&self, n: usize, cx: &mut Context<Self>) -> AnyElement {
        if !crate::lazy_rows::is_long(n) {
            return v_flex().children((0..n).map(|i| self.trash_row(i, cx))).into_any_element();
        }
        crate::lazy_rows::lazy_rows(
            Rc::new(vec![0; n]),
            cx.processor(move |this, range: Range<usize>, _, cx| range.map(|i| this.trash_row(i, cx)).collect()),
        )
        .into_any_element()
    }

    fn trash_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let n = self.trash.ready().map_or(0, Vec::len);
        let head = h_flex()
            .gap_2()
            .pb_2()
            .child(div().font_semibold().child("Trash"))
            .child(widgets::caption("Deleted files and older versions of saved files, kept 30 days.", cx))
            .child(div().flex_1())
            .child(
                Button::new("trash-empty")
                    .small()
                    .outline()
                    .icon(IconName::Trash)
                    .label("Empty trash")
                    .disabled(n == 0)
                    .on_click(cx.listener(|this, _, window, cx| this.purge(Vec::new(), window, cx))),
            );
        let body = if let Some(el) = super::load_state(&self.trash, cx) {
            el
        } else if n == 0 {
            widgets::empty_state(IconName::Trash, "The trash is empty", None, cx).into_any_element()
        } else {
            v_flex()
                .id("trash-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(self.trash_rows(n, cx))
                .into_any_element()
        };
        v_flex()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                // Delete does nothing here: deleting for good stays a
                // button, one item at a time.
                if e.keystroke.key == "delete" {
                    return;
                }
                let order = this.trash_order();
                if selection::on_key(&mut this.trash_sel, e, &order, cx) != KeyAct::None {
                    cx.notify();
                }
            }))
            .child(head)
            .child(body)
            .children(self.trash_bar(cx))
            .into_any_element()
    }

    fn search_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let close = Button::new("search-close")
            .small()
            .ghost()
            .icon(IconName::X)
            .tooltip("Close search")
            .on_click(cx.listener(|this, _, _, cx| {
                this.view = View::List;
                cx.notify();
            }));
        let Some((hits, more)) = self.found.ready() else {
            let state = super::load_state(&self.found, cx).unwrap_or_else(|| div().into_any_element());
            return v_flex()
                .size_full()
                .child(h_flex().child(widgets::caption("Searching…", cx)).child(div().flex_1()).child(close))
                .child(state)
                .into_any_element();
        };
        // Matches grouped by file, in the order they came.
        let mut groups: Vec<(String, Vec<Hit>)> = Vec::new();
        for h in hits {
            if groups.last().is_none_or(|g| g.0 != h.path) {
                groups.push((h.path.clone(), Vec::new()));
            }
            if h.line > 0
                && let Some(g) = groups.last_mut()
            {
                g.1.push(h.clone());
            }
        }
        let files = groups.len();
        let summary = format!(
            "{}{} matches in {files} file{}",
            hits.len(),
            if *more { "+" } else { "" },
            if files == 1 { "" } else { "s" }
        );
        let body = if groups.is_empty() {
            widgets::empty_state(IconName::Search, "Nothing found", None, cx).into_any_element()
        } else {
            v_flex()
                .id("search-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .gap_2()
                .children(groups.into_iter().enumerate().map(|(gi, (path, lines))| {
                    let p1 = path.clone();
                    let extra = lines.len().saturating_sub(20);
                    v_flex()
                        .child(
                            div()
                                .id(("hit-file", gi))
                                .clickable(cx)
                                .px_2()
                                .py_0p5()
                                .rounded(theme.radius)
                                .text_sm()
                                .font_family(theme.mono_font_family.clone())
                                .hover(|s| widgets::row_hover(s, cx))
                                .child(path.clone())
                                .on_click(cx.listener(move |this, _, window, cx| this.edit(p1.clone(), window, cx))),
                        )
                        .children(lines.into_iter().take(20).enumerate().map(|(li, h)| {
                            let p2 = path.clone();
                            h_flex()
                                .id(("hit", gi * 1000 + li))
                                .clickable(cx)
                                .pl_4()
                                .pr_2()
                                .gap_2()
                                .rounded(theme.radius)
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .hover(|s| widgets::row_hover(s, cx))
                                .child(div().w_10().flex_none().text_right().text_color(theme.muted_foreground).child(h.line.to_string()))
                                .child(div().flex_1().min_w_0().truncate().child(h.text))
                                .on_click(cx.listener(move |this, _, window, cx| this.edit(p2.clone(), window, cx)))
                        }))
                        .when(extra > 0, |c| c.child(div().pl_4().child(widgets::caption(format!("and {extra} more"), cx))))
                }))
                .into_any_element()
        };
        v_flex()
            .size_full()
            .gap_2()
            .child(h_flex().child(widgets::caption(summary, cx)).child(div().flex_1()).child(close))
            .child(body)
            .into_any_element()
    }

    fn editor_pane(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let o = self.open.as_ref()?;
        let theme = cx.theme();
        Some(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(IconName::FileText).small().flex_none().text_color(theme.muted_foreground))
                        .child(div().min_w_0().truncate().font_semibold().child(name_of(&o.path)))
                        .child(div().min_w_0().truncate().child(widgets::caption(o.path.clone(), cx)))
                        .when(o.dirty, |r| r.child(widgets::chip(cx.theme().warning).child("Unsaved")))
                        .child(div().flex_1())
                        .child(
                            Button::new("editor-history")
                                .small()
                                .map(|b| if o.history.is_some() { b.outline() } else { b.ghost() })
                                .icon(IconName::RotateCcwClock)
                                .label("History")
                                .tooltip("Earlier versions")
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_history(cx))),
                        )
                        .child(
                            Button::new("editor-save")
                                .small()
                                .primary()
                                .icon(IconName::Save)
                                .label(if o.saving { "Saving…" } else { "Save" })
                                .disabled(!o.dirty || o.saving)
                                .on_click(cx.listener(|this, _, window, cx| this.save(false, window, cx))),
                        )
                        .child(
                            Button::new("editor-close")
                                .small()
                                .ghost()
                                .icon(IconName::X)
                                .tooltip("Close")
                                .on_click(cx.listener(|this, _, window, cx| this.close_editor(window, cx))),
                        ),
                )
                .child(match &o.history {
                    Some(h) => self.history_view(h, cx),
                    None => div().flex_1().min_h_0().child(Editor::new(&o.state).size_full()).into_any_element(),
                })
                .child(widgets::caption("The previous version is kept in the trash each time you save.", cx).text_xs())
                .into_any_element(),
        )
    }

    /// The open file's earlier versions beside the picked one's changes.
    fn history_view(&self, h: &History, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let list = if let Some(el) = super::load_state(&h.versions, cx) {
            el
        } else {
            let versions = h.versions.ready().cloned().unwrap_or_default();
            if versions.is_empty() {
                return widgets::empty_state(
                    IconName::RotateCcwClock,
                    "No earlier versions",
                    Some("One is kept in the trash each time the file is saved.".into()),
                    cx,
                )
                .flex_1()
                .into_any_element();
            }
            v_flex()
                .id("history-list")
                .size_full()
                .overflow_y_scrollbar()
                .children(versions.into_iter().enumerate().map(|(i, v)| {
                    let picked = h.picked.as_ref() == Some(&v.id);
                    let what = if v.kind == "deleted" { "deleted" } else { "saved over" };
                    let id = v.id.clone();
                    v_flex()
                        .id(("version", i))
                        .px_3()
                        .py_1p5()
                        .rounded(theme.radius)
                        .clickable(cx)
                        .when(picked, |r| widgets::row_selected(r, cx))
                        .when(!picked, |r| r.hover(|s| widgets::row_hover(s, cx)))
                        .on_click(cx.listener(move |this, _, _, cx| this.show_version(id.clone(), cx)))
                        .child(div().text_sm().child(when(v.at)))
                        .child(widgets::caption(format!("{what} · {}", bytes(v.size)), cx).text_xs())
                }))
                .into_any_element()
        };
        let diff = match &h.old {
            _ if h.picked.is_none() => div().into_any_element(),
            Load::Ready((_, rows)) => self.version_diff(rows, cx),
            other => super::load_state(other, cx).unwrap_or_else(|| div().into_any_element()),
        };
        h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_start()
            .gap_3()
            .child(div().w_48().flex_none().h_full().child(list))
            .child(v_flex().flex_1().min_w_0().h_full().child(diff))
            .into_any_element()
    }

    /// The picked version (left) against the editor's text (right): changed
    /// lines with three lines around them, the rest folded.
    fn version_diff(&self, rows: &[configdiff::Line], cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let changes = rows.iter().filter(|l| l.kind != LineKind::Same).count();
        let head = h_flex()
            .gap_2()
            .child(div().text_sm().child(match changes {
                0 => "Same as now".to_string(),
                1 => "1 changed line".to_string(),
                n => format!("{n} changed lines"),
            }))
            .child(widgets::caption("· old on the left, current on the right", cx))
            .child(div().flex_1())
            .child(
                Button::new("version-use")
                    .small()
                    .outline()
                    .icon(IconName::RotateCcw)
                    .label("Use this version")
                    .disabled(changes == 0)
                    .on_click(cx.listener(|this, _, window, cx| this.use_version(window, cx))),
            )
            .child(
                Button::new("history-close")
                    .small()
                    .ghost()
                    .icon(IconName::X)
                    .tooltip("Close")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_history(cx))),
            );
        let near = |i: usize| rows[i.saturating_sub(3)..(i + 4).min(rows.len())].iter().any(|l| l.kind != LineKind::Same);
        let side = |no: Option<usize>, text: &Option<String>, fill: Option<Hsla>| {
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .when_some(fill, |r, f| r.bg(f.opacity(0.18)))
                .child(
                    div()
                        .w_10()
                        .flex_none()
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(no.map(|n| (n + 1).to_string()).unwrap_or_default()),
                )
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(text.clone().unwrap_or_default().replace('\t', "    ")),
                )
        };
        let mut lines: Vec<AnyElement> = Vec::new();
        for (i, l) in rows.iter().enumerate() {
            if l.kind != LineKind::Same || near(i) {
                // line_diff's "server" side is the first text it was given:
                // the old version.
                let (oc, nc) = match l.kind {
                    LineKind::Same => (None, None),
                    LineKind::Add => (None, Some(theme.success)),
                    LineKind::Del => (Some(theme.danger), None),
                    LineKind::Change => (Some(theme.warning), Some(theme.warning)),
                };
                lines.push(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(side(l.server_no, &l.server, oc))
                        .child(side(l.client_no, &l.client, nc))
                        .into_any_element(),
                );
            } else if i == 0 || rows[i - 1].kind != LineKind::Same || near(i - 1) {
                lines.push(div().pl_4().text_color(theme.muted_foreground).child("⋯").into_any_element());
            }
        }
        v_flex()
            .size_full()
            .gap_2()
            .child(head)
            .child(
                v_flex()
                    .id("version-diff")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .children(lines),
            )
            .into_any_element()
    }
}

/// A row menu's Cut, Copy, Copy to… and Move to… for `names`.
fn clip_items(menu: PopupMenu, view: &Entity<FilesTab>, names: &[String]) -> PopupMenu {
    let item = |label: &'static str, icon: IconName, run: fn(&mut FilesTab, Vec<String>, &mut Window, &mut Context<FilesTab>)| {
        let (v, names) = (view.clone(), names.to_vec());
        PopupMenuItem::new(label)
            .icon(icon)
            .on_click(move |_, w, cx| {
                let names = names.clone();
                v.update(cx, |this, cx| run(this, names, w, cx))
            })
    };
    menu.item(item("Cut", IconName::Scissors, |this, names, _, cx| this.cut_copy(false, names, cx)))
        .item(item("Copy", IconName::Copy, |this, names, _, cx| this.cut_copy(true, names, cx)))
        .item(item("Copy to…", IconName::Copy, |this, names, w, cx| this.start_naming(Naming::To { copy: true, names }, w, cx)))
        .item(item("Move to…", IconName::Scissors, |this, names, w, cx| this.start_naming(Naming::To { copy: false, names }, w, cx)))
}

impl Render for FilesTab {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main = match self.view {
            View::List => self.list(cx),
            View::Trash => self.trash_view(cx),
            View::Search => self.search_view(cx),
        };
        let editor = self.editor_pane(cx);
        let note = self.note.clone().map(|n| {
            let theme = cx.theme();
            let (text, color) = match n {
                Ok(t) => (t, theme.muted_foreground),
                Err(e) => (e, theme.danger),
            };
            h_flex()
                .gap_2()
                .text_sm()
                .text_color(color)
                .child(div().flex_1().min_w_0().child(text))
                .child(Button::new("note-x").xsmall().ghost().icon(IconName::X).on_click(cx.listener(|this, _, _, cx| {
                    this.note = None;
                    cx.notify();
                })))
        });
        let has_editor = editor.is_some();
        v_flex()
            .size_full()
            .gap_2()
            .child(self.toolbar(cx))
            .children(self.name_bar(cx))
            .children(note)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .h_full()
                            .min_w_0()
                            .map(|d| if has_editor { d.w(relative(0.4)).flex_none() } else { d.flex_1() })
                            .child(main),
                    )
                    .children(editor),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{clashes, replace_text, typed_path, upload_items};

    #[test]
    fn typed_paths() {
        assert_eq!(typed_path(" /mods\\disabled/ "), "mods/disabled");
        assert_eq!(typed_path("/"), "");
    }

    #[test]
    fn folder_upload_keeps_layout_and_finds_clashes() {
        let root = std::env::temp_dir().join(format!("hopper-upload-{}", std::process::id()));
        std::fs::create_dir_all(root.join("pack/sub")).unwrap();
        std::fs::write(root.join("pack/a.txt"), "a").unwrap();
        std::fs::write(root.join("pack/sub/b.txt"), "b").unwrap();
        std::fs::write(root.join("one.txt"), "1").unwrap();
        let items = upload_items(&[root.join("pack"), root.join("one.txt")]);
        let rels: Vec<&str> = items.iter().map(|i| i.1.as_str()).collect();
        assert_eq!(rels, ["pack/a.txt", "pack/sub/b.txt", "one.txt"]);
        let there = vec!["pack".to_string(), "other".to_string()];
        assert_eq!(clashes(&items, &there), ["pack"]);
        // A folder is merged, and the text says so; single files aren't.
        assert!(replace_text("pack", &["pack".to_string()], &items).contains("Other files in a folder stay."));
        assert_eq!(replace_text("one.txt", &["one.txt".to_string()], &items), "one.txt already exists there. The old copies go to the trash.");
        let _ = std::fs::remove_dir_all(&root);
    }
}
