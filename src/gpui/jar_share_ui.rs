//! The screens of sharing a jar that is on no mod site
//! (design/local-jar-sharing.md, mock board A): the receiver's cards in the
//! group chip's popover, the sender's "Share with ..." dialog, and the
//! buttons on a left-out row. The store side is `store/jar_share.rs`.
//!
//! Hopper Server has none of this: it has no friend groups.

use crate::store::{CardState, JarCard, JarDone, JarNotNow, Store, StoreEvent, size_text};
use crate::sync_chip::{Body, Chip, Section};
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::jarshare::host::Answer;
use hopper::jarshare::shape::LicenseKind;
use hopper::jarshare::status::{self, Row};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---- The receiver: cards in the chip's popover ----------------------------------------------

/// What waits at `root`: asking cards, a done card, a "not now" to undo.
fn counts(store: &Entity<Store>, root: &Path, cx: &App) -> (usize, usize, usize) {
    let s = store.read(cx);
    if !s.jar_sharing() {
        return (0, 0, 0);
    }
    (s.jar_cards(root).len(), s.jar_done(root).len(), s.jar_not_now_list(root).len())
}

/// The popover section for the jars friends offered this copy; `None` when
/// there is nothing to show. It is added to the chip of a copy kept by the
/// sync core, and it is the chip's only section for a copy that isn't one.
pub fn section(store: &Entity<Store>, root: &Path, cx: &App) -> Option<Section> {
    let (cards, done, not_now) = counts(store, root, cx);
    let sent = sent_count(store, root, cx);
    if cards + done + not_now + sent == 0 {
        return None;
    }
    let title = match cards {
        0 if sent > 0 && done + not_now == 0 => "Mods you shared".to_string(),
        0 => "Shared mods".to_string(),
        1 => "1 shared mod waits for your answer".to_string(),
        n => format!("{n} shared mods wait for your answer"),
    };
    let line = if cards > 0 { "A friend's own file. Nothing is saved until you say yes." } else { "" };
    let (st, rt) = (store.clone(), root.to_path_buf());
    let body: Body = Rc::new(move |window, cx| body_view(&st, &rt, window, cx));
    Some(Section { title: title.into(), line: line.into(), progress: None, body: Some(body), actions: Vec::new() })
}

/// How many of the jars this PC sent have answers to show at `root`.
fn sent_count(store: &Entity<Store>, root: &Path, cx: &App) -> usize {
    let s = store.read(cx);
    if s.jar_sharing() { s.jar_sent(root).len() } else { 0 }
}

/// How many cards need an answer (for the chip's count).
pub fn waiting(store: &Entity<Store>, root: &Path, cx: &App) -> usize {
    counts(store, root, cx).0
}

/// A chip for a copy the sync core doesn't keep (or that has no group
/// status yet): it only has the jar section. `None` when nothing waits.
pub fn only_chip(store: &Entity<Store>, root: &Path, cx: &App) -> Option<Chip> {
    use hopper::syncchip::{SyncState, group_look};
    let sec = section(store, root, cx)?;
    let cards = waiting(store, root, cx);
    let state = if cards > 0 { SyncState::NeedsYou { cards } } else { SyncState::InSync { checked: None } };
    let look = group_look(&state, now()).look;
    Some(Chip { id: "group".into(), look, progress: None, sections: vec![sec], auto_open: Vec::new(), width: Some(27.5), on_click: None })
}

fn body_view(store: &Entity<Store>, root: &Path, window: &mut Window, cx: &mut App) -> AnyElement {
    let (cards, done, not_now, sent) = {
        let s = store.read(cx);
        (s.jar_cards(root), s.jar_done(root), s.jar_not_now_list(root), if s.jar_sharing() { s.jar_sent(root) } else { Vec::new() })
    };
    let mut list = v_flex().w_full().gap_2();
    for c in cards {
        list = list.child(card_view(store, c, window, cx));
    }
    for d in done {
        list = list.child(done_view(store, d, cx));
    }
    for n in not_now {
        list = list.child(not_now_view(store, n, cx));
    }
    // What the friends did with the jars this PC sent: one short line each.
    for s in sent {
        let theme = cx.theme();
        let where_to = if s.group.is_empty() { String::new() } else { format!(" ({})", s.group) };
        list = list.child(
            v_flex()
                .id(ElementId::Name(format!("jar-sent:{}", s.key).into()))
                .w_full()
                .gap_0p5()
                .text_sm()
                .child(div().font_semibold().child(format!("{}{where_to}", s.title)))
                .child(div().text_color(theme.muted_foreground).child(status::summary(&s.rows))),
        );
    }
    list.into_any_element()
}

fn card_frame(id: impl Into<ElementId>, who: &str, tint: Option<Hsla>, body: impl IntoElement, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .w_full()
        .gap_2()
        .p_3()
        .items_start()
        .rounded(theme.radius)
        .border_1()
        .border_color(tint.map_or(theme.border, |t| t.opacity(0.5)))
        .bg(tint.map_or(theme.muted.opacity(widgets::alpha::HOVER), |t| t.opacity(widgets::alpha::TINT)))
        .child(widgets::letter_tile(who, tint.unwrap_or(theme.muted_foreground), rems(1.75), cx))
        .child(body)
        .into_any_element()
}

/// The words for what the mod says about itself.
fn license_line(c: &JarCard) -> String {
    let said = c.license.trim();
    match c.kind {
        LicenseKind::Open if !said.is_empty() => format!("License it says: {said}"),
        LicenseKind::Open => "License it says: open".to_string(),
        _ if said.is_empty() => format!("It doesn't say who may share it. {} says they may.", c.from),
        _ => format!("License it says: {said}. {} says they may share it.", c.from),
    }
}

fn card_view(store: &Entity<Store>, c: JarCard, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let key = c.key.clone();
    let id = |what: &str| ElementId::Name(format!("jar-{what}:{key}").into());
    let details = window.use_keyed_state(id("details"), cx, |_, _| false);
    let open = *details.read(cx);
    let size = size_text(c.size);
    let mut body = v_flex().min_w_0().flex_1().gap_1();
    match &c.state {
        CardState::Asking => {
            body = body.child(
                h_flex()
                    .min_w_0()
                    .flex_wrap()
                    .items_baseline()
                    .text_sm()
                    .gap_x_1()
                    .child(div().child(format!("{} wants to send you", c.from)))
                    .child(div().font_semibold().child(c.title.clone()))
                    .child(div().child(format!("({size})"))),
            );
            body = body.child(widgets::fine_print(
                format!("It isn't on CurseForge or Modrinth, so only {} has it. Mods can run anything on your PC. Only accept it from someone you trust.", c.from),
                cx,
            ));
            let d = details.clone();
            body = body.child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(div().child(license_line(&c)))
                    .child(
                        div()
                            .id(id("details-toggle"))
                            .clickable(cx)
                            .rounded(theme.radius)
                            // The primary orange on the light card measured 3.3:1; plain
                            // text colour with an underline reads as a link and passes.
                            .text_color(theme.foreground)
                            .underline()
                            .child(if open { "Hide details" } else { "Details" })
                            .on_click(move |_, _, cx| {
                                d.update(cx, |v, cx| {
                                    *v = !*v;
                                    cx.notify();
                                })
                            }),
                    ),
            );
            if open {
                body = body.child(
                    v_flex()
                        .gap_0p5()
                        .p_2()
                        .rounded(theme.radius)
                        .bg(theme.muted.opacity(widgets::alpha::HOVER))
                        .child(detail_row("File", &c.file, cx))
                        .child(detail_row("Size", &size, cx))
                        .child(detail_row("Fingerprint", &c.print, cx)),
                );
            }
            body = body.child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_2()
                    .mt_1()
                    .child(button(store, "get", &key, "Get it", true, |s, k, cx| s.jar_get(k, cx)))
                    .child(button(store, "later", &key, "Not now", false, |s, k, cx| s.jar_not_now(k, cx))),
            );
        }
        CardState::Getting(done) => {
            let p = if c.size == 0 { 0.0 } else { (*done as f32 / c.size as f32).clamp(0.0, 1.0) };
            body = body
                .child(div().text_sm().child(format!("Getting {} from {}", c.title, c.from)))
                .child(
                    div().w_full().h(px(6.)).mt_1().rounded(px(3.)).bg(theme.muted).child(div().h_full().w(relative(p)).rounded(px(3.)).bg(theme.primary)),
                )
                .child(widgets::fine_print(format!("{} of {}", size_text(*done), size), cx));
        }
        CardState::Failed(why) => {
            body = body
                .child(div().text_sm().font_semibold().child(format!("{} didn't come through", c.title)))
                .child(div().text_xs().text_color(theme.warning).child(why.clone()))
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .gap_2()
                        .mt_1()
                        .child(button(store, "retry", &key, "Try again", true, |s, k, cx| s.jar_get(k, cx)))
                        .child(button(store, "later", &key, "Not now", false, |s, k, cx| s.jar_not_now(k, cx))),
                );
        }
    }
    let tint = matches!(c.state, CardState::Failed(_)).then_some(theme.warning);
    card_frame(id("card"), &c.from, tint, body, cx)
}

fn detail_row(label: &str, value: &str, cx: &App) -> Div {
    h_flex()
        .gap_2()
        .text_xs()
        .child(div().w(rems(5.5)).flex_none().text_color(cx.theme().muted_foreground).child(label.to_string()))
        .child(div().min_w_0().flex_1().child(value.to_string()))
}

fn button(store: &Entity<Store>, what: &str, key: &str, label: &str, lead: bool, run: fn(&mut Store, &str, &mut Context<Store>)) -> Button {
    let (store, k) = (store.clone(), key.to_string());
    let b = Button::new(ElementId::Name(format!("jar-{what}:{key}").into())).small().label(label.to_string());
    let b = if lead { b.primary() } else { b.outline() };
    b.on_click(move |_, _, cx| store.update(cx, |s, cx| run(s, &k, cx)))
}

/// The green card after a jar landed.
fn done_view(store: &Entity<Store>, d: JarDone, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (st, key) = (store.clone(), d.key.clone());
    let body = v_flex()
        .min_w_0()
        .flex_1()
        .gap_1()
        .child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_x_1()
                .text_sm()
                .child(div().font_semibold().child(d.title.clone()))
                .child(div().child("is in your mods"))
                .child(widgets::chip(theme.success).child(format!("From {}", d.from))),
        )
        .child(widgets::fine_print(format!("Checked: it's the file {} sent. You can undo this in History.", d.from), cx));
    h_flex()
        .id(ElementId::Name(format!("jar-done:{}", d.key).into()))
        .w_full()
        .gap_2()
        .p_3()
        .items_start()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.success.opacity(0.5))
        .bg(theme.success.opacity(widgets::alpha::TINT))
        .child(Icon::new(IconName::CircleCheck).small().flex_none().text_color(theme.success))
        .child(body)
        .child(
            Button::new(ElementId::Name(format!("jar-close:{}", d.key).into()))
                .ghost()
                .xsmall()
                .icon(IconName::X)
                .tooltip("Close")
                .on_click(move |_, _, cx| st.update(cx, |s, cx| s.jar_dismiss(&key, cx))),
        )
        .into_any_element()
}

/// "You said not now to ...", with the way back while the offer lives.
fn not_now_view(store: &Entity<Store>, n: JarNotNow, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (st, key) = (store.clone(), n.key.clone());
    h_flex()
        .id(ElementId::Name(format!("jar-notnow:{}", n.key).into()))
        .w_full()
        .gap_2()
        .px_3()
        .py_1()
        .items_center()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(div().min_w_0().flex_1().child(format!("You said not now to {} from {}.", n.title, n.from)))
        .child(
            Button::new(ElementId::Name(format!("jar-undo:{}", n.key).into()))
                .ghost()
                .xsmall()
                .icon(IconName::Undo2)
                .label("Undo")
                .on_click(move |_, _, cx| st.update(cx, |s, cx| s.jar_undo_not_now(&key, cx))),
        )
        .into_any_element()
}

// ---- The sender: "Share with ..." ------------------------------------------------------------

/// The "Asked" row of the share dialog: who will be asked, or, once the jar
/// is out, who it was sent to. Never "no one yet" for a jar that is already
/// out (live test 2026-12-04: it said so after the friend had it).
fn who_line(sent: bool, names: &[String]) -> (&'static str, String) {
    let people = match names.len() {
        0 => None,
        1 => Some(format!("{} (1 person)", names[0])),
        n => Some(format!("{} ({n} people)", names.join(", "))),
    };
    match (sent, people) {
        (false, None) => ("Asked", "no one yet".to_string()),
        (false, Some(p)) => ("Asked", p),
        (true, None) => ("Sent to", "no one in the group now".to_string()),
        (true, Some(p)) => ("Sent to", p),
    }
}

/// One line per member under a "Shared with" row: who got it, who said not
/// now, who hasn't answered. Indented to sit under the group's name.
fn answer_lines(rows: &[Row], ix: usize, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let mut list = v_flex().w_full().gap_1().pl_6().text_sm();
    for (n, r) in rows.iter().enumerate() {
        let (icon, tint) = match r.state {
            Answer::Got => (IconName::CircleCheck, theme.success),
            Answer::Declined => (IconName::CircleX, theme.warning),
            Answer::Pending => (IconName::Clock, theme.muted_foreground),
        };
        list = list.child(
            h_flex()
                .id(ElementId::Name(format!("jar-answer:{ix}:{n}").into()))
                .w_full()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).small().flex_none().text_color(tint))
                .child(div().min_w_0().flex_1().truncate().child(r.name.clone()))
                .child(div().flex_none().text_color(tint).child(status::word(r.state))),
        );
    }
    list.into_any_element()
}

/// What the share dialog has ticked.
#[derive(Default)]
struct Pick {
    ack: bool,
    groups: BTreeSet<String>,
}

/// Opens "Share <mod> with <group>?" for the jar `file` of `root`.
pub fn open_share(store: Entity<Store>, root: PathBuf, file: String, window: &mut Window, cx: &mut App) {
    let Some(facts) = store.read(cx).jar_facts(&root, &file) else {
        store.update(cx, |_, cx| cx.emit(StoreEvent::Notice("Hopper couldn't read that file.".into(), true)));
        return;
    };
    // Ask the service about the answers now rather than at the next slow look.
    store.update(cx, |s, _| s.jar_status_nudge());
    let pick = cx.new(|_| Pick::default());
    // One group needs no choosing: it is the one asked.
    let groups = store.read(cx).jar_groups();
    if groups.len() == 1 {
        pick.update(cx, |p, _| {
            p.groups.insert(groups[0].id.clone());
        });
    }
    window.open_dialog(cx, move |dialog, window, cx| {
        let theme = cx.theme().clone();
        let (groups, shared) = {
            let s = store.read(cx);
            (s.jar_groups(), s.jar_shared_with_file(&root, &file))
        };
        let shared_ids: Vec<&str> = shared.iter().map(|(g, _, _)| g.as_str()).collect();
        let open: Vec<_> = groups.iter().filter(|g| !shared_ids.contains(&g.id.as_str())).cloned().collect();
        let many = groups.len() > 1;
        let too_big = facts.size > facts.cap;
        let (ack_on, chosen) = {
            let p = pick.read(cx);
            (p.ack, open.iter().filter(|g| p.groups.contains(&g.id)).count())
        };
        let needs_ack = facts.kind.needs_ack();
        let busy = store.read(cx).jar_sharing_now(&root, &file);
        let ready = facts.is_jar && !too_big && chosen > 0 && (!needs_ack || ack_on) && !busy;

        // Who is asked: everyone in the groups picked (or the one group).
        let mut names: Vec<String> = Vec::new();
        for g in open.iter().filter(|g| pick.read(cx).groups.contains(&g.id)) {
            for (_, n) in &g.members {
                if !names.contains(n) {
                    names.push(n.clone());
                }
            }
        }
        // Once the jar is out to every group there is nobody left to ask:
        // say who it was sent to (the service tells the sender nothing about
        // who got it, so nothing is claimed about answers).
        let sent = open.is_empty() && !shared.is_empty();
        let sent_names: Vec<String> = if sent {
            let mut v: Vec<String> = Vec::new();
            for g in groups.iter().filter(|g| shared_ids.contains(&g.id.as_str())) {
                for (_, n) in &g.members {
                    if !v.contains(n) {
                        v.push(n.clone());
                    }
                }
            }
            v
        } else {
            Vec::new()
        };
        let (asked_label, asked) = who_line(sent, if sent { &sent_names } else { &names });
        // The service told who answered: the lines under "Shared with" say it
        // by name, so the "Sent to" row would only repeat it. An older service
        // says nothing, and then the row stays.
        let answers_known = sent && shared.iter().all(|(g, _, o)| store.read(cx).jar_answers(g, &o.sha256).is_some_and(|r| !r.is_empty()));
        let license = if facts.license.trim().is_empty() { "It doesn't say".to_string() } else { facts.license.trim().to_string() };

        let field = |label: &str, value: String| {
            h_flex()
                .w_full()
                .justify_between()
                .gap_3()
                .py_1()
                .border_b_1()
                .border_color(theme.border.opacity(0.6))
                .text_sm()
                .child(div().flex_none().text_color(theme.muted_foreground).child(label.to_string()))
                .child(div().min_w_0().text_right().child(value))
        };

        let mut form = v_flex()
            .gap_2()
            .child(div().text_sm().child("This mod isn't on CurseForge or Modrinth, so the friends you pick get your file."))
            .child(
                v_flex()
                    .child(field("File", format!("{} · {}", facts.file, size_text(facts.size))))
                    .when(!many && !answers_known, |d| d.child(field(asked_label, asked.clone())))
                    .child(field("The mod says", license)),
            );
        if many {
            let mut list = v_flex().gap_1().mt_1().child(div().text_sm().font_semibold().child("Share with"));
            for g in &groups {
                let done = shared_ids.contains(&g.id.as_str());
                let who = g.members.iter().map(|(_, n)| n.clone()).collect::<Vec<_>>().join(", ");
                let label = if done { format!("{} (already shared)", g.name) } else if who.is_empty() { g.name.clone() } else { format!("{} · {who}", g.name) };
                let (p, gid) = (pick.clone(), g.id.clone());
                let checked = pick.read(cx).groups.contains(&g.id);
                list = list.child(
                    Checkbox::new(ElementId::Name(format!("jar-group:{}", g.id).into()))
                        .label(label)
                        .checked(checked || done)
                        .disabled(done)
                        .on_click(move |v: &bool, _, cx| {
                            let v = *v;
                            p.update(cx, |p, cx| {
                                if v {
                                    p.groups.insert(gid.clone());
                                } else {
                                    p.groups.remove(&gid);
                                }
                                cx.notify();
                            });
                        }),
                );
            }
            form = form.child(list);
        }
        // Nothing left to share to (already shared everywhere): the tick would do nothing.
        if needs_ack && !open.is_empty() {
            let p = pick.clone();
            form = form.child(
                Checkbox::new("jar-ack")
                    .mt_1()
                    .label("I'm allowed to share this file.")
                    .checked(ack_on)
                    .on_click(move |v: &bool, _, cx| {
                        let v = *v;
                        p.update(cx, |p, cx| {
                            p.ack = v;
                            cx.notify();
                        });
                    }),
            );
        }
        if !facts.is_jar {
            form = form.child(div().text_xs().text_color(theme.warning).child("This file isn't a mod Hopper can read, so it can't be shared."));
        } else if too_big {
            form = form.child(div().text_xs().text_color(theme.warning).child(format!(
                "This file is {}. Hopper shares files up to {}.",
                size_text(facts.size),
                size_text(facts.cap)
            )));
        }
        form = form.child(widgets::fine_print(
            format!(
                "Hopper keeps a copy for up to {} days so friends can get it, then deletes it. You can stop sharing any time. Only share mods you made or are allowed to share.",
                facts.hold_days
            ),
            cx,
        ));
        for (ix, (gid, gname, offer)) in shared.iter().enumerate() {
            let (st, sha, title) = (store.clone(), offer.sha256.clone(), facts.title.clone());
            let answers = store.read(cx).jar_answers(gid, &offer.sha256).filter(|r| !r.is_empty());
            form = form.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(Icon::new(IconName::CircleCheck).small().flex_none().text_color(theme.success))
                    .child(div().min_w_0().flex_1().child(format!("Shared with {gname}")))
                    .child(
                        Button::new(ElementId::Name(format!("jar-stop:{ix}").into()))
                            .small()
                            .outline()
                            .label("Stop sharing")
                            .on_click(move |_, window, cx| {
                                st.update(cx, |s, cx| s.jar_stop(&sha, &title, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            );
            if let Some(rows) = answers {
                form = form.child(answer_lines(&rows, ix, cx));
            }
        }

        let title = if many {
            format!("Share {}?", facts.title)
        } else {
            match groups.first() {
                Some(g) => format!("Share {} with {}?", facts.title, g.name),
                None => format!("Share {}?", facts.title),
            }
        };
        let (st, rt, f) = (store.clone(), root.clone(), file.clone());
        let p2 = pick.clone();
        let can_share = !open.is_empty();
        let ids: Vec<String> = open.iter().map(|g| g.id.clone()).collect();
        let mut footer = DialogFooter::new().child(DialogClose::new().child(Button::new("jar-share-cancel").outline().label(if can_share { "Cancel" } else { "Close" })));
        if can_share {
            footer = footer.child(DialogAction::new().child(Button::new("jar-share-go").primary().label(if busy { "Sharing…" } else { "Share" }).disabled(!ready)));
        }
        dialog
            .title(title)
            .w(rems(30.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(form)
            .footer(footer)
            .on_ok(move |_, _, cx| {
                let (groups, ack) = {
                    let p = p2.read(cx);
                    (ids.iter().filter(|g| p.groups.contains(*g)).cloned().collect::<Vec<_>>(), p.ack)
                };
                // The button is off until the form is complete; this is the
                // second lock.
                if groups.is_empty() {
                    return false;
                }
                st.update(cx, |s, cx| s.jar_share(&rt, &f, groups, ack, cx));
                true
            })
    });
}

// ---- The left-out row ------------------------------------------------------------------------

/// What a friend's pack says under it about its hand-added jars.
pub enum LeftOutShown {
    /// One line per jar that still needs something, with the button its
    /// state asks for. Empty when every jar is here: the page then says
    /// nothing about jars (never the old "ask them to send it").
    Rows(Vec<AnyElement>),
    /// Files can't be sent: the old one line, for these names (none of them
    /// a jar that is here).
    Old(Vec<String>),
}

/// The lines under a friend's pack for its hand-added jars (see
/// [`LeftOutShown`]).
pub fn left_out_rows(store: &Entity<Store>, from: &str, who: &str, names: &[String], root: Option<&Path>, cx: &App) -> LeftOutShown {
    use hopper::leftout::LeftOut;
    let s = store.read(cx);
    if names.is_empty() {
        return LeftOutShown::Rows(Vec::new());
    }
    match s.left_out_view_for(from, names, root) {
        LeftOut::Old(names) => LeftOutShown::Old(names),
        LeftOut::Rows(rows) => {
            let group = s.jar_group_with(from).unwrap_or_default();
            LeftOutShown::Rows(rows.into_iter().enumerate().map(|(ix, r)| jar_row(store, ix, r, from, who, &group, cx)).collect())
        }
    }
}

fn jar_row(store: &Entity<Store>, ix: usize, row: hopper::leftout::JarRow, from: &str, who: &str, group: &str, cx: &App) -> AnyElement {
    use hopper::leftout::JarState;
    let theme = cx.theme();
    let s = store.read(cx);
    let mut text = hopper::leftout::jar_line(&row, who);
    let id = |what: &str| ElementId::Name(format!("jar-row-{what}:{from}:{ix}").into());
    let btn = |what: &str, label: String, lead: bool| {
        let b = Button::new(id(what)).xsmall().label(label);
        if lead { b.primary() } else { b.outline() }
    };
    let st = store.clone();
    let button: Option<AnyElement> = match &row.state {
        JarState::CanGet { key, .. } => {
            let key = key.clone();
            Some(btn("get", "Get it".into(), true).on_click(move |_, _, cx| st.update(cx, |s, cx| s.jar_get(&key, cx))).into_any_element())
        }
        JarState::Getting { .. } => Some(btn("busy", "Getting…".into(), false).disabled(true).into_any_element()),
        JarState::Failed { key, .. } => {
            let key = key.clone();
            Some(btn("retry", "Try again".into(), true).on_click(move |_, _, cx| st.update(cx, |s, cx| s.jar_get(&key, cx))).into_any_element())
        }
        JarState::Declined { key } => {
            let key = key.clone();
            Some(btn("undo", "Undo".into(), false).on_click(move |_, _, cx| st.update(cx, |s, cx| s.jar_undo_not_now(&key, cx))).into_any_element())
        }
        JarState::NotShared if s.jar_can_ask() => {
            if s.jar_asked(group, from, &row.name) {
                text.push_str(" You asked.");
                None
            } else {
                let (g, f, w, n) = (group.to_string(), from.to_string(), who.to_string(), row.name.clone());
                Some(
                    btn("ask", format!("Ask {who}"), false)
                        .on_click(move |_, _, cx| st.update(cx, |s, cx| s.jar_ask(&g, &f, &w, &n, cx)))
                        .into_any_element(),
                )
            }
        }
        JarState::NotShared | JarState::NoService | JarState::NeedsCopy => None,
    };
    h_flex()
        .w_full()
        .gap_2()
        .items_start()
        .pl(rems(1.625))
        .child(Icon::new(IconName::TriangleAlert).xsmall().flex_none().mt(px(2.)).text_color(theme.warning))
        // Wraps instead of cutting off: the end says what to do next.
        .child(div().flex_1().min_w_0().text_xs().text_color(theme.muted_foreground).child(text))
        .children(button)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::who_line;

    fn n(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_jar_that_is_out_never_says_no_one_yet() {
        assert_eq!(who_line(false, &[]), ("Asked", "no one yet".to_string()));
        assert_eq!(who_line(false, &n(&["Noah"])), ("Asked", "Noah (1 person)".to_string()));
        assert_eq!(who_line(true, &n(&["Noah", "Kit"])), ("Sent to", "Noah, Kit (2 people)".to_string()));
        let (label, text) = who_line(true, &[]);
        assert_eq!(label, "Sent to");
        assert!(!text.contains("no one yet"));
    }
}
