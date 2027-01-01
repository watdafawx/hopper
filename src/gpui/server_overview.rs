//! The cards on a server's Overview: recent crashes, backups and how to join,
//! each with its next step. Everything in them is what the other pages of the
//! server already ask for (its crash list, its backups, its schedule), plus
//! what the disk and player cards show.

use crate::crash_list::{self, Report};
use crate::panel_tabs::{self, Target};
use crate::store::{Store, StoreEvent};
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The crashes the card names.
const CRASHES: usize = 3;
/// Content at least this wide (rem) has the three cards side by side; under
/// [`PAIR_MIN`] they stack.
const ROW_MIN: f32 = 58.;
const PAIR_MIN: f32 = 36.;

/// The newest backup, as the Backups tab lists it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Newest {
    at: i64,
    size: u64,
    full: bool,
    kind: String,
    /// What went wrong while it was made.
    warning: Option<String>,
}

/// What the Disk card shows, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Disk {
    pub free: u64,
    /// The whole drive; None when the panel doesn't say.
    pub total: Option<u64>,
    pub world: Option<u64>,
    pub backups: u64,
}

/// Under this much free the card turns amber (or under a tenth of the drive).
const LOW_DISK: u64 = 10 << 30;

impl Disk {
    pub fn low(&self) -> bool {
        self.free < LOW_DISK || self.total.is_some_and(|t| self.free < t / 10)
    }

    /// "World 4.2 GB · backups 11 GB".
    pub fn uses(&self) -> String {
        self.world
            .map(|w| format!("World {}", panel_tabs::bytes(w)))
            .into_iter()
            .chain([format!("backups {}", panel_tabs::bytes(self.backups))])
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// What the Overview knows of the server it shows.
pub struct OverviewData {
    root: Option<PathBuf>,
    target: Option<Target>,
    /// Goes up with every server and reload: a late answer is dropped.
    turn: u64,
    /// The run state the last read was for.
    stamp: u64,
    crashes: Option<Result<Vec<Report>, String>>,
    backup: Option<Result<Option<Newest>, String>>,
    /// Minutes between scheduled backups; 0: none. None: not known.
    every: Option<u32>,
    /// Free disk and the backups' share, from the backups answer.
    space: Option<(u64, u64)>,
    world: Option<u64>,
    drive: Option<u64>,
    /// Lowercase names of the operators; None until the panel says.
    ops: Option<Vec<String>>,
    /// Who was online at the last read of `ops`.
    online: Vec<String>,
    _subs: Vec<Subscription>,
}

impl OverviewData {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&store, |this, _, e: &StoreEvent, cx| {
            let here = |r: &Path| this.root.as_deref() == Some(r);
            match e {
                StoreEvent::CrashesChanged(r) if here(r) => this.read_crashes(cx),
                StoreEvent::PanelChanged(r, areas) if here(r) => {
                    let any = |names: &[&str]| areas.iter().any(|a| a == "*" || names.contains(&a.as_str()));
                    if any(&["backups", "schedule"]) {
                        this.read_backups(cx)
                    }
                    if any(&["worlds"]) {
                        this.read_disk(cx)
                    }
                    if any(&["players"]) {
                        this.read_players(cx)
                    }
                }
                _ => {}
            }
        });
        OverviewData {
            root: None,
            target: None,
            turn: 0,
            stamp: 0,
            crashes: None,
            backup: None,
            every: None,
            space: None,
            world: None,
            drive: None,
            ops: None,
            online: Vec::new(),
            _subs: vec![sub],
        }
    }

    /// None until the panel has said how much is free.
    pub fn disk(&self) -> Option<Disk> {
        let (free, backups) = self.space?;
        Some(Disk { free, backups, total: self.drive.filter(|t| *t >= free && *t > 0), world: self.world })
    }

    /// Whether `name` is an operator; None when the panel can't say.
    pub fn is_op(&self, name: &str) -> Option<bool> {
        self.ops.as_ref().map(|o| o.contains(&name.to_lowercase()))
    }

    /// Reads the operators again when who's online changed.
    pub fn watch(&mut self, online: &[String], cx: &mut Context<Self>) {
        if self.online != online {
            self.online = online.to_vec();
            self.read_players(cx);
        }
    }

    /// Reads the operators again shortly: the server saves its files itself.
    pub fn players_changed(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            this.update(cx, |this, cx| this.read_players(cx)).ok();
        })
        .detach();
    }

    fn read_players(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let turn = self.turn;
        panel_tabs::get(cx, &t, t.sp("/players"), move |this, r, cx| {
            if this.turn == turn {
                this.ops = r.ok().and_then(|v| Some(v["ops"].as_array()?.iter().filter_map(|p| Some(p["name"].as_str()?.to_lowercase())).collect()));
                cx.notify();
            }
        });
    }

    fn read_disk(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let turn = self.turn;
        panel_tabs::get(cx, &t, t.sp("/worlds"), move |this, r, cx| {
            if this.turn == turn {
                this.world = r.ok().and_then(|v| v["total_size"].as_u64());
                cx.notify();
            }
        });
        // The drive's size is the panel's own machine's: not a node's, and a
        // server on this PC has no such answer.
        if t.local.is_none() && hopper::hopperd::node_of(&t.remote.id).is_none() {
            panel_tabs::get(cx, &t, "/host".into(), move |this, r, cx| {
                if this.turn == turn {
                    this.drive = r.ok().and_then(|v| v["disk_total"].as_u64());
                    cx.notify();
                }
            });
        }
    }

    /// Shows the server in `root`; `target` answers for its backups, when it
    /// can. Reads again when `stamp` (its run state) changes.
    pub fn show(&mut self, root: &Path, target: Option<Target>, stamp: u64, cx: &mut Context<Self>) {
        let same = self.root.as_deref() == Some(root) && self.target == target;
        if same && self.stamp == stamp {
            return;
        }
        if !same {
            self.turn += 1;
            (self.crashes, self.backup, self.every) = (None, None, None);
            (self.space, self.world, self.drive, self.ops) = (None, None, None, None);
            self.online.clear();
        }
        (self.root, self.target, self.stamp) = (Some(root.to_path_buf()), target, stamp);
        self.read_crashes(cx);
        self.read_backups(cx);
        self.read_disk(cx);
    }

    fn read_crashes(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let turn = self.turn;
        cx.spawn(async move |this, cx| {
            // The list first; what each one was takes reading the mods.
            let mut known = Default::default();
            for _ in 0..2 {
                let r = root.clone();
                let (list, seen) = match cx.background_spawn(async move { crash_list::newest(&r, known, CRASHES) }).await {
                    Ok((l, k)) => (Ok(l), Some(k)),
                    Err(e) => (Err(e), None),
                };
                let fine = this.update(cx, |this, cx| {
                    if this.turn == turn {
                        this.crashes = Some(list);
                        cx.notify();
                    }
                    this.turn == turn
                });
                match (fine, seen) {
                    (Ok(true), Some(k)) => known = k,
                    _ => return,
                }
            }
        })
        .detach();
    }

    fn read_backups(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.target.clone() else { return };
        let turn = self.turn;
        panel_tabs::get(cx, &t, t.sp("/backups"), move |this, r, cx| {
            if this.turn == turn {
                this.space = r.as_ref().ok().and_then(|v| Some((v["disk_free"].as_u64()?, v["total_size"].as_u64().unwrap_or(0))));
                this.backup = Some(r.map(|v| newest(&v)));
                cx.notify();
            }
        });
        panel_tabs::get(cx, &t, t.sp("/schedule"), move |this, r, cx| {
            if this.turn == turn {
                this.every = r.ok().as_ref().and_then(every);
                cx.notify();
            }
        });
    }
}

/// The newest backup in a `/backups` answer.
fn newest(v: &Value) -> Option<Newest> {
    v.get("backups")?
        .as_array()?
        .iter()
        .map(|b| Newest {
            at: b["at"].as_i64().unwrap_or(0),
            size: b["size"].as_u64().unwrap_or(0),
            full: b["scope"] == "full",
            kind: b["kind"].as_str().unwrap_or("").to_string(),
            warning: hopper::hosting::backup::warning_line(&serde_json::from_value::<Vec<String>>(b["warnings"].clone()).unwrap_or_default()),
        })
        .max_by_key(|b| b.at)
}

/// Minutes between scheduled backups in a `/schedule` answer.
fn every(v: &Value) -> Option<u32> {
    let s: hopper::hosting::Schedule = serde_json::from_value(v.get("schedule")?.clone()).ok()?;
    Some(s.backup_interval_minutes())
}

/// "Everything · 3.1 GB · by the schedule".
fn what(b: &Newest) -> String {
    let who = match b.kind.as_str() {
        "scheduled" => "by the schedule",
        "safety" => "before a change",
        _ => "made by hand",
    };
    format!("{} · {} · {who}", if b.full { "Everything" } else { "Worlds" }, panel_tabs::bytes(b.size))
}

/// "Backs up every 6 hours." / "No backup is scheduled."
fn schedule_text(every: u32) -> String {
    match every {
        0 => "No backup is scheduled.".into(),
        60 => "Backs up every hour.".into(),
        m if m % 60 == 0 => format!("Backs up every {} hours.", m / 60),
        m => format!("Backs up every {m} minutes."),
    }
}

/// How long ago, in whole units: "just now", "5 min ago", "2 days ago".
fn ago(at: i64, now: i64) -> String {
    let unit = |n: i64, one: &str| format!("{n} {one}{} ago", if n == 1 { "" } else { "s" });
    match (now - at).max(0) {
        s if s < 60 => "Just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86400 => unit(s / 3600, "hour"),
        s => unit(s / 86400, "day"),
    }
}

/// What the Join card shows.
pub struct Join {
    /// What players type, when one is set.
    pub address: Option<String>,
    pub port: u16,
    /// "Whitelist off", "Hard", "Survival": what the server's settings say.
    pub facts: Vec<String>,
}

type Act = Rc<dyn Fn(&mut Window, &mut App)>;

/// Where the cards' buttons go.
pub struct Acts {
    /// A crash's report, by its path.
    pub see: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub all_crashes: Act,
    /// None: this server has no Backups page here.
    pub backups: Option<Act>,
    /// "Back up now", while its panel answers.
    pub back_up: Option<Act>,
    /// None: Hopper doesn't run its schedule.
    pub schedule: Option<Act>,
}

fn link(id: &'static str, text: &'static str, act: Act, cx: &App) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .text_sm()
        .text_color(cx.theme().link)
        .clickable_roomy(cx)
        .hover(|s| s.underline())
        .child(text)
        .on_click(move |_, w, cx| act(w, cx))
        .into_any_element()
}

fn card(title: &'static str, more: Option<AnyElement>, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .min_w_0()
        .gap_2()
        .p_4()
        .rounded(theme.radius_lg)
        .bg(theme.foreground.opacity(0.03))
        .border_1()
        .border_color(theme.border)
        .child(h_flex().justify_between().gap_2().child(div().min_w_0().truncate().font_semibold().child(title)).children(more))
}

fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
}

/// The cards, in a page whose content is `room` rem wide.
pub fn cards(d: &OverviewData, join: Join, acts: Acts, room: f32, cx: &App) -> AnyElement {
    let crashes = crash_card(d, &acts, cx);
    let backups = acts.backups.clone().map(|open| backup_card(d, open, &acts, cx));
    let join = join_card(join, cx);
    if room >= ROW_MIN {
        h_flex()
            .items_stretch()
            .gap_3()
            .child(crashes.flex_1())
            .children(backups.map(|b| b.w(relative(0.27)).flex_none()))
            .child(join.w(relative(0.27)).flex_none())
            .into_any_element()
    } else if room >= PAIR_MIN {
        let pair = h_flex().items_stretch().gap_3().children(backups.map(|b| b.flex_1())).child(join.flex_1());
        v_flex().gap_3().child(crashes).child(pair).into_any_element()
    } else {
        v_flex().gap_3().child(crashes).children(backups).child(join).into_any_element()
    }
}

fn crash_card(d: &OverviewData, acts: &Acts, cx: &App) -> Div {
    let theme = cx.theme();
    let c = card("Recent crashes", Some(link("overview-all-crashes", "All logs & crashes", acts.all_crashes.clone(), cx)), cx);
    let list = match &d.crashes {
        None => return c.child(widgets::skeleton_rows(2, rems(2.5), cx)),
        Some(Err(e)) => return c.child(quiet(format!("Can't read the crash reports: {e}"), cx)),
        Some(Ok(l)) if l.is_empty() => {
            return c.child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(IconName::CircleCheck).small().flex_none().text_color(theme.success))
                    .child(quiet("No crash reports.", cx)),
            );
        }
        Some(Ok(l)) => l,
    };
    c.children(list.iter().enumerate().map(|(i, r)| {
        // The mod it blames, and how sure Hopper is, as the crash list's rows.
        let title = match r.verdict.as_deref() {
            Some(v) => hopper::crashgroup::row_verdict(v).title,
            None => "Crash report".to_string(),
        };
        let when = [Some(crate::log_files::when(r.modified)), r.context.clone(), crate::crash_list::sure_text(r)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let (see, rel) = (acts.see.clone(), r.rel.clone());
        h_flex()
            .gap_3()
            .py_1p5()
            .when(i > 0, |x| x.border_t_1().border_color(theme.border))
            .child(Icon::new(IconName::TriangleAlert).small().flex_none().text_color(if i == 0 { theme.danger } else { theme.muted_foreground }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_medium().truncate().child(title))
                    .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(when)),
            )
            .child(
                Button::new(("overview-see-crash", i))
                    .small()
                    .outline()
                    .flex_none()
                    .label("See why")
                    .on_click(move |_, w, cx| see(rel.clone(), w, cx)),
            )
    }))
}

fn backup_card(d: &OverviewData, open: Act, acts: &Acts, cx: &App) -> Div {
    let c = card("Backups", Some(link("overview-all-backups", "All backups", open, cx)), cx);
    let c = match &d.backup {
        None => c.child(widgets::skeleton_rows(1, rems(2.75), cx)),
        Some(Err(e)) => c.child(quiet(format!("Can't read the backups: {e}"), cx)),
        Some(Ok(None)) => c.child(big("None yet")),
        Some(Ok(Some(b))) => c.child(big(ago(b.at, hopper::time::now()))).child(quiet(what(b), cx)).children(b.warning.clone().map(|w| quiet(w, cx).text_color(cx.theme().warning))),
    };
    let every = d.every.filter(|_| acts.schedule.is_some());
    c.children(every.map(|m| quiet(schedule_text(m), cx))).child(div().flex_1()).child(
        h_flex()
            .gap_2()
            .flex_wrap()
            .children(acts.back_up.clone().map(|go| {
                Button::new("overview-back-up").small().outline().icon(IconName::Archive).label("Back up now").on_click(move |_, w, cx| go(w, cx))
            }))
            .children(acts.schedule.clone().filter(|_| every == Some(0)).map(|go| {
                Button::new("overview-schedule").small().outline().icon(IconName::Clock).label("Set a schedule").on_click(move |_, w, cx| go(w, cx))
            })),
    )
}

fn big(text: impl Into<SharedString>) -> Div {
    div().text_lg().font_semibold().truncate().child(text.into())
}

fn join_card(j: Join, cx: &App) -> Div {
    let port = format!("Port {}", j.port);
    let mut facts = j.facts;
    let (head, copy) = match j.address {
        Some(a) => {
            facts.insert(0, port);
            (a.clone(), Some(a))
        }
        None => (port, None),
    };
    card("Join", None, cx)
        .child(big(head))
        .when(!facts.is_empty(), |c| c.child(quiet(facts.join(" · "), cx)))
        .child(div().flex_1())
        .children(copy.map(|a| {
            h_flex().child(Button::new("overview-copy-address").small().outline().icon(IconName::Copy).label("Copy address").on_click(move |_, w, cx| {
                use gpui_kit::component::WindowExt as _;
                cx.write_to_clipboard(ClipboardItem::new_string(a.clone()));
                w.push_notification(gpui_kit::component::notification::Notification::success(format!("Copied {a}")), cx);
            }))
        }))
}

/// A part of the page that stays folded until asked for: its name, what is in
/// it, and the part itself.
pub fn fold(id: &'static str, title: &'static str, hint: impl Into<SharedString>, body: Option<AnyElement>, toggle: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let open = body.is_some();
    v_flex()
        .border_t_1()
        .border_color(theme.border)
        .pt_2()
        .gap_3()
        .child(
            h_flex()
                .id(id)
                .gap_2()
                .h(rems(2.))
                .px_2()
                .rounded(theme.radius)
                .clickable(cx)
                .hover(|s| widgets::row_hover(s, cx))
                .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).small().flex_none().text_color(theme.muted_foreground))
                .child(div().flex_none().font_semibold().child(title))
                .child(div().min_w_0().truncate().text_sm().text_color(theme.muted_foreground).child(hint.into()))
                .on_click(move |_, w, cx| toggle(w, cx)),
        )
        .children(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Newest, ago, every, newest, schedule_text, what};
    use serde_json::json;

    #[test]
    fn the_newest_backup_is_named() {
        let v = json!({ "backups": [
            { "at": 100, "size": 1024, "scope": "worlds", "kind": "manual" },
            { "at": 300, "size": 2048, "scope": "full", "kind": "scheduled", "warnings": ["level.dat looks damaged.", "b"] },
            { "at": 200, "size": 512, "scope": "full", "kind": "safety" },
        ]});
        let b = newest(&v).unwrap();
        assert_eq!(b, Newest { at: 300, size: 2048, full: true, kind: "scheduled".into(), warning: Some("level.dat looks damaged. (+1 more)".into()) });
        assert!(what(&b).starts_with("Everything · ") && what(&b).ends_with(" · by the schedule"));
        assert!(newest(&json!({ "backups": [] })).is_none());
    }

    #[test]
    fn a_schedule_is_said_in_plain_words() {
        assert_eq!(every(&json!({ "schedule": { "backup_every_hours": 6 } })), Some(360));
        assert_eq!(every(&json!({})), None);
        assert_eq!(schedule_text(0), "No backup is scheduled.");
        assert_eq!(schedule_text(60), "Backs up every hour.");
        assert_eq!(schedule_text(360), "Backs up every 6 hours.");
        assert_eq!(schedule_text(45), "Backs up every 45 minutes.");
    }

    #[test]
    fn a_filling_drive_is_low() {
        let gb = 1u64 << 30;
        let d = super::Disk { free: 312 * gb, total: Some(1000 * gb), world: Some(4 * gb), backups: 11 * gb };
        assert!(!d.low() && d.uses().starts_with("World ") && d.uses().contains(" · backups "));
        assert!(super::Disk { free: 90 * gb, ..d }.low());
        assert!(super::Disk { free: 9 * gb, total: None, ..d }.low());
        assert!(!super::Disk { free: 11 * gb, total: None, ..d }.low());
    }

    #[test]
    fn how_long_ago() {
        assert_eq!(ago(1000, 1030), "Just now");
        assert_eq!(ago(0, 300), "5 min ago");
        assert_eq!(ago(0, 3600), "1 hour ago");
        assert_eq!(ago(0, 2 * 86400 + 5), "2 days ago");
        // A clock that is behind never counts backwards.
        assert_eq!(ago(500, 100), "Just now");
    }
}
