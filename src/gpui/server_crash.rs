//! What a server's crash looks like outside Logs & crashes: a notice in the
//! slot above every server tab but that one ("The server crashed · X
//! stopped it from starting · Roll back X to 1.2 · See why →"). The full
//! card lives in Logs & crashes (`server_logs.rs`); this only points there.
//! Also the two fixes
//! both places run on a server: put the older jar back, turn mods off.

use crate::notice_slot::{self, Notice, Tier};
use crate::store::Store;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Sizable as _, StyledExt as _, h_flex};
use gpui_kit::*;
use hopper::crashdetect::{Changed, Crash};
use std::path::{Path, PathBuf};

/// Puts the older copy of `ch` back on the server (through Hopper Server
/// when it manages the folder); the newer one goes to backups. Says what
/// happened in a sentence.
pub fn put_back(root: &Path, ch: &Changed) -> anyhow::Result<String> {
    match hopper::hopperd::locate(root) {
        Some(r) => {
            let (c, id, _) = r?;
            c.crash_put_back(&id, &ch.file_name)?;
        }
        None => {
            hopper::remotefs::synced(root, || hopper::crashdetect::put_back(root, ch))?;
        }
    }
    let old = if ch.from.is_empty() { "The older version".to_string() } else { ch.from.clone() };
    let new = if ch.to.is_empty() { "the newer one".to_string() } else { ch.to.clone() };
    Ok(format!("{old} is back; {new} is in backups. Start the server to try again."))
}

/// "Undo those changes" on a game or server folder (`server`), through
/// Hopper Server when it manages it.
pub fn undo(root: &Path, server: bool, entries: &[hopper::crashdetect::ChangeEntry]) -> anyhow::Result<hopper::crashdetect::Undone> {
    if let Some(r) = hopper::hopperd::locate(root) {
        let (c, id, _) = r?;
        return c.crash_undo(&id);
    }
    // Over SFTP / FTP what changes here is then sent to the server.
    hopper::remotefs::synced(root, || {
        let mut inst = if server {
            let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            hopper::server_mods::load(root, &name, "")?.0
        } else {
            hopper::instances::load(root).filter(|i| i.unreadable.is_none()).ok_or_else(|| anyhow::anyhow!("Hopper can't read this instance's mod list."))?
        };
        Ok(hopper::crashdetect::undo_changes(&mut inst, entries, hopper::actor::Who::you()))
    })
}

/// Turns the jars `files` off on the server.
pub fn turn_off(root: &Path, files: Vec<String>) -> anyhow::Result<String> {
    let n = files.len();
    match hopper::hopperd::locate(root) {
        Some(r) => {
            let (c, id, _) = r?;
            c.post(
                &format!("/servers/{}/mods/toggle-many", hopper::hopperd::enc(&id)),
                serde_json::json!({ "files": files, "enabled": false }),
            )?;
        }
        None => hopper::remotefs::synced(root, || hopper::crashdetect::turn_off_in(root, &files))?,
    }
    Ok(if n == 1 { "Turned off 1 mod.".into() } else { format!("Turned off {n} mods.") })
}

/// Turns the jars `files` on again on the server (the crash card's Undo).
pub fn turn_on(root: &Path, files: Vec<String>) -> anyhow::Result<String> {
    let n = files.len();
    match hopper::hopperd::locate(root) {
        Some(r) => {
            let (c, id, _) = r?;
            c.post(
                &format!("/servers/{}/mods/toggle-many", hopper::hopperd::enc(&id)),
                serde_json::json!({ "files": files, "enabled": true }),
            )?;
        }
        None => hopper::remotefs::synced(root, || hopper::crashdetect::turn_on_in(root, &files))?,
    }
    Ok(if n == 1 { "Turned 1 mod back on.".into() } else { format!("Turned {n} mods back on.") })
}

/// Changes the config setting the crash points at (through Hopper Server
/// when it manages the folder; it only does the last start's crash). Says
/// what happened in a sentence.
pub fn switch_off(root: &Path, sw: &hopper::configswitch::Switch) -> anyhow::Result<String> {
    match hopper::hopperd::locate(root) {
        Some(r) => {
            let (c, id, _) = r?;
            c.post(&format!("/servers/{}/crash/switch-off", hopper::hopperd::enc(&id)), serde_json::json!({ "file": sw.file, "key": sw.key }))?;
        }
        None => {
            hopper::remotefs::synced(root, || hopper::configswitch::turn_off(root, sw))?;
        }
    }
    Ok(format!("{}. Start the server to check the crash is gone.", sw.done()))
}

/// Undoes [`switch_off`]: the setting is what it was at the crash again.
pub fn switch_on(root: &Path, sw: &hopper::configswitch::Switch) -> anyhow::Result<String> {
    match hopper::hopperd::locate(root) {
        Some(r) => {
            let (c, id, _) = r?;
            c.post(&format!("/servers/{}/crash/switch-on", hopper::hopperd::enc(&id)), serde_json::json!({ "file": sw.file, "key": sw.key }))?;
        }
        None => {
            hopper::remotefs::synced(root, || hopper::configswitch::turn_on(root, sw))?;
        }
    }
    Ok(format!("{} = {} in {} again.", sw.key, sw.from_text(), sw.file_name()))
}

/// The report's path under the server folder ("crash-reports/crash-….txt"),
/// whether the crash came from a folder or from Hopper Server.
pub fn report_rel(c: &Crash) -> Option<String> {
    let s = c.source.to_string_lossy().replace('\\', "/");
    s.find("crash-reports/").map(|i| s[i..].to_string())
}

/// What a closed "The server crashed" notice is remembered by: the server
/// and the crash (its report and when it happened). A new crash has another
/// report or time, so its notice shows again; the same crash stays closed.
pub fn crash_notice_key(root: &Path, source: &Path, when: i64) -> String {
    hopper::settings::notice_key(&root.to_string_lossy(), "server-crash", &format!("crash|{}|{}", source.to_string_lossy(), when))
}

pub enum StripEvent {
    /// "See why": open Logs & crashes on this report (its path under the
    /// server folder).
    SeeWhy(Option<String>),
    /// The server's files changed.
    Fixed,
}

impl EventEmitter<StripEvent> for CrashStrip {}

pub struct CrashStrip {
    store: Entity<Store>,
    root: Option<PathBuf>,
    /// Read for `root`; `None` until the first read lands.
    crash: Option<Option<Crash>>,
    /// The crash's card: what the strip says follows how sure it is, like
    /// the card under Logs & crashes.
    card: Option<hopper::crashdetect::Card>,
    /// Where the server was at the last draw: it going up or down is when a
    /// crash shows or goes (a clean start, or a new crash).
    phase: Option<Phase>,
    /// The crash of the start before the one under way. Its report still
    /// reads as the last crash until the new start writes a log of its own.
    over: Option<CrashId>,
    busy: bool,
    _task: Option<Task<()>>,
    _sub: Subscription,
}

/// Where the server is, as far as its crash goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Down,
    Starting,
    Up,
}

/// Which crash: its report and when it happened.
type CrashId = (PathBuf, i64);

fn id_of(c: &Crash) -> CrashId {
    (c.source.clone(), c.when)
}

/// Does the strip read the crash again? The first time and when the server
/// changed, and when it started, came up or stopped. Not on a plain draw: for
/// a server run by Hopper Server a read is a request.
pub fn needs_read(same_root: bool, was: Option<Phase>, now: Phase) -> bool {
    !same_root || was.is_some_and(|w| w != now)
}

/// The crash a new start leaves behind, once the server goes from `was` to
/// `now`: the one that showed (`shown`) from when it starts, until it is down
/// again.
fn left_behind(was: Option<Phase>, now: Phase, over: Option<CrashId>, shown: Option<CrashId>) -> Option<CrashId> {
    match (was, now) {
        (_, Phase::Down) => None,
        (Some(Phase::Down), _) => shown.or(over),
        // A restart: up, then starting again.
        (Some(Phase::Up), Phase::Starting) => shown.or(over),
        _ => over,
    }
}

impl CrashStrip {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        // Deleted reports (any page) read again here: the same server shows
        // on the Library's instance page and on the Servers page, each with
        // its own strip.
        let sub = cx.subscribe(&store, |this, _, e: &crate::store::StoreEvent, cx| {
            if let crate::store::StoreEvent::CrashesChanged(root) = e
                && this.root.as_ref() == Some(root)
            {
                this.refresh(root.clone(), cx);
            }
        });
        Self { store, root: None, crash: None, card: None, phase: None, over: None, busy: false, _task: None, _sub: sub }
    }

    /// Reads the last start's crash again for `root`, off the UI thread.
    pub fn refresh(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.read(root, true, cx);
    }

    /// [`Self::refresh`]; `fresh` false may reuse an answer Hopper Server
    /// gave a moment ago (a draw asked, nothing is known to have changed).
    fn read(&mut self, root: PathBuf, fresh: bool, cx: &mut Context<Self>) {
        if self.root.as_ref() != Some(&root) {
            self.crash = None;
            self.card = None;
            self.phase = None;
            self.over = None;
        }
        self.root = Some(root.clone());
        self._task = Some(cx.spawn(async move |this, cx| {
            let r = root.clone();
            let (crash, card) = cx
                .background_spawn(async move {
                    let crash = if fresh { hopper::crashscan::last_crash_fresh(&r) } else { hopper::crashscan::last_crash(&r) };
                    // A Hopper Server has the files: its panel reads the card.
                    let card = crash.as_ref().and_then(|c| match hopper::hopperd::locate(&r) {
                        Some(l) => l.and_then(|(client, id, _)| client.crash_card(&id, "")).map_err(|e| log::debug!("crash card: {e:#}")).ok()?.card,
                        None => Some(hopper::crashdetect::card(&r, c)),
                    });
                    (crash, card)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.root.as_ref() == Some(&root) {
                    let old = crash.as_ref().is_some_and(|c| this.over.as_ref() == Some(&id_of(c)));
                    let (crash, card) = if old { (None, None) } else { (crash, card) };
                    crate::server_state::note_crash(&root, crash.is_some(), cx);
                    this.crash = Some(crash);
                    this.card = card;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The server on screen (`up`: it runs): reads its crash the first time,
    /// when the server changed and when it started, came up or stopped. A
    /// new start drops the crash at once. Called on every draw, so it does
    /// nothing otherwise.
    pub fn show(&mut self, root: PathBuf, up: bool, cx: &mut Context<Self>) {
        let starting = crate::server_state::stats_now(self.store.read(cx), &root, cx).is_some_and(|s| s.starting);
        let now = match (up, starting) {
            (false, _) => Phase::Down,
            (true, true) => Phase::Starting,
            (true, false) => Phase::Up,
        };
        let same = self.root.as_ref() == Some(&root);
        if !same {
            self.read(root, false, cx);
        } else if needs_read(same, self.phase, now) {
            let shown = self.crash().map(id_of);
            self.over = left_behind(self.phase, now, self.over.take(), shown);
            if self.over.is_some() {
                self.crash = None;
                self.card = None;
            }
            // Something changed for sure: not an answer from before it.
            self.read(root, true, cx);
        }
        self.phase = Some(now);
    }

    /// What this strip read for `root` (`Some(None)`: no crash), if it did.
    pub fn crash_for(&self, root: &Path) -> Option<Option<&Crash>> {
        (self.root.as_deref() == Some(root)).then_some(self.crash.as_ref()).flatten().map(|c| c.as_ref())
    }

    /// The settings key of the "seen" mark for the crash on screen (the
    /// Logs & crashes tab's dot shows until it's set).
    pub fn unseen_key(&self) -> Option<String> {
        let (root, c) = (self.root.as_ref()?, self.crash()?);
        Some(hopper::settings::notice_key(&root.to_string_lossy(), "logs-seen", &format!("crash|{}|{}", c.source.to_string_lossy(), c.when)))
    }

    /// The crash this server last had, when it has one.
    pub fn crash(&self) -> Option<&Crash> {
        self.crash.as_ref().and_then(|c| c.as_ref())
    }

    /// What the card says of crash `c` of the server in `root`, once read and
    /// when it names mods: one line for the Server tab and the library.
    pub fn card_line(&self, root: &Path, c: &Crash) -> Option<String> {
        let card = self.card.as_ref().filter(|_| self.root.as_deref() == Some(root) && self.crash().is_some_and(|x| x.source == c.source && x.when == c.when))?;
        if matches!(card.verdict, hopper::crashdetect::Verdict::Unsure) {
            return None;
        }
        let name = |f: &str| {
            let said = card.verdict.candidates().into_iter().find(|x| x.m.file_name == f && !x.m.name.is_empty());
            said.map_or_else(|| f.trim_end_matches(".disabled").trim_end_matches(".jar").to_string(), |x| x.m.name.clone())
        };
        Some(hopper::crashdetect::crash_notice(card, c, &name).line)
    }

    fn fix_back(&mut self, ch: Changed, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.busy = true;
        cx.notify();
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let r = root.clone();
            let done = cx.background_spawn(async move { put_back(&r, &ch) }).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                let msg = match done {
                    Ok(m) => gpui_kit::component::notification::Notification::success(m),
                    Err(e) => gpui_kit::component::notification::Notification::warning(format!("{e:#}")),
                };
                let _ = window_handle.update(cx, |_, window, cx| {
                    use gpui_kit::component::WindowExt as _;
                    window.push_notification(msg, cx);
                });
                cx.emit(StripEvent::Fixed);
                this.refresh(root, cx);
            })
            .ok();
        })
        .detach();
    }
}

impl CrashStrip {
    /// The crash as a notice for the server page's notice slot: "The server
    /// crashed", what stopped it, "Roll back X to 1.2" when Hopper kept the
    /// older copy, and "See why →" (Logs & crashes). The ✕ ("Dismiss")
    /// hides it for this crash only (and the hero's chip with it); a new
    /// crash shows it again. The report stays in Logs & crashes.
    pub fn notice(&mut self, cx: &mut Context<Self>) -> Option<Notice> {
        let (root, c) = (self.root.clone()?, self.crash().cloned()?);
        let key = crash_notice_key(&root, &c.source, c.when);
        if self.store.read(cx).notice_hidden(&key) {
            return None;
        }
        // Names from the pack the server runs, else the jar's own.
        let (addons, pack) = {
            let store = self.store.read(cx);
            let paired = store.server(&root).and_then(|sv| store.paired(sv));
            (paired.map(|i| i.addons.clone()).unwrap_or_default(), paired.map(|i| i.root.clone()))
        };
        let local = (!hopper::hopperd::is_remote_root(&root)).then(|| root.join("mods"));
        let card = self.card.as_ref();
        let name_of = |f: &str| {
            let (name, a) = crate::rigsync::crash_addon(&addons, f, local.as_deref());
            // Nothing of the pack's and no jar here to ask: the card's name.
            let own = a.is_none() && local.is_none();
            let said = card.filter(|_| own).and_then(|k| k.verdict.candidates().into_iter().find(|x| x.m.file_name == f && !x.m.name.is_empty()));
            (said.map_or(name, |x| x.m.name.clone()), a)
        };
        // A mod is named, and a roll back offered, only when Hopper is sure.
        let said = card.map(|k| hopper::crashdetect::crash_notice(k, &c, &|f| name_of(f).0));
        let mut name = String::new();
        // (the strip's text, the mod named with its icon for the strip and
        // for Details).
        let (subject, what): (String, Option<(AnyElement, AnyElement)>) = match said.as_ref().and_then(|s| Some((s, s.file.as_ref()?, s.tail.clone()?))) {
            Some((said, file, tail)) => {
                let (n, a) = name_of(file);
                name = n.clone();
                let icon = a.and_then(|a| self.store.read(cx).image(&a.icon)).map(Path::to_path_buf);
                let (store, pack) = (self.store.clone(), pack.clone());
                // The mod named with its icon, opening its page.
                let el = |id: &'static str, cx: &App| {
                    let (store, pack) = (store.clone(), pack.clone());
                    h_flex()
                        .gap_1p5()
                        .min_w_0()
                        .text_sm()
                        .child(
                            widgets::mod_link(
                                ElementId::Name(id.into()),
                                n.clone(),
                                icon.as_deref(),
                                if pack.is_some() { a.map_or(0, |a| a.project_id) } else { 0 },
                                move |project, _, cx| {
                                    if let Some(root) = pack.clone() {
                                        store.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::Peek { root, project }));
                                    }
                                },
                                cx,
                            )
                            .font_semibold(),
                        )
                        .child(div().child(tail.trim_end_matches('.').to_string()))
                        .into_any_element()
                };
                (said.line.clone(), Some((el("srv-strip-mod-line", cx), el("srv-strip-mod", cx))))
            }
            None => (said.as_ref().map_or_else(|| "See why for what Hopper found.".to_string(), |s| s.line.clone()), None),
        };
        let rel = report_rel(&c);
        let changed = said.and_then(|s| s.rollback);
        let view = cx.entity().downgrade();
        let busy = self.busy;
        let mut n = Notice::new("srv-crash", Tier::Stop, "The server crashed").since(c.when).closable().dismiss_key(&self.store, key);
        n = match what {
            Some((line, details)) => n.subject_rich(subject, line).details(details),
            None => n.subject(subject),
        };
        if let Some(ch) = changed {
            let who = if name.is_empty() { "the mod".to_string() } else { name.clone() };
            let label = if ch.from.is_empty() { format!("Roll back {who}") } else { format!("Roll back {who} to {}", ch.from) };
            let short = format!("Roll back {who}");
            let view = view.clone();
            n = n.primary(move |fit| {
                let tip = "Swaps in the older copy Hopper kept. The newer one goes to backups.";
                notice_slot::main_button(Button::new("srv-strip-put-back").small(), fit)
                    .icon(IconName::Undo2)
                    .label(if fit.narrow { short } else { label.clone() })
                    .tooltip(if fit.narrow { format!("{label}. {tip}") } else { tip.to_string() })
                    .disabled(busy)
                    .on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| this.fix_back(ch.clone(), window, cx)).ok();
                    })
            });
        }
        n = n.action(
            Button::new("srv-strip-see")
                .small()
                .outline()
                .label("See why →")
                .tooltip("Opens Logs & crashes on this crash")
                .on_click(move |_, _, cx| {
                    view.update(cx, |_, cx| cx.emit(StripEvent::SeeWhy(rel.clone()))).ok();
                }),
        );
        Some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::{CrashId, Phase, crash_notice_key, left_behind, needs_read};
    use std::path::Path;

    #[test]
    fn closed_crash_stays_closed_and_a_new_one_shows() {
        let root = Path::new("C:/srv/atm");
        let old = Path::new("crash-reports/crash-1.txt");
        let new = Path::new("crash-reports/crash-2.txt");
        let mut s = hopper::settings::Settings::default();
        let k1 = crash_notice_key(root, old, 100);
        assert!(!s.notice_hidden(&k1));
        s.hide_notice(&k1);
        // Same crash: still closed.
        assert!(s.notice_hidden(&crash_notice_key(root, old, 100)));
        // New report, or the same report written again later: shows again.
        assert!(!s.notice_hidden(&crash_notice_key(root, new, 200)));
        assert!(!s.notice_hidden(&crash_notice_key(root, old, 101)));
        // Another server's crash is not affected.
        assert!(!s.notice_hidden(&crash_notice_key(Path::new("C:/srv/other"), old, 100)));
    }

    #[test]
    fn closing_a_new_crash_forgets_the_older_one_and_clearing_resets() {
        let root = Path::new("C:/srv/atm");
        let mut s = hopper::settings::Settings::default();
        let k1 = crash_notice_key(root, Path::new("a.txt"), 1);
        let k2 = crash_notice_key(root, Path::new("b.txt"), 2);
        s.hide_notice(&k1);
        s.hide_notice(&k2);
        assert!(s.notice_hidden(&k2));
        assert!(!s.notice_hidden(&k1));
        // The player clears the reports; the same crash can't come back, but
        // showing it again (undo) works.
        s.show_notice(&k2);
        assert!(!s.notice_hidden(&k2));
    }

    #[test]
    fn reads_first_time_and_for_another_server() {
        assert!(needs_read(false, None, Phase::Down));
        assert!(needs_read(false, Some(Phase::Up), Phase::Up));
    }

    #[test]
    fn plain_draws_do_not_read() {
        assert!(!needs_read(true, None, Phase::Down));
        assert!(!needs_read(true, Some(Phase::Down), Phase::Down));
        assert!(!needs_read(true, Some(Phase::Up), Phase::Up));
    }

    #[test]
    fn start_finished_start_and_stop_read() {
        assert!(needs_read(true, Some(Phase::Down), Phase::Starting));
        assert!(needs_read(true, Some(Phase::Starting), Phase::Up));
        assert!(needs_read(true, Some(Phase::Up), Phase::Down));
    }

    #[test]
    fn a_new_start_leaves_the_old_crash_behind() {
        let old: Option<CrashId> = Some(("crash-reports/a.txt".into(), 100));
        let over = left_behind(Some(Phase::Down), Phase::Starting, None, old.clone());
        assert_eq!(over, old);
        // Still over once it's up, when nothing shows any more.
        assert_eq!(left_behind(Some(Phase::Starting), Phase::Up, over.clone(), None), old);
        // Down again: whatever reads as the last crash is news.
        assert_eq!(left_behind(Some(Phase::Up), Phase::Down, over, None), None);
        // A start with no crash before it leaves nothing.
        assert_eq!(left_behind(Some(Phase::Down), Phase::Up, None, None), None);
    }
}
