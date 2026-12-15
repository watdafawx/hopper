//! The "Group sync" block at the top of a group copy's Settings: a switch
//! each for the Java arguments, the memory and the Java version, what each
//! one does on this PC now, and the buttons a row needs (a Java download,
//! "Use my Java 25"). The words come from `hopper::java_sync`.

use crate::store::Store;
use crate::switch::Switch;
use crate::widgets;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::java_sync::{Act, Here, Line, Row, Tone};
use hopper::jvm_share::Get;
use hopper::synccore::Key;
use std::path::{Path, PathBuf};

/// The block, or None for an instance that isn't a group copy.
pub fn block(store: &Entity<Store>, root: &Path, cx: &mut App) -> Option<AnyElement> {
    if store.read(cx).javas().is_none() {
        store.update(cx, |s, _| s.want_javas());
    }
    let s = store.read(cx);
    let sj = s.sync_java(root)?;
    let inst = s.instance(root)?.clone();
    let javas = s.javas().map(<[_]>::to_vec).unwrap_or_default();
    let here = Here { settings: &inst.settings, game_version: &inst.game_version, javas: &javas, pc_mb: hopper::memory::pc_mb() };
    let rows = hopper::java_sync::rows(&here, &|k| sj.on.contains(k), &|k| sj.theirs(k));
    let theme = cx.theme().clone();
    // Width 0 + min 100%: fills the field without its one-line texts
    // setting a minimum width (the field's slot can't shrink below that, so
    // a narrow window pushed the switches off the side).
    let mut card = v_flex().w_0().min_w_full().rounded(theme.radius_lg).border_1().border_color(theme.border).overflow_hidden();
    for (ix, r) in rows.into_iter().enumerate() {
        let confirm = (!r.on).then(|| hopper::java_sync::confirm(&here, &r.key, &sj.group, sj.theirs(&r.key).as_ref())).flatten();
        card = card.child(row_view(store, root, ix, r, confirm, cx).border_b_1().border_color(theme.border));
    }
    let mut foot = v_flex().px_3p5().py_2().gap_0p5();
    for name in &sj.old {
        let who = if name.is_empty() { "A friend" } else { name.as_str() };
        foot = foot.child(line_view(("java-sync-old", foot_ix(name)), &Line { text: format!("{who}'s Hopper is out of date, so they don't get these changes until they update it."), tone: Tone::Warn }, cx));
    }
    if let Some(sum) = hopper::java_sync::summary(&|k| sj.on.contains(k)) {
        foot = foot.child(widgets::fine_print(sum, cx).text_color(theme.foreground));
    }
    foot = foot.child(widgets::fine_print(hopper::java_sync::HOW, cx));
    Some(card.child(foot).into_any_element())
}

fn foot_ix(name: &str) -> usize {
    name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize))
}

/// One switch's row: its name (and "Yours" while off), its lines, its
/// buttons, and the switch.
fn row_view(store: &Entity<Store>, root: &Path, ix: usize, r: Row, confirm: Option<(String, String, String)>, cx: &mut App) -> Div {
    let theme = cx.theme().clone();
    let head = h_flex()
        .gap_2()
        .items_center()
        .min_w_0()
        .child(div().text_sm().font_semibold().truncate().child(r.title))
        .when(r.yours, |h| h.child(widgets::chip(theme.muted_foreground).child("Yours")));
    let mut text = v_flex().flex_1().min_w_0().gap_0p5().child(head);
    for (j, l) in r.lines.iter().enumerate() {
        text = text.child(line_view(("java-sync-line", ix * 100 + j), l, cx));
    }
    let acts: Vec<AnyElement> = r.acts.iter().enumerate().filter_map(|(j, a)| act_view(store, root, ix * 10 + j, a, cx)).collect();
    if !acts.is_empty() {
        text = text.child(h_flex().pt_1().gap_2().flex_wrap().children(acts));
    }
    let (st, rt, key, title) = (store.clone(), root.to_path_buf(), r.key.clone(), r.title);
    let switch = Switch::new(("java-sync", ix))
        .checked(r.on)
        .tooltip(if r.on { format!("Keep your own {} instead", lower(title)) } else { format!("Use the group's {}", lower(title)) })
        .on_click(move |on: &bool, window, cx| switch_to(&st, &rt, key.clone(), *on, confirm.clone(), window, cx));
    h_flex().w_full().items_start().gap_3().px_3p5().py_2p5().child(text).child(div().flex_none().pt_0p5().child(switch))
}

fn lower(t: &str) -> String {
    if t.starts_with("Java") { t.to_string() } else { t.to_lowercase() }
}

/// A line of a row: one line, cut with "…" when narrow, the whole of it in
/// the tooltip.
fn line_view(id: impl Into<ElementId>, l: &Line, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let color = match l.tone {
        Tone::Plain => theme.muted_foreground,
        Tone::Warn => theme.warning,
    };
    let tip: SharedString = l.text.clone().into();
    div()
        .id(id.into())
        .text_xs()
        .text_color(color)
        .truncate()
        .child(tip.clone())
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
}

fn act_view(store: &Entity<Store>, root: &Path, ix: usize, a: &Act, cx: &mut App) -> Option<AnyElement> {
    match a {
        // The download button of the Java field: same progress, same job.
        Act::Download(get) => {
            let (major, graal) = match get {
                Get::Temurin(m) => (*m, false),
                Get::OracleGraal(m) => (*m, true),
            };
            crate::java_form::java_get(major, graal, false, true, cx).map(|e| e.into_any_element())
        }
        Act::UseMine { exe, major } => {
            let (st, rt, exe): (Entity<Store>, PathBuf, PathBuf) = (store.clone(), root.to_path_buf(), exe.clone());
            Some(
                Button::new(("java-sync-mine", ix))
                    .small()
                    .outline()
                    .label(format!("Use my Java {major}"))
                    .tooltip("Start this pack with the Java you have. The download stays on offer")
                    .on_click(move |_, _, cx| st.update(cx, |s, cx| s.sync_use_my_java(&rt, &exe, cx)))
                    .into_any_element(),
            )
        }
    }
}

/// Flips a switch; turning one on that replaces this PC's own value asks
/// first.
fn switch_to(store: &Entity<Store>, root: &Path, key: Key, on: bool, confirm: Option<(String, String, String)>, window: &mut Window, cx: &mut App) {
    let Some((title, body, ok)) = confirm.filter(|_| on) else {
        store.update(cx, |s, cx| s.sync_java_switch(root, key, on, cx));
        return;
    };
    let (store, root) = (store.clone(), root.to_path_buf());
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (store, root, key) = (store.clone(), root.clone(), key.clone());
        alert
            .title(title.clone())
            .description(body.clone())
            .confirm()
            .ok_text(ok.clone())
            .on_ok(move |_, _, cx| {
                store.update(cx, |s, cx| s.sync_java_switch(&root, key.clone(), true, cx));
                true
            })
    });
}

/// The group popover's line about the Java settings and its button, for a
/// copy that shares any of them.
pub fn summary(store: &Entity<Store>, root: &Path, cx: &App) -> Option<String> {
    let sj = store.read(cx).sync_java(root)?;
    hopper::java_sync::summary(&|k| sj.on.contains(k))
}