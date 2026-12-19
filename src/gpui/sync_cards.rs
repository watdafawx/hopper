//! The friend-sync screens that sit in the group chip's popover and in dialogs
//! (design/sync-rewrite-ui.md): the "Needs you" cards, the rows of "This PC
//! differs", and the "while you were away" note.
//!
//! Everything here draws data the core already worded
//! (`hopper::synccore::cards`) and calls back through an [`Env`], so the same
//! views run on the real engine and in the preview states without a friend.

use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::syncchip::who_has;
use hopper::synccore::cards::{Btn, Card, CardMod, DriftRow, MOD, What, what_between};
use hopper::synccore::sent::{Sent, say_coming, say_sent};
use hopper::synccore::{Answer, Key, Step, Value};
use std::path::PathBuf;
use std::rc::Rc;

/// A mod as the screen shows it.
#[derive(Clone, Debug, Default)]
pub struct ModInfo {
    pub name: String,
    pub icon: Option<PathBuf>,
    /// 0: no page to open.
    pub project: u64,
    /// The mod's name and icon are being looked up: a placeholder shows
    /// where they will be.
    pub pending: bool,
    /// Why the name is only a guess ("name not found yet"), for the line
    /// under the row.
    pub note: Option<String>,
}

/// What the views need from the app: who a mod is, and what the buttons do.
#[derive(Clone)]
pub struct Env {
    /// The mod of a jar's file name (a name from the file when it's unknown).
    pub info: Rc<dyn Fn(&str, &App) -> ModInfo>,
    /// The mod of a key's text ("cf:<project>"): this PC's list, History, then
    /// what CurseForge or Modrinth said ([`hopper::modnames`]). A row or card
    /// has its file's mod from `info` and falls back to this one.
    pub by_key: Rc<dyn Fn(&str, &App) -> ModInfo>,
    /// A view is about to draw mods with these key texts: start looking up the
    /// ones nobody knows (once; asking again for the same keys does nothing).
    pub want: Rc<dyn Fn(Vec<String>, &mut App)>,
    /// Open a mod's page beside what the player is on.
    pub peek: Rc<dyn Fn(u64, &mut Window, &mut App)>,
    /// A card's answer: `None` puts it aside; the flag also answers the
    /// other cards of its kind.
    pub answer: Rc<dyn Fn(&Card, Option<Answer>, bool, &mut Window, &mut App)>,
    /// A row of "This PC differs": put it back, or share it with everyone.
    pub put_back: Rc<dyn Fn(&DriftRow, &mut Window, &mut App)>,
    pub share: Rc<dyn Fn(&DriftRow, &mut Window, &mut App)>,
    /// "Use mine for everyone": this PC's other file of the mod becomes the
    /// group's.
    pub use_mine: Rc<dyn Fn(&DriftRow, &mut Window, &mut App)>,
    /// A friend's face, by their Minecraft id and name.
    pub face: Rc<dyn Fn(&str, &str, &mut App) -> AnyElement>,
}

/// One of this PC's sends, as the popover lists it.
#[derive(Clone)]
pub struct SentRow {
    pub sent: Sent,
    /// Who has it (Minecraft id, name), and who doesn't yet.
    pub have: Vec<(String, String)>,
    pub waiting: Vec<String>,
}

/// More changes to come than this are counted by kind, to open on a click.
const COMING_LISTED: usize = 8;

/// The key's mod as a change names it: its file, or the key's id.
fn change_file<'a>(key: &'a Key, was: &'a Value, now: &'a Value) -> &'a str {
    let file = |v: &'a Value| match v {
        Value::File { file, .. } => Some(file.as_str()),
        _ => None,
    };
    file(now).or_else(|| file(was)).unwrap_or(match key {
        Key::Mod(id) | Key::Lock(id) => id,
        _ => "",
    })
}

fn kind_icon(key: &Key, from: &Value, to: &Value, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (icon, color) = match (key, what_between(from, to)) {
        (Key::Mod(_), What::Added) => (IconName::Plus, theme.success),
        (Key::Mod(_), What::Removed) => (IconName::Minus, theme.danger),
        (Key::Mod(_), What::TurnedOff) => (IconName::CircleOff, theme.muted_foreground),
        (Key::Mod(_), What::TurnedOn) => (IconName::CircleCheck, theme.success),
        (Key::Mod(_) | Key::Loader | Key::Pack | Key::Game, _) => (IconName::ArrowUp, theme.info),
        _ => (IconName::Settings, theme.info),
    };
    gpui_kit::component::Icon::new(icon).small().flex_none().text_color(color).into_any_element()
}

/// `text` with the mod's icon and link where [`MOD`] stands.
fn with_mod(env: &Env, id: SharedString, text: &str, info: Option<&ModInfo>, cx: &App) -> Div {
    // One line: a long mod name is cut with "…" before the words around it.
    let line = h_flex().min_w_0().items_center().text_sm();
    match (text.split_once(MOD), info) {
        (Some((before, after)), Some(info)) => {
            let (before, after) = (before.trim(), after.trim());
            line.children((!before.is_empty()).then(|| div().flex_none().mr_1().child(before.to_string())))
                .child(h_flex().min_w_0().child(link(env, id, info, cx)))
                .children((!after.is_empty()).then(|| {
                    // "and 2 more" stays whole; a longer tail gives way too.
                    let tail = div().when(!after.starts_with(','), |d| d.ml_1()).child(after.to_string());
                    if after.len() <= 24 { tail.flex_none() } else { tail.min_w_0().truncate() }
                }))
        }
        _ => line.child(div().min_w_0().truncate().child(text.to_string())),
    }
}

/// This PC's last sends, newest first, each with the faces of who has it.
pub fn sent_view(rows: Vec<SentRow>, env: Env, cx: &mut App) -> AnyElement {
    (env.want)(rows.iter().flat_map(|r| r.sent.changes.iter().filter_map(|c| key_text(&c.key))).collect(), cx);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut list = v_flex().w_full().gap_1();
    for (ix, row) in rows.into_iter().enumerate() {
        let changes = &row.sent.changes;
        let first = changes.iter().find(|c| matches!(c.key, Key::Mod(_))).or_else(|| changes.iter().find(|c| matches!(c.key, Key::Lock(_))));
        let info = first.map(|c| mod_of(&env, change_file(&c.key, &c.was, &c.now), &c.key, cx));
        let text = say_sent(changes, &|_| MOD.to_string());
        // Mods that didn't all go the same way read "Changed", with its icon.
        let mixed = changes.iter().filter(|c| matches!(c.key, Key::Mod(_))).map(|c| what_between(&c.was, &c.now)).collect::<Vec<_>>().windows(2).any(|w| w[0] != w[1]);
        let lead = changes.first().map(|c| if mixed { kind_icon(&Key::Pack, &c.was, &c.now, cx) } else { kind_icon(&c.key, &c.was, &c.now, cx) });
        let has = who_has(&row.have.iter().map(|(_, n)| n.clone()).collect::<Vec<_>>(), &row.waiting);
        // Relay time: it may run a little ahead of this PC, which reads "just now".
        let when = if row.sent.at > 0 { hopper::groupstatus::ago(now, row.sent.at) } else { String::new() };
        let sub = [when, has].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let faces: Vec<AnyElement> = row.have.iter().take(3).map(|(mc, name)| (env.face)(mc, name, cx)).collect();
        let theme = cx.theme();
        list = list.child(
            h_flex()
                .id(("sent-row", ix))
                .w_full()
                .gap_2()
                .p_2()
                .items_center()
                .rounded(theme.radius)
                .bg(theme.muted.opacity(0.5))
                .children(lead)
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(with_mod(&env, format!("sent-mod:{ix}").into(), &text, info.as_ref(), cx))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(sub)),
                )
                .child(h_flex().flex_none().gap_1().children(faces)),
        );
    }
    list.into_any_element()
}

/// One change still to come, and who made it.
fn coming_row(ix: usize, step: &Step, env: &Env, cx: &App) -> AnyElement {
    let is_mod = matches!(step.key, Key::Mod(_) | Key::Lock(_));
    let info = is_mod.then(|| mod_of(env, change_file(&step.key, &step.from, &step.to), &step.key, cx));
    let text = say_coming(&step.key, &step.from, &step.to, MOD);
    let theme = cx.theme();
    h_flex()
        .id(("coming-row", ix))
        .w_full()
        .gap_2()
        .p_2()
        .items_center()
        .rounded(theme.radius)
        .bg(theme.muted.opacity(0.5))
        .child(kind_icon(&step.key, &step.from, &step.to, cx))
        .child(with_mod(env, format!("coming-mod:{ix}").into(), &text, info.as_ref(), cx).flex_1())
        .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(step.name.clone()))
        .into_any_element()
}

/// The heading a long list counts a change under; `None` stays listed.
fn coming_group(step: &Step) -> Option<&'static str> {
    matches!(step.key, Key::Mod(_)).then(|| match what_between(&step.from, &step.to) {
        What::Added => "added",
        What::Removed => "removed",
        What::Updated => "updated",
        What::TurnedOff => "turned off",
        What::TurnedOn => "turned on",
        What::Differs | What::Other => "changed",
    })
}

/// What "Behind" will change here. A long list is counted by kind.
pub fn coming_view(steps: Vec<Step>, env: Env, window: &mut Window, cx: &mut App) -> AnyElement {
    (env.want)(steps.iter().filter_map(|s| key_text(&s.key)).collect(), cx);
    let mut list = v_flex().w_full().gap_1();
    if steps.len() <= COMING_LISTED {
        for (ix, step) in steps.iter().enumerate() {
            list = list.child(coming_row(ix, step, &env, cx));
        }
        return list.into_any_element();
    }
    // The loader, the Java settings and the like are few and matter: listed.
    for (ix, step) in steps.iter().enumerate().filter(|(_, s)| coming_group(s).is_none()) {
        list = list.child(coming_row(ix, step, &env, cx));
    }
    let open = window.use_keyed_state(ElementId::Name("coming-open".into()), cx, |_, _| std::collections::HashSet::<&'static str>::new());
    for (g, what) in ["updated", "added", "removed", "turned off", "turned on", "changed"].into_iter().enumerate() {
        let of: Vec<(usize, &Step)> = steps.iter().enumerate().filter(|(_, s)| coming_group(s) == Some(what)).collect();
        if of.is_empty() {
            continue;
        }
        let shown = open.read(cx).contains(what);
        let says = format!("{} {} {what}", of.len(), if of.len() == 1 { "mod" } else { "mods" });
        let o = open.clone();
        list = list.child(
            h_flex()
                .id(("coming-group", g))
                .w_full()
                .gap_2()
                .p_2()
                .items_center()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted.opacity(0.5))
                .clickable(cx)
                .child(gpui_kit::component::Icon::new(if shown { IconName::ChevronDown } else { IconName::ChevronRight }).small())
                .child(div().text_sm().child(says))
                .on_click(move |_, _, cx| {
                    o.update(cx, |v, cx| {
                        if !v.remove(what) {
                            v.insert(what);
                        }
                        cx.notify();
                    })
                }),
        );
        if shown {
            for (ix, step) in of {
                list = list.child(coming_row(ix, step, &env, cx));
            }
        }
    }
    list.into_any_element()
}

/// The chip's popover is 27.5 rem wide (`group_pack`): when the window leaves
/// little room around it (a big zoom, a narrow window) the second button of a
/// "This PC differs" row folds into a menu.
pub fn is_narrow(window: &Window) -> bool {
    window.viewport_size().width < rems(27.5).to_pixels(window.rem_size()) + px(120.)
}

/// A name the file gives when nothing else does: "jade-1.2.jar" is "jade-1.2".
pub fn name_of_file(file: &str) -> String {
    let f = file.trim_end_matches(".disabled");
    f.strip_suffix(".jar").unwrap_or(f).to_string()
}

pub fn link(env: &Env, id: SharedString, info: &ModInfo, cx: &App) -> AnyElement {
    if info.pending {
        return skeleton_mod(id, cx);
    }
    let peek = env.peek.clone();
    widgets::mod_link(id, info.name.clone(), info.icon.as_deref(), info.project, move |p, w, cx| peek(p, w, cx), cx).font_semibold().into_any_element()
}

/// The text of a mod's key, for the lookups of [`Env::want`]; `None` for the
/// keys that aren't a mod (loader, game, pack).
pub fn key_text(key: &hopper::synccore::Key) -> Option<String> {
    match key {
        Key::Mod(id) | Key::Lock(id) => Some(id.clone()),
        _ => None,
    }
}

/// The icon tile and name bar a mod shows while its name is looked up: the
/// same height as a name with its icon, so the row doesn't jump when the name
/// arrives.
fn skeleton_mod(id: SharedString, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .min_w_0()
        .gap_1p5()
        .items_center()
        .child(div().flex_none().size(rems(1.25)).rounded(theme.radius).bg(theme.skeleton))
        .child(div().h(rems(0.625)).w(rems(7.)).rounded_full().bg(theme.skeleton))
        .into_any_element()
}

/// A mod as the screen shows it: by the file its card or row names, and when
/// this PC knows no mod by that file, by the mod's key (a friend's file this PC
/// no longer has still belongs to a mod it has; a mod missing from the folder is
/// in History or on CurseForge/Modrinth), so a row never reads "a mod" for a
/// mod that has a name somewhere. Never empty, except while the name is looked
/// up ([`ModInfo::pending`]).
pub fn mod_of(env: &Env, file: &str, key: &hopper::synccore::Key, cx: &App) -> ModInfo {
    let mut info = (env.info)(file, cx);
    if info.project == 0 && info.icon.is_none() {
        if let Key::Mod(id) | Key::Lock(id) = key {
            let by_key = (env.by_key)(id, cx);
            // Its page, its icon, a placeholder, or the only name there is.
            if by_key.project != 0 || by_key.icon.is_some() || by_key.pending || info.name.is_empty() {
                info = by_key;
            }
        }
    }
    if info.name.is_empty() && !info.pending {
        info.name = match name_of_file(file) {
            n if n.is_empty() || n.starts_with("cf:") || n.starts_with("mr:") => "A mod".to_string(),
            n => n,
        };
    }
    info
}

fn mod_info(env: &Env, m: &CardMod, cx: &App) -> ModInfo {
    mod_of(env, &m.file, &m.key, cx)
}

/// How many mod rows a card shows before "and N more".
const SHOWN: usize = 4;

/// The "Needs you" cards, one per friend and batch (the list scrolls in the
/// popover).
pub fn cards_view(cards: Vec<Card>, env: Env, window: &mut Window, cx: &mut App) -> AnyElement {
    (env.want)(cards.iter().flat_map(|c| c.mods.iter()).filter_map(|m| key_text(&m.key)).collect(), cx);
    let mut list = v_flex().w_full().gap_2();
    for card in cards {
        list = list.child(card_view(card, &env, window, cx));
    }
    list.into_any_element()
}

fn what_color(w: What, cx: &App) -> Hsla {
    let t = cx.theme();
    match w {
        What::Removed | What::TurnedOff => t.warning,
        What::Added | What::TurnedOn => t.success,
        What::Updated | What::Differs => t.info,
        What::Other => t.muted_foreground,
    }
}

fn card_view(card: Card, env: &Env, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let key = card.id;
    let ticked = window.use_keyed_state(ElementId::Name(format!("card-tick:{key}").into()), cx, |_, _| false);
    let all_others = window.use_keyed_state(ElementId::Name(format!("card-others:{key}").into()), cx, |_, _| false);
    let expanded = window.use_keyed_state(ElementId::Name(format!("card-more:{key}").into()), cx, |_, _| false);
    let is_ticked = *ticked.read(cx);
    let others_too = *all_others.read(cx);
    let show_all = *expanded.read(cx);

    // The headline, with the mod's icon and name where the text says {mod}.
    let first = card.mods.first().map(|m| mod_info(env, m, cx));
    let mut head = Vec::new();
    let (before, after) = card.headline.split_once(MOD).map_or((card.headline.as_str(), ""), |(a, b)| (a, b));
    widgets::flow_words(&mut head, before);
    if card.headline.contains(MOD)
        && let Some(info) = &first
    {
        head.push(link(env, format!("card-mod:{key}").into(), info, cx).into_any_element());
        widgets::flow_words(&mut head, after);
    }
    let head = h_flex().min_w_0().flex_wrap().items_center().text_sm().children(head);

    let mut body = v_flex().min_w_0().flex_1().gap_1().child(head);
    if !card.stays.is_empty() {
        body = body.child(div().text_xs().text_color(theme.muted_foreground).child(card.stays.clone()));
    }
    // The mods in the batch (a card about one mod has its name in the headline).
    if card.mods.len() > 1 || (card.mods.len() == 1 && !card.headline.contains(MOD)) {
        let rows: Vec<&CardMod> = if show_all { card.mods.iter().collect() } else { card.mods.iter().take(SHOWN).collect() };
        let mut list = v_flex().w_full().gap_0p5().mt_1();
        for (ix, m) in rows.iter().enumerate() {
            let info = mod_info(env, m, cx);
            list = list.child(
                h_flex()
                    .id(ElementId::Name(format!("card-row:{key}:{ix}").into()))
                    .w_full()
                    .gap_2()
                    .items_center()
                    .text_sm()
                    .child(h_flex().min_w_0().flex_1().child(link(env, format!("card-mod:{key}:{ix}").into(), &info, cx)))
                    .child(widgets::chip(what_color(m.what, cx)).child(if m.note.is_empty() { m.what.says().to_string() } else { m.note.clone() })),
            );
        }
        if card.mods.len() > SHOWN {
            let more = card.mods.len() - SHOWN;
            let ex = expanded.clone();
            list = list.child(
                div()
                    .id(("card-more", key as usize))
                    .clickable(cx)
                    .rounded(theme.radius)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if show_all { "Show fewer".to_string() } else { format!("and {more} more") })
                    .on_click(move |_, _, cx| ex.update(cx, |v, cx| {
                        *v = !*v;
                        cx.notify();
                    })),
            );
        }
        body = body.child(list);
    }
    if let Some(label) = &card.tick {
        let t = ticked.clone();
        body = body.child(
            Checkbox::new(ElementId::Name(format!("card-tick-box:{key}").into()))
                .mt_1()
                .label(label.clone())
                .checked(is_ticked)
                .on_click(move |v: &bool, _, cx| {
                    let v = *v;
                    t.update(cx, |s, cx| {
                        *s = v;
                        cx.notify();
                    });
                }),
        );
    }
    if card.others > 0 {
        let o = all_others.clone();
        body = body.child(
            Checkbox::new(ElementId::Name(format!("card-others-box:{key}").into()))
                .label(if card.others == 1 { "Do the same for the other one".to_string() } else { format!("Do the same for the other {}", card.others) })
                .checked(others_too)
                .on_click(move |v: &bool, _, cx| {
                    let v = *v;
                    o.update(cx, |s, cx| {
                        *s = v;
                        cx.notify();
                    });
                }),
        );
    }
    let mut buttons = h_flex().w_full().flex_wrap().gap_2().mt_1();
    for (ix, b) in card.buttons.iter().enumerate() {
        buttons = buttons.child(card_button(&card, b, ix, is_ticked, others_too, env, cx));
    }
    body = body.child(buttons);

    h_flex()
        .id(("card", key as usize))
        .w_full()
        .gap_2()
        .p_3()
        .items_start()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(widgets::alpha::HOVER))
        .child(widgets::letter_tile(&card.who, theme.muted_foreground, rems(1.75), cx))
        .child(body)
        .into_any_element()
}

fn card_button(card: &Card, b: &Btn, ix: usize, ticked: bool, others: bool, env: &Env, cx: &App) -> Button {
    let mut label = hopper::synccore::cards::button_label(b, ticked);
    // "Keep {mod}": a button has no room for an icon, so it says the name.
    if label.contains(MOD) {
        let name = card.mods.first().map(|m| mod_info(env, m, cx).name).filter(|n| !n.is_empty()).unwrap_or_else(|| "it".to_string());
        label = label.replace(MOD, &name);
    }
    let ready = hopper::synccore::cards::button_ready(b, ticked);
    let (card2, answer, answer_fn) = (card.clone(), b.answer, env.answer.clone());
    let btn = Button::new(ElementId::Name(format!("card-btn:{}:{ix}", card.id).into())).small().label(label).disabled(!ready);
    let btn = if b.lead { btn.primary() } else { btn.outline() };
    btn.on_click(move |_, window, cx| answer_fn(&card2, answer, others, window, cx))
}

/// What a follower of the group's lead has another way, each with why.
/// `settings`: the mods whose shared settings differ (the settings' key, which
/// is not the records' own, and the jar), with how many. Nothing
/// here is sent to anyone, so a row's one button takes it back to the lead's;
/// a single thing has only the popover's own "Match" button.
pub fn apart_view(rows: Vec<DriftRow>, settings: Vec<(String, String, usize)>, env: Env, cx: &mut App) -> AnyElement {
    (env.want)(rows.iter().filter_map(|r| key_text(&r.drift.key)).collect(), cx);
    let many = rows.len() + settings.len() > 1;
    let theme = cx.theme().clone();
    let line = |ix: usize, name: AnyElement, why: String| {
        h_flex()
            .id(("apart-row", ix))
            .w_full()
            .gap_2()
            .p_2()
            .items_center()
            .rounded(theme.radius)
            .bg(theme.muted.opacity(0.5))
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(h_flex().min_w_0().text_sm().child(name))
                    .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(why)),
            )
    };
    let mut list = v_flex().w_full().gap_1();
    let n = rows.len();
    for (ix, row) in rows.into_iter().enumerate() {
        let name = row_name(&env, format!("apart-mod:{ix}").into(), &row, cx);
        let put = env.put_back.clone();
        list = list.child(line(ix, name, row.reason.clone()).when(many, |d| {
            d.child(Button::new(("apart-match", ix)).small().outline().label("Match").tooltip("Make this one the same as the group's again").on_click(move |_, w, cx| put(&row, w, cx)))
        }));
    }
    for (ix, (m, jar, count)) in settings.into_iter().enumerate() {
        // A file no mod owns is shared by its path.
        let name = match hopper::configsync::key_file(&m) {
            Some(rel) => div().min_w_0().truncate().child(rel.to_string()).into_any_element(),
            None => link(&env, format!("apart-set:{ix}").into(), &mod_of(&env, &jar, &Key::Mod(m.clone()), cx), cx),
        };
        let why = if count == 1 { "1 setting only on this PC".to_string() } else { format!("{count} settings only on this PC") };
        list = list.child(line(n + ix, name, why));
    }
    list.into_any_element()
}

/// A row's name: the mod as its link, or what else the row is about.
fn row_name(env: &Env, id: SharedString, row: &DriftRow, cx: &App) -> AnyElement {
    match hopper::synccore::cards::key_title(&row.drift.key) {
        Some(title) => div().min_w_0().truncate().font_medium().child(title).into_any_element(),
        None => link(env, id, &mod_of(env, &row.file, &row.drift.key, cx), cx),
    }
}

/// The rows of "This PC differs": what changed outside Hopper, with Put back
/// and a second button that shares it with everyone, after a tick.
pub fn drift_view(rows: Vec<DriftRow>, env: Env, narrow: bool, window: &mut Window, cx: &mut App) -> AnyElement {
    (env.want)(rows.iter().filter_map(|r| key_text(&r.drift.key)).collect(), cx);
    let mut list = v_flex().w_full().gap_1();
    for (ix, row) in rows.into_iter().enumerate() {
        list = list.child(drift_row(row, ix, &env, narrow, window, cx));
    }
    list.into_any_element()
}

fn drift_row(row: DriftRow, ix: usize, env: &Env, narrow: bool, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let confirming = window.use_keyed_state(ElementId::Name(format!("drift-confirm:{ix}:{}", row.file).into()), cx, |_, _| false);
    let ticked = window.use_keyed_state(ElementId::Name(format!("drift-tick:{ix}:{}", row.file).into()), cx, |_, _| false);
    let (is_confirming, is_ticked) = (*confirming.read(cx), *ticked.read(cx));
    // A mod missing from the folder isn't in the instance's list: its key
    // finds it in History or on its site ([`mod_of`]).
    let info = mod_of(env, &row.file, &row.drift.key, cx);
    let reason = row.reason.clone();
    let put = {
        let (f, r) = (env.put_back.clone(), row.clone());
        Button::new(("drift-put", ix)).small().outline().label(row.put_back).on_click(move |_, w, cx| f(&r, w, cx))
    };
    // The confirm button names the mod; with no name yet it says "it".
    let share_label = hopper::synccore::cards::share_label(&row, if info.name.is_empty() { "it" } else { &info.name });
    let open_confirm = {
        let c = confirming.clone();
        move |cx: &mut App| {
            c.update(cx, |v, cx| {
                *v = !*v;
                cx.notify();
            })
        }
    };
    // The second button: beside the first, or in a ⋯ menu when there's no room.
    let share: AnyElement = if narrow {
        let open = open_confirm.clone();
        let text = row.share;
        Button::new(("drift-more", ix))
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .tooltip("More")
            .dropdown_menu(move |menu, _, _| {
                let open = open.clone();
                menu.item(PopupMenuItem::new(text).on_click(move |_, _, cx| open(cx)))
            })
            .into_any_element()
    } else {
        let open = open_confirm.clone();
        Button::new(("drift-share", ix)).small().ghost().label(row.share).on_click(move |_, _, cx| open(cx)).into_any_element()
    };
    // Why the name is only a guess gets a line of its own that wraps, so it
    // is never cut off at a narrow width.
    let note = info.note.clone().filter(|_| key_text(&row.drift.key).is_some());
    let what = v_flex()
        .min_w_0()
        .flex_1()
        .child(h_flex().min_w_0().text_sm().child(row_name(env, format!("drift-mod:{ix}").into(), &row, cx)))
        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(reason))
        .children(note.map(|n| div().text_xs().text_color(theme.muted_foreground).child(n)));
    // Another file than the group's has a third answer, "Use mine for
    // everyone": three buttons don't fit beside the name, so they get a line
    // of their own under it.
    let head = match row.mine {
        Some(label) => {
            let (f, r) = (env.use_mine.clone(), row.clone());
            let mine = Button::new(("drift-mine", ix)).small().outline().label(label).on_click(move |_, w, cx| f(&r, w, cx));
            v_flex().w_full().gap_2().child(h_flex().w_full().child(what)).child(h_flex().w_full().gap_2().items_center().child(put).child(mine).child(share))
        }
        None => v_flex().w_full().child(h_flex().w_full().gap_2().items_center().child(what).child(put).child(share)),
    };
    let mut out = v_flex().id(("drift-row", ix)).w_full().p_2().gap_2().rounded(theme.radius).hover(|d| widgets::row_hover(d, cx)).child(head);
    if is_confirming {
        let (t, f, r) = (ticked.clone(), env.share.clone(), row.clone());
        out = out.child(
            // Wraps: a long mod name makes the button too wide for the tick's line.
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_x_3()
                .gap_y_2()
                .items_center()
                .child(
                    Checkbox::new(("drift-tick-box", ix))
                        .label(hopper::synccore::cards::share_tick(&row))
                        .checked(is_ticked)
                        .on_click(move |v: &bool, _, cx| {
                            let v = *v;
                            t.update(cx, |s, cx| {
                                *s = v;
                                cx.notify();
                            });
                        }),
                )
                .child(Button::new(("drift-do", ix)).small().primary().label(share_label).disabled(!is_ticked).on_click(move |_, w, cx| f(&r, w, cx))),
        );
    }
    out.into_any_element()
}

/// One friend's "while you were away" note: what they changed, with See (their
/// changes in History) and "Put back…" (the dialog; none for a follower of the
/// group's lead, who can't put it back for the others).
pub fn away_row(ix: usize, name: &str, changes: usize, see: Rc<dyn Fn(&mut Window, &mut App)>, put: Option<Rc<dyn Fn(&mut Window, &mut App)>>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let says = format!("{name} changed {} while you were away.", if changes == 1 { "1 mod".to_string() } else { format!("{changes} mods") });
    h_flex()
        .id(("away-row", ix))
        .w_full()
        .gap_2()
        .p_2()
        .items_center()
        .rounded(theme.radius)
        .child(gpui_kit::component::Icon::new(IconName::Info).small().text_color(theme.info))
        .child(div().min_w_0().flex_1().text_sm().child(says))
        .child(Button::new(("away-see", ix)).small().ghost().label("See").on_click(move |_, w, cx| see(w, cx)))
        .children(put.map(|put| Button::new(("away-put", ix)).small().outline().label("Put back…").on_click(move |_, w, cx| put(w, cx))))
        .into_any_element()
}
