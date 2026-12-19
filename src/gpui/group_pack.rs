//! The group chip of the instance hero for a pack kept in step with a friends
//! group: whether this PC's copy has what the group has, and "Pull now"
//! (`hopper::groupstatus`, `hopper::syncchip`). The changes themselves are
//! taken in by the sync core (`hopper::synccore`); the notice here is only
//! for a pack that lacks a mod another one needs.

use crate::notice_slot::{self, Notice, Tier};
use crate::store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::groupstatus::Status;
use std::path::Path;
use std::rc::Rc;

/// The one-line status of a group copy at `root`: icon, tier and tooltip
/// that go with each state.
pub fn look(status: &Status) -> (IconName, Tier) {
    match status {
        Status::InStep { .. } => (IconName::CircleCheck, Tier::Info),
        Status::Updating { .. } | Status::Sending => (IconName::RefreshCw, Tier::Info),
        Status::WaitsForGame { .. } => (IconName::Clock, Tier::Info),
        Status::WaitsForYou { .. } => (IconName::CircleAlert, Tier::Choice),
        Status::Cant { .. } => (IconName::CircleAlert, Tier::Choice),
        Status::Offline { .. } => (IconName::CircleOff, Tier::Info),
        Status::NeedsMod { .. } => (IconName::PackageX, Tier::Stop),
        Status::Parked { .. } => (IconName::Users, Tier::Choice),
        Status::ToPush { .. } => (IconName::Upload, Tier::Info),
        Status::AfterYours { .. } => (IconName::Clock, Tier::Info),
        Status::Behind { .. } | Status::CantCheck => (IconName::CircleAlert, Tier::Choice),
        Status::Checking => (IconName::RefreshCw, Tier::Info),
        Status::ByHand { .. } => (IconName::Download, Tier::Choice),
    }
}

/// The "Pull now" button; icon only when the page is narrow. In step there
/// is nothing to pull, so it reads "Check now".
pub fn pull_button(store: &Entity<Store>, root: &Path, pulling: bool, in_step: bool, narrow: bool, id: &'static str) -> Button {
    let (store, root) = (store.clone(), root.to_path_buf());
    let b = Button::new(id)
        .small()
        .outline()
        .icon(IconName::RefreshCw)
        .disabled(pulling)
        .tooltip("Checks the group for newer changes and takes them in now");
    let b = if narrow { b } else { b.label(if pulling { "Checking…" } else if in_step { "Check now" } else { "Pull now" }) };
    b.on_click(move |_, _, cx| store.update(cx, |s, cx| s.pull_group_now(&root, cx)))
}

/// The sync chip of the hero for the group copy at `root`: how it stands,
/// and in its popover what that means and what can be done. `None` when
/// the instance isn't a group copy. The chip is the whole story for a
/// state that needs nothing (busy, behind, offline, failed); the one state
/// the sync core doesn't say, a required mod the pack lacks, puts a notice
/// ([`group_status_bar`]) in the popover, with its button.
pub fn group_chip(store: &Entity<Store>, root: &Path, cx: &mut App) -> Option<crate::sync_chip::Chip> {
    // Debug builds only: HOPPER_DEV_DIFFERS_NAMES=1 shows "This PC differs"
    // with made-up rows of mods missing from the folder, through the real
    // `sync_env`, so the names, icons and lookups can be checked on screen
    // without a friend group.
    #[cfg(debug_assertions)]
    if std::env::var_os("HOPPER_DEV_DIFFERS_NAMES").is_some() {
        return Some(dev_differs_chip(store, root));
    }
    // Jars a friend offered (design/local-jar-sharing.md) ride in the same
    // popover; a copy with no group status shows them on a chip of its own.
    let jars = crate::jar_share_ui::section(store, root, cx);
    let Some(mut chip) = group_status_chip(store, root, cx) else { return crate::jar_share_ui::only_chip(store, root, cx) };
    if let Some(jars) = jars {
        let waiting = crate::jar_share_ui::waiting(store, root, cx);
        // A calm chip turns to "Needs you" while a jar waits for an answer.
        if waiting > 0 && matches!(chip.look.tone, hopper::groupstatus::Tone::Good | hopper::groupstatus::Tone::Quiet) {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            chip.look = hopper::syncchip::group_look(&hopper::syncchip::SyncState::NeedsYou { cards: waiting }, now).look;
        }
        chip.sections.push(jars);
        chip.width = Some(chip.width.map_or(27.5, |w| w.max(27.5)));
    }
    Some(chip)
}

/// The made-up "This PC differs" chip of `HOPPER_DEV_DIFFERS_NAMES` (debug
/// builds). Rows: a mod in History, a CurseForge mod, a Modrinth mod, a
/// CurseForge project that doesn't exist, and a mod turned off that is in the
/// copy's list. `HOPPER_DEV_LOOKUP_DELAY_MS` slows the lookups so the
/// placeholder can be captured.
#[cfg(debug_assertions)]
fn dev_differs_chip(store: &Entity<Store>, root: &Path) -> crate::sync_chip::Chip {
    use crate::sync_chip::{Chip, Section};
    use hopper::synccore::cards::drift_row;
    use hopper::synccore::model::{Key, Value};
    use hopper::synccore::Drift;
    use hopper::syncchip::SyncState;
    let missing = |key: &str, file: &str| drift_row(Drift { key: Key::Mod(key.into()), expected: Value::File { file: file.into(), on: true }, found: Value::Gone });
    let rows = vec![
        // In History (the scratch copy has a record of it).
        missing("cf:238222", "cf:5101020"),
        // Never on this PC: CurseForge names it.
        missing("cf:328085", "cf:5103030"),
        // Modrinth.
        missing("mr:gvQqBUqZ", "mr:Zk5Rg8nB"),
        // A project no site has.
        missing("cf:999999999", "cf:999999998"),
    ];
    // A mod of the copy's list that is turned off outside Hopper.
    let mut rows = rows;
    rows.push(drift_row(Drift { key: Key::Mod("cf:306612".into()), expected: Value::PackDefault, found: Value::PackOff }));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let state = SyncState::Differs { mods: rows.len() };
    let gl = hopper::syncchip::group_look(&state, now);
    let (st, rt) = (store.clone(), root.to_path_buf());
    let body: crate::sync_chip::Body = Rc::new(move |window, cx| {
        let narrow = crate::sync_cards::is_narrow(window);
        crate::sync_cards::drift_view(rows.clone(), sync_env(&st, &rt), narrow, window, cx)
    });
    Chip {
        id: "group".into(),
        look: gl.look,
        progress: None,
        sections: vec![Section { title: gl.title.clone().into(), line: gl.line.clone().into(), progress: None, body: Some(body), actions: Vec::new() }],
        auto_open: Vec::new(),
        width: Some(27.5),
        on_click: None,
    }
}

fn group_status_chip(store: &Entity<Store>, root: &Path, cx: &mut App) -> Option<crate::sync_chip::Chip> {
    use crate::sync_chip::{Action, Chip, Section};
    let s = store.read(cx);
    let status = s.group_status(root)?;
    // Files only the website gives are the Downloads chip's.
    if matches!(status, Status::ByHand { .. }) {
        return None;
    }
    // A copy kept by the sync core says its state with the seven of
    // `hopper::syncchip::group_look`.
    if !matches!(status, Status::NeedsMod { .. })
        && let Some(state) = s.sync_state(root, s.sync_connected())
    {
        return Some(sync_group_chip(store, root, state, cx));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let pulling = s.group_pulling(root);
    let pulled = s.group_pulled(root).map(|(t, bad)| (t.to_string(), bad));
    let pulled_bad = pulled.as_ref().is_some_and(|(_, bad)| *bad);
    let look = hopper::syncchip::status_look(&status, pulling, pulled_bad, false);
    if look.strip
        && let Some(notice) = group_status_bar(store, root, cx)
    {
        // The notice is asked for again whenever the popover draws, so its
        // buttons and lists are current. A problem that stops play opens it
        // once by itself.
        let auto_open = notice_slot::stop_ids(std::slice::from_ref(&notice));
        let (st, rt) = (store.clone(), root.to_path_buf());
        let producer: notice_slot::Producer = Rc::new(move |_, cx| group_status_bar(&st, &rt, cx).into_iter().collect());
        let body = notice_slot::body(&format!("group:{}", root.display()), producer);
        return Some(Chip {
            id: "group".into(),
            look,
            progress: None,
            sections: vec![Section { title: "".into(), line: "".into(), progress: None, body: Some(body), actions: Vec::new() }],
            auto_open,
            // As wide as the "Needs you" list: the rows hold mod names and a button.
            width: Some(32.),
            on_click: None,
        });
    }
    let in_step = matches!(status, Status::InStep { .. });
    let (title, line) = match (&status, &pulled) {
        (Status::InStep { .. }, Some((t, false))) => ("Your copy matches the group.".to_string(), t.clone()),
        (Status::InStep { .. }, _) => ("Your copy matches the group.".to_string(), in_step_line(&status.detail(now), false)),
        (_, Some((t, true))) => ("Couldn't take the changes in".to_string(), t.clone()),
        _ => (status.title(), status.detail(now)),
    };
    // Pull now is always there; in step it only checks.
    let (st, rt) = (store.clone(), root.to_path_buf());
    let label = if pulling { "Checking…" } else if in_step { "Check now" } else { "Pull now" };
    let pull = Action {
        label: label.into(),
        icon: Some(IconName::RefreshCw),
        primary: true,
        disabled: pulling,
        run: Rc::new(move |_, cx| st.update(cx, |s, cx| s.pull_group_now(&rt, cx))),
    };
    Some(Chip {
        id: "group".into(),
        look,
        progress: None,
        sections: vec![Section { title: title.into(), line: line.into(), progress: None, body: None, actions: vec![pull] }],
        auto_open: Vec::new(),
        width: None,
        on_click: None,
    })
}

/// A mod as the sync views show it, from what [`hopper::modnames`] found.
fn mod_info_of(who: hopper::modnames::Who<'_>, s: &Store) -> crate::sync_cards::ModInfo {
    use crate::sync_cards::ModInfo;
    use hopper::modnames::{Who, stem, unknown_name};
    match who {
        Who::Here(a) | Who::Past(a) => {
            ModInfo { name: if a.name.is_empty() { stem(&a.file_name) } else { a.name.clone() }, icon: s.image(&a.icon).map(Path::to_path_buf), project: a.project_id, ..Default::default() }
        }
        Who::Site(f) => ModInfo { icon: s.image(&f.icon).map(Path::to_path_buf), name: f.name, project: f.project, ..Default::default() },
        Who::Asking => ModInfo { pending: true, ..Default::default() },
        // What the id itself says (a jar name), else which site it is from:
        // the sites were asked and didn't name it, so say that in words.
        // A file id alone knows no site: leave the name empty so the caller
        // can still try the mod's key, and only then say "a mod".
        Who::Nothing { words, site: None } if words.is_empty() => ModInfo::default(),
        Who::Nothing { words, site } if words.is_empty() => ModInfo {
            name: unknown_name(site),
            note: site.map(|_| "name not found yet, Hopper tries again".to_string()),
            ..Default::default()
        },
        Who::Nothing { words, .. } => ModInfo { name: words, ..Default::default() },
    }
}

/// A view is about to draw the mods with these key texts. Starts what it takes
/// to name the ones this PC can't: icons of the known ones are fetched, the
/// rest are looked for in the copy's other instances and then asked about on
/// CurseForge and Modrinth, all together, off the UI thread. Asking again
/// for the same keys does nothing, so every draw may call it.
pub fn want_names(store: &Entity<Store>, root: &Path, keys: Vec<String>, cx: &mut App) {
    use hopper::modnames::{Found, Live, Who, by_key, lookup, names, resolve_key};
    let (names, now) = (names(), std::time::Instant::now());
    let past = names.past(root, now);
    let mut icons: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    {
        let s = store.read(cx);
        let live = s.instance(root).map_or(&[][..], |i| i.addons.as_slice());
        for k in &keys {
            match resolve_key(k, live, &past, names) {
                Who::Here(a) | Who::Past(a) => icons.push(a.icon.clone()),
                Who::Site(f) => icons.push(f.icon),
                Who::Asking | Who::Nothing { site: Some(_), .. } => unknown.push(k.clone()),
                Who::Nothing { .. } => {}
            }
        }
    }
    // Asked about once; a miss waits for its retry.
    let mut due = names.due(&unknown, now);
    // Another instance on this PC may have the mod: no question needed.
    if !due.is_empty() {
        let s = store.read(cx);
        due.retain(|k| {
            let Some(a) = s.instances().iter().find_map(|i| by_key(&i.addons, k)) else { return true };
            let found = Found { name: if a.name.is_empty() { hopper::modnames::stem(&a.file_name) } else { a.name.clone() }, icon: a.icon.clone(), project: a.project_id };
            icons.push(found.icon.clone());
            names.put(k, found);
            false
        });
    }
    icons.retain(|i| !i.is_empty());
    if !icons.is_empty() {
        store.update(cx, |s, _| icons.iter().for_each(|i| s.want_image(i)));
    }
    if due.is_empty() {
        return;
    }
    let this = store.downgrade();
    cx.spawn(async move |cx| {
        let asked = due.clone();
        let found = cx
            .background_spawn(async move {
                // Debug builds: a slow site, so the placeholder can be captured.
                #[cfg(debug_assertions)]
                if let Some(ms) = std::env::var("HOPPER_DEV_LOOKUP_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
                lookup(&asked, &Live)
            })
            .await;
        let icons: Vec<String> = found.values().map(|f| f.icon.clone()).filter(|i| !i.is_empty()).collect();
        let now = std::time::Instant::now();
        names.settle(&due, found, now);
        this.update(cx, |s, cx| {
            icons.iter().for_each(|i| s.want_image(i));
            cx.notify();
        })
        .ok();
        // A key the sites didn't name is asked again by itself: redraw when
        // its wait is over (the draw asks).
        if let Some(wait) = names.next_retry(now) {
            cx.background_executor().timer(wait + std::time::Duration::from_secs(1)).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        }
    })
    .detach();
}

/// The Env of the sync views for the copy at `root`: who a mod is, and what
/// each button does in the store.
pub fn sync_env(store: &Entity<Store>, root: &Path) -> crate::sync_cards::Env {
    use crate::sync_cards::Env;
    use hopper::synccore::Answer;
    let (s1, r1) = (store.clone(), root.to_path_buf());
    let (s7, r7) = (store.clone(), root.to_path_buf());
    let (s8, r8) = (store.clone(), root.to_path_buf());
    let (s2, r2) = (store.clone(), root.to_path_buf());
    let (s3, r3) = (store.clone(), root.to_path_buf());
    let (s4, r4) = (store.clone(), root.to_path_buf());
    let (s5, r5) = (store.clone(), root.to_path_buf());
    let (s6, r6) = (store.clone(), root.to_path_buf());
    let s9 = store.clone();
    Env {
        // Cards name a mod by its file id ("link:...", "cf:123"): found in
        // this copy's list by id, then by jar name, then in History (a mod
        // this PC took out or lost is only there). Never asks a site: a file
        // id isn't a project id.
        info: Rc::new(move |file: &str, cx: &App| {
            let s = s1.read(cx);
            let past = hopper::modnames::names().past(&r1, std::time::Instant::now());
            let live = s.instance(&r1).map_or(&[][..], |i| i.addons.as_slice());
            mod_info_of(hopper::modnames::resolve_file(file.trim_end_matches(".disabled"), live, &past), s)
        }),
        // A key's text ("cf:<project>"): the same lists, then what the sites said.
        by_key: Rc::new(move |key: &str, cx: &App| {
            let s = s7.read(cx);
            let names = hopper::modnames::names();
            let past = names.past(&r7, std::time::Instant::now());
            let live = s.instance(&r7).map_or(&[][..], |i| i.addons.as_slice());
            mod_info_of(hopper::modnames::resolve_key(key, live, &past, names), s)
        }),
        want: Rc::new(move |keys: Vec<String>, cx: &mut App| want_names(&s8, &r8, keys, cx)),
        peek: Rc::new(move |project, _, cx| {
            let root = r2.clone();
            s2.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::Peek { root, project }));
        }),
        answer: Rc::new(move |card, answer: Option<Answer>, others, _, cx| {
            let (root, card) = (r3.clone(), card.clone());
            s3.update(cx, |s, cx| match answer {
                Some(a) => s.sync_answer_card(&root, &card, a, others, cx),
                None => s.sync_hide_card(&root, &card, cx),
            });
        }),
        put_back: Rc::new(move |row, _, cx| {
            let (root, key) = (r4.clone(), row.drift.key.clone());
            s4.update(cx, |s, cx| s.sync_put_back_keys(&root, Some(vec![key]), cx));
        }),
        share: Rc::new(move |row, _, cx| {
            let (root, key) = (r5.clone(), row.drift.key.clone());
            s5.update(cx, |s, cx| s.sync_share_keys(&root, Some(vec![key]), cx));
        }),
        use_mine: Rc::new(move |row, _, cx| {
            let (root, key) = (r6.clone(), row.drift.key.clone());
            s6.update(cx, |s, cx| s.sync_use_mine_keys(&root, vec![key], cx));
        }),
        face: Rc::new(move |mc: &str, name: &str, cx: &mut App| crate::friends::face(&s9, mc, name, rems(1.25), cx)),
    }
}

/// The chip of a copy kept by the sync core: the state's words come from
/// `group_look`; the popover holds the cards of "Needs you", the rows of
/// "This PC differs", the friends' notes, and the state's one button.
fn sync_group_chip(store: &Entity<Store>, root: &Path, state: hopper::syncchip::SyncState, cx: &mut App) -> crate::sync_chip::Chip {
    use crate::sync_chip::{Action, Chip, Section};
    use hopper::syncchip::SyncState;
    let s = store.read(cx);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // With nothing else to say, the chip says who has what was sent from here.
    let quiet = matches!(state, SyncState::InSync { .. } | SyncState::Sending { held: false, .. } | SyncState::WaitingForUpdate { .. });
    let sent = if quiet { s.sync_sent(root, 3) } else { None };
    let news = sent.as_ref().and_then(|(group, _, news)| hopper::syncchip::sent_look(&state, news, group, now));
    let told = news.is_some();
    let gl = news.unwrap_or_else(|| hopper::syncchip::group_look(&state, now));
    let pulling = s.group_pulling(root);
    let pushing = s.pushing_at(root);
    let notes = s.sync_away_notes(root);
    let kept = if matches!(state, SyncState::Differs { .. }) { hopper::synccore::cards::kept_line(&s.sync_drift_rows(root)) } else { None };
    let line = match s.group_pulled(root) {
        Some((t, _)) => t.to_string(),
        None => kept.map_or_else(|| gl.line.clone(), str::to_string),
    };
    let mut actions: Vec<Action> = Vec::new();
    let (st, rt) = (store.clone(), root.to_path_buf());
    if let Some(label) = &gl.button {
        let run: crate::sync_chip::Run = match &state {
            SyncState::Differs { .. } | SyncState::Follows { here: 1.., .. } => {
                let (st, rt) = (st.clone(), rt.clone());
                Rc::new(move |_, cx| st.update(cx, |s, cx| s.sync_put_back_keys(&rt, None, cx)))
            }
            SyncState::OutOfDate { .. } => {
                let st = st.clone();
                Rc::new(move |_, cx| {
                    st.update(cx, |s, cx| {
                        if matches!(s.self_update(), Some(crate::store::SelfUpdate::Available(_))) {
                            s.install_self_update();
                        } else {
                            s.check_self_update();
                        }
                        cx.notify();
                    })
                })
            }
            SyncState::Sending { held: true, .. } => {
                let (st, rt) = (st.clone(), rt.clone());
                Rc::new(move |_, cx| st.update(cx, |s, cx| s.push_changes(std::slice::from_ref(&rt), cx)))
            }
            // Changes the service hasn't taken: post them now, even if the last
            // answer was an error.
            SyncState::NotSent { .. } => {
                let st = st.clone();
                Rc::new(move |_, cx| st.update(cx, |s, cx| s.sync_send_now(cx)))
            }
            SyncState::Offline { to_send } if *to_send > 0 => {
                let st = st.clone();
                Rc::new(move |_, cx| st.update(cx, |s, cx| s.sync_send_now(cx)))
            }
            SyncState::Offline { .. } | SyncState::Behind { step: hopper::syncchip::BehindStep::Failed, .. } => {
                let (st, rt) = (st.clone(), rt.clone());
                Rc::new(move |_, cx| st.update(cx, |s, cx| s.recheck_group(&rt, cx)))
            }
            _ => {
                let (st, rt) = (st.clone(), rt.clone());
                Rc::new(move |_, cx| st.update(cx, |s, cx| s.pull_group_now(&rt, cx)))
            }
        };
        // Sending isn't a pull: its button stays "Send now" while one runs.
        let sends = matches!(state, SyncState::NotSent { .. } | SyncState::Offline { to_send: 1.. });
        let disabled = (pulling && !sends) || (matches!(state, SyncState::Sending { held: true, .. }) && pushing);
        let label = if pulling && !sends { "Checking…".to_string() } else { label.clone() };
        actions.push(Action { label: label.into(), icon: Some(IconName::RefreshCw), primary: true, disabled, run });
    }
    let body: Option<crate::sync_chip::Body> = match &state {
        SyncState::NeedsYou { .. } => {
            let (st, rt) = (store.clone(), root.to_path_buf());
            Some(Rc::new(move |window, cx| {
                let cards = st.read(cx).sync_cards(&rt);
                crate::sync_cards::cards_view(cards, sync_env(&st, &rt), window, cx)
            }))
        }
        SyncState::Differs { .. } => {
            let (st, rt) = (store.clone(), root.to_path_buf());
            Some(Rc::new(move |window, cx| {
                let rows = st.read(cx).sync_drift_rows(&rt);
                let narrow = crate::sync_cards::is_narrow(window);
                crate::sync_cards::drift_view(rows, sync_env(&st, &rt), narrow, window, cx)
            }))
        }
        SyncState::Follows { here: 1.., .. } => {
            let (st, rt) = (store.clone(), root.to_path_buf());
            Some(Rc::new(move |_, cx| {
                let s = st.read(cx);
                let jar = |m: &str| s.instance(&rt).and_then(|i| i.addons.iter().find(|a| hopper::groupkey::is_addon(a, m))).map(|a| a.file_name.clone()).unwrap_or_default();
                let rows = s.sync_drift_rows(&rt);
                let settings = s.settings_apart(&rt).iter().map(|(m, n)| (m.clone(), jar(m), *n)).collect();
                crate::sync_cards::apart_view(rows, settings, sync_env(&st, &rt), cx)
            }))
        }
        SyncState::Behind { .. } => {
            let (st, rt) = (store.clone(), root.to_path_buf());
            Some(Rc::new(move |window, cx| {
                let steps = st.read(cx).sync_coming(&rt);
                crate::sync_cards::coming_view(steps, sync_env(&st, &rt), window, cx)
            }))
        }
        _ => None,
    };
    let history = sent.map(|(_, rows, _)| rows).filter(|rows| !rows.is_empty());
    let has_history = history.is_some();
    let body = match history {
        // Under its own heading when the section above is about something else.
        Some(rows) => {
            let (st, rt) = (store.clone(), root.to_path_buf());
            actions.push(Action {
                label: "See history".into(),
                icon: Some(IconName::RotateCcwClock),
                primary: false,
                disabled: false,
                run: Rc::new(move |window, cx| crate::backups_view::open(st.clone(), rt.clone(), window, cx)),
            });
            let (st, rt) = (store.clone(), root.to_path_buf());
            let view: crate::sync_chip::Body = Rc::new(move |_, cx| {
                let list = crate::sync_cards::sent_view(rows.clone(), sync_env(&st, &rt), cx);
                v_flex().w_full().gap_1().when(!told, |d| d.child(crate::widgets::caption("Last sent", cx).text_xs())).child(list).into_any_element()
            });
            Some(view)
        }
        None => body,
    };
    let mut sections = vec![Section { title: gl.title.clone().into(), line: line.into(), progress: None, body, actions }];
    if !notes.is_empty() {
        let (st, rt) = (store.clone(), root.to_path_buf());
        let count = notes.len();
        let follows = s.lead_followed(root).is_some();
        sections.push(Section {
            title: if count == 1 { "1 note".into() } else { format!("{count} notes").into() },
            line: "".into(),
            progress: None,
            body: Some(Rc::new(move |_, cx| {
                let mut list = v_flex().w_full().gap_1();
                for (ix, n) in st.read(cx).sync_away_notes(&rt).into_iter().enumerate() {
                    let (s1, r1) = (st.clone(), rt.clone());
                    let (s2, r2, id, name, since) = (st.clone(), rt.clone(), n.id.clone(), n.name.clone(), n.since);
                    let see: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |_, cx| {
                        let root = r1.clone();
                        s1.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::ShowInstance(root)));
                    });
                    let put: Rc<dyn Fn(&mut Window, &mut App)> =
                        Rc::new(move |window, cx| crate::sync_put_back::open(s2.clone(), r2.clone(), id.clone(), name.clone(), since, window, cx));
                    list = list.child(crate::sync_cards::away_row(ix, &n.name, n.changes, see, (!follows).then_some(put), cx));
                }
                list.into_any_element()
            })),
            actions: Vec::new(),
        });
    }
    // What the copy shares besides mods; the switches are in its Settings.
    if let Some(line) = crate::java_sync::summary(store, root, cx) {
        let (st, rt) = (store.clone(), root.to_path_buf());
        sections.push(Section {
            title: "Java settings".into(),
            line: line.into(),
            progress: None,
            body: None,
            actions: vec![Action {
                label: "Change in Settings".into(),
                icon: Some(IconName::Settings),
                primary: false,
                disabled: false,
                run: Rc::new(move |_, cx| {
                    let root = rt.clone();
                    st.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::ShowSettings(root)));
                }),
            }],
        });
    }
    let wide = matches!(state, SyncState::NeedsYou { .. } | SyncState::Differs { .. } | SyncState::Behind { .. } | SyncState::Follows { here: 1.., .. }) || has_history;
    Chip {
        id: "group".into(),
        look: gl.look,
        progress: None,
        sections,
        auto_open: Vec::new(),
        // As wide as the mock's cards (440 px): mod names, a chip and buttons fit a row.
        width: wide.then_some(27.5),
        on_click: None,
    }
}
/// The line under "Same as the group": the status line without its first
/// sentence (the title says it), or what Pull now just did, as it is.
fn in_step_line(detail: &str, from_pull: bool) -> String {
    if from_pull {
        return detail.to_string();
    }
    detail.strip_prefix("Same as the group. ").unwrap_or("Nothing new to take in.").to_string()
}

/// names are links with their icons, and one button gets what is missing.
/// Every other state is the chip's own words ([`sync_group_chip`]).
pub fn group_status_bar(store: &Entity<Store>, root: &Path, cx: &mut App) -> Option<Notice> {
    let s = store.read(cx);
    let status = s.group_status(root)?;
    let Status::NeedsMod { needs } = &status else { return None };
    let busy = s.is_busy(root);
    let pulling = s.group_pulling(root);
    let pulled = s.group_pulled(root).map(|(t, _)| t.to_string());
    let (icon, tier) = look(&status);
    let from_pull = pulled.is_some();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let detail = pulled.unwrap_or_else(|| status.detail(now));
    let mut n = Notice::new("group-status", tier, status.title()).icon(icon);
    // The mods it names are links with their icons.
    n = if from_pull { n.subject(detail) } else { n.subject_rich(detail, needs_line(store, root, needs, cx)) };
    if needs.iter().any(|n| n.to_get()) {
        // Download what the pack lacks; the group's sync then carries it to
        // everyone.
        let ids: Vec<String> = needs.iter().filter(|n| n.to_get()).map(|n| n.id.clone()).collect();
        let label = if ids.len() == 1 { "Add it" } else { "Add them" };
        let (store, root) = (store.clone(), root.to_path_buf());
        n = n.primary(move |fit| {
            notice_slot::main_button(Button::new("group-add-needed").small(), fit)
                .icon(IconName::Download)
                .label(label)
                .disabled(busy)
                .tooltip("Downloads it from Modrinth or CurseForge. It goes to the group's pack too")
                .on_click(move |_, _, cx| {
                    let (store, root, ids) = (store.clone(), root.clone(), ids.clone());
                    store.update(cx, |s, _| {
                        s.add_group_needs(&root, ids);
                    });
                })
        });
    }
    // Pull now checks; the group's changes come in by themselves.
    let (store, root) = (store.clone(), root.to_path_buf());
    n = n.action_fit(move |fit| pull_button(&store, &root, pulling, false, fit.narrow, "group-pull"));
    Some(n)
}

/// The "Missing a required mod" notice's line as elements: the mods it names
/// (the missing ones and the ones that need them) with their icons, each
/// opening its page beside the instance. A missing mod no site has a page
/// for shows its id and doesn't open.
fn needs_line(store: &Entity<Store>, root: &Path, needs: &[hopper::groupdeps::Need], cx: &mut App) -> AnyElement {
    use hopper::groupdeps::Piece;
    let wanted: Vec<String> = needs.iter().filter_map(|n| store.read(cx).group_need_project(&n.id)).map(|(_, icon)| icon).filter(|i| !i.is_empty()).collect();
    store.update(cx, |s, _| wanted.iter().for_each(|i| s.want_image(i)));
    let s = store.read(cx);
    let inst = s.instance(root);
    let peek = |id: String, name: String, icon: Option<std::path::PathBuf>, project: u64, cx: &App| {
        let (store, root) = (store.clone(), root.to_path_buf());
        crate::widgets::mod_link(
            SharedString::from(id),
            name,
            icon.as_deref(),
            project,
            move |project, _, cx| {
                let root = root.clone();
                store.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::Peek { root, project }));
            },
            cx,
        )
        .font_semibold()
        .into_any_element()
    };
    // No gap: the words carry their own spaces, so a comma sits against the
    // mod before it.
    // The line wraps: in the chip's popover a long sentence must not squeeze
    // the mod names to nothing and leave their icons on top of the words.
    let mut line = Vec::new();
    for (i, piece) in hopper::groupdeps::detail_pieces(needs).into_iter().enumerate() {
        match piece {
            Piece::Text(t) => crate::widgets::flow_words(&mut line, &t),
            Piece::Need(k) => {
                let n = &needs[k];
                let (project, icon) = s.group_need_project(&n.id).unwrap_or_default();
                line.push(peek(format!("need-dep:{i}"), n.name.clone(), s.image(&icon).map(Path::to_path_buf), project, cx));
            }
            Piece::By(name) => {
                let jar = needs.iter().flat_map(|n| n.by.iter()).find(|(by, _)| *by == name).map(|(_, f)| f.as_str());
                let a = jar.and_then(|f| inst.and_then(|i| i.addons.iter().find(|a| a.file_name.eq_ignore_ascii_case(f))));
                line.push(peek(format!("need-by:{i}"), name, a.and_then(|a| s.image(&a.icon)).map(Path::to_path_buf), a.map_or(0, |a| a.project_id), cx));
            }
        }
    }
    h_flex().w_full().min_w_0().flex_wrap().items_center().children(line).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::in_step_line;

    #[test]
    fn in_step_line_drops_the_repeated_sentence() {
        assert_eq!(in_step_line("Same as the group. Checked 2 min ago.", false), "Checked 2 min ago.");
        assert_eq!(in_step_line("Same as the group.", false), "Nothing new to take in.");
    }

    #[test]
    fn in_step_line_keeps_what_pull_now_did() {
        let said = "Took in 3 changes from Mia. Now the same as the group.";
        assert_eq!(in_step_line(said, true), said);
    }
}
