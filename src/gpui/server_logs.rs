//! A server's Logs & crashes tab (Servers page): its crash reports, each
//! read the way the crash card reads the last one, and latest.log and
//! debug.log followed while the server runs, each with search, an
//! errors-only filter and sharing on mclo.gs. The same for a server in a
//! folder on this PC and one on a Hopper Server (read through its API).
//! The card carries the fixes (put the older mod back, turn mods off).
//! The tabs, the list and the card's frame are shared with an instance's
//! tab (crash_list.rs).

use crate::crash_list::{self, CrashList, Pane};
use crate::line_select::{LineSelect, Lines};
use crate::store::{Store, StoreEvent};
use crate::widgets;
use gpui_kit::assets::IconName;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::crashdetect::{Crash, NeedStatus};
use hopper::instances::Addon;
use hopper::logs::{Level, is_problem, level};
use std::collections::HashMap;
use std::rc::Rc;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How much of a log to show when it opens (as Hopper Server sends).
const OPEN_BYTES: u64 = 400 << 10;
/// More growth than this between two reads reloads the tail instead.
const APPEND_MAX: u64 = 4 << 20;
/// Lines kept while following; older ones drop off the top.
const KEEP_LINES: usize = 200_000;

/// A report as Hopper read it, and a name for each jar it names.
#[derive(Clone)]
struct Card {
    crash: Option<Crash>,
    names: HashMap<String, String>,
    /// Where each mod id the crash says is missing stands now.
    needs: std::collections::BTreeMap<String, NeedStatus>,
    /// The crash card as a Hopper Server read it; `None` for a folder on
    /// this PC (read by the card itself).
    card: Option<Box<hopper::crashdetect::Card>>,
}


/// A log on screen.
struct LogFile {
    rel: String,
    lines: Vec<String>,
    /// Indices into `lines` of errors, warnings and stack frames.
    problems: Vec<usize>,
    /// The longest line's length in characters (for scrolling sideways
    /// with line wrap off).
    widest: usize,
    /// Still reading it the first time.
    loading: bool,
    /// Why it couldn't be read (before any line came).
    error: Option<String>,
}

impl LogFile {
    fn push(&mut self, text: &str) {
        for l in text.lines() {
            if is_problem(l) {
                self.problems.push(self.lines.len());
            }
            self.widest = self.widest.max(l.chars().count());
            self.lines.push(l.to_string());
        }
        if self.lines.len() > KEEP_LINES {
            let drop = self.lines.len() - KEEP_LINES * 9 / 10;
            self.lines.drain(..drop);
            self.problems.retain(|i| *i >= drop);
            self.problems.iter_mut().for_each(|i| *i -= drop);
        }
    }

    fn clear(&mut self) {
        self.lines.clear();
        self.problems.clear();
        self.widest = 0;
    }
}

pub struct ServerLogsView {
    store: Entity<Store>,
    root: Option<PathBuf>,
    pane: Pane,
    /// Shown now: polls run only then.
    active: bool,
    /// [`Store::server_files_rev`] the card was last read at.
    files_rev: u64,
    /// The crash reports, the older logs and sharing (shared with an
    /// instance's tab).
    crashes: CrashList,
    /// Reports read so far; `None` while reading.
    cards: HashMap<String, Option<Result<Card, String>>>,
    /// The crash card's own state (details open, Copy for AI, cards read).
    card: crate::crash_card::CardState,
    /// A fix is running on the server.
    fix_busy: bool,
    log: Option<LogFile>,
    /// The level filter above the log.
    show: hopper::logs::Show,
    /// Following paused: new lines don't move the view.
    paused: bool,
    query: Entity<InputState>,
    /// Lines shown when filtered (errors only or a search); `None` shows all.
    visible: Option<Vec<usize>>,
    lines: LineSelect,
    _follow: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl crash_list::Host for ServerLogsView {
    fn list(&self) -> &CrashList {
        &self.crashes
    }

    fn list_mut(&mut self) -> &mut CrashList {
        &mut self.crashes
    }

    fn root(&self) -> Option<PathBuf> {
        self.root.clone()
    }

    fn pick(&mut self, rel: String, cx: &mut Context<Self>) {
        self.pick_report(rel, cx);
    }

    fn running(&self, _cx: &App) -> bool {
        // Hopper Server and crashfiles refuse the log a server writes.
        false
    }

    fn keep_label(&self) -> &'static str {
        // A server's log has no player of yours to hide (as Hopper Server).
        "Keep user and folder names"
    }

    fn after_delete(&mut self, rels: &[String], cx: &mut Context<Self>) {
        for r in rels {
            self.cards.remove(r);
        }
        self.crashes.forget(rels);
        if self.pane == Pane::Older {
            crash_list::load_old(self, cx);
        }
        // Reads the list again now; it also picks the newest report when
        // the one on screen is gone.
        crash_list::watch(self, cx);
        // The server's crash notice (Library and Servers pages) reads again:
        // it's gone when the reports it showed are.
        if let Some(root) = self.root.clone() {
            self.store.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::CrashesChanged(root)));
        }
        cx.notify();
    }
}

impl crate::crash_card::CardHost for ServerLogsView {
    fn card_state(&self) -> &crate::crash_card::CardState {
        &self.card
    }

    fn card_state_mut(&mut self) -> &mut crate::crash_card::CardState {
        &mut self.card
    }

    fn card_store(&self) -> Entity<Store> {
        self.store.clone()
    }

    fn card_switch(&mut self, files: Vec<String>, on: bool, toast: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rel) = self.crashes.picked.clone() else { return };
        let undo = toast.is_some().then(|| files.clone());
        self.run_fix_then(
            rel,
            false,
            move |root| {
                let said = if on { crate::server_crash::turn_on(root, files)? } else { crate::server_crash::turn_off(root, files)? };
                Ok(toast.unwrap_or(said))
            },
            undo,
            window,
            cx,
        );
    }

    fn card_files_changed(&mut self, cx: &mut Context<Self>) {
        // The card, the pack's own page and the server's mod list read again.
        self.card.forget_cards();
        if let Some(rel) = self.crashes.picked.clone() {
            self.reread(rel, cx);
        }
        if let Some(root) = self.root.clone() {
            self.store.update(cx, |_, cx| cx.emit(StoreEvent::CrashesChanged(root)));
        }
    }

    fn card_can_remove(&self, file: &str, cx: &App) -> bool {
        self.root.as_ref().is_some_and(|r| jar_on_server(self.store.read(cx), r, file).is_some())
    }

    fn card_remove(&mut self, file: String, window: &mut Window, cx: &mut Context<Self>) {
        self.remove_mod(file, window, cx);
    }

    fn card_put_back(&mut self, changes: Vec<hopper::crashdetect::Changed>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rel) = self.crashes.picked.clone() else { return };
        self.run_fix_then(
            rel,
            false,
            move |root| {
                let mut said = Vec::new();
                for ch in &changes {
                    said.push(crate::server_crash::put_back(root, ch)?);
                }
                Ok(if said.len() == 1 { said.remove(0) } else { format!("Put back {} mods. Start the server to try again.", said.len()) })
            },
            None,
            window,
            cx,
        );
    }
}

impl ServerLogsView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search this log"));
        let subs = vec![
            cx.subscribe(&query, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.scroll_to_end();
                    cx.notify();
                }
            }),
            // The card shows the server's mod list and its update check as
            // they arrive.
            cx.observe(&store, |this, store, cx| {
                // A mod removed, or put back by Undo: the card reads again.
                let rev = this.root.as_ref().map_or(0, |r| store.read(cx).server_files_rev(r));
                if rev != this.files_rev {
                    this.files_rev = rev;
                    crate::crash_card::CardHost::card_files_changed(this, cx);
                }
                if this.active && this.pane == Pane::Crashes {
                    cx.notify();
                }
            }),
        ];
        Self {
            store,
            root: None,
            pane: Pane::Crashes,
            active: false,
            files_rev: 0,
            crashes: CrashList::new(true, cx),
            cards: HashMap::new(),
            card: Default::default(),
            fix_busy: false,
            log: None,
            show: Default::default(),
            paused: false,
            query,
            visible: None,
            lines: LineSelect::new(cx),
            _follow: None,
            _subscriptions: subs,
        }
    }

    /// The tab is on screen for `root`: starts reading (again) when the
    /// server changed or the tab was away. Called on every draw, so it
    /// does nothing otherwise.
    pub fn show(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let new_root = self.root.as_ref() != Some(&root);
        if !new_root && self.active {
            return;
        }
        if new_root {
            self.files_rev = self.store.read(cx).server_files_rev(&root);
            self.root = Some(root);
            self.crashes.reset();
            self.cards.clear();
            self.card.reset();
        }
        self.active = true;
        self.open_mods(cx);
        crash_list::watch(self, cx);
        let pane = self.pane;
        self.log = None;
        self.select(pane, cx);
        // The tab came back on the same server: the newest report again.
        if pane == Pane::Crashes && !new_root {
            crash_list::open_newest(self, cx);
        }
    }

    /// Reads the server's mod list, as its Mods tab does: the card's update
    /// check and "Remove from server" work on it. A server reached over SFTP
    /// / FTP has none.
    fn open_mods(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.store.update(cx, |s, cx| {
            if s.is_server_list(&root) {
                return;
            }
            let Some(name) = s.server(&root).filter(|sv| sv.remote.is_some() || s.site_of(&root).is_none()).map(|sv| sv.name.clone()) else { return };
            s.open_server_mods(&root, &name);
            cx.notify();
        });
    }

    /// Takes the client-only mod `file` off the server, with an Undo, as the
    /// Mods tab's Remove does: History keeps the jar.
    fn remove_mod(&mut self, file: String, window: &mut Window, cx: &mut Context<Self>) {
        use crate::addons::Removed;
        use crate::addons_remove::{Undo, undo_items};
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::notification::Notification;
        use crate::widgets::ToastAction as _;
        let (Some(root), Some(rel)) = (self.root.clone(), self.crashes.picked.clone()) else { return };
        let store = self.store.clone();
        // The jar's name in the list (a hand-added one is only a file).
        let Some((jar, addon)) = jar_on_server(store.read(cx), &root, &file) else { return };
        let name = match self.cards.get(&rel) {
            Some(Some(Ok(c))) => c.names.get(&file).cloned(),
            _ => None,
        }
        .unwrap_or_else(|| jar.clone());
        // A Hopper Server removes it itself; a folder here moves it to History.
        let remote = hopper::hopperd::is_remote_root(&root);
        let slot = if remote { None } else { store.read(cx).queue_remove(&root, vec![jar.clone()]) };
        if !remote && slot.is_none() {
            return;
        }
        self.fix_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let done: anyhow::Result<Option<Undo>> = match slot {
                None => {
                    let (r, f) = (root.clone(), vec![jar.clone()]);
                    cx.background_spawn(async move {
                        let got = crate::store::remote_remove(&r, &f)?;
                        match got.stopped {
                            Some((why, _)) => Err(anyhow::anyhow!(why)),
                            None => Ok(got.undo.map(Undo::Panel)),
                        }
                    })
                    .await
                }
                Some(slot) => match crate::store::work_done(cx.background_executor().clone(), slot).await {
                    Some(mut got) => {
                        cx.update(|_, cx| store.update(cx, |s, cx| s.removed(&root, &got, cx))).ok();
                        match got.error.take() {
                            Some(e) => Err(anyhow::anyhow!(e)),
                            None => Ok(got.kept.pop().map(|(original, backup)| Undo::Local(Removed { original, backup, addon }))),
                        }
                    }
                    // Cancelled while it waited its turn: nothing went.
                    None => {
                        this.update(cx, |this, cx| {
                            this.fix_busy = false;
                            cx.notify();
                        })
                        .ok();
                        return;
                    }
                },
            };
            this.update_in(cx, |this, window, cx| {
                this.fix_busy = false;
                if remote {
                    store.update(cx, |s, _| {
                        s.reload_server_mods(&root);
                        s.server_files_changed(&root);
                    });
                }
                match done {
                    Ok(undo) => {
                        let mut note = Notification::success(format!("Removed {name}. It's in History."));
                        if let Some(undo) = undo {
                            let (store, root, used) = (store.clone(), root.clone(), Rc::new(std::cell::Cell::new(false)));
                            note = note.action_below(move |_, _, cx| {
                                let (store, root, used, undo) = (store.clone(), root.clone(), used.clone(), undo.clone());
                                Button::new("crash-card-remove-undo").label("Undo").disabled(used.get()).on_click(cx.listener(move |note, _, window, cx| {
                                    if !used.replace(true) {
                                        undo_items(&store, None, root.clone(), vec![undo.clone()], window, cx);
                                    }
                                    note.dismiss(window, cx);
                                }))
                            });
                        }
                        // A button turns autohide off, so it's set after.
                        window.push_notification(note.autohide(true), cx);
                    }
                    Err(e) => window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the crash reports on `rel` (the newest when none): where the
    /// crash notice's "See why" lands.
    pub fn open_report(&mut self, rel: Option<String>, cx: &mut Context<Self>) {
        self.select(Pane::Crashes, cx);
        if let Some(rel) = rel {
            self.pick_report(rel, cx);
        }
    }


    /// Runs a fix on the server off the UI thread and says how it went.
    /// `rel` is the report it was run from; `reread`: the card is read again
    /// after it (a config setting changed, which the card shows). `undo`:
    /// the success toast offers Undo, turning these jars back on.
    fn run_fix_then(
        &mut self,
        rel: String,
        reread: bool,
        f: impl FnOnce(&Path) -> anyhow::Result<String> + Send + 'static,
        undo: Option<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else { return };
        self.fix_busy = true;
        cx.notify();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let r = root.clone();
            let done = cx.background_spawn(async move { f(&r) }).await;
            let view = this.clone();
            this.update(cx, |this, cx| {
                use gpui_kit::component::WindowExt as _;
                use gpui_kit::component::notification::Notification;
                this.fix_busy = false;
                // A Hopper Server's card says what is on or back only when
                // read again.
                if done.is_ok() && (reread || hopper::hopperd::is_remote_root(&root)) {
                    this.reread(rel.clone(), cx);
                }
                let _ = handle.update(cx, |_, window, cx| match (done, undo) {
                    (Ok(m), Some(files)) => crate::crash_card::undo_toast(view, m, files, window, cx),
                    (Ok(m), None) => window.push_notification(Notification::success(m), cx),
                    (Err(e), _) => window.push_notification(Notification::warning(format!("{e:#}")), cx),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The tab went out of view: stop polling the server.
    pub fn hidden(&mut self, _cx: &mut Context<Self>) {
        self.active = false;
        self._follow = None;
        self.crashes.stop();
    }

    /// Shows report `rel`, reading it off the UI thread the first time.
    fn pick_report(&mut self, rel: String, cx: &mut Context<Self>) {
        if !self.crashes.sel.contains(&rel) {
            self.crashes.sel.set_one(rel.clone());
        }
        self.crashes.picked = Some(rel.clone());
        cx.notify();
        if self.pane == Pane::Crashes && self.log.as_ref().map(|l| l.rel.as_str()) != Some(rel.as_str()) {
            self.open_log(rel.clone(), false, cx);
        }
        if self.cards.get(&rel).is_some_and(|c| !matches!(c, Some(Err(_)))) {
            return;
        }
        let Some(root) = self.root.clone() else { return };
        self.cards.insert(rel.clone(), None);
        cx.spawn(async move |this, cx| {
            let (r, p) = (root.clone(), rel.clone());
            let card = cx.background_spawn(async move { read_card(&r, &p) }).await;
            this.update(cx, |this, cx| {
                if this.root.as_ref() == Some(&root) {
                    this.cards.insert(rel, Some(card));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Reads report `rel` again, keeping the card on screen meanwhile.
    fn reread(&mut self, rel: String, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        cx.spawn(async move |this, cx| {
            let (r, p) = (root.clone(), rel.clone());
            let card = cx.background_spawn(async move { read_card(&r, &p) }).await;
            this.update(cx, |this, cx| {
                if this.root.as_ref() == Some(&root) {
                    this.cards.insert(rel, Some(card));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds the mod the crash says is missing, with what it needs: on a
    /// Hopper Server by its panel, else here. Shows in Tasks.
    fn install_needed(&mut self, rel: String, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let job = self.store.read(cx).start_job(format!("Installing {id}"));
        self.run_fix_then(
            rel,
            true,
            move |root| {
                let got = (|| -> anyhow::Result<Vec<String>> {
                    if let Some(l) = hopper::hopperd::locate(root) {
                        let (c, sid, _) = l?;
                        let path = hopper::hopperd::Client::server_path(&sid, "/mods/install-needed");
                        let v = c.run_job(&path, serde_json::json!({ "mod_id": id }), &job)?;
                        return Ok(serde_json::from_value(v["added"].clone()).unwrap_or_default());
                    }
                    hopper::remotefs::synced(root, || {
                        let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let (mut inst, _) = hopper::server_mods::load(root, &name, "")?;
                        anyhow::ensure!(!inst.game_version.is_empty(), "Hopper doesn't know this server's Minecraft version yet. Start it once, or set the version in the Mods tab.");
                        let _by = hopper::actor::batch(root, hopper::actor::Who::you());
                        hopper::install::install_mod_id(&mut inst, &id, &job)
                    })
                })();
                job.finish(&got);
                let added = got?;
                Ok(format!("Added {}. Start the server to try again.", if added.is_empty() { id } else { added.join(", ") }))
            },
            None,
            window,
            cx,
        );
    }

    /// "<mod> needs <id> [Install]", as the instance's card and Hopper
    /// Server's show it.
    fn needs_rows(&mut self, rel: &str, c: &Crash, needs: &std::collections::BTreeMap<String, NeedStatus>, link: &dyn Fn(&str, &str, &App) -> AnyElement, cx: &mut Context<Self>) -> crate::crash_card::Needs {
        let theme = cx.theme().clone();
        let mut out = crate::crash_card::Needs::default();
        for s in c.suspects.iter().filter(|s| !s.knock_on) {
            if !s.needs.is_empty() && s.needs.iter().all(|(id, _)| needs.get(id) == Some(&NeedStatus::Installed)) {
                out.met.push(s.file_name.clone());
            }
        }
        for (k, m) in hopper::crashverdict::missing_mods(c).iter().enumerate() {
                let id = &m.id;
                let file = &m.needed_by[0];
                let label = crate::crash_card::needs_label(m);
                let row = h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(link(file, &format!("needs{k}"), cx))
                    .child(div().text_sm().font_family(theme.mono_font_family.clone()).text_color(crate::theme::chip_ink(theme.warning)).child(label));
                let row = match needs.get(id) {
                    Some(NeedStatus::Installed) => row
                        .child(widgets::done_mark(ElementId::Name(format!("srv-crash-have:{k}").into()), "Installed", true, cx))
                        .child(widgets::caption("Start the server to try again.", cx).text_xs()),
                    Some(NeedStatus::Loader) => row.child(widgets::caption("Change it in the loader versions", cx).text_xs()),
                    _ => {
                        let (rel, id) = (rel.to_string(), id.clone());
                        let main = !std::mem::replace(&mut out.missing, true);
                        row.child(
                            Button::new(ElementId::Name(format!("srv-crash-need:{k}").into()))
                                .when(main, |b| b.primary())
                                .when(!main, |b| b.outline())
                                .icon(IconName::Download)
                                .label("Install")
                                .tooltip("From Modrinth or CurseForge, with what it needs")
                                .disabled(self.fix_busy)
                                .on_click(cx.listener(move |this, _, window, cx| this.install_needed(rel.clone(), id.clone(), window, cx))),
                        )
                    }
                };
                out.rows.push(row.into_any_element());
        }
        out
    }

    /// Shows pane `pane`, opening its log.
    fn select(&mut self, pane: Pane, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.pane, pane);
        // Coming to the crash reports shows the newest one, not whichever an
        // earlier visit left picked.
        if pane == Pane::Crashes && was != Pane::Crashes {
            crash_list::open_newest(self, cx);
        }
        if pane == Pane::Older {
            crash_list::load_old(self, cx);
        }
        match pane.log() {
            Some(rel) if self.log.as_ref().map(|l| l.rel.as_str()) != Some(rel) => self.open_log(rel.to_string(), true, cx),
            Some(_) => {}
            // The crash reports show the picked report's text under its card.
            None if pane == Pane::Crashes => {
                if let Some(rel) = self.crashes.picked.clone()
                    && self.log.as_ref().map(|l| &l.rel) != Some(&rel)
                {
                    self.open_log(rel, false, cx);
                }
            }
            // Off a log: stop following it.
            None => {
                self.log = None;
                self._follow = None;
                self.lines.clear();
            }
        }
        cx.notify();
    }


    /// Shows log `rel`. With `follow`, what the server appends is read
    /// every second (two on a Hopper Server), and the view stays at the
    /// bottom while it is there (scrolled up, it stays put); without, it's
    /// read once and opens at its top (a crash report, where the cause is).
    fn open_log(&mut self, rel: String, follow: bool, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.lines.clear();
        self.log = Some(LogFile { rel: rel.clone(), lines: Vec::new(), problems: Vec::new(), widest: 0, loading: true, error: None });
        let every = Duration::from_secs(if hopper::hopperd::is_remote_root(&root) { 2 } else { 1 });
        self._follow = Some(cx.spawn(async move |this, cx| {
            let mut from = 0u64;
            loop {
                let (r, f) = (root.clone(), rel.clone());
                let got = cx.background_spawn(async move { read_log(&r, &f, from) }).await;
                let next = this.update(cx, |this, cx| {
                    // Follow only a reader who is at the bottom already.
                    let at_end = this.lines.at_end();
                    let Some(log) = this.log.as_mut().filter(|l| l.rel == rel) else {
                        return None;
                    };
                    let first = std::mem::replace(&mut log.loading, false);
                    let (next, changed) = match got {
                        Ok((text, to, reset)) => {
                            let changed = !text.is_empty() || (reset && !log.lines.is_empty());
                            if reset {
                                log.clear();
                            }
                            log.push(&text);
                            log.error = None;
                            (to, changed)
                        }
                        // Not there yet (a server that never started): try
                        // again from the start; a later error keeps the lines.
                        Err(e) => {
                            let changed = log.lines.is_empty() && log.error.as_ref() != Some(&e);
                            if log.lines.is_empty() {
                                log.error = Some(e);
                            }
                            (if log.lines.is_empty() { 0 } else { from }, changed)
                        }
                    };
                    if changed || first {
                        if !follow {
                            this.lines.scroll_to_start();
                        } else if first || (at_end && !this.paused) {
                            this.scroll_to_end();
                        }
                        cx.notify();
                    }
                    Some(next)
                });
                let Ok(Some(n)) = next else { return };
                if !follow {
                    return;
                }
                from = n;
                cx.background_executor().timer(every).await;
            }
        }));
        cx.notify();
    }

    fn scroll_to_end(&self) {
        self.lines.scroll_to_end();
    }

    /// How many lines the viewer shows (all, or the filtered ones).
    fn line_count(&self) -> usize {
        match (&self.log, &self.visible) {
            (None, _) => 0,
            (Some(_), Some(v)) => v.len(),
            (Some(l), None) => l.lines.len(),
        }
    }

    fn line(&self, ix: usize) -> Option<&str> {
        let l = self.log.as_ref()?;
        let i = match &self.visible {
            Some(v) => *v.get(ix)?,
            None => ix,
        };
        l.lines.get(i).map(String::as_str)
    }

    /// Which lines show: the level filter and the search, both optional.
    /// A crash report under its card shows whole.
    fn filter(&self, cx: &App) -> Option<Vec<usize>> {
        let log = self.log.as_ref()?;
        if self.pane == Pane::Crashes {
            return None;
        }
        let q = self.query.read(cx).value().trim().to_lowercase();
        let base = hopper::logs::shown(&log.lines, &log.problems, self.show);
        if q.is_empty() {
            return base;
        }
        let keep = |i: &usize| log.lines[*i].to_lowercase().contains(&q);
        Some(match base {
            Some(b) => b.into_iter().filter(keep).collect(),
            None => (0..log.lines.len()).filter(keep).collect(),
        })
    }

    /// The first row shown that is an error, if any.
    fn first_error_row(&self) -> Option<usize> {
        (0..self.line_count()).find(|&r| self.line(r).is_some_and(|l| level(l) == Level::Error))
    }

    /// A log toolbar's or the report's button.
    fn log_act(&mut self, a: crash_list::LogAct, cx: &mut Context<Self>) {
        use crash_list::LogAct;
        match a {
            LogAct::Show(s) => {
                self.show = s;
                self.visible = self.filter(cx);
                self.scroll_to_end();
            }
            LogAct::JumpError => {
                self.visible = self.filter(cx);
                if let Some(r) = self.first_error_row() {
                    self.paused = true;
                    self.lines.scroll_to_row(r);
                }
            }
            LogAct::Follow(f) => {
                self.paused = !f;
                if f {
                    self.scroll_to_end();
                }
            }
            LogAct::Wrap(w) => self.lines.wrap = w,
            LogAct::Copy => crate::line_select::copy_shown(self, cx),
        }
        cx.notify();
    }

}

impl Render for ServerLogsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(root) = self.root.clone() else {
            return div().into_any_element();
        };
        self.visible = self.filter(cx);
        let running = crate::rigsync::server_online(self.store.read(cx), None, &root);
        let tabs = crash_list::tabs("srv-log-tabs", self.pane, self.crashes.count(), running, false, cx, |this, p, cx| this.select(p, cx));
        let body = match self.pane {
            Pane::Crashes => {
                let report = self.crashes.picked.clone().and_then(|p| self.crashes.report(&p).cloned());
                let card = match report {
                    Some(r) => self.report_card(&root, &r, cx),
                    None => div().into_any_element(),
                };
                // The report's own text opens with "Open report".
                crash_list::split(self, card, None,"This server hasn't crashed. If it does, the report and what Hopper makes of it show up here.", cx)
            }
            Pane::Older => crash_list::older_pane(self, "The server keeps its last start in latest.log. Older ones show up here.", cx),
            _ => self.log_body(&root, window, cx),
        };
        v_flex().size_full().gap_3().child(tabs).child(body).into_any_element()
    }
}

impl ServerLogsView {
    /// Report `r` as Hopper read it: the shared crash card (crash_card.rs)
    /// with the names and icons of the pack the server runs, and the
    /// server's own fixes (put an older mod back, turn mods off, a setting).
    fn report_card(&mut self, root: &Path, r: &crash_list::Report, cx: &mut Context<Self>) -> AnyElement {
        let running_now = crate::rigsync::server_online(self.store.read(cx), None, root);
        let path = root.join(&r.rel);
        let times = self.crashes.times(&r.rel);
        let stuck = hopper::stuckfile::is_stuck(&path);
        let what_happened = if stuck { "The server got stuck starting" } else { "The server crashed" };
        let head = |title: &'static str, share: Option<AnyElement>, cx: &mut Context<Self>| {
            crash_list::card_head(title, r.modified, times, share.into_iter().chain([crash_list::open_button(path.clone())]).collect(), cx)
        };
        let card = match self.cards.get(&r.rel) {
            None | Some(None) => {
                return crash_list::frame(cx)
                    .child(head(what_happened, None, cx))
                    .child(h_flex().gap_2().child(Spinner::new().small()).child(widgets::caption("Reading the report", cx)))
                    .into_any_element();
            }
            Some(Some(Err(e))) => {
                let e = e.clone();
                let share = crash_list::share_menu(self, &r.rel, Some(""), false, cx);
                return crash_list::frame(cx)
                    .child(head(what_happened, Some(share), cx))
                    .child(crate::crash_view::note_text(format!("Hopper couldn't read this report: {e}"), cx))
                    .into_any_element();
            }
            Some(Some(Ok(c))) => c.clone(),
        };
        let Some(c) = card.crash else {
            let share = crash_list::share_menu(self, &r.rel, Some(""), false, cx);
            return crash_list::frame(cx)
                .child(head(what_happened, Some(share), cx))
                .child(div().text_xl().font_semibold().child("Hopper couldn't tell what went wrong"))
                .child(widgets::caption("The report below has the details. Share it if you want help with it.", cx).whitespace_normal())
                .into_any_element();
        };

        // Names and icons from the pack the server runs, else the jar's own.
        let (addons, pack_root): (Vec<Addon>, Option<PathBuf>) = {
            let store = self.store.read(cx);
            let pack = store.server(root).and_then(|sv| store.paired(sv));
            (pack.map(|i| i.addons.clone()).unwrap_or_default(), pack.map(|i| i.root.clone()))
        };
        let names = card.names.clone();
        let remote = hopper::hopperd::is_remote_root(root);
        let link = {
            let (store, addons, names, pack) = (self.store.clone(), addons.clone(), names.clone(), pack_root.clone());
            move |file: &str, key: &str, cx: &App| -> AnyElement {
                let (name, a) = named(&addons, &names, file);
                let icon = a.and_then(|a| store.read(cx).image(&a.icon)).map(Path::to_path_buf);
                let (store2, pack) = (store.clone(), pack.clone());
                widgets::mod_link(
                    ElementId::Name(format!("srv-log-crash:{key}").into()),
                    name,
                    icon.as_deref(),
                    if pack.is_some() { a.map_or(0, |a| a.project_id) } else { 0 },
                    move |project, _, cx| {
                        if let Some(root) = pack.clone() {
                            store2.update(cx, |_, cx| cx.emit(StoreEvent::Peek { root, project }));
                        }
                    },
                    cx,
                )
                .font_semibold()
                .into_any_element()
            }
        };
        let latest = self.crashes.newest() == Some(r.rel.as_str());
        let mut extras: Vec<AnyElement> = Vec::new();
        let needs = if latest { self.needs_rows(&r.rel, &c, &card.needs, &link, cx) } else { Default::default() };
        extras.extend(self.switch_box(root, &r.rel, &c, running_now, &link, cx));
        if let Some(n) = c.lingered_note() {
            extras.push(crate::crash_view::note_text(n, cx).into_any_element());
        }
        extras.extend(crash_list::follow_up_note(&c, cx));
        // On a Hopper Server the card says which of them are off or gone.
        let off: Vec<String> = card
            .card
            .iter()
            .flat_map(|k| k.verdict.candidates())
            .flat_map(|x| std::iter::once(&x.m).chain(&x.add_ons).chain(&x.needed_by))
            .filter(|m| m.now != hopper::crashdetect::ModNow::On)
            .map(|m| m.file_name.trim_end_matches(".disabled").to_string())
            .collect();
        // The server's own mod list knows where each jar came from; the update
        // check and the mod's page go by it, else by the pack it runs.
        let own_root = self.store.read(cx).is_server_list(root).then(|| root.to_path_buf());
        let info = {
            let (store, addons, names, pack, mods) = (self.store.clone(), addons.clone(), names.clone(), pack_root.clone(), root.join("mods"));
            let own_root = own_root.clone();
            move |file: &str, cx: &App| -> crate::crash_card::ModInfo {
                let (name, a) = named(&addons, &names, file);
                let bare = file.trim_end_matches(".disabled");
                crate::crash_card::ModInfo {
                    name: Some(name),
                    icon: a.and_then(|a| store.read(cx).image(&a.icon)).map(Path::to_path_buf),
                    project: own_root
                        .as_ref()
                        .and_then(|r| store.read(cx).instance(r)?.addon_by_file(file))
                        .map(|a| a.project_id)
                        .filter(|p| *p != 0)
                        .unwrap_or_else(|| if pack.is_some() { a.map_or(0, |a| a.project_id) } else { 0 }),
                    on: if remote { !off.iter().any(|f| f == bare) } else { mods.join(bare).is_file() },
                }
            }
        };
        let (store_p, pack_p) = (self.store.clone(), own_root.clone().or_else(|| pack_root.clone()));
        let panel = self.store.read(cx).server(root).and_then(|s| s.remote.clone());
        let history: Option<Rc<dyn Fn(&mut Window, &mut App)>> = (!remote || panel.is_some()).then(|| {
            let (store, root) = (self.store.clone(), root.to_path_buf());
            Rc::new(move |w: &mut Window, cx: &mut App| match panel.clone() {
                // A Hopper Server's History is its panel's.
                Some(r) => match crate::panel_tabs::Target::new(r) {
                    Ok(t) => crate::backups_view::open_panel(store.clone(), root.clone(), t, w, cx),
                    Err(e) => {
                        use gpui_kit::component::WindowExt as _;
                        w.push_notification(gpui_kit::component::notification::Notification::error(hopper::plain_error::plain(e)), cx);
                    }
                },
                None => crate::backups_view::open(store.clone(), root.clone(), w, cx),
            }) as Rc<dyn Fn(&mut Window, &mut App)>
        });
        let (store_m, root_m) = (self.store.clone(), root.to_path_buf());
        let shown = crate::crash_card::Shown {
            root,
            crash: &c,
            read: card.card.clone().map(|k| Rc::new(*k)),
            latest,
            rel: Some(r.rel.clone()),
            blocked: running_now || self.fix_busy,
            mod_count: None,
            times,
            head_buttons: Vec::new(),
            extras,
            needs,
            updates_root: own_root,
            history,
            memory: Rc::new(move |_, cx| store_m.update(cx, |_, cx| cx.emit(StoreEvent::ShowMemory(root_m.clone())))),
            peek: Rc::new(move |project, _, cx| {
                if let Some(root) = pack_p.clone() {
                    store_p.update(cx, |_, cx| cx.emit(StoreEvent::Peek { root, project }));
                }
            }),
            info: &info,
        };
        crate::crash_card::render(self, shown, cx)
    }

    /// A setting in the crash's mods' configs that works around it: the
    /// same box as an instance's crash card.
    fn switch_box(&mut self, root: &Path, rel: &str, c: &Crash, running: bool, link: &dyn Fn(&str, &str, &App) -> AnyElement, cx: &mut Context<Self>) -> Option<AnyElement> {
        if c.switches.is_empty() && c.switched_off.is_empty() {
            return None;
        }
        let who: Vec<AnyElement> = c
            .switches
            .iter()
            .enumerate()
            .map(|(i, sw)| match c.suspects.iter().find(|s| s.mod_id == sw.mod_id) {
                Some(s) => link(&s.file_name, &format!("switch{i}"), cx),
                None => div().font_semibold().child(sw.mod_id.clone()).into_any_element(),
            })
            .collect();
        // A Hopper Server's files aren't here to compare: the card says
        // the new value instead.
        let remote = hopper::hopperd::is_remote_root(root);
        let diffs: Vec<Vec<(bool, String)>> =
            c.switched_off.iter().map(|sw| if remote { Vec::new() } else { hopper::configswitch::applied_diff(root, sw) }).collect();
        let view = cx.entity().downgrade();
        let run = move |rel: String, on: bool| -> std::rc::Rc<dyn Fn(hopper::configswitch::Switch, &mut Window, &mut App)> {
            let view = view.clone();
            std::rc::Rc::new(move |sw, window, cx| {
                let rel = rel.clone();
                view.update(cx, |this, cx| {
                    this.run_fix_then(
                        rel,
                        true,
                        move |root| if on { crate::server_crash::switch_on(root, &sw) } else { crate::server_crash::switch_off(root, &sw) },
                        None,
                        window,
                        cx,
                    )
                })
                .ok();
            })
        };
        // The config editor reads files on this PC; a Hopper Server's are
        // edited in its Configs tab.
        let open: Option<std::rc::Rc<dyn Fn(hopper::configswitch::Switch, &mut Window, &mut App)>> = (!remote).then(|| {
            let (store, root) = (self.store.clone(), root.to_path_buf());
            std::rc::Rc::new(move |sw: hopper::configswitch::Switch, window: &mut Window, cx: &mut App| {
                let focus = crate::config_editor::Focus { line: sw.line, note: Some(sw.why.clone()).filter(|w| !w.is_empty()) };
                crate::config_editor::open(store.clone(), root.clone(), vec![sw.file.clone()], sw.file.clone(), Some(focus), window, cx)
            }) as std::rc::Rc<dyn Fn(hopper::configswitch::Switch, &mut Window, &mut App)>
        });
        let host = crate::logs::crash_switch::SwitchHost {
            running: running || self.fix_busy,
            running_tip: "Stop the server first: it may write its config back when it stops.",
            check: "Start the server to check the crash is gone.",
            off: run(rel.to_string(), false),
            on: run(rel.to_string(), true),
            open,
            play: None,
        };
        crate::logs::crash_switch::switch_list(c, who, diffs, false, None, host, cx)
    }

    /// A log pane: one toolbar, then the log filling the rest.
    fn log_body(&mut self, root: &Path, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(log) = self.log.as_ref() else {
            return div().into_any_element();
        };
        let (rel, loading, total) = (log.rel.clone(), log.loading, log.lines.len());
        if let Some(e) = log.error.clone().filter(|_| total == 0) {
            let name = file_name(&rel).to_string();
            // Not written yet is the usual reason; say so plainly.
            let missing = e.contains("isn't one of this server's logs") || e.contains("cannot find") || e.contains("No such file");
            return if missing {
                widgets::empty_state(IconName::FileText, format!("No {name} yet"), Some("The server writes it when it starts.".into()), cx)
            } else {
                widgets::empty_state(IconName::TriangleAlert, format!("Can't read {name}"), Some(e.into()), cx)
            }
            .into_any_element();
        }
        let n = self.line_count();
        let filtered = self.visible.is_some();
        let dir = root.join("logs");
        let toolbar = crash_list::log_toolbar(
            self,
            crash_list::LogBar {
                id: "srv-",
                query: self.query.clone(),
                show: self.show,
                shown: filtered.then(|| format!("{n} of {total} lines")),
                loading,
                rel,
                folder_tip: "Open the logs folder".into(),
                folder: dir,
                following: Some(!self.paused),
                wrap: self.lines.wrap,
                has_error: self.first_error_row().is_some(),
            },
            |this, a, cx| this.log_act(a, cx),
            cx,
        );
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(toolbar)
            .child(crate::line_select::view(self, "srv-log-lines", None, window, cx))
            .into_any_element()
    }
}


impl Lines for ServerLogsView {
    fn line_select(&self) -> &LineSelect {
        &self.lines
    }

    fn line_select_mut(&mut self) -> &mut LineSelect {
        &mut self.lines
    }

    fn row_count(&self) -> usize {
        self.line_count()
    }

    fn row_key(&self, row: usize) -> Option<usize> {
        let l = self.log.as_ref()?;
        let i = match &self.visible {
            Some(v) => *v.get(row)?,
            None => row,
        };
        (i < l.lines.len()).then_some(i)
    }

    fn key_text(&self, key: usize) -> Option<String> {
        Some(self.log.as_ref()?.lines.get(key)?.replace('\t', "    "))
    }

    fn widest(&self) -> usize {
        self.log.as_ref().map_or(0, |l| l.widest)
    }

    fn row_color(&self, row: usize, cx: &App) -> Hsla {
        let theme = cx.theme();
        match self.line(row).map(level) {
            Some(Level::Error) => theme.danger,
            Some(Level::Warn) => theme.warning,
            _ => theme.foreground,
        }
    }
}

fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// A jar's name for people and the pack's copy of it (for its icon and
/// page): the same file, else the same name stem with the same name (a
/// stem alone can match another mod). Else the name the server side gave
/// (the jar's own), else the file name.
fn named<'a>(addons: &'a [Addon], names: &HashMap<String, String>, file: &str) -> (String, Option<&'a Addon>) {
    let bare = file.trim_end_matches(".disabled");
    if let Some(a) = addons.iter().find(|a| a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(bare)) {
        let name = if a.name.is_empty() { bare.trim_end_matches(".jar").to_string() } else { a.name.clone() };
        return (name, Some(a));
    }
    let own = names.get(file).or_else(|| names.get(bare)).cloned().unwrap_or_else(|| bare.trim_end_matches(".jar").to_string());
    let stem = hopper::serverpack::jar_stem(bare);
    let a = addons
        .iter()
        .find(|a| !stem.is_empty() && hopper::serverpack::jar_stem(&a.file_name) == stem && a.name.eq_ignore_ascii_case(&own));
    (own, a)
}

// ---- Reading, off the UI thread ------------------------------------------

/// Report `rel` as Hopper reads it, with a name for each jar it names.
fn read_card(root: &Path, rel: &str) -> Result<Card, String> {
    if let Some(l) = hopper::hopperd::locate(root) {
        let (c, id, _) = l.map_err(|e| format!("{e:#}"))?;
        // The panel has the server's files: its card, not one read here.
        return match c.crash_card(&id, rel) {
            Ok(mut got) => {
                // The report as a path of this folder (Copy for AI, Open report).
                if let Some(crash) = &mut got.crash {
                    crash.source = root.join(rel);
                }
                if let Some(card) = &mut got.card {
                    card.report = root.join(rel);
                }
                Ok(Card { crash: got.crash, names: got.names, needs: got.needs, card: got.card.map(Box::new) })
            }
            // An older panel has no card route.
            Err(e) => {
                log::debug!("crash card: {e:#}");
                let (mut crash, names) = c.crash_read(&id, rel).map_err(|e| format!("{e:#}"))?;
                if let Some(crash) = &mut crash {
                    crash.source = root.join(rel);
                }
                Ok(Card { crash, names, needs: Default::default(), card: None })
            }
        };
    }
    let crash = hopper::crashdetect::server_report(root, &root.join(rel));
    let mods = root.join("mods");
    let mut names = HashMap::new();
    if let Some(c) = &crash {
        let files = c
            .suspects
            .iter()
            .flat_map(|s| std::iter::once(s.file_name.clone()).chain(s.partner.iter().map(|p| p.file_name.clone())))
            .chain(c.stopped.iter().flat_map(|st| std::iter::once(st.file_name.clone()).chain(st.skipped.iter().cloned())));
        for f in files {
            let n = hopper::crashdetect::jar_name(&mods, &f);
            names.insert(f, n);
        }
    }
    let needs = crash.as_ref().map(|c| hopper::crashdetect::need_statuses(&mods, c)).unwrap_or_default();
    Ok(Card { crash, names, needs, card: None })
}

/// The jar `file` on the server `root`: its name for a remove, and its
/// entry when the mod list tracks it (a jar added by hand may not be).
fn jar_on_server(store: &Store, root: &Path, file: &str) -> Option<(String, Option<Addon>)> {
    let inst = store.instance(root)?;
    if let Some(a) = inst.addon_by_file(file) {
        return Some((a.file_name.clone(), Some(a.clone())));
    }
    let bare = file.trim_end_matches(".disabled");
    let off = format!("{bare}.disabled");
    if hopper::hopperd::is_remote_root(root) {
        let loose = store.remote_loose(root).iter().find(|l| l.file.eq_ignore_ascii_case(bare) || l.file.eq_ignore_ascii_case(&off))?;
        return Some((loose.file.clone(), None));
    }
    let mods = root.join("mods");
    [bare.to_string(), off].into_iter().find(|n| mods.join(n).is_file()).map(|n| (n, None))
}

/// A log's text: its end (`from` 0), or what was written since `from`.
/// (text, where to read from next, whether it started over), the same as
/// Hopper Server's `logs/text`.
fn read_log(root: &Path, rel: &str, from: u64) -> Result<(String, u64, bool), String> {
    if let Some(l) = hopper::hopperd::locate(root) {
        let (c, id, _) = l.map_err(|e| format!("{e:#}"))?;
        return c.log_text(&id, rel, from).map_err(|e| format!("{e:#}"));
    }
    let path = root.join(rel);
    let _ = hopper::remotefs::refresh_path(&path);
    local_text(&path, from).map_err(|e| e.to_string())
}

fn local_text(path: &Path, from: u64) -> std::io::Result<(String, u64, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let (start, reset) = if from == 0 || from > size || size - from > APPEND_MAX { (size.saturating_sub(OPEN_BYTES), true) } else { (from, false) };
    if !reset && start == size {
        return Ok((String::new(), size, false));
    }
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(size - start).read_to_end(&mut buf)?;
    // Whole lines only: a line still being written comes with the next read.
    match buf.iter().rposition(|b| *b == b'\n') {
        Some(i) => buf.truncate(i + 1),
        None => buf.clear(),
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    // A tail starts mid-line: drop that part line.
    if reset
        && start > 0
        && let Some(i) = text.find('\n')
    {
        text.drain(..=i);
    }
    Ok((text, start + buf.len() as u64, reset))
}


#[cfg(test)]
mod tests {
    use super::local_text;
    use std::io::Write;

    #[test]
    fn follows_whole_lines_and_starts_over() {
        let dir = std::env::temp_dir().join(format!("hopper-srvlogs-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("latest.log");
        std::fs::write(&path, "one\ntwo\nthr").unwrap();
        let (text, to, reset) = local_text(&path, 0).unwrap();
        assert_eq!((text.as_str(), to, reset), ("one\ntwo\n", 8, true));
        assert_eq!(local_text(&path, to).unwrap(), (String::new(), 8, false));
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"ee\nfour\n").unwrap();
        drop(f);
        let (text, end, reset) = local_text(&path, to).unwrap();
        assert_eq!((text.as_str(), reset), ("three\nfour\n", false));
        assert_eq!(end, std::fs::metadata(&path).unwrap().len());
        // A new run truncates the file: read it again from the start.
        std::fs::write(&path, "new\n").unwrap();
        assert_eq!(local_text(&path, 100).unwrap(), ("new\n".to_string(), 4, true));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
