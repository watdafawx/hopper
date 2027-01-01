//! The crash card, the same for a game and a server (design/crash-card.md,
//! mocks D and E): how far it got, then the answer by how sure Hopper is
//! (one mod only when it is sure), the fixes, and the details on demand.
//! The answer shows at once; the load bar's short animation runs beside it,
//! only the first time a crash is opened. Hosts (an instance's and a
//! server's Logs & crashes) bring the mods' names and icons and run the
//! fixes (`CardHost`).

use crate::crash_list::{self, Host};
use crate::widgets;
use crate::widgets::Clickable as _;
use crate::widgets::ToastAction as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::crashdetect::{Candidate, Card, ChangeEntry, ChangeKind, Changed, Crash, Stage, Verdict};
pub use hopper::crashdetect::verdict_line;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// How long the load bar and the ticker play.
const PLAY: Duration = Duration::from_millis(700);
/// How many of the latest changes Details lists (involved ones always show).
const CHANGES_SHOWN: usize = 12;
/// How long "Copied" stays on the Copy for AI button.
const COPIED_FOR: Duration = Duration::from_secs(3);

/// Copy for AI, for one crash.
#[derive(Clone)]
enum Ai {
    Uploading,
    Copied,
    Failed(String),
}

/// What "Check for an update" found.
#[derive(Clone)]
enum Found {
    Checking,
    Said(String),
    Update(hopper::install::Update),
}

/// The card's own state, kept by its host.
#[derive(Default)]
pub struct CardState {
    /// Cards read so far, by crash ([`key`]); `None` while reading.
    cards: HashMap<String, Option<Rc<Card>>>,
    /// "Show details" is open.
    pub details_open: bool,
    ai: HashMap<String, Ai>,
    /// "Check for an update" was asked (for this crash).
    update_asked: Option<String>,
}

impl CardState {
    /// Another game or server: forget everything.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The folder's mods changed: read the cards again.
    pub fn forget_cards(&mut self) {
        self.cards.clear();
    }

    /// Another crash picked: details close, answers go.
    pub fn picked(&mut self) {
        self.details_open = false;
        self.update_asked = None;
    }
}

/// A crash, as the card's caches know it.
pub fn key(c: &Crash) -> String {
    format!("{}|{}", c.source.to_string_lossy(), c.when)
}

/// A mod as the host knows it: its name for people, icon and project.
#[derive(Clone, Default)]
pub struct ModInfo {
    pub name: Option<String>,
    pub icon: Option<PathBuf>,
    pub project: u64,
    /// Turned on now (a "Turn off" is offered only for these).
    pub on: bool,
}

/// What a host gives the card for one crash.
pub struct Shown<'a> {
    pub root: &'a Path,
    pub crash: &'a Crash,
    /// The card as a Hopper Server read it (it has the files); `None`: read
    /// here.
    pub read: Option<Rc<Card>>,
    /// "Undo those changes" may be offered: it undoes what led to the last
    /// crash, so not on an older report.
    pub latest: bool,
    /// The crash report under the folder (Share, Open report).
    pub rel: Option<String>,
    /// The game or server runs: fixes wait.
    pub blocked: bool,
    /// The mods in the folder now (the load bar's "Loading 1,136 mods").
    pub mod_count: Option<usize>,
    pub times: Option<(usize, i64)>,
    /// Extra buttons in the head (Close game, Dismiss).
    pub head_buttons: Vec<AnyElement>,
    /// The host's own parts under the answer (config settings,
    /// "Play without it").
    pub extras: Vec<AnyElement>,
    /// Mods the crash says are missing, inside the answer.
    pub needs: Needs,
    /// Where "Check for an update" looks (an instance's root).
    pub updates_root: Option<PathBuf>,
    /// Opens History (See what changed).
    pub history: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    /// Opens the memory setting (Change memory, when it ran out).
    pub memory: Rc<dyn Fn(&mut Window, &mut App)>,
    /// Opens a mod's page beside the card.
    pub peek: Rc<dyn Fn(u64, &mut Window, &mut App)>,
    pub info: &'a dyn Fn(&str, &App) -> ModInfo,
}

/// The mods a crash says are missing, as the host shows them: a row each,
/// with Install.
#[derive(Default)]
pub struct Needs {
    pub rows: Vec<AnyElement>,
    /// One can still be installed: the first row's Install is the answer's
    /// filled button, so no other is.
    pub missing: bool,
    /// Suspects (files) that have all they need now: "Add what it needs" is
    /// done.
    pub met: Vec<String>,
}

/// After the first mod that needs it: "and 8 more need papyrus 1.1.0 or above".
pub fn needs_label(m: &hopper::crashverdict::MissingMod) -> String {
    let who = match m.needed_by.len() {
        1 => "needs".to_string(),
        n => format!("and {} more need", n - 1),
    };
    if m.versions.is_empty() { format!("{who} {}", m.id) } else { format!("{who} {} {}", m.id, m.versions) }
}

/// A view that shows a crash card: the crash list's host, with the fixes.
pub trait CardHost: Host {
    fn card_state(&self) -> &CardState;
    fn card_state_mut(&mut self) -> &mut CardState;
    fn card_store(&self) -> Entity<crate::store::Store>;
    /// Turns these jars off (or on again). `toast`: the undo toast's text,
    /// pushed once it worked (with [`undo_toast`]).
    fn card_switch(&mut self, files: Vec<String>, on: bool, toast: Option<String>, window: &mut Window, cx: &mut Context<Self>);
    /// Puts back the older copies History kept.
    fn card_put_back(&mut self, changes: Vec<Changed>, window: &mut Window, cx: &mut Context<Self>);
    /// The jar `file` is on a server and can be removed from it (a
    /// player's game keeps its client-only mods).
    fn card_can_remove(&self, _file: &str, _cx: &App) -> bool {
        false
    }
    /// Takes `file` off the server; History keeps it.
    fn card_remove(&mut self, _file: String, _window: &mut Window, _cx: &mut Context<Self>) {}
    /// The folder's mods changed under the card (Undo those changes): read
    /// them again.
    fn card_files_changed(&mut self, _cx: &mut Context<Self>) {}
    /// The log `rel` (under the folder) can open in the app at a line.
    fn card_can_open_log(&self, _rel: &str) -> bool {
        false
    }
    fn card_open_log(&mut self, _rel: &str, _line: usize, _cx: &mut Context<Self>) {}
}

/// The success toast after turning mods off, with one Undo that turns them
/// back on. A new one replaces the last (the kit keeps one per id).
pub fn undo_toast<V: CardHost>(view: WeakEntity<V>, text: String, files: Vec<String>, window: &mut Window, cx: &mut App) {
    let undone = Rc::new(std::cell::Cell::new(false));
    let note = Notification::success(text)
        .id::<CardHostToast>()
        .action_below(move |_, _, cx| {
            let (view, undone, files) = (view.clone(), undone.clone(), files.clone());
            Button::new("crash-card-undo").label("Undo").disabled(undone.get()).on_click(cx.listener(move |note, _, window, cx| {
                if !undone.replace(true) {
                    let files = files.clone();
                    view.update(cx, |this, cx| this.card_switch(files, true, None, window, cx)).ok();
                }
                note.dismiss(window, cx);
            }))
        })
        .autohide(true);
    window.push_notification(note, cx);
}

/// The toast id: one crash-card toast at a time.
struct CardHostToast;

/// "Turn off Hephaestus and its 2 add-ons"; with other mods that need it,
/// "Turn off Polymorph+ and the 2 mods that need it" (its add-ons counted in).
pub fn turn_off_label(name: &str, add_ons: usize, needed: usize) -> String {
    match (add_ons, needed) {
        (0, 0) => format!("Turn off {name}"),
        (1, 0) => format!("Turn off {name} and its add-on"),
        (n, 0) => format!("Turn off {name} and its {n} add-ons"),
        (a, n) if a + n == 1 => format!("Turn off {name} and the mod that needs it"),
        (a, n) => format!("Turn off {name} and the {} mods that need it", a + n),
    }
}

/// The undo toast's words: "Turned off Polymorph+, Ars Polymorphia and
/// Polymorphic Occultism." (past three others: "and 4 more").
pub fn turned_off_text(name: &str, others: &[String]) -> String {
    match others {
        [] => format!("Turned off {name}."),
        o if o.len() <= 3 => format!("Turned off {}.", and_list(&std::iter::once(name.to_string()).chain(o.iter().cloned()).collect::<Vec<_>>())),
        o => format!("Turned off {name}, {} and {} more.", o[..2].join(", "), o.len() - 2),
    }
}

/// The card's head: "The game crashed while starting".
pub fn title(c: &Crash, stage: Option<Stage>) -> String {
    let what = if c.server { "server" } else { "game" };
    if c.source.to_string_lossy().ends_with(hopper::crashdetect::LOAD_REPORT_SUFFIX) {
        return format!("A mod failed to load, so the {what} can't finish starting");
    }
    if c.stuck {
        return format!("The {what} got stuck starting");
    }
    match stage {
        Some(Stage::World) if c.server => "The server crashed while running".into(),
        Some(Stage::World) => "The game crashed while playing".into(),
        Some(_) => format!("The {what} crashed while starting"),
        None => format!("The {what} crashed"),
    }
}

/// What the load bar's line is about: the start, or the run after it.
fn bar_label(stage: Stage, server: bool) -> &'static str {
    match (stage, server) {
        (Stage::World, true) => "While running:",
        (Stage::World, false) => "While playing:",
        (_, true) => "Starting the server:",
        (_, false) => "Starting the game:",
    }
}

/// The card for `c`, reading it off the UI thread the first time.
fn card_of<V: CardHost>(this: &mut V, root: &Path, c: &Crash, cx: &mut Context<V>) -> Option<Rc<Card>> {
    let k = key(c);
    if let Some(got) = this.card_state().cards.get(&k) {
        return got.clone();
    }
    this.card_state_mut().cards.insert(k.clone(), None);
    let (root, c) = (root.to_path_buf(), c.clone());
    cx.spawn(async move |view: WeakEntity<V>, cx: &mut AsyncApp| {
        let card = cx.background_spawn(async move { hopper::crashdetect::card(&root, &c) }).await;
        view.update(cx, |this, cx| {
            if let Some(slot) = this.card_state_mut().cards.get_mut(&k) {
                *slot = Some(Rc::new(card));
                cx.notify();
            }
        })
        .ok();
    })
    .detach();
    None
}

/// The whole card.
pub fn render<V: CardHost>(this: &mut V, mut s: Shown, cx: &mut Context<V>) -> AnyElement {
    let card = s.read.clone().or_else(|| card_of(this, s.root, s.crash, cx));
    let k = key(s.crash);
    // Narrowed and Unsure carry Copy for AI in the answer itself.
    let ai_in_answer = card.as_ref().is_some_and(|c| !matches!(c.verdict, Verdict::Sure { .. }));
    let mut head_buttons = std::mem::take(&mut s.head_buttons);
    let extras = std::mem::take(&mut s.extras);
    // Copy for AI sits top right, unless the answer has it.
    if !ai_in_answer && card.is_some() {
        head_buttons.insert(0, ai_button(this, &s, &k, false, cx));
    }
    let head = crash_list::card_head(title(s.crash, card.as_ref().map(|c| c.stage)), s.crash.when, s.times, head_buttons, cx);
    let Some(card) = card else {
        return crash_list::frame(cx)
            .child(head)
            .child(h_flex().gap_2().child(Spinner::new().small()).child(widgets::caption("Reading the report", cx)))
            .into_any_element();
    };
    let play = first_open(this, s.root, s.crash, cx);
    let bar = load_bar(&card, &s, play.then(|| k.clone()), cx);
    let rows = std::mem::take(&mut s.needs.rows);
    let needs = (!rows.is_empty()).then(|| v_flex().gap_2().children(rows).into_any_element());
    let answer = answer(this, &card, &s, &k, needs, cx);
    let notes = notes(this, &card, &s, cx);
    let footer = footer(this, &s, cx);
    let details = this.card_state().details_open.then(|| details(this, &card, &s, cx));
    crash_list::frame(cx)
        .gap_5()
        .child(head)
        .child(bar)
        .child(answer)
        .children(notes)
        .children(extras)
        .child(footer)
        .children(details)
        .into_any_element()
}

/// Whether this is the first time this crash is on screen (the bar plays
/// then): remembered per crash. Never with reduced motion.
fn first_open<V: CardHost>(this: &mut V, root: &Path, c: &Crash, cx: &mut Context<V>) -> bool {
    if cx.reduce_motion() {
        return false;
    }
    let kind = format!("crash-played:{}", key(c));
    let k = hopper::settings::notice_key(&root.to_string_lossy(), &kind, "");
    let store = this.card_store();
    if store.read(cx).notice_hidden(&k) {
        return false;
    }
    store.update(cx, |s, cx| s.hide_notice(&k, cx));
    true
}

/// The load bar: how far it got, a red stop where it ended, the stages'
/// labels, and the ticker. `play`: the animation's id (first open only).
fn load_bar(card: &Card, s: &Shown, play: Option<String>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let at = card.stage.index();
    let labels = Stage::labels(card.server);
    // The stop sits in the middle of its stage's fifth.
    let reach = (at as f32 + 0.5) / labels.len() as f32;
    let (danger, success) = (theme.danger, theme.success);
    let fill = move |d: Div, t: f32| d.w(relative(reach * t));
    let track = div()
        .relative()
        .w_full()
        .h(rems(0.625))
        .rounded_full()
        .bg(theme.muted)
        .child(match &play {
            Some(id) => div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .rounded_full()
                .bg(success)
                .with_animation(ElementId::Name(format!("crash-bar:{id}").into()), Animation::new(PLAY).with_easing(ease_out_quint()), move |d, t| fill(d, t))
                .into_any_element(),
            None => fill(div().absolute().left_0().top_0().h_full().rounded_full().bg(success), 1.0).into_any_element(),
        })
        .child(
            // The stop: a red dot with a cross, where loading ended.
            div()
                .absolute()
                .top(rems(-0.3125))
                .left(relative(reach))
                .ml(rems(-0.625))
                .size(rems(1.25))
                .rounded_full()
                .bg(danger)
                .border_2()
                .border_color(theme.background)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(IconName::X).size(rems(0.625)).text_color(theme.danger_foreground)),
        );
    let label_row = h_flex().w_full().children(labels.iter().enumerate().map(|(i, l)| {
        let text = if i == at && card.stage == Stage::Mods {
            s.mod_count.filter(|n| *n > 0).map_or_else(|| l.to_string(), |n| format!("Loading {} mods", thousands(n)))
        } else {
            l.to_string()
        };
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_xs()
            .text_center()
            .when(i == at, |d| d.font_semibold().text_color(crate::theme::chip_ink(danger)))
            .when(i != at, |d| d.text_color(theme.muted_foreground))
            .child(text)
    }));
    let end = match &card.verdict {
        Verdict::Sure { suspect } => format!("Stopped: {}", name_of(s, suspect, cx)),
        Verdict::Narrowed { candidates, .. } if candidates.len() > 1 => format!("Stopped: one of {} mods", candidates.len()),
        Verdict::Narrowed { candidates, .. } => format!("Stopped: most likely {}", name_of(s, &candidates[0], cx)),
        Verdict::Unsure if card.memory => "Stopped: out of memory".to_string(),
        Verdict::Unsure if card.headline.is_some() => "Stopped: a missing mod".to_string(),
        Verdict::Unsure => "Stopped: a mod Hopper can't name".to_string(),
    };
    let end_color = if matches!(card.verdict, Verdict::Sure { .. }) { crate::theme::chip_ink(danger) } else { crate::theme::chip_ink(theme.warning) };
    let ticker = match &play {
        Some(id) => {
            // Mods that were loading around it, then where it stopped.
            let mut steps: Vec<String> = card
                .knock_ons
                .nearby
                .iter()
                .chain(card.knock_ons.failed.iter())
                .map(|m| m.name.clone())
                .filter(|n| !n.is_empty())
                .take(7)
                .map(|n| format!("Loading {n}…"))
                .collect();
            if steps.is_empty() {
                steps.push(format!("{}…", labels[at]));
            }
            let n = steps.len();
            let muted = theme.muted_foreground;
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_semibold()
                .with_animation(ElementId::Name(format!("crash-ticker:{id}").into()), Animation::new(PLAY), move |d, t| {
                    if t >= 1.0 {
                        d.text_color(end_color).child(end.clone())
                    } else {
                        let i = ((t * n as f32) as usize).min(n - 1);
                        d.text_color(muted).child(steps[i].clone())
                    }
                })
                .into_any_element()
        }
        None => div().min_w_0().truncate().text_sm().font_semibold().text_color(end_color).child(end).into_any_element(),
    };
    v_flex()
        .gap_2p5()
        .p_4()
        .rounded(theme.radius_lg)
        .bg(theme.secondary)
        .child(h_flex().gap_2().min_w_0().child(widgets::caption(bar_label(card.stage, card.server), cx).flex_none()).child(ticker))
        .child(div().py_1().child(track))
        .child(label_row)
        .into_any_element()
}

fn ease_out_quint() -> impl Fn(f32) -> f32 {
    |t: f32| 1.0 - (1.0 - t).powi(5)
}

/// 1136 -> "1,136".
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// A candidate's name for people: the host's (the pack's list), else the jar's.
fn name_of(s: &Shown, c: &Candidate, cx: &App) -> String {
    mod_name(s, &c.m.file_name, &c.m.name, cx)
}

fn mod_name(s: &Shown, file: &str, own: &str, cx: &App) -> String {
    pick_name((s.info)(file, cx).name, file, own)
}

/// The host's name, unless it is only the file's: for a jar removed since the
/// crash it has nothing better, and the card's `own` still has the mod's name.
fn pick_name(host: Option<String>, file: &str, own: &str) -> String {
    let stem = file.trim_end_matches(".disabled").trim_end_matches(".jar");
    match host.filter(|n| !n.is_empty() && (n != stem || own.is_empty())) {
        Some(n) => n,
        None if own.is_empty() => stem.to_string(),
        None => own.to_string(),
    }
}

/// A mod's icon and name, opening its page beside the card.
fn link(s: &Shown, file: &str, own: &str, key: &str, cx: &App) -> Stateful<Div> {
    let info = (s.info)(file, cx);
    let peek = s.peek.clone();
    widgets::mod_link(
        ElementId::Name(format!("crash-card:{key}").into()),
        mod_name(s, file, own, cx),
        info.icon.as_deref(),
        info.project,
        move |p, w, cx| peek(p, w, cx),
        cx,
    )
}

/// The one-line why under the answer's heading, wrapping when long.
fn why_text(t: impl Into<SharedString>, cx: &App) -> Div {
    div().flex_1().min_w_0().text_sm().text_color(cx.theme().muted_foreground).whitespace_normal().child(t.into())
}

/// The name alone, for a heading beside [`big_icon`] (which already shows
/// the icon): opens the mod's page like [`link`].
fn name_link(s: &Shown, file: &str, own: &str, key: &str, cx: &App) -> AnyElement {
    let info = (s.info)(file, cx);
    let (peek, p) = (s.peek.clone(), info.project);
    let accent = cx.theme().primary;
    div()
        .id(ElementId::Name(format!("crash-card:{key}").into()))
        .min_w_0()
        .truncate()
        .child(mod_name(s, file, own, cx))
        .when(p != 0, |d| {
            d.clickable_roomy(cx)
                .hover(move |st| st.text_color(crate::theme::ink(accent)))
                .on_click(move |_, w, cx| peek(p, w, cx))
        })
        .into_any_element()
}

/// The big icon of the mod the answer names: a red ring when Hopper is sure.
fn big_icon(s: &Shown, file: &str, ring: Option<Hsla>, cx: &App) -> AnyElement {
    let info = (s.info)(file, cx);
    let peek = s.peek.clone();
    let p = info.project;
    let icon = widgets::thumb(info.icon.as_deref(), rems(3.25), cx);
    div()
        .id(SharedString::from(format!("crash-card-icon:{file}")))
        .flex_none()
        .p(px(3.))
        .rounded(cx.theme().radius_lg)
        .when_some(ring, |d, c| d.border_2().border_color(c))
        .child(icon)
        .when(p != 0, |d| d.clickable(cx).on_click(move |_, w, cx| peek(p, w, cx)))
        .into_any_element()
}

/// The answer, by how sure Hopper is.
fn answer<V: CardHost>(this: &mut V, card: &Card, s: &Shown, k: &str, needs: Option<AnyElement>, cx: &mut Context<V>) -> AnyElement {
    let theme = cx.theme().clone();
    let what = if card.server { "server" } else { "game" };
    let heading = |parts: Vec<AnyElement>| crate::crash_view::sentence(parts).text_xl().font_semibold();
    let words = crate::crash_view::words;
    match &card.verdict {
        Verdict::Sure { suspect } => {
            // A turned-off mod's reason says what asks for it; no error of its own ran.
            let why = sure_line(card).filter(|_| suspect.turn_on.is_empty()).unwrap_or_else(|| suspect.why.clone());
            let top = h_flex()
                .gap_4()
                .items_center()
                .child(big_icon(s, &suspect.m.file_name, Some(theme.danger), cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(heading(vec![
                            name_link(s, &suspect.m.file_name, &suspect.m.name, "sure", cx),
                            words(if suspect.turn_on.is_empty() { format!("stopped the {what} here.") } else { "is turned off, and the pack needs it.".to_string() }),
                        ]))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_start()
                                .min_w_0()
                                .child(widgets::chip(theme.success).child("We're sure").flex_none())
                                // Wraps: the why is often long, and cut short it says nothing.
                                .child(why_text(why, cx)),
                        ),
                );
            let buttons = sure_buttons(this, card, s, suspect, cx);
            let failed = card.knock_ons.failed.len();
            v_flex()
                .gap_4()
                .child(top)
                .children(needs)
                .child(buttons)
                .when(failed > 0, |d| {
                    d.child(div().text_sm().text_color(theme.muted_foreground).child(if failed == 1 {
                        "1 other mod failed only because of it. Leave it on.".to_string()
                    } else {
                        format!("{failed} other mods failed only because of it. Leave them on.")
                    }))
                })
                .into_any_element()
        }
        Verdict::Narrowed { candidates, act_on } if candidates.len() == 1 => {
            let c = &candidates[0];
            let top = h_flex()
                .gap_4()
                .items_center()
                .child(big_icon(s, &c.m.file_name, None, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(heading(vec![words("Most likely".to_string()), name_link(s, &c.m.file_name, &c.m.name, "likely", cx)]))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_start()
                                .min_w_0()
                                .child(widgets::chip(theme.warning).child("Hopper isn't sure").flex_none())
                                // Wraps: the why is often long, and cut short it says nothing.
                                .child(why_text(c.why.clone(), cx)),
                        ),
                );
            v_flex()
                .gap_4()
                .child(top)
                .children(needs)
                .child(narrowed_buttons(this, card, s, k, candidates, act_on.as_deref(), cx))
                .into_any_element()
        }
        Verdict::Narrowed { candidates, act_on } => {
            let n = candidates.len();
            let tiles = h_flex().gap_3().items_stretch().children(candidates.iter().enumerate().map(|(i, c)| candidate_tile(this, s, candidates, c, i, cx)));
            v_flex()
                .gap_4()
                .child(div().text_xl().font_semibold().child(format!("It stopped in one of these {n} mods.")))
                .child(div().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(narrowed_line(card, candidates, s, cx)))
                .child(tiles)
                .children(needs)
                .child(narrowed_buttons(this, card, s, k, candidates, act_on.as_deref(), cx))
                .into_any_element()
        }
        // No mod to turn off, and no changes to undo: the fix is more memory.
        Verdict::Unsure if card.memory => {
            let open = s.memory.clone();
            let change = Button::new("crash-card-memory").primary().icon(IconName::MemoryStick).label("Change memory").on_click(move |_, w, cx| open(w, cx));
            v_flex()
                .gap_4()
                .child(div().text_xl().font_semibold().whitespace_normal().child(format!("The {what} ran out of memory.")))
                .child(div().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(unsure_line(card, s.crash)))
                .child(h_flex().gap_3().flex_wrap().items_center().child(change).child(ai_button(this, s, k, false, cx)))
                .children(ai_note(this, s, k, cx))
                .into_any_element()
        }
        Verdict::Unsure => {
            let line = unsure_line(card, s.crash);
            let changed: Vec<ChangeEntry> = card.changes.entries.clone();
            // Only with a start that worked to go back to: "the two weeks
            // before" can be hundreds of changes that had nothing to do with it.
            let undo = s.latest && card.changes.since.is_some() && changed.iter().any(|e| undoable(e, s));
            let blocked = s.blocked;
            let mut row = h_flex().gap_3().flex_wrap().items_center().child(ai_button(this, s, k, !s.needs.missing, cx));
            if !changed.is_empty() {
                if let Some(open) = s.history.clone() {
                    row = row.child(
                        Button::new("crash-card-see-changed")
                            .outline()
                            .icon(IconName::RotateCcwClock)
                            .label("See what changed")
                            .on_click(move |_, w, cx| open(w, cx)),
                    );
                }
            }
            // Said before the click: the changes History can't undo stay.
            let stuck: Vec<String> = if undo { changed.iter().filter(|e| !undoable(e, s)).map(|e| mod_name(s, &e.file_name, &e.name, cx)).collect() } else { Vec::new() };
            if undo {
                let entries: Vec<ChangeEntry> = changed.iter().filter(|e| undoable(e, s)).cloned().collect();
                let root = s.root.to_path_buf();
                let server = card.server;
                row = row.child(
                    Button::new("crash-card-undo-changes")
                        .outline()
                        .icon(IconName::Undo2)
                        .label("Undo those changes")
                        .tooltip("Puts back the older copies History kept, turns added mods off and switched mods back, as one History entry you can undo.")
                        .disabled(blocked)
                        .on_click(cx.listener(move |this, _, window, cx| undo_changes(this, root.clone(), server, entries.clone(), window, cx))),
                );
            }
            v_flex()
                .gap_4()
                .child(div().text_xl().font_semibold().whitespace_normal().child(card.headline.clone().unwrap_or_else(|| "Hopper can't tell which mod this was.".into())))
                .child(div().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(line))
                .children(needs)
                .child(row)
                // The greyed Undo, explained without a hover.
                .when(undo && blocked, |d| {
                    let why = if card.server { "Stop the server to undo those changes." } else { "Close the game to undo those changes." };
                    d.child(widgets::caption(why, cx).whitespace_normal())
                })
                .when(!stuck.is_empty(), |d| {
                    d.child(widgets::caption(format!("Undo can't change {}: History no longer keeps the older copy.", and_list(&stuck)), cx).whitespace_normal())
                })
                .children(ai_note(this, s, k, cx))
                .into_any_element()
        }
    }
}

/// Under the answer: the steps the rules give for the mod it names (update
/// it, a version for this loader...), a stuck start's quiet time, and what
/// the crash itself advises.
fn notes<V: CardHost>(this: &V, card: &Card, s: &Shown, cx: &App) -> Option<AnyElement> {
    let theme = cx.theme();
    let mut parts: Vec<AnyElement> = Vec::new();
    if s.crash.stuck {
        let what = if card.server { "server" } else { "game" };
        parts.push(div().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(hopper::crashdetect::stuck_line(&s.crash.headline, what)).into_any_element());
    }
    let one = match &card.verdict {
        Verdict::Sure { suspect } => Some(suspect),
        Verdict::Narrowed { candidates, .. } if candidates.len() == 1 => candidates.first(),
        _ => None,
    };
    if let Some(c) = one
        && let Some(sus) = s.crash.suspects.iter().find(|x| x.file_name == c.m.file_name)
    {
        let project = (s.info)(&c.m.file_name, cx).project;
        let store = this.card_store();
        let newer = s.updates_root.as_ref().and_then(|r| {
            let list = store.read(cx).updates(r)?.ready()?;
            (project != 0).then(|| list.iter().any(|u| u.project_id == project))
        });
        let steps = hopper::crashdetect::steps_shown(sus, &s.root.join("mods"), newer);
        // Turning it off is the card's own button: not a step again.
        // The answer's own buttons already turn it off ("Or turn off X and
        // start again" too).
        let steps: Vec<String> = steps
            .into_iter()
            .filter(|t| {
                let t = t.to_lowercase();
                let t = t.strip_prefix("or ").unwrap_or(&t);
                !t.starts_with("turn off") && !t.starts_with("remove ") && !(s.needs.met.contains(&c.m.file_name) && t.starts_with("add what "))
            })
            .collect();
        if !steps.is_empty() {
            parts.push(
                v_flex()
                    .gap_0p5()
                    .child(div().text_xs().font_semibold().text_color(theme.muted_foreground).child("What else can fix it"))
                    .children(steps.into_iter().enumerate().map(|(i, t)| {
                        h_flex()
                            .gap_1p5()
                            .items_start()
                            .text_sm()
                            .child(div().flex_none().w(rems(1.)).text_color(theme.muted_foreground).child(format!("{}.", i + 1)))
                            .child(div().flex_1().min_w_0().whitespace_normal().child(t))
                    }))
                    .into_any_element(),
            );
        }
    }
    // The crash's own advice (memory, Java): the Unsure line says it already.
    if !matches!(card.verdict, Verdict::Unsure)
        && let Some(n) = crate::crash_view::note(s.crash).filter(|_| !s.crash.advice.is_empty() || s.crash.kind != hopper::crashdetect::CrashKind::Mods && s.crash.kind != hopper::crashdetect::CrashKind::Unknown)
    {
        parts.push(widgets::caption(n, cx).whitespace_normal().into_any_element());
    }
    (!parts.is_empty()).then(|| v_flex().gap_2().children(parts).into_any_element())
}

/// The chip line beside "We're sure", from the evidence that made it sure.
fn sure_line(card: &Card) -> Option<String> {
    use hopper::crashdetect::Check;
    let yes = |c: Check| card.evidence.iter().any(|e| e.check == c && e.yes);
    (yes(Check::FirstToFail) && yes(Check::NamesOne)).then(|| "Its own error came first and names only this mod.".to_string())
}

/// Under "It stopped in one of these N mods.": a pair says why, else plain.
fn narrowed_line(card: &Card, candidates: &[Candidate], s: &Shown, cx: &App) -> String {
    let pair = candidates.iter().find(|c| c.pair_of.is_some());
    match pair {
        Some(p) => {
            let other = candidates.iter().find(|c| Some(&c.m.file_name) == p.pair_of.as_ref());
            match other {
                Some(o) => format!("{} doesn't fit {}. Changing either one can fix it.", name_of(s, o, cx), name_of(s, p, cx)),
                None => "The log points at them but doesn't say which one. Hopper won't guess.".to_string(),
            }
        }
        None if card.changes.entries.iter().any(|e| e.involved) => "The log points at them but doesn't say which one. The one marked changed was changed since the game last worked.".to_string(),
        None => "The log points at them but doesn't say which one. Hopper won't guess.".to_string(),
    }
}

/// Under "Hopper can't tell which mod this was.".
fn unsure_line(card: &Card, c: &Crash) -> String {
    if let Some(n) = crate::crash_view::note(c).filter(|_| c.kind != hopper::crashdetect::CrashKind::Mods && c.kind != hopper::crashdetect::CrashKind::Unknown) {
        return n;
    }
    let what = if card.server { "server" } else { "game" };
    if card.headline.is_some() {
        return format!("The {what} can't start without what's listed here. Installing it fixes this.");
    }
    let n = card.changes.entries.len();
    match (card.changes.since, n) {
        (Some(_), 0) => format!("The log doesn't point at a mod, and no mods changed since the {what} last worked."),
        (Some(_), 1) => format!("The log doesn't point at a mod, so Hopper won't guess. 1 mod changed since the {what} last worked: it may be the cause."),
        (Some(_), n) => format!("The log doesn't point at a mod, so Hopper won't guess. {n} mods changed since the {what} last worked: the cause is most likely among them."),
        (None, 0) => "The log doesn't point at a mod, so Hopper won't guess.".to_string(),
        (None, n) => format!("The log doesn't point at a mod, so Hopper won't guess. {n} mods changed in the two weeks before."),
    }
}

/// History still has the older copy at `backup` (on a Hopper Server, the
/// panel only says whether it kept one).
fn kept(backup: &Path, remote: bool) -> bool {
    remote || hopper::backups::exists(backup)
}

/// A change "Undo those changes" can undo.
fn undoable(e: &ChangeEntry, s: &Shown) -> bool {
    match e.kind {
        ChangeKind::Updated | ChangeKind::RolledBack | ChangeKind::Removed => e.backup.as_ref().is_some_and(|b| kept(b, hopper::hopperd::is_remote_root(s.root))),
        ChangeKind::Added | ChangeKind::TurnedOn | ChangeKind::TurnedOff => true,
    }
}

fn as_changed(e: &ChangeEntry) -> Option<Changed> {
    Some(Changed { file_name: e.file_name.clone(), name: e.name.clone(), from: e.from.clone(), to: e.to.clone(), when: e.when, backup: e.backup.clone()? })
}

/// "Undo those changes": older copies back, added mods off, switched mods
/// back, as one History row; the toast names what couldn't be undone.
fn undo_changes<V: CardHost>(_this: &mut V, root: PathBuf, server: bool, entries: Vec<ChangeEntry>, window: &mut Window, cx: &mut Context<V>) {
    let handle = window.window_handle();
    cx.spawn(async move |view: WeakEntity<V>, cx: &mut AsyncApp| {
        let done = cx.background_spawn(async move { crate::server_crash::undo(&root, server, &entries) }).await;
        view.update(cx, |this, cx| {
            this.card_files_changed(cx);
            let note = match done {
                Ok(done) => {
                    let mut text = match done.done.len() {
                        0 => "Nothing was undone.".to_string(),
                        1 => "Undid 1 change. Start again to check; History can undo this.".to_string(),
                        n => format!("Undid {n} changes. Start again to check; History can undo this."),
                    };
                    for l in &done.left {
                        text.push_str(&format!(" {}: {}", l.name, l.why));
                    }
                    if done.left.is_empty() { Notification::success(text) } else { Notification::warning(text) }
                }
                Err(e) => Notification::warning(format!("{e:#}")),
            };
            let _ = handle.update(cx, |_, window, cx| window.push_notification(note.id::<CardHostToast>(), cx));
            cx.notify();
        })
        .ok();
    })
    .detach();
}

/// "A", "A and B", "A, B and C".
fn and_list(v: &[String]) -> String {
    match v {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A mod the card names that isn't on any more, in a few words: "Removed
/// since 18 Dec" (gone from the folder since the crash), else "Off".
/// It still counts; the card only stops offering to turn it off.
pub fn not_on_word(m: &hopper::crashdetect::ModRef) -> String {
    match (m.now, m.gone_since) {
        (hopper::crashdetect::ModNow::Gone, Some(t)) => format!("Removed on {}", hopper::time::day_month(t)),
        (hopper::crashdetect::ModNow::Gone, None) => "Removed".to_string(),
        _ => "Off".to_string(),
    }
}

/// [`not_on_word`] with its date, for the sentence beside it.
pub fn not_on_line(m: &hopper::crashdetect::ModRef, name: &str) -> String {
    match (m.now, m.gone_since) {
        (hopper::crashdetect::ModNow::Gone, Some(t)) => format!("{name} was removed on {}", hopper::time::day_month(t)),
        (hopper::crashdetect::ModNow::Gone, None) => format!("{name} was removed since the crash"),
        _ => format!("{name} is off"),
    }
}

/// The files "Turn off X and its add-ons" turns off: those on now.
fn off_files(s: &Shown, c: &Candidate, cx: &App) -> Vec<String> {
    // Its add-ons and the mods that need it go with it, not on their own.
    if !(s.info)(&c.m.file_name, cx).on {
        return Vec::new();
    }
    std::iter::once(&c.m.file_name)
        .chain(c.add_ons.iter().map(|a| &a.file_name))
        .chain(c.needed_by.iter().map(|a| &a.file_name))
        .filter(|f| (s.info)(f, cx).on)
        .cloned()
        .collect()
}

/// A candidate's change as History's undo takes it, while History still
/// has the older copy (an update or a removal).
fn rollback_of(c: &Candidate, root: &Path) -> Option<Changed> {
    let e = c.changed.as_ref()?;
    matches!(e.kind, ChangeKind::Updated | ChangeKind::Removed).then_some(())?;
    let remote = hopper::hopperd::is_remote_root(root);
    as_changed(e).filter(|ch| kept(&ch.backup, remote) || put_back_done(ch).is_some())
}

/// Already put back: the older copy left History for the mods folder.
fn put_back_done(ch: &Changed) -> Option<()> {
    let name = ch.backup.file_name()?;
    let root = ch.backup.ancestors().find(|p| p.file_name().is_some_and(|n| n == hopper::sync::BACKUP_DIR))?.parent()?;
    (!hopper::backups::exists(&ch.backup) && root.join("mods").join(name).exists()).then_some(())
}

/// A turn-off button that acts at once, with one undo toast.
/// "Turn off X"; once X is off, a quiet "X is off" in its place.
/// A candidate's Turn off: its label, files and the toast's words.
fn going(s: &Shown, c: &Candidate, cx: &App) -> (String, Vec<String>, String) {
    let name = name_of(s, c, cx);
    let files = off_files(s, c, cx);
    let add_ons = c.add_ons.iter().filter(|a| files.contains(&a.file_name)).count();
    let needed = c.needed_by.iter().filter(|a| files.contains(&a.file_name)).count();
    let others: Vec<String> = c.add_ons.iter().chain(&c.needed_by).filter(|a| files.contains(&a.file_name)).map(|a| mod_name(s, &a.file_name, &a.name, cx)).collect();
    (turn_off_label(&name, add_ons, needed), files, turned_off_text(&name, &others))
}

fn turn_off_button<V: CardHost>(id: impl Into<ElementId>, (label, files, toast): (String, Vec<String>, String), m: &hopper::crashdetect::ModRef, name: String, main: bool, blocked: bool, cx: &mut Context<V>) -> AnyElement {
    let id = id.into();
    if files.is_empty() {
        return widgets::done_mark(id, not_on_line(m, &name), false, cx).into_any_element();
    }
    Button::new(id)
        .when(main, |b| b.primary())
        .when(!main, |b| b.outline())
        .icon(IconName::PowerOff)
        .label(label)
        .disabled(blocked)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.card_switch(files.clone(), false, Some(toast.clone()), window, cx);
        }))
        .into_any_element()
}

fn rollback_button<V: CardHost>(id: impl Into<ElementId>, ch: Changed, main: bool, blocked: bool, cx: &mut Context<V>) -> AnyElement {
    if put_back_done(&ch).is_some() {
        let from = if ch.from.is_empty() { "The older version".to_string() } else { ch.from.clone() };
        return widgets::done_mark("crash-card-back", format!("{from} is back"), false, cx).into_any_element();
    }
    let label = if ch.from.is_empty() { format!("Roll back {}", ch.name) } else { format!("Roll back {} to {}", ch.name, ch.from) };
    Button::new(id)
        .when(main, |b| b.primary())
        .when(!main, |b| b.outline())
        .icon(IconName::Undo2)
        .label(label)
        .tooltip("Swaps in the copy History kept. The newer one goes to History, so you can undo this there.")
        .disabled(blocked)
        .on_click(cx.listener(move |this, _, window, cx| this.card_put_back(vec![ch.clone()], window, cx)))
        .into_any_element()
}

/// The mod is the fix, not the fault: turn it (and what it needs) back on.
fn turn_on_button<V: CardHost>(s: &Shown, c: &Candidate, name: &str, cx: &mut Context<V>) -> AnyElement {
    let files: Vec<String> = c.turn_on.iter().filter(|f| !(s.info)(f, cx).on).cloned().collect();
    if files.is_empty() {
        return h_flex()
            .gap_3()
            .child(widgets::done_mark("crash-card-on-done", format!("{name} is on"), false, cx))
            .child(widgets::caption("Play to try again.", cx))
            .into_any_element();
    }
    let label = match c.turn_on.len() - 1 {
        0 => format!("Turn {name} back on"),
        1 => format!("Turn {name} and the mod it needs back on"),
        n => format!("Turn {name} and the {n} mods it needs back on"),
    };
    let toast = format!("{name} is back on.");
    h_flex()
        .child(
            Button::new("crash-card-on")
                .primary()
                .icon(IconName::Undo2)
                .label(label)
                .disabled(s.blocked)
                .on_click(cx.listener(move |this, _, window, cx| this.card_switch(files.clone(), true, Some(toast.clone()), window, cx))),
        )
        .into_any_element()
}

/// Sure: one filled "Turn off X and its add-ons", then "Check for an
/// update" (or the rollback when its update came since the last good start).
fn sure_buttons<V: CardHost>(this: &mut V, card: &Card, s: &Shown, c: &Candidate, cx: &mut Context<V>) -> AnyElement {
    let name = name_of(s, c, cx);
    if !c.turn_on.is_empty() {
        return turn_on_button(s, c, &name, cx);
    }
    let files = off_files(s, c, cx);
    let theme = cx.theme().clone();
    // Off or removed already (here or by hand): say so instead of a dead button.
    if files.is_empty() {
        return h_flex()
            .gap_3()
            .flex_wrap()
            .child(widgets::done_mark("crash-card-off-done", not_on_line(&c.m, &name), false, cx))
            .children(remove_button(this, s, "crash-card-remove", &c.m.file_name, cx))
            .child(widgets::caption(if card.server { "Start the server to try again." } else { "Play to try again." }, cx))
            .into_any_element();
    }
    let mut row = h_flex().gap_3().flex_wrap().items_center();
    let rollback = rollback_of(c, s.root);
    let main = !s.needs.missing;
    row = row.child(turn_off_button("crash-card-off", going(s, c, cx), &c.m, name.clone(), main, s.blocked, cx));
    match rollback {
        Some(ch) => row = row.child(rollback_button("crash-card-rollback", ch, false, s.blocked, cx)),
        None => {
            if let Some(el) = update_button(this, s, c, &name, cx) {
                row = row.child(el);
            }
        }
    }
    row = row.children(remove_button(this, s, "crash-card-remove", &c.m.file_name, cx));
    let said = update_said(this, s, c, &name, cx).map(|t| div().text_sm().text_color(theme.muted_foreground).child(t));
    v_flex().gap_2().child(row).children(said).into_any_element()
}

/// What the last "Check for an update" found for `c`.
fn found<V: CardHost>(this: &V, s: &Shown, c: &Candidate, name: &str, cx: &App) -> Option<Found> {
    let root = s.updates_root.as_ref()?;
    (this.card_state().update_asked.as_deref() == Some(c.m.file_name.as_str())).then_some(())?;
    let store = this.card_store();
    let store = store.read(cx);
    let state = store.updates(root);
    let project = (s.info)(&c.m.file_name, cx).project;
    Some(if state.is_some_and(|u| u.checking) {
        Found::Checking
    } else if let Some(e) = state.and_then(|u| u.error.clone()) {
        Found::Said(e)
    } else if project == 0 {
        Found::Said(format!("{name} didn't come from CurseForge or Modrinth, so Hopper can't look for a newer version."))
    } else {
        match state.and_then(|u| u.ready()).map(|l| l.iter().find(|u| u.project_id == project).cloned()) {
            Some(Some(u)) => Found::Update(u),
            Some(None) => Found::Said(format!("No newer version of {name} was found.")),
            None => Found::Checking,
        }
    })
}

fn update_said<V: CardHost>(this: &V, s: &Shown, c: &Candidate, name: &str, cx: &App) -> Option<String> {
    match found(this, s, c, name, cx)? {
        Found::Said(t) => Some(t),
        _ => None,
    }
}

/// "Remove from server" for a mod the crash says only works on a player's
/// PC, as Hopper Server's card offers it.
fn remove_button<V: CardHost>(this: &V, s: &Shown, id: impl Into<ElementId>, file: &str, cx: &mut Context<V>) -> Option<AnyElement> {
    let client_only = s.latest && s.crash.suspects.iter().any(|x| x.file_name == file && x.client_only);
    if !client_only || !this.card_can_remove(file, cx) {
        return None;
    }
    let file = file.to_string();
    Some(
        Button::new(id)
            .outline()
            .icon(IconName::Trash)
            .label("Remove from server")
            .tooltip("Moves it to History, so you can undo this there.")
            .disabled(s.blocked)
            .on_click(cx.listener(move |this, _, window, cx| this.card_remove(file.clone(), window, cx)))
            .into_any_element(),
    )
}

/// "Check for an update", then "Update X" when one is out.
fn update_button<V: CardHost>(this: &mut V, s: &Shown, c: &Candidate, name: &str, cx: &mut Context<V>) -> Option<AnyElement> {
    let root = s.updates_root.clone()?;
    let f = found(this, s, c, name, cx);
    Some(match f {
        Some(Found::Update(u)) => Button::new("crash-card-update")
            .outline()
            .icon(IconName::Download)
            .label(format!("Update {name}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.card_store().update(cx, |s, _| s.run_updates(&root, vec![u.clone()]));
                cx.notify();
            }))
            .into_any_element(),
        f => {
            let file = c.m.file_name.clone();
            Button::new("crash-card-check-update")
                .outline()
                .icon(IconName::RefreshCw)
                .label(if matches!(f, Some(Found::Checking)) { "Checking…" } else { "Check for an update" })
                .disabled(matches!(f, Some(Found::Checking)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.card_state_mut().update_asked = Some(file.clone());
                    this.card_store().update(cx, |s, _| s.check_updates(&root, true));
                    cx.notify();
                }))
                .into_any_element()
        }
    })
}

/// Narrowed: the act_on candidate's fix leads (undo its change), else Copy
/// for AI.
fn narrowed_buttons<V: CardHost>(this: &mut V, card: &Card, s: &Shown, k: &str, candidates: &[Candidate], act_on: Option<&str>, cx: &mut Context<V>) -> AnyElement {
    let lead = act_on.and_then(|f| candidates.iter().find(|c| c.m.file_name == f));
    let one = candidates.len() == 1;
    let mut row = h_flex().gap_3().flex_wrap().items_center();
    match lead {
        Some(c) => {
            let main: AnyElement = match rollback_of(c, s.root) {
                Some(ch) => rollback_button("crash-card-act", ch, !s.needs.missing, s.blocked, cx),
                None => {
                    let name = name_of(s, c, cx);
                    turn_off_button("crash-card-act", going(s, c, cx), &c.m, name, !s.needs.missing, s.blocked, cx)
                }
            };
            row = row.child(main).child(ai_button(this, s, k, false, cx));
            if one {
                row = row.children(remove_button(this, s, "crash-card-remove", &candidates[0].m.file_name, cx));
            }
        }
        None => {
            row = row.child(ai_button(this, s, k, !s.needs.missing, cx));
            // One candidate: its turn-off sits beside (the tiles carry their own).
            if one {
                let c = &candidates[0];
                let name = name_of(s, c, cx);
                row = row.child(turn_off_button("crash-card-off", going(s, c, cx), &c.m, name, false, s.blocked, cx));
                row = row.children(remove_button(this, s, "crash-card-remove", &c.m.file_name, cx));
            }
        }
    }
    let _ = card;
    v_flex().gap_2().child(row).children(ai_note(this, s, k, cx)).into_any_element()
}

/// A Narrowed card's mod: icon and name, "changed" when it changed since
/// the last good start, and its own Turn off.
fn candidate_tile<V: CardHost>(this: &mut V, s: &Shown, all: &[Candidate], c: &Candidate, i: usize, cx: &mut Context<V>) -> AnyElement {
    let theme = cx.theme().clone();
    let (label, files, toast) = going(s, c, cx);
    // Just "Turn off" when it goes alone; the whole label when mods go with it.
    let label = if files.len() > 1 { label } else { "Turn off".to_string() };
    let pair = c.pair_of.as_ref().and_then(|p| all.iter().find(|o| &o.m.file_name == p)).map(|o| format!("Doesn't fit {}", name_of(s, o, cx)));
    let note = pair.or_else(|| (!c.add_ons.is_empty()).then(|| if c.add_ons.len() == 1 { "With its add-on".to_string() } else { format!("With its {} add-ons", c.add_ons.len()) }));
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_3()
        .p_3()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.warning.opacity(widgets::alpha::LINE))
        .bg(theme.warning.opacity(0.04))
        .child(
            v_flex()
                .gap_1()
                .min_w_0()
                .child(link(s, &c.m.file_name, &c.m.name, &format!("tile{i}"), cx).text_sm().font_semibold())
                .child(
                    h_flex()
                        .gap_1p5()
                        .min_w_0()
                        .when(c.changed.is_some(), |d| d.child(widgets::chip(theme.warning).child("changed")))
                        .children(note.map(|n| widgets::caption(n, cx).text_xs().min_w_0())),
                ),
        )
        .child(div().flex_1())
        // Already off: a quiet mark, not a dead button.
        .child(h_flex().gap_2().flex_wrap().child(if files.is_empty() {
            widgets::done_mark(SharedString::from(format!("crash-card-tile-is-off:{i}")), not_on_word(&c.m), false, cx).into_any_element()
        } else {
            Button::new(SharedString::from(format!("crash-card-tile-off:{i}")))
                .small()
                .outline()
                .icon(IconName::PowerOff)
                .label(label)
                .disabled(s.blocked)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.card_switch(files.clone(), false, Some(toast.clone()), window, cx);
                }))
                .into_any_element()
        }).children(remove_button(this, s, SharedString::from(format!("crash-card-tile-remove:{i}")), &c.m.file_name, cx)))
        .into_any_element()
}

/// "Copy for AI": uploads the report and the log to mclo.gs (names hidden
/// unless Share's tick box keeps them), copies a short prompt with the
/// links. `main`: the answer's filled button; else a quiet one in the head.
fn ai_button<V: CardHost>(this: &mut V, s: &Shown, k: &str, main: bool, cx: &mut Context<V>) -> AnyElement {
    let state = this.card_state().ai.get(k).cloned();
    let (root, crash) = (s.root.to_path_buf(), s.crash.clone());
    let k2 = k.to_string();
    let label = match state {
        Some(Ai::Uploading) => "Uploading…",
        Some(Ai::Copied) => "Copied",
        _ => "Copy for AI",
    };
    Button::new(if main { "crash-card-ai-main" } else { "crash-card-ai" })
        .when(main, |b| b.primary())
        .when(!main, |b| b.outline().small())
        .icon(if matches!(state, Some(Ai::Copied)) { IconName::Check } else { IconName::Copy })
        .label(label)
        .loading(matches!(state, Some(Ai::Uploading)))
        .tooltip("Uploads the crash report and the log to mclo.gs and copies a short question with the links, ready to paste into an AI chat.")
        .on_click(cx.listener(move |this, _, _, cx| copy_for_ai(this, root.clone(), crash.clone(), k2.clone(), cx)))
        .into_any_element()
}

/// The line under the main Copy for AI: what it uploads (until first used),
/// or why it failed.
fn ai_note<V: CardHost>(this: &V, s: &Shown, k: &str, cx: &App) -> Option<AnyElement> {
    let theme = cx.theme();
    if let Some(Ai::Failed(e)) = this.card_state().ai.get(k) {
        return Some(div().text_sm().text_color(theme.danger).whitespace_normal().child(e.clone()).into_any_element());
    }
    let store = this.card_store();
    if store.read(cx).notice_hidden(AI_USED) {
        return None;
    }
    let _ = s;
    Some(
        // Not a caption: those stay on one line, and this has to be read whole.
        div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child("Uploads the crash report and the log to mclo.gs, with your user folder and player name hidden, and copies a question with the links.")
            .into_any_element(),
    )
}

/// Copy for AI was used once on this PC (its explaining line goes).
const AI_USED: &str = "app|copy-for-ai|used";

fn copy_for_ai<V: CardHost>(this: &mut V, root: PathBuf, crash: Crash, k: String, cx: &mut Context<V>) {
    if matches!(this.card_state().ai.get(&k), Some(Ai::Uploading)) {
        return;
    }
    let keep = this.list().keep_names;
    let player = this.player(cx);
    let report_rel = crash.source.strip_prefix(&root).ok().map(|r| r.to_string_lossy().replace('\\', "/"));
    this.card_state_mut().ai.insert(k.clone(), Ai::Uploading);
    cx.notify();
    cx.spawn(async move |view: WeakEntity<V>, cx: &mut AsyncApp| {
        let got = cx
            .background_spawn(async move {
                let server = crash.server;
                // A Hopper Server's files are shared by it (names hidden there).
                if hopper::hopperd::is_remote_root(&root) {
                    let r = match &report_rel {
                        Some(rel) => Some(crash_list::share_file(&root, rel, keep, player.as_deref())?),
                        None => None,
                    };
                    let l = match &crash.log_file {
                        Some(rel) => crash_list::share_file(&root, rel, keep, player.as_deref()).ok(),
                        None => None,
                    };
                    return Ok::<_, anyhow::Error>(hopper::crashdetect::ai_prompt(server, r.as_deref(), l.as_deref()));
                }
                let files = hopper::crashdetect::ai_files(&root, &crash, keep, player.as_deref());
                anyhow::ensure!(files.report.is_some() || files.log.is_some(), "The crash report and the log are gone.");
                let r = files.report.as_deref().map(hopper::mclogs::upload).transpose()?;
                let l = files.log.as_deref().map(hopper::mclogs::upload).transpose()?;
                Ok(hopper::crashdetect::ai_prompt(server, r.as_deref(), l.as_deref()))
            })
            .await;
        let ok = got.is_ok();
        view.update(cx, |this, cx| {
            match got {
                Ok(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    this.card_state_mut().ai.insert(k.clone(), Ai::Copied);
                    this.card_store().update(cx, |s, cx| s.hide_notice(AI_USED, cx));
                }
                Err(e) => {
                    log::warn!("copy for AI: {e:#}");
                    this.card_state_mut().ai.insert(k.clone(), Ai::Failed(format!("Couldn't upload to mclo.gs. Check your internet connection and try again. ({e:#})")));
                }
            }
            cx.notify();
        })
        .ok();
        if ok {
            cx.background_executor().timer(COPIED_FOR).await;
            view.update(cx, |this, cx| {
                if matches!(this.card_state().ai.get(&k), Some(Ai::Copied)) {
                    this.card_state_mut().ai.remove(&k);
                    cx.notify();
                }
            })
            .ok();
        }
    })
    .detach();
}

/// "Show details" · "Share with someone who can help" · "Open report".
fn footer<V: CardHost>(this: &mut V, s: &Shown, cx: &mut Context<V>) -> AnyElement {
    let theme = cx.theme().clone();
    let open = this.card_state().details_open;
    let details = Button::new("crash-card-details")
        .ghost()
        .icon(if open { IconName::ChevronDown } else { IconName::ChevronRight })
        .label(if open { "Hide details" } else { "Show details" })
        .on_click(cx.listener(|this, _, _, cx| {
            let st = this.card_state_mut();
            st.details_open = !st.details_open;
            cx.notify();
        }));
    let share = s.rel.as_deref().map(|r| crash_list::share_menu_labeled(this, r, Some(&s.crash.headline), "Share with someone who can help", cx));
    let report = s.crash.source.clone();
    let has_report = report.is_file() || hopper::hopperd::is_remote_root(s.root);
    // In a narrow card the two on the right go under "Show details".
    h_flex()
        .flex_wrap()
        .gap_2()
        .pt_3()
        .border_t_1()
        .border_color(theme.border)
        .items_center()
        .child(div().flex_none().child(details))
        .child(h_flex().flex_none().ml_auto().gap_2().children(share).when(has_report, |d| {
            d.child(
                Button::new("crash-card-open-report")
                    .ghost()
                    .icon(IconName::FileText)
                    .label("Open report")
                    .on_click(move |_, _, _| crate::store::open_path(&report)),
            )
        }))
        .into_any_element()
}

/// A details section: "1 · WHY HOPPER IS SURE" and its body.
fn section(n: usize, title: &str, body: impl IntoElement, cx: &App) -> AnyElement {
    v_flex()
        .gap_2()
        .child(div().text_xs().font_semibold().text_color(cx.theme().muted_foreground).child(format!("{n} · {}", title.to_uppercase())))
        .child(body)
        .into_any_element()
}

/// The five details (board E).
fn details<V: CardHost>(this: &mut V, card: &Card, s: &Shown, cx: &mut Context<V>) -> AnyElement {
    let theme = cx.theme().clone();
    let mut parts: Vec<AnyElement> = Vec::new();
    let mut n = 0;
    let mut next = || {
        n += 1;
        n
    };
    // 1 Why Hopper is sure / isn't.
    if !card.evidence.is_empty() {
        let sure = matches!(card.verdict, Verdict::Sure { .. });
        let rows = card.evidence.iter().enumerate().map(|(i, e)| {
            let (mark, color) = if e.yes { (IconName::Check, theme.success) } else { (IconName::X, theme.danger) };
            h_flex()
                .gap_3()
                .items_start()
                .py_2p5()
                .when(i > 0, |d| d.border_t_1().border_color(theme.border))
                .child(
                    div()
                        .flex_none()
                        .mt(px(1.))
                        .size(rems(1.25))
                        .rounded_full()
                        .bg(color.opacity(widgets::alpha::TINT * 2.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(mark).size(rems(0.75)).text_color(crate::theme::chip_ink(color))),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_semibold().child(e.title.clone()))
                        .child(div().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(e.text.clone())),
                )
        });
        let box_ = v_flex().px_4().py_1().rounded(theme.radius_lg).bg(theme.secondary).children(rows);
        parts.push(section(next(), if sure || card.memory { "Why Hopper is sure" } else { "Why Hopper isn't sure" }, box_, cx));
    }
    // 2 What it took down.
    let k = &card.knock_ons;
    if !k.failed.is_empty() || !k.nearby.is_empty() {
        let total = k.failed.len() + k.nearby.len();
        let group = |title: String, mods: &[hopper::crashdetect::ModRef], tag: &str, cx: &App| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .p_3()
                .rounded(theme.radius_lg)
                .bg(theme.secondary)
                .child(div().text_sm().font_semibold().child(title))
                .child(h_flex().flex_wrap().gap_1p5().children(mods.iter().enumerate().map(|(i, m)| {
                    div()
                        .max_w_full()
                        .px_2()
                        .py_0p5()
                        .rounded(crate::theme::radius_sm())
                        .bg(theme.background)
                        .text_xs()
                        .child(link(s, &m.file_name, &m.name, &format!("{tag}{i}"), cx))
                })))
        };
        let by = k.because_of.as_ref().map(|m| mod_name(s, &m.file_name, &m.name, cx));
        let mut row = h_flex().gap_3().items_start();
        if !k.failed.is_empty() {
            let t = match &by {
                Some(b) => format!("Failed because {b} failed ({})", k.failed.len()),
                None => format!("Failed because another mod failed ({})", k.failed.len()),
            };
            row = row.child(group(t, &k.failed, "failed", cx));
        }
        if !k.nearby.is_empty() {
            row = row.child(group(format!("Were only running nearby ({})", k.nearby.len()), &k.nearby, "near", cx));
        }
        let title = if total == 1 { "What it took down (1 mod, leave it on)".to_string() } else { format!("What it took down ({total} mods, leave them on)") };
        parts.push(section(next(), &title, row, cx));
    }
    // 3 Since it last worked: a vertical list, oldest first.
    {
        let what = if card.server { "server" } else { "game" };
        let mut rows: Vec<AnyElement> = Vec::new();
        let row = |when: String, mark: AnyElement, text: AnyElement, tag: Option<AnyElement>, first: bool| {
            h_flex()
                .gap_3()
                .items_center()
                .py_2()
                .when(!first, |d| d.border_t_1().border_color(theme.border))
                .child(widgets::caption(when, cx).text_xs().w(rems(7.5)).flex_none())
                .child(div().flex_none().w(rems(1.25)).child(mark))
                .child(div().flex_1().min_w_0().text_sm().child(text))
                .children(tag)
                .into_any_element()
        };
        let dot = |icon: IconName, color: Hsla| {
            div()
                .size(rems(1.25))
                .rounded(crate::theme::radius_sm())
                .bg(color.opacity(widgets::alpha::TINT * 2.))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(rems(0.75)).text_color(crate::theme::chip_ink(color)))
                .into_any_element()
        };
        match card.changes.since {
            Some(t) => rows.push(row(hopper::time::exact(t), dot(IconName::Check, theme.success), div().child(format!("Last start that worked")).into_any_element(), None, true)),
            None => rows.push(row(
                String::new(),
                dot(IconName::Info, theme.muted_foreground),
                div().text_color(theme.muted_foreground).child(format!("Hopper hasn't seen this {what} start fine. These are the two weeks before.")).into_any_element(),
                None,
                true,
            )),
        }
        // A big pack changes a lot in two weeks: the changes the crash
        // involves and the latest few show; the rest are in History.
        let all = &card.changes.entries;
        let shown = |i: usize| all[i].involved || i + CHANGES_SHOWN >= all.len();
        let hidden = (0..all.len()).filter(|&i| !shown(i)).count();
        if hidden > 0 {
            let more = if hidden == 1 { "1 earlier change".to_string() } else { format!("{hidden} earlier changes") };
            rows.push(row(String::new(), dot(IconName::Ellipsis, theme.muted_foreground), div().text_color(theme.muted_foreground).child(format!("{more}. History has them all.")).into_any_element(), None, false));
        }
        for (i, e) in all.iter().enumerate().filter(|&(i, _)| shown(i)) {
            let verb = match e.kind {
                ChangeKind::Added => "added".to_string(),
                ChangeKind::Updated if !e.from.is_empty() && !e.to.is_empty() => format!("updated ({} → {})", e.from, e.to),
                ChangeKind::Updated => "updated".to_string(),
                ChangeKind::RolledBack if !e.from.is_empty() && !e.to.is_empty() => format!("rolled back ({} → {})", e.from, e.to),
                ChangeKind::RolledBack => "rolled back".to_string(),
                ChangeKind::Removed => "removed".to_string(),
                ChangeKind::TurnedOn => "turned on".to_string(),
                ChangeKind::TurnedOff => "turned off".to_string(),
            };
            let text = h_flex()
                .gap_1p5()
                .min_w_0()
                .child(link(s, &e.file_name, &e.name, &format!("change{i}"), cx).min_w_0().flex_shrink_1())
                .child(div().flex_none().text_color(theme.muted_foreground).child(verb))
                .into_any_element();
            let mark = match e.kind {
                ChangeKind::Added | ChangeKind::TurnedOn => dot(IconName::Plus, theme.primary),
                ChangeKind::Removed | ChangeKind::TurnedOff => dot(IconName::Minus, theme.muted_foreground),
                _ => dot(IconName::ArrowUp, theme.info),
            };
            let tag = e.involved.then(|| widgets::chip(theme.warning).child("involved").into_any_element());
            rows.push(row(hopper::time::exact(e.when), mark, text, tag, false));
        }
        rows.push(row(hopper::time::exact(s.crash.when), dot(IconName::X, theme.danger), div().child("This crash").into_any_element(), None, false));
        let body = v_flex().gap_2().child(v_flex().px_4().py_1().rounded(theme.radius_lg).bg(theme.secondary).children(rows)).when_some(s.history.clone(), |d, open| {
            d.child(h_flex().child(Button::new("crash-card-history").link().small().label("Open History").on_click(move |_, w, cx| open(w, cx))))
        });
        parts.push(section(next(), "Since it last worked", body, cx));
    }
    // 4 The error, from the log.
    if let Some(x) = card.excerpt.as_ref().filter(|x| !x.lines.is_empty()) {
        let mono = theme.mono_font_family.clone();
        let width = x.lines.iter().map(|l| l.number.to_string().len()).max().unwrap_or(1);
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last = 0usize;
        for l in &x.lines {
            if last != 0 && l.number > last + 1 {
                rows.push(div().px_3().text_color(theme.muted_foreground).child("…").into_any_element());
            }
            last = l.number;
            let bg = if l.first_error { Some(theme.danger.opacity(0.16)) } else if l.names_mod { Some(theme.danger.opacity(0.07)) } else { None };
            rows.push(
                h_flex()
                    .px_3()
                    .gap_3()
                    .items_start()
                    .when_some(bg, |d, c| d.bg(c))
                    // At least as wide as the widest number, and never narrower than its own.
                    .child(div().flex_none().min_w(rems(0.6 * width as f32)).whitespace_nowrap().text_right().text_color(theme.muted_foreground).child(l.number.to_string()))
                    .child(div().flex_1().min_w_0().whitespace_normal().when(l.first_error || l.names_mod, |d| d.text_color(theme.foreground)).child(l.text.clone()))
                    .into_any_element(),
            );
        }
        let first = x.lines.iter().find(|l| l.first_error).or_else(|| x.lines.first()).map_or(1, |l| l.number);
        let rel = x.file.clone();
        let file = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        let can = this.card_can_open_log(&rel);
        let note = h_flex()
            .gap_2()
            .flex_wrap()
            .child(widgets::caption("Highlighted: the first error, and the line that names the mod.", cx).text_xs())
            .when(can, |d| {
                d.child(
                    Button::new("crash-card-log-at")
                        .link()
                        .xsmall()
                        .label(format!("Open {file} at this line"))
                        .on_click(cx.listener(move |this, _, _, cx| this.card_open_log(&rel, first, cx))),
                )
            })
            .when(!can, |d| d.child(widgets::caption(format!("From {file}."), cx).text_xs()));
        let body = v_flex()
            .gap_2()
            .child(
                v_flex()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .bg(theme.secondary)
                    .font_family(mono)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(rows),
            )
            .child(note);
        parts.push(section(next(), "The error, from the log", body, cx));
    }
    // 5 Files.
    {
        let mut rows: Vec<AnyElement> = Vec::new();
        let remote = hopper::hopperd::is_remote_root(s.root);
        if card.report.extension().is_some_and(|e| e == "txt") {
            rows.push(file_row("report", "Crash report", card.report.clone(), remote, cx));
        }
        if let Some(l) = &card.log_file {
            rows.push(file_row("log", if card.server { "Server log" } else { "Game log" }, s.root.join(l), remote, cx));
        }
        if !rows.is_empty() {
            parts.push(section(next(), "Files", v_flex().gap_2().children(rows), cx));
        }
    }
    v_flex().gap_6().pt_2().children(parts).into_any_element()
}

/// A file row: its label, its path (cut with an ellipsis), [Open | Path]
/// and "Show in folder".
fn file_row(id: &str, label: &str, path: PathBuf, remote: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let shown = path.to_string_lossy().replace('/', "\\");
    let (p1, p2, p3) = (path.clone(), shown.clone(), path.clone());
    let split = h_flex()
        .flex_none()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .child(
            Button::new(SharedString::from(format!("crash-file-open:{id}")))
                .ghost()
                .small()
                .icon(IconName::ExternalLink)
                .label("Open")
                .rounded_none()
                .on_click(move |_, _, _| crate::store::open_path(&p1)),
        )
        .child(div().w(px(1.)).h_full().bg(theme.border))
        .child(
            Button::new(SharedString::from(format!("crash-file-copy:{id}")))
                .ghost()
                .small()
                .icon(IconName::Copy)
                .label("Path")
                .rounded_none()
                .tooltip("Copy the path")
                .on_click(move |_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(p2.clone()));
                    window.push_notification(Notification::success("Path copied.").id::<CardHostToast>().autohide(true), cx);
                }),
        );
    h_flex()
        .gap_3()
        .items_center()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        .bg(theme.secondary)
        .child(div().flex_none().w(rems(7.)).text_sm().font_semibold().child(label.to_string()))
        .child(div().flex_1().min_w_0().truncate().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(shown))
        .child(split)
        .when(!remote, |d| {
            d.child(
                Button::new(SharedString::from(format!("crash-file-folder:{id}")))
                    .outline()
                    .small()
                    .icon(IconName::FolderOpen)
                    .label("Show in folder")
                    .on_click(move |_, _, _| crate::store::reveal_path(&p3)),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Stage, bar_label, pick_name, thousands, turn_off_label, turned_off_text};

    #[test]
    fn a_crash_after_the_start_is_not_called_a_start() {
        assert_eq!(bar_label(Stage::World, true), "While running:");
        assert_eq!(bar_label(Stage::World, false), "While playing:");
        assert_eq!(bar_label(Stage::Mods, true), "Starting the server:");
        assert_eq!(bar_label(Stage::Menu, false), "Starting the game:");
    }

    #[test]
    fn a_removed_mod_keeps_its_name() {
        let file = "fancyhud-1.0.jar";
        assert_eq!(pick_name(Some("fancyhud-1.0".into()), file, "Fancy HUD"), "Fancy HUD");
        assert_eq!(pick_name(Some("Fancy HUD Reborn".into()), file, "Fancy HUD"), "Fancy HUD Reborn");
        assert_eq!(pick_name(None, "fancyhud-1.0.jar.disabled", ""), "fancyhud-1.0");
    }

    #[test]
    fn counts_read_with_commas() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(1136), "1,136");
        assert_eq!(thousands(1_000_000), "1,000,000");
    }

    #[test]
    fn turn_off_names_the_add_ons() {
        assert_eq!(turn_off_label("Hephaestus", 0, 0), "Turn off Hephaestus");
        assert_eq!(turn_off_label("Hephaestus", 1, 0), "Turn off Hephaestus and its add-on");
        assert_eq!(turn_off_label("Hephaestus", 2, 0), "Turn off Hephaestus and its 2 add-ons");
        assert_eq!(turn_off_label("Polymorph+", 0, 2), "Turn off Polymorph+ and the 2 mods that need it");
        assert_eq!(turn_off_label("Polymorph+", 0, 1), "Turn off Polymorph+ and the mod that needs it");
        let two = ["Ars Polymorphia".to_string(), "Polymorphic Occultism".to_string()];
        assert_eq!(turned_off_text("Polymorph+", &two), "Turned off Polymorph+, Ars Polymorphia and Polymorphic Occultism.");
        assert_eq!(turned_off_text("A", &[]), "Turned off A.");
        let five: Vec<String> = ["B", "C", "D", "E", "F"].iter().map(|s| s.to_string()).collect();
        assert_eq!(turned_off_text("A", &five), "Turned off A, B, C and 3 more.");
    }
}
