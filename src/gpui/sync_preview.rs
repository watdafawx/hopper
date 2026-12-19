//! Made-up sync chips for `--dialog sync-chip --state sy-*`: the seven states
//! of the group chip, with the real cards, "This PC differs" rows and away
//! notes inside, built from the pure structs in `hopper::synccore::cards`
//! and `hopper::syncchip::group_look`. No friend, no group, no relay.

use crate::sync_cards::{Env, ModInfo, SentRow, name_of_file};
use crate::sync_chip::{Action, Chip, Run, Section};
use gpui_kit::assets::IconName;
use crate::sync_put_back::Span;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::*;
use hopper::synccore::cards::{Btn, Card, CardMod, DriftRow, UndoPlan, UndoRow, What, drift_row};
use hopper::synccore::model::{Change, Dot, Key, Seen, Value, Why};
use hopper::synccore::sent::Sent;
use hopper::synccore::{Answer, Drift, Risk, Step};
use hopper::syncchip::{BehindStep, SyncState, group_look};
use std::rc::Rc;

/// What every `sy-*` name shows, for `sync_chip::PREVIEWS`.
pub const NAMES: &[&str] = &[
    "sy-needs", "sy-needs-one", "sy-needs-differs", "sy-needs-big", "sy-differs", "sy-differs-big", "sy-differs-narrow", "sy-ood", "sy-behind", "sy-getting", "sy-game", "sy-failed", "sy-sending", "sy-waiting-update", "sy-held",
    "sy-not-sent", "sy-offline", "sy-insync", "sy-notes", "sy-sent", "sy-behind-big",
];

/// The jar names the cards use; the long one tests wrapping.
const LONG: &str = "Additional-Placements-Extra-Long-Mod-Name-Reloaded-Edition-1.20.1-forge-4.2.0.jar";
const JARS: [&str; 12] = [
    "jade-1.2.jar", "create-6.0.4.jar", "sodium-0.5.jar", "journeymap-5.9.jar", "farmers-delight-1.2.jar", LONG, "waystones-14.1.jar", "jei-15.3.jar", "appleskin-2.5.jar",
    "xaeros-minimap-24.2.jar", "ftb-quests-2001.jar", "ae2-15.0.jar",
];

fn env() -> Env {
    Env {
        info: Rc::new(|file: &str, _: &App| ModInfo { name: name_of_file(file), ..Default::default() }),
        by_key: Rc::new(|_: &str, _: &App| ModInfo::default()),
        want: Rc::new(|_, _| {}),
        peek: Rc::new(|_, _, _| {}),
        answer: Rc::new(|_, _, _, _, _| {}),
        put_back: Rc::new(|_, _, _| {}),
        share: Rc::new(|_, _, _| {}),
        use_mine: Rc::new(|_, _, _| {}),
        face: Rc::new(|_: &str, name: &str, cx: &mut App| crate::widgets::letter_tile(name, gpui_kit::component::ActiveTheme::theme(cx).primary, rems(1.25), cx)),
    }
}

/// What a friend's changes look like before they land; `big` is a week of them.
fn coming(big: bool) -> Vec<Step> {
    let file = |f: &str| Value::File { file: f.into(), on: true };
    let text = |t: &str| Value::Text(t.into());
    let step = |key: Key, from: Value, to: Value, name: &str| Step { key, from, to, by: Dot { author: String::new(), n: 1 }, name: name.into(), why: Why::Player };
    let mut out = vec![
        step(Key::Mod("jade".into()), Value::Gone, file("jade-15.10.3.jar"), "Mia"),
        step(Key::Mod("map".into()), file("xaeros-minimap-24.2.jar"), Value::Gone, "Mia"),
        step(Key::Loader, text("neoforge-21.1.268"), text("neoforge-21.1.250"), "Noah"),
        step(Key::JvmArgs, Value::Gone, text("-XX:+UseZGC"), "Noah"),
    ];
    if big {
        for (i, f) in JARS.iter().enumerate() {
            out.push(step(Key::Mod(format!("u{i}")), file("old.jar"), file(f), "Mia"));
        }
    }
    out
}

fn sent_rows() -> Vec<SentRow> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let row = |ago: u64, steps: Vec<Step>, have: &[&str], waiting: &[&str]| SentRow {
        sent: Sent {
            at: now - ago,
            last: 1,
            changes: steps
                .into_iter()
                .map(|s| Change { dot: s.by, key: s.key, was: s.from, now: s.to, name: s.name, lamport: 1, seen: Seen::default(), online_at: now - ago, batch: String::new(), why: s.why, era: 0 })
                .collect(),
        },
        have: have.iter().map(|n| (String::new(), n.to_string())).collect(),
        waiting: waiting.iter().map(|n| n.to_string()).collect(),
    };
    let all = coming(true);
    vec![
        row(300, vec![all[0].clone(), all[4].clone(), all[5].clone()], &["Mia", "Sam"], &["Noah"]),
        row(90_000, vec![all[2].clone()], &["Mia", "Sam"], &["Noah"]),
        row(260_000, vec![all[9].clone(), all[3].clone()], &["Mia", "Noah", "Sam"], &[]),
    ]
}

fn mods(n: usize, what: What) -> Vec<CardMod> {
    JARS.iter().take(n).map(|f| CardMod { key: Key::Mod(f.to_string()), file: f.to_string(), what, note: String::new() }).collect()
}

fn btn(label: &str, answer: Option<Answer>, lead: bool) -> Btn {
    Btn { label: label.into(), answer, lead, needs_tick: false, ticked: None }
}

fn card(id: u64, risk: Risk, who: &str, headline: &str, stays: &str, mods: Vec<CardMod>, buttons: Vec<Btn>) -> Card {
    let removes = mods.iter().filter(|m| matches!(m.what, What::Removed | What::TurnedOff)).count();
    Card { id, risk, who: who.into(), who_id: who.to_lowercase(), headline: headline.into(), stays: stays.into(), mods, removes, tick: None, others: 0, buttons, latest: id }
}

/// The kinds of card, in the order the chip ranks them.
pub fn cards(name: &str) -> Vec<Card> {
    let clash = card(
        1,
        Risk::Clash,
        "Mia",
        "Mia removed {mod}.",
        "Noah updated it too. It stays on for everyone until someone answers.",
        vec![CardMod { key: Key::Mod("jade".into()), file: "jade-1.2.jar".into(), what: What::Removed, note: String::new() }],
        vec![btn("Keep {mod}", Some(Answer::Keep), true), btn("Remove it", Some(Answer::Take), false)],
    );
    let ask = card(
        4,
        Risk::AskFirst,
        "Noah",
        "Noah changed 2 mods.",
        "You asked to check Noah's changes first.",
        mods(2, What::Updated),
        vec![btn("Take them", Some(Answer::Take), true), btn("Keep ours", Some(Answer::Keep), false)],
    );
    let back = card(
        5,
        Risk::PackBack,
        "Mia",
        "Mia moved the pack back to 5.9.1.",
        "Moving back changes mods here. History can undo it.",
        mods(2, What::Other),
        vec![btn("Stay on 6.0.4", None, true), btn("Move back too", Some(Answer::Take), false)],
    );
    let source = card(
        6,
        Risk::NewSource,
        "Noah",
        "Noah added {mod}.",
        "It comes from GitHub: TheRealOwnerName/tweaks-for-everything, which Hopper hasn't checked. Nothing installs until you allow it.",
        vec![CardMod { key: Key::Mod("tweaks".into()), file: "tweaks-1.0.jar".into(), what: What::Added, note: String::new() }],
        vec![btn("Allow and install", Some(Answer::Take), true), btn("Not now", None, false)],
    );
    match name {
        "sy-needs-one" => vec![clash],
        "sy-needs-differs" => {
            let note = |here: &str, there: &str| format!("{here} here, {there} for Alice");
            let row = |f: &str, n: String| CardMod { key: Key::Mod(f.to_string()), file: f.to_string(), what: What::Differs, note: n };
            vec![card(
                8,
                Risk::Differs,
                "Alice",
                "Alice and this PC differ on 3 mods.",
                "These PCs started out different. Nothing changes until you answer.",
                vec![row(JARS[0], note("on", "off")), row(JARS[1], note("off", "on")), row(JARS[2], note("not installed", "on"))],
                vec![btn("Use Alice's", Some(Answer::Take), true), btn("Use mine", Some(Answer::Keep), false)],
            )]
        }
        "sy-needs-big" => {
            let many = |id: u64, who: &str, n: usize| {
                let mut c = card(
                    id,
                    Risk::AskFirst,
                    who,
                    &format!("{who} changed {n} mods."),
                    &format!("You asked to check {who}'s changes first."),
                    mods(n, What::Removed),
                    vec![
                        Btn { label: "Take them".into(), answer: Some(Answer::Take), lead: true, needs_tick: n > 5, ticked: (n > 5).then(|| format!("Remove {n} mods")) },
                        btn("Keep ours", Some(Answer::Keep), false),
                    ],
                );
                c.tick = (n > 5).then(|| format!("I looked at the list. Remove all {n} from this PC too."));
                c
            };
            let mut a = many(2, "Mia", 12);
            a.others = 1;
            vec![a, many(7, "Noah", 6)]
        }
        _ => vec![clash, ask, back, source],
    }
}

fn fil(file: &str, on: bool) -> Value {
    Value::File { file: file.into(), on }
}

/// Rows of "This PC differs": missing, turned off, another file, and a jar
/// added outside Hopper.
pub fn rows(big: bool) -> Vec<DriftRow> {
    let d = |key: &str, expected: Value, found: Value| drift_row(Drift { key: Key::Mod(key.into()), expected, found });
    let mut v = vec![
        d("jade", fil("jade-1.2.jar", true), Value::Gone),
        d("create", fil("create-6.0.4.jar", true), fil("create-6.0.4.jar", false)),
        d("sodium", fil("sodium-0.5.jar", true), fil("sodium-0.6.jar", true)),
        d("tweaks", Value::Gone, fil("tweaks-1.0.jar", true)),
        // The longest name, as another file: the three buttons under it.
        d("long", fil(LONG, true), fil("Additional-Placements-Extra-Long-Mod-Name-Reloaded-Edition-1.20.1-forge-4.1.0.jar", true)),
    ];
    if big {
        for (i, f) in JARS.iter().enumerate().skip(4) {
            v.push(d(&format!("m{i}"), fil(f, true), Value::Gone));
        }
    }
    v
}

fn noop() -> Run {
    Rc::new(|_, _| {})
}

/// The state a name stands for, and how many away notes sit under it.
fn state_of(name: &str) -> (SyncState, usize) {
    let cards = cards(name).len();
    match name {
        "sy-needs" | "sy-needs-one" | "sy-needs-big" | "sy-needs-differs" => (SyncState::NeedsYou { cards }, 0),
        "sy-differs" | "sy-differs-narrow" => (SyncState::Differs { mods: rows(false).len() }, 0),
        "sy-differs-big" => (SyncState::Differs { mods: rows(true).len() }, 0),
        "sy-ood" => (SyncState::OutOfDate { who: "Mia".into() }, 0),
        "sy-behind" => (SyncState::Behind { changes: 4, from: vec!["Mia".into(), "Noah".into()], step: BehindStep::Waiting }, 0),
        "sy-getting" => (SyncState::Behind { changes: 3, from: vec!["Mia".into()], step: BehindStep::Getting }, 0),
        "sy-game" => (SyncState::Behind { changes: 3, from: vec!["Mia".into()], step: BehindStep::Game }, 0),
        "sy-failed" => (SyncState::Behind { changes: 2, from: vec!["Mia".into()], step: BehindStep::Failed }, 0),
        "sy-sending" => (SyncState::Sending { changes: 2, held: false }, 0),
        "sy-waiting-update" => (SyncState::WaitingForUpdate { who: vec!["Alice".into(), "Bob".into(), "Cara".into()], others: true }, 0),
        "sy-held" => (SyncState::Sending { changes: 2, held: true }, 0),
        "sy-not-sent" => (SyncState::NotSent { changes: 2 }, 0),
        "sy-offline" => (SyncState::Offline { to_send: 2 }, 0),
        "sy-notes" => (SyncState::InSync { checked: None }, 2),
        "sy-sent" => (SyncState::Sending { changes: 2, held: false }, 0),
        "sy-behind-big" => (SyncState::Behind { changes: 16, from: vec!["Mia".into(), "Noah".into()], step: BehindStep::Waiting }, 0),
        _ => (SyncState::InSync { checked: None }, 0),
    }
}

/// The group's chip for a `sy-*` name; `None` for any other.
pub fn chip(name: &str) -> Option<Chip> {
    if !NAMES.contains(&name) {
        return None;
    }
    let (state, notes) = state_of(name);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let news = (name == "sy-sent").then(|| {
        let news = hopper::syncchip::SentNews { have: vec!["Mia".into(), "Sam".into()], waiting: vec!["Noah".into()], arriving: false, at: now - 300 };
        hopper::syncchip::sent_look(&state, &news, "Weekend Crew", now)
    });
    let gl = news.flatten().unwrap_or_else(|| group_look(&state, now));
    let mut actions: Vec<Action> = gl
        .button
        .iter()
        .map(|label| Action { label: label.clone().into(), icon: Some(IconName::RefreshCw), primary: true, disabled: false, run: noop() })
        .collect();
    if name == "sy-sent" {
        actions.push(Action { label: "See history".into(), icon: Some(IconName::RotateCcwClock), primary: false, disabled: false, run: noop() });
    }
    let body: Option<crate::sync_chip::Body> = match &state {
        SyncState::NeedsYou { .. } => {
            let cs = cards(name);
            Some(Rc::new(move |window, cx| crate::sync_cards::cards_view(cs.clone(), env(), window, cx)))
        }
        SyncState::Differs { .. } => {
            let rs = rows(name == "sy-differs-big");
            let narrow = name == "sy-differs-narrow";
            Some(Rc::new(move |window, cx| {
                let narrow = narrow || crate::sync_cards::is_narrow(window);
                crate::sync_cards::drift_view(rs.clone(), env(), narrow, window, cx)
            }))
        }
        SyncState::Behind { .. } => {
            let big = name == "sy-behind-big";
            Some(Rc::new(move |window, cx| crate::sync_cards::coming_view(coming(big), env(), window, cx)))
        }
        _ if name == "sy-sent" => Some(Rc::new(move |_, cx| crate::sync_cards::sent_view(sent_rows(), env(), cx))),
        _ => None,
    };
    let mut sections = vec![Section { title: gl.title.clone().into(), line: gl.line.clone().into(), progress: None, body, actions }];
    if notes > 0 {
        sections.push(Section {
            title: format!("{notes} notes").into(),
            line: "".into(),
            progress: None,
            body: Some(Rc::new(move |_, cx| {
                let mut list = v_flex().w_full().gap_1();
                for (ix, (who, n)) in [("Mia", 4usize), ("Noah", 1)].into_iter().take(notes).enumerate() {
                    list = list.child(crate::sync_cards::away_row(ix, who, n, Rc::new(|_, _| {}), Some(Rc::new(|_, _| {})), cx));
                }
                list.into_any_element()
            })),
            actions: Vec::new(),
        });
    }
    let wide = matches!(state, SyncState::NeedsYou { .. } | SyncState::Differs { .. } | SyncState::Behind { .. }) || name == "sy-sent";
    Some(Chip { id: "group".into(), look: gl.look, progress: None, sections, auto_open: Vec::new(), width: wide.then_some(27.5), on_click: None })
}

/// `--dialog put-back`: Mia's changes put back, with a plan for each span:
/// today two rows, since away twelve removals (the tick), this week none.
pub fn open_put_back(window: &mut Window, cx: &mut App) {
    let plan_of: Rc<dyn Fn(Span, &App) -> UndoPlan> = Rc::new(|span, _| match span {
        Span::Today => UndoPlan {
            rows: vec![
                UndoRow { key: Key::Mod("jade".into()), file: "jade-1.2.jar".into(), says: "removed it · comes back".into(), takes_away: false },
                UndoRow { key: Key::Mod("create".into()), file: "create-6.0.4.jar".into(), says: "updated it · goes back to 6.0.3".into(), takes_away: false },
            ],
            left: vec![(Key::Mod("sodium".into()), "Noah".into())],
            removes: 0,
        },
        Span::Away => UndoPlan {
            rows: JARS
                .iter()
                .enumerate()
                .map(|(i, f)| UndoRow { key: Key::Mod(format!("m{i}")), file: f.to_string(), says: "added it · goes away for everyone".into(), takes_away: true })
                .collect(),
            left: vec![(Key::Mod("sodium".into()), "Noah".into()), (Key::Mod("jei".into()), "Ava".into())],
            removes: 12,
        },
        Span::Week => UndoPlan::default(),
    });
    let env_of: Rc<dyn Fn() -> Env> = Rc::new(env);
    crate::sync_put_back::open_with("mia".into(), "Mia".into(), plan_of, env_of, Rc::new(|_, _| {}), window, cx);
}

/// `--dialog pack-friends`: the "Your friends" block of a pack update, in a
/// stand-in dialog (the real one needs a copy kept by a live group).
pub fn open_pack_friends(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, window, cx| {
        let state = window.use_keyed_state(ElementId::Name("pack-friends-clean".into()), cx, |_, _| false);
        let clean = *state.read(cx);
        let mia = if clean { "Mia: Their 3 changed settings files go back to the pack's. 2 mods stay off." } else { "Mia: Keeps their 3 changed settings files. 2 mods stay off." };
        let says = vec![mia.to_string(), "Noah: Waits until their game closes.".to_string()];
        let st = state.clone();
        let block = crate::pack_update::friends_view(
            says,
            vec!["Ava".into()],
            clean,
            move |v: &bool, _, cx| {
                let v = *v;
                st.update(cx, |s, cx| {
                    *s = v;
                    cx.notify();
                });
            },
            cx,
        );
        dialog
            .title("Update Skyblock Server")
            .w(rems(34.).to_pixels(window.rem_size()))
            .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(v_flex().w_full().gap_3().child(div().text_sm().child("Skyblock 6.0.4 replaces 6.0.3: 3 mods update.")).child(block))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("pf-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("pf-go").primary().label(if clean { "Update for everyone" } else { "Update" }))),
            )
    });
}
