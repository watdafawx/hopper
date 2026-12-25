//! Settings › Version: what the server runs, and changing it, as the
//! panel's web UI has it (VersionPage.svelte). Two pickers (Minecraft,
//! loader); picking something else checks it (Java, the loader's changelog,
//! mods for a new Minecraft), then one button changes it. The last change,
//! with Undo when there is one, stays at the top until the next.

use super::settings::SettingsTab;
use super::{Load, Target, bytes, call, confirm, get, load_state};
use crate::store::Store;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::hopperd::enc;
use hopper::hosting::version_change::{Counts, Fit, Installed, ModFit, Record, kind_name};
use hopper::jobs::Job;
use hopper::mc_change::{RISK_ACK, RISK_BUTTON, RISK_TITLE, RISKS};
use hopper::words::count_as;
use serde_json::{Value, json};
use std::ops::Range;
use std::rc::Rc;

/// A row of the mod list, in rem, and how many show before it scrolls.
const MOD_ROW: f32 = 2.25;
const MOD_ROWS: usize = 8;

pub enum VersionEvent {
    /// Start the server and show its console.
    StartAndWatch,
    /// The server runs another version now (its Java may have changed too).
    Changed,
    /// A mod's page, beside the tab.
    Peek(u64),
}

/// `GET .../version`.
struct Data {
    have: Installed,
    /// Made from a modpack's server pack: its Minecraft comes with a warning.
    pack: bool,
    last: Option<Last>,
}

struct Last {
    record: Record,
    ran_since: bool,
}

/// `POST .../version/check`'s answer.
struct Checked {
    same_minecraft: bool,
    java_ok: bool,
    java: String,
    /// The loader's changelog between the two builds: (version, text).
    changes: Vec<(String, String)>,
    mods: Vec<ModFit>,
    mod_count: usize,
    backup_size: u64,
}

/// "NeoForge 21.1.265", "Vanilla".
fn label(kind: &str, version: &str) -> String {
    let name = kind_name(kind);
    format!("{} {version}", if name.is_empty() { kind } else { name }).trim().to_string()
}

fn parse(v: &Value) -> Data {
    let last = serde_json::from_value::<Record>(v["record"].clone())
        .ok()
        .map(|record| Last { record, ran_since: v["record"]["ran_since"].as_bool().unwrap_or(false) });
    Data { have: serde_json::from_value(v["installed"].clone()).unwrap_or_default(), pack: v["pack"].as_bool().unwrap_or(false), last }
}

/// The check's Java line for Minecraft `mc`.
fn java_line(j: &Value, mc: &str) -> String {
    let need = j["need"].as_u64().unwrap_or(0);
    match (j["ok"].as_bool().unwrap_or(false), j["bare"].as_bool().unwrap_or(false), j["installed"].as_u64()) {
        (true, true, _) => format!("Plain java: Hopper picks a Java {need} at the start"),
        (true, false, _) => format!("Java {} fits Minecraft {mc}", j["have"].as_u64().unwrap_or(need)),
        (false, _, Some(i)) => format!("Minecraft {mc} needs Java {need}: Hopper switches the start script to the installed Java {i}"),
        (false, _, None) => format!("Minecraft {mc} needs Java {need}: Hopper downloads Java {need} (Temurin)"),
    }
}

fn parse_check(v: &Value, mc: &str) -> Checked {
    Checked {
        same_minecraft: v["same_minecraft"].as_bool().unwrap_or(false),
        java_ok: v["java"]["ok"].as_bool().unwrap_or(false),
        java: java_line(&v["java"], mc),
        changes: v["changes"]
            .as_array()
            .map(|a| a.iter().map(|c| (super::settings::s(c, "version"), super::settings::s(c, "text"))).collect())
            .unwrap_or_default(),
        mods: serde_json::from_value(v["mods"].clone()).unwrap_or_default(),
        mod_count: v["mod_count"].as_u64().unwrap_or(0) as usize,
        backup_size: v["backup_size"].as_u64().unwrap_or(0),
    }
}

/// The loader build that goes with Minecraft `mc` once its list (`loaders`,
/// newest first) is here: the one picked while it's on the list, the
/// installed one on the installed Minecraft, else the recommended or newest.
fn pick_build(loaders: &[String], recommended: Option<&str>, have: &Installed, mc: &str, picked: &str) -> String {
    if loaders.iter().any(|l| l == picked) {
        picked.to_string()
    } else if mc == have.minecraft && !have.version.is_empty() {
        have.version.clone()
    } else {
        recommended.map(str::to_string).or_else(|| loaders.first().cloned()).unwrap_or_default()
    }
}

/// The button that does it: "Change to NeoForge 21.1.265",
/// "Back up and change to Paper 15 on 1.21.4", "Change anyway to …".
fn go_label(have: &Installed, mc: &str, build: &str, backup: bool, risk_taken: bool) -> String {
    let what = match (have.kind == "vanilla", mc != have.minecraft) {
        (true, _) => format!("Minecraft {mc}"),
        (false, true) => format!("{} on {mc}", label(&have.kind, build)),
        (false, false) => label(&have.kind, build),
    };
    let verb = if risk_taken {
        RISK_BUTTON
    } else if backup {
        "Back up and change"
    } else {
        "Change"
    };
    format!("{verb} to {what}")
}

/// Undo's question for the change `r`: its body, and whether it takes back
/// a world that ran since.
fn undo_question(name: &str, r: &Record, ran_since: bool) -> (String, bool) {
    let from = label(&r.from.kind, &r.from.version);
    if r.backup.is_empty() {
        return (
            format!("{name} starts {from} again: the start files from before the change come back. Mods and worlds aren't touched."),
            false,
        );
    }
    let world = if ran_since {
        "the world too (it has run since: the current world is kept aside in the backups folder)"
    } else {
        "the world too"
    };
    (
        format!(
            "{name} goes back to {from} on Minecraft {}: every file from the backup made before the change, {world}. Mods added since move to .hopper-backups.",
            r.from.minecraft
        ),
        ran_since,
    )
}

pub struct VersionPage {
    store: Entity<Store>,
    target: Target,
    name: String,
    /// The server runs: nothing can change until it stops.
    alive: bool,
    /// Start as the page's header offers it (None: not at all), and why
    /// it's off for now.
    start: Option<Option<String>>,
    data: Load<Data>,
    versions: Vec<String>,
    /// The loader's builds for `mc`, newest first.
    loaders: Vec<String>,
    /// The list for `mc` is on its way.
    listing: bool,
    mc: String,
    build: String,
    /// Fabric and Quilt servers that haven't run don't show their loader
    /// version yet: what the list picked first stands in for it.
    auto_build: String,
    check: Option<Checked>,
    check_err: Option<String>,
    /// Bumped by every new pick, so a late answer for an old one is dropped.
    ticket: u64,
    checking: Option<Job>,
    working: Option<Job>,
    error: Option<String>,
    show_changes: bool,
    /// Which mods the list shows; None: all.
    filter: Option<Fit>,
    update: bool,
    off_none: bool,
    off_unknown: bool,
    backup: bool,
    ack: bool,
    scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<VersionEvent> for VersionPage {}

impl VersionPage {
    pub fn new(store: Entity<Store>, target: Target, name: String, alive: bool, cx: &mut Context<Self>) -> Self {
        // A job's progress and a mod's picture come through the store.
        let subs = vec![cx.observe(&store, |this, _, cx| {
            if this.checking.is_some() || this.working.is_some() || this.check.is_some() {
                cx.notify();
            }
        })];
        let mut page = Self {
            store,
            target,
            name,
            alive,
            start: None,
            data: Load::Waiting,
            versions: Vec::new(),
            loaders: Vec::new(),
            listing: false,
            mc: String::new(),
            build: String::new(),
            auto_build: String::new(),
            check: None,
            check_err: None,
            ticket: 0,
            checking: None,
            working: None,
            error: None,
            show_changes: false,
            filter: None,
            update: true,
            off_none: true,
            off_unknown: false,
            backup: false,
            ack: false,
            scroll: UniformListScrollHandle::new(),
            _subs: subs,
        };
        page.load(cx);
        let t = page.target.clone();
        get(cx, &t, "/meta/minecraft".into(), |this, r, _| {
            // Without the list, the installed version is all there is to pick.
            if let Ok(v) = r {
                this.versions = v["versions"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            }
        });
        page
    }

    pub fn set_alive(&mut self, alive: bool, cx: &mut Context<Self>) {
        if self.alive != alive {
            self.alive = alive;
            cx.notify();
        }
    }

    pub fn set_start(&mut self, start: Option<Option<String>>, cx: &mut Context<Self>) {
        if self.start != start {
            self.start = start;
            cx.notify();
        }
    }

    /// A version is picked and not changed to yet, or a change runs.
    pub fn pending(&self) -> bool {
        self.working.is_some() || self.changed()
    }

    /// Reads again what the server runs; a version being picked stays.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        let t = self.target.clone();
        get(cx, &t, t.sp("/version"), |this, r, cx| match r {
            Ok(v) => {
                let keep = this.changed();
                this.data = Load::Ready(parse(&v));
                if !keep {
                    this.back_to_installed(cx);
                }
            }
            Err(e) if this.data.ready().is_none() => this.data = Load::Failed(e),
            Err(e) => this.error = Some(e),
        });
    }

    fn have(&self) -> Option<&Installed> {
        self.data.ready().map(|d| &d.have)
    }

    /// The loader version to compare a pick with.
    fn installed_build(&self) -> &str {
        match self.have() {
            Some(h) if !h.version.is_empty() => &h.version,
            _ => &self.auto_build,
        }
    }

    fn changed(&self) -> bool {
        self.have().is_some_and(|h| {
            self.mc != h.minecraft || (h.kind != "vanilla" && !self.build.is_empty() && self.build != self.installed_build())
        })
    }

    /// A modpack's own Minecraft: the warning and its tick come first.
    fn risky(&self) -> bool {
        self.data.ready().is_some_and(|d| d.pack && self.mc != d.have.minecraft)
    }

    fn back_to_installed(&mut self, cx: &mut Context<Self>) {
        let Some(h) = self.have().cloned() else { return };
        self.build = h.version.clone();
        self.auto_build.clear();
        self.pick_minecraft(h.minecraft, cx);
    }

    fn pick_minecraft(&mut self, mc: String, cx: &mut Context<Self>) {
        self.mc = mc;
        // The tick belongs to one pick: another Minecraft asks again.
        self.ack = false;
        self.want_check(cx);
        self.list_builds(cx);
        cx.notify();
    }

    fn pick_build(&mut self, build: String, cx: &mut Context<Self>) {
        self.build = build;
        self.want_check(cx);
        cx.notify();
    }

    fn list_builds(&mut self, cx: &mut Context<Self>) {
        self.loaders.clear();
        self.listing = false;
        let Some(kind) = self.have().map(|h| h.kind.clone()).filter(|k| !k.is_empty() && k != "vanilla") else { return };
        if self.mc.is_empty() {
            return;
        }
        self.listing = true;
        let (mc, t) = (self.mc.clone(), self.target.clone());
        get(cx, &t, format!("/meta/loaders/{}", enc(&mc)), move |this, r, cx| {
            if this.mc != mc {
                return;
            }
            this.listing = false;
            let v = r.unwrap_or_default();
            this.loaders = v["loaders"][&kind].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            let Some(h) = this.have().cloned() else { return };
            // A build its maker no longer lists is still the installed one.
            if mc == h.minecraft && !h.version.is_empty() && !this.loaders.is_empty() && !this.loaders.contains(&h.version) {
                this.loaders.push(h.version.clone());
            }
            this.build = pick_build(&this.loaders, v["recommended"][&kind].as_str(), &h, &mc, &this.build);
            if mc == h.minecraft && h.version.is_empty() && this.auto_build.is_empty() {
                this.auto_build = this.build.clone();
            }
            this.want_check(cx);
        });
    }

    /// Checks the pick once it settles.
    fn want_check(&mut self, cx: &mut Context<Self>) {
        self.ticket += 1;
        let ticket = self.ticket;
        self.check = None;
        self.check_err = None;
        self.show_changes = false;
        if let Some(j) = self.checking.take() {
            j.cancel();
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            this.update(cx, |this, cx| {
                // Until the list answers, the build is still the other Minecraft's.
                if this.ticket == ticket && !this.listing && this.changed() && !this.no_build() {
                    this.run_check(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The loader has no build for the Minecraft picked.
    fn no_build(&self) -> bool {
        !self.listing && self.loaders.is_empty() && self.have().is_some_and(|h| h.kind != "vanilla")
    }

    /// The loader version sent: none for vanilla.
    fn sent_build(&self) -> &str {
        if self.have().is_some_and(|h| h.kind == "vanilla") { "" } else { &self.build }
    }

    fn run_check(&mut self, cx: &mut Context<Self>) {
        let (ticket, mc) = (self.ticket, self.mc.clone());
        let job = self.store.read(cx).start_quiet_job(format!("Checking {} on Minecraft {mc}", self.name));
        self.checking = Some(job.clone());
        let body = json!({ "minecraft": self.mc, "loader_version": self.sent_build() });
        let (t, path) = (self.target.clone(), self.target.sp("/version/check"));
        call(
            cx,
            &t,
            move |c| {
                let r = c.run_job(&path, body, &job);
                // The page says what went wrong; the task list needn't too.
                job.finish(&anyhow::Ok(()));
                r
            },
            move |this, r, cx| {
                if this.ticket != ticket {
                    return;
                }
                this.checking = None;
                match r {
                    Ok(v) => {
                        let c = parse_check(&v, &mc);
                        let n = Counts::of(&c.mods);
                        this.filter = if n.none > 0 {
                            Some(Fit::None)
                        } else if n.unknown > 0 {
                            Some(Fit::Unknown)
                        } else {
                            None
                        };
                        let icons: Vec<String> = c.mods.iter().map(|m| m.icon.clone()).collect();
                        this.store.update(cx, |s, _| s.want_images_spread(&icons));
                        this.check = Some(c);
                    }
                    Err(e) => this.check_err = Some(e),
                }
            },
        );
        cx.notify();
    }

    fn change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &self.check else { return };
        let body = json!({
            "minecraft": self.mc,
            "loader_version": self.sent_build(),
            "mods": if c.same_minecraft { &[][..] } else { &c.mods[..] },
            "update_mods": self.update,
            "off_none": self.off_none,
            "off_unknown": self.off_unknown,
            "backup_first": !c.same_minecraft && self.backup,
            "pack_ack": self.risky() && self.ack,
        });
        let name = self.name.clone();
        self.work(
            format!("Changing {name}'s version"),
            "/version/change",
            body,
            move |r| {
                let r: Record = serde_json::from_value(r.clone()).unwrap_or_default();
                if r.ok() {
                    Notification::success(format!("{name} is on {}, Minecraft {}.", label(&r.to.kind, &r.to.version), r.to.minecraft))
                } else {
                    Notification::warning("Changed, but a check failed: see Version.")
                }
            },
            window,
            cx,
        );
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.clone();
        self.work(
            format!("Undoing {name}'s version change"),
            "/version/undo",
            Value::Null,
            move |r| Notification::success(format!("{name} is back on {}, Minecraft {}.", super::settings::s(r, "label"), super::settings::s(r, "minecraft"))),
            window,
            cx,
        );
    }

    /// Runs the change (or its undo) as a task, then reads the server again.
    fn work(
        &mut self,
        title: String,
        route: &str,
        body: Value,
        say: impl FnOnce(&Value) -> Notification + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let job = self.store.read(cx).start_job(title);
        self.working = Some(job.clone());
        self.error = None;
        cx.notify();
        let (t, path) = (self.target.clone(), self.target.sp(route));
        // The Servers page and the Mods table learn it even when this page
        // is gone by then.
        let (store, local) = (self.store.downgrade(), t.local.clone());
        let slot = cx.spawn_in(window, {
            let client = t.client.clone();
            async move |this, cx| {
                let r = cx
                    .background_spawn(async move {
                        let r = client.run_job(&path, body, &job);
                        job.finish(&r);
                        r.map_err(super::said)
                    })
                    .await;
                store
                    .update(cx, |s, cx| {
                        s.rediscover_servers();
                        if let Some(root) = &local {
                            s.reload_instance(root, cx);
                        }
                    })
                    .ok();
                this.update_in(cx, |this, window, cx| {
                    this.working = None;
                    match r {
                        Ok(v) => {
                            window.push_notification(say(&v), cx);
                            this.back_to_installed(cx);
                            cx.emit(VersionEvent::Changed);
                        }
                        Err(e) => this.error = Some(e),
                    }
                    this.load(cx);
                    cx.notify();
                })
                .ok();
            }
        });
        slot.detach();
    }

    fn ask_undo(&self, last: &Last, window: &mut Window, cx: &mut Context<Self>) {
        let (body, danger) = undo_question(&self.name, &last.record, last.ran_since);
        let title = format!("Undo the change to {}?", label(&last.record.to.kind, &last.record.to.version));
        let view = cx.entity().downgrade();
        confirm(
            window,
            cx,
            title,
            body,
            "Undo",
            danger,
            move |window, cx| {
                view.update(cx, |this, cx| this.undo(window, cx)).ok();
            },
            None,
        );
    }

    // ---- drawing -----------------------------------------------------------------------

    /// One line of a check: a mark and what it says.
    fn line(icon: IconName, color: Hsla, text: impl Into<SharedString>) -> Div {
        h_flex()
            .gap_2()
            .items_start()
            .text_sm()
            .child(Icon::new(icon).small().flex_none().mt(px(2.)).text_color(color))
            .child(div().flex_1().min_w_0().child(text.into()))
    }

    fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
        div().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
    }

    fn tick(&self, id: &'static str, text: impl Into<String>, on: bool, set: fn(&mut Self, bool), cx: &mut Context<Self>) -> Checkbox {
        Checkbox::new(id).label(text.into()).checked(on).disabled(self.working.is_some()).on_change(cx.listener(move |this, v: &bool, _, cx| {
            set(this, *v);
            cx.notify();
        }))
    }

    /// What the last change did, and Undo.
    fn last_change(&self, last: &Last, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let r = &last.record;
        let from = label(&r.from.kind, &r.from.version);
        let note = if !r.backup.is_empty() {
            format!(
                "Undo puts back every file from {}{}. It's in Backups as well.",
                r.backup,
                if last.ran_since { ", the world too: it has run since the change" } else { "" }
            )
        } else if r.can_undo() {
            format!("Undo puts the start files from before the change back, so it starts {from} again.")
        } else {
            format!(
                "No backup was made before this change, so there's no Undo here. History can put Minecraft {} back for the mods it changed; the world needs one of your own backups.",
                r.from.minecraft
            )
        };
        crate::crash_help::callout(if r.ok() { theme.success } else { theme.warning }, cx)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(div().text_sm().font_semibold().child(format!("Now {} · Minecraft {}", label(&r.to.kind, &r.to.version), r.to.minecraft)))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(format!("was {from} · {}", r.from.minecraft)))
                    .child(div().flex_1())
                    .when_some(self.start.clone().filter(|_| !self.alive), |row, blocked| {
                        row.child(
                            Button::new("version-start")
                                .success()
                                .small()
                                .icon(IconName::Play)
                                .label("Start and watch")
                                .disabled(self.working.is_some() || blocked.is_some())
                                .when_some(blocked, |b, why| b.tooltip(why))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(VersionEvent::StartAndWatch))),
                        )
                    })
                    .when(r.can_undo(), |row| {
                        row.child(
                            Button::new("version-undo")
                                .outline()
                                .small()
                                .icon(IconName::RotateCcw)
                                .label("Undo")
                                .disabled(self.alive || self.working.is_some())
                                .when(self.alive, |b| b.tooltip("Stop the server first"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(last) = this.data.ready().and_then(|d| d.last.as_ref()) {
                                        this.ask_undo(last, window, cx);
                                    }
                                })),
                        )
                    }),
            )
            .children(r.checks.iter().map(|c| {
                let (icon, color) = if c.ok { (IconName::Check, theme.success) } else { (IconName::CircleAlert, theme.warning) };
                Self::line(icon, color, c.text.clone())
            }))
            .children(r.notes.iter().map(|n| Self::line(IconName::Info, theme.muted_foreground, n.clone()).text_color(theme.muted_foreground)))
            .child(widgets::fine_print(note, cx))
            .into_any_element()
    }

    /// The two pickers.
    fn installed(&self, d: &Data, rem: Pixels, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let h = &d.have;
        let busy = self.working.is_some();
        let name = kind_name(&h.kind);
        let view = cx.entity();
        let mut mcs: Vec<String> = self.versions.clone();
        if !h.minecraft.is_empty() && !mcs.contains(&h.minecraft) {
            mcs.insert(0, h.minecraft.clone());
        }
        let items = mcs
            .iter()
            .map(|m| (if *m == h.minecraft { format!("{m} · installed") } else { m.clone() }, *m == self.mc, true))
            .collect();
        let pick = {
            let (view, mcs) = (view.clone(), mcs);
            Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                if let Some(m) = mcs.get(ix).cloned() {
                    view.update(cx, |this, cx| this.pick_minecraft(m, cx));
                }
            })
        };
        let shown = if self.mc.is_empty() { "Unknown".to_string() } else { self.mc.clone() };
        let mut out = vec![
            SettingsTab::row(
                SettingsTab::label("Minecraft"),
                Some(if d.pack { "From a modpack server pack" } else { "From the start script and the server's files" }.into()),
                None,
                div().w_48().child(SettingsTab::dropdown("version-mc".into(), shown, items, busy || h.kind.is_empty(), rem, pick)).into_any_element(),
                self.mc != h.minecraft,
                cx,
            )
            .into_any_element(),
        ];
        if h.kind.is_empty() {
            out.push(
                div()
                    .px_2()
                    .py_2()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .child("Hopper can't tell what this server runs from its start script, so it can't change its version here.")
                    .into_any_element(),
            );
            return out;
        }
        if h.kind == "vanilla" {
            return out;
        }
        let newer = if self.mc == h.minecraft { self.loaders.iter().position(|l| *l == h.version).unwrap_or(0) } else { 0 };
        let mut desc = if h.version.is_empty() {
            format!("{name}: its version shows after the first start")
        } else {
            format!("{} installed", label(&h.kind, &h.version))
        };
        if newer > 0 {
            desc += &format!(" · {newer} newer build{}", if newer == 1 { "" } else { "s" });
        }
        let control = if self.loaders.is_empty() {
            let text = if self.listing {
                format!("Looking up {name} builds…")
            } else if self.mc.is_empty() {
                String::new()
            } else {
                format!("No {name} list for Minecraft {}", self.mc)
            };
            Self::muted(text, cx).into_any_element()
        } else {
            let items = self
                .loaders
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let word = match (*l == h.version && self.mc == h.minecraft, i) {
                        (true, _) => " · installed",
                        (false, 0) => " · newest",
                        _ => "",
                    };
                    (format!("{l}{word}"), *l == self.build, true)
                })
                .collect();
            let builds = self.loaders.clone();
            let pick = Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                if let Some(b) = builds.get(ix).cloned() {
                    view.update(cx, |this, cx| this.pick_build(b, cx));
                }
            });
            div().w_48().child(SettingsTab::dropdown("version-build".into(), self.build.clone(), items, busy, rem, pick)).into_any_element()
        };
        let dirty = !self.build.is_empty() && self.build != self.installed_build();
        out.push(SettingsTab::row(SettingsTab::label(name), Some(desc), None, control, dirty, cx).into_any_element());
        out
    }

    /// The check's answer: Java, the changelog, mods, and what to do with them.
    fn checked(&self, c: &Checked, have: &Installed, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let n = Counts::of(&c.mods);
        let mark = |ok: bool| if ok { (IconName::Check, theme.success) } else { (IconName::CircleAlert, theme.warning) };
        let mut out: Vec<AnyElement> = Vec::new();
        let (icon, color) = if c.java_ok { mark(true) } else { (IconName::Info, theme.warning) };
        out.push(Self::line(icon, color, c.java.clone()).into_any_element());
        if c.same_minecraft {
            let text = format!("{} on Minecraft {}: nothing to check", count_as(c.mod_count, "mod stays", "mods stay"), self.mc);
            out.push(Self::line(IconName::Check, theme.success, text).into_any_element());
        } else {
            let (icon, color) = mark(n.none == 0);
            out.push(Self::line(icon, color, if n.total() == 0 { "No mods to check".to_string() } else { n.line(&self.mc) }).into_any_element());
        }
        if !c.changes.is_empty() {
            let text = format!("What changed {} → {}: {}", have.version, self.build, count_as(c.changes.len(), "changelog entry", "changelog entries"));
            out.push(
                Self::line(IconName::Info, theme.muted_foreground, text)
                    .child(
                        Button::new("version-changes")
                            .link()
                            .xsmall()
                            .flex_none()
                            .label(if self.show_changes { "Hide" } else { "Show" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_changes = !this.show_changes;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
            if self.show_changes {
                out.push(
                    div()
                        .id("version-changelog")
                        .max_h(rems(14.))
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .overflow_y_scrollbar()
                        .child(v_flex().px_3().py_2().gap_1().text_xs().children(c.changes.iter().map(|(v, text)| {
                            v_flex().child(div().font_semibold().child(v.clone())).child(div().text_color(theme.muted_foreground).child(text.clone()))
                        })))
                        .into_any_element(),
                );
            }
        }
        if c.same_minecraft {
            let text = format!(
                "No backup needed: Undo puts the start files back, and {} stays installed next to the new build",
                label(&have.kind, &have.version)
            );
            out.push(Self::line(IconName::Info, theme.muted_foreground, text).text_color(theme.muted_foreground).into_any_element());
            return out;
        }
        if self.risky() {
            out.push(
                crate::crash_help::callout(theme.warning, cx)
                    .p_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::TriangleAlert).small().flex_none().text_color(theme.warning))
                            .child(div().text_sm().font_semibold().child(RISK_TITLE)),
                    )
                    .children(RISKS.iter().map(|r| div().text_sm().child(*r)))
                    .child(self.tick("version-ack", RISK_ACK, self.ack, |this, on| this.ack = on, cx))
                    .into_any_element(),
            );
        }
        let text = format!("Back up the server first ({}, Backups tab)", bytes(c.backup_size));
        out.push(
            v_flex()
                .gap_1()
                .child(self.tick("version-backup", text, self.backup, |this, on| this.backup = on, cx))
                .when(!self.backup, |v| {
                    v.child(widgets::fine_print(
                        format!("Without a backup the world can't be undone: a world opened on {} can't go back to {}.", self.mc, have.minecraft),
                        cx,
                    ))
                })
                .into_any_element(),
        );
        if !c.mods.is_empty() {
            out.extend(self.mods(c, &n, cx));
        }
        out
    }

    fn shown_mods<'a>(&self, c: &'a Checked) -> Vec<&'a ModFit> {
        c.mods.iter().filter(|m| self.filter.as_ref().is_none_or(|f| m.fit == *f)).collect()
    }

    /// The mods by how they fare, and what to do with the ones that don't.
    fn mods(&self, c: &Checked, n: &Counts, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let filters = [
            (Some(Fit::None), count_as(n.none, "has none", "have none")),
            (Some(Fit::Update), count_as(n.update, "needs another file", "need another file")),
            (Some(Fit::Fits), count_as(n.fits, "fits as it is", "fit as they are")),
            (Some(Fit::Unknown), format!("{} unknown", n.unknown)),
            (None, format!("All {}", n.total())),
        ];
        let chips = h_flex().flex_wrap().gap_1p5().children(filters.into_iter().enumerate().map(|(i, (f, text))| {
            widgets::toggle_chip(("version-mods", i), text, self.filter == f, cx).on_click(cx.listener(move |this, _, _, cx| {
                this.filter = f.clone();
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }))
        }));
        let rows = self.shown_mods(c).len();
        let list: AnyElement = if rows == 0 {
            Self::muted("Nothing here.", cx).px_3().py_2().into_any_element()
        } else {
            div()
                .relative()
                .h(rems(MOD_ROW * rows.min(MOD_ROWS) as f32))
                .child(uniform_list("version-mod-list", rows, cx.processor(|this, range: Range<usize>, _, cx| this.mod_rows(range, cx))).track_scroll(&self.scroll).size_full())
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };
        let mut out = vec![
            chips.into_any_element(),
            div().rounded(theme.radius).border_1().border_color(theme.border).overflow_hidden().child(list).into_any_element(),
        ];
        let undo = |n: usize| match (self.backup, n) {
            (false, _) => "",
            (true, 1) => " (Undo brings it back)",
            (true, _) => " (Undo brings them back)",
        };
        let mc = &self.mc;
        let mut ticks: Vec<Checkbox> = Vec::new();
        if n.update > 0 {
            let text = if n.update == 1 { format!("Update the mod that has a file for {mc}") } else { format!("Update the {} mods that have a file for {mc}", n.update) };
            ticks.push(self.tick("version-update", text, self.update, |this, on| this.update = on, cx));
        }
        if n.none > 0 {
            let text = if n.none == 1 { "Turn off the mod with none".to_string() } else { format!("Turn off the {} with none", n.none) };
            ticks.push(self.tick("version-off-none", text + undo(n.none), self.off_none, |this, on| this.off_none = on, cx));
        }
        if n.unknown > 0 {
            let text = if n.unknown == 1 { "Turn off the unknown mod".to_string() } else { format!("Turn off the {} unknown", n.unknown) };
            ticks.push(self.tick("version-off-unknown", text, self.off_unknown, |this, on| this.off_unknown = on, cx));
        }
        if !ticks.is_empty() {
            out.push(v_flex().gap_1().children(ticks).into_any_element());
        }
        out
    }

    fn mod_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let Some(c) = &self.check else { return Vec::new() };
        let shown = self.shown_mods(c);
        let view = cx.entity();
        range
            .filter_map(|i| shown.get(i).map(|m| (i, *m)))
            .map(|(i, m)| {
                let (note, word, color) = match m.fit {
                    Fit::Update => (format!("→ {}", m.new_file), "update", theme.warning),
                    Fit::None => (format!("no file for {} yet", self.mc), "none", theme.danger),
                    Fit::Unknown => ("not on CurseForge or Modrinth (or not looked up yet)".to_string(), "unknown", theme.muted_foreground),
                    Fit::Fits => (m.file.clone(), "fits", theme.success),
                };
                let icon = self.store.read(cx).image(&m.icon).map(std::path::Path::to_path_buf);
                let view = view.clone();
                let link = widgets::mod_link(
                    ("version-mod", i),
                    m.name.clone(),
                    icon.as_deref(),
                    m.project_id,
                    move |p, _, cx| view.update(cx, |_, cx| cx.emit(VersionEvent::Peek(p))),
                    cx,
                );
                h_flex()
                    .id(("version-mod-row", i))
                    .w_full()
                    .h(rems(MOD_ROW))
                    .px_2p5()
                    .gap_2()
                    .text_sm()
                    .hover(|s| widgets::row_hover(s, cx))
                    .child(div().max_w(relative(0.6)).min_w_0().child(link))
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(note))
                    .child(widgets::chip(color).child(word))
                    .into_any_element()
            })
            .collect()
    }

    fn spinning(text: String) -> AnyElement {
        h_flex().gap_2().text_sm().child(Spinner::new().small()).child(div().flex_1().min_w_0().child(text)).into_any_element()
    }

    /// What a job says it's doing, else `first`.
    fn job_text(&self, job: &Job, first: &str, cx: &App) -> (String, Option<f32>) {
        match self.store.read(cx).job_state(job.id()) {
            Some(s) if !s.detail.is_empty() => (widgets::job_label(&s.detail, s.progress), s.progress),
            _ => (first.to_string(), None),
        }
    }

    /// "Before you change", with the button that does it.
    fn before(&self, d: &Data, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let have = &d.have;
        let name = kind_name(&have.kind);
        let body: Vec<AnyElement> = if self.listing {
            vec![Self::spinning(format!("Looking up {name} builds…"))]
        } else if self.no_build() {
            vec![Self::line(IconName::CircleAlert, theme.warning, format!("Hopper found no {name} build for Minecraft {}. Pick another version, or check your connection.", self.mc)).into_any_element()]
        } else if let Some(e) = &self.check_err {
            vec![div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element()]
        } else if let Some(c) = &self.check {
            self.checked(c, have, cx)
        } else {
            let text = self.checking.as_ref().map_or_else(|| "Checking…".to_string(), |j| self.job_text(j, "Checking…", cx).0);
            vec![Self::spinning(text)]
        };
        let risky = self.risky();
        let same = self.check.as_ref().is_some_and(|c| c.same_minecraft);
        let go = Button::new("version-change").primary().icon(IconName::ArrowRightLeft);
        let go = match &self.working {
            Some(j) => {
                let (text, p) = self.job_text(j, "Starting…", cx);
                widgets::busy_button(go.label(text), p, cx)
            }
            None => go
                .label(go_label(have, &self.mc, &self.build, self.backup && !same, risky && self.ack))
                .disabled(self.check.is_none() || self.alive || (risky && !self.ack))
                .on_click(cx.listener(|this, _, window, cx| this.change(window, cx))),
        };
        vec![
            SettingsTab::heading("Before you change", cx).into_any_element(),
            v_flex()
                .mx_2()
                .gap_2p5()
                .p_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .children(body)
                .into_any_element(),
            h_flex()
                .px_2()
                .pt_3()
                .gap_2()
                .flex_wrap()
                .justify_end()
                .when(self.alive, |r| r.child(div().flex_1().text_sm().text_color(theme.warning).child("Stop the server first.")))
                .child(
                    Button::new("version-cancel")
                        .ghost()
                        .label("Cancel")
                        .disabled(self.working.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.back_to_installed(cx))),
                )
                .child(go)
                .into_any_element(),
        ]
    }
}

impl Render for VersionPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rem = window.rem_size();
        if let Some(e) = load_state(&self.data, cx) {
            return e;
        }
        let Some(d) = self.data.ready() else { return div().into_any_element() };
        let danger = cx.theme().danger;
        let mut col = v_flex().w_full();
        if let Some(last) = &d.last {
            col = col.child(SettingsTab::heading("Last change", cx)).child(div().mx_2().child(self.last_change(last, cx)));
        }
        col = col.child(SettingsTab::heading("Installed", cx));
        // Reached over SFTP or FTP: loaders are installed on the server's own PC.
        if let Some(e) = self.target.local.as_ref().and_then(|r| hopper::remotefs::local_only(r, "Changing the loader").err()) {
            return col
                .child(div().px_2().py_1().text_sm().child(format!("{} · Minecraft {}", label(&d.have.kind, &d.have.version), d.have.minecraft)))
                .child(Self::muted(format!("{e:#}"), cx).px_2())
                .into_any_element();
        }
        col = col.children(self.installed(d, rem, cx));
        if self.changed() || self.working.is_some() {
            col = col.children(self.before(d, cx));
        }
        col.when_some(self.error.clone(), |c, e| c.child(div().px_2().pt_2().text_sm().text_color(danger).child(e))).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Installed, Record, go_label, java_line, pick_build, undo_question};
    use serde_json::json;

    fn have(kind: &str, version: &str) -> Installed {
        Installed { minecraft: "1.21.1".into(), kind: kind.into(), version: version.into() }
    }

    #[test]
    fn a_build_goes_with_each_minecraft() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let h = have("neoforge", "21.1.200");
        let here = l(&["21.1.265", "21.1.200"]);
        // The installed one on the installed Minecraft, unless another was picked.
        assert_eq!(pick_build(&here, None, &h, "1.21.1", ""), "21.1.200");
        assert_eq!(pick_build(&here, None, &h, "1.21.1", "21.1.265"), "21.1.265");
        // Another Minecraft: recommended, else newest; the old build isn't on its list.
        let there = l(&["21.4.90", "21.4.80"]);
        assert_eq!(pick_build(&there, None, &h, "1.21.4", "21.1.200"), "21.4.90");
        assert_eq!(pick_build(&there, Some("21.4.80"), &h, "1.21.4", "21.1.200"), "21.4.80");
        assert_eq!(pick_build(&[], None, &h, "1.21.4", "21.1.200"), "");
        // Off the list or not: what is installed stays picked.
        assert_eq!(pick_build(&l(&["21.1.265"]), None, &h, "1.21.1", ""), "21.1.200");
    }

    #[test]
    fn the_button_says_what_happens() {
        let h = have("neoforge", "21.1.200");
        assert_eq!(go_label(&h, "1.21.1", "21.1.265", false, false), "Change to NeoForge 21.1.265");
        assert_eq!(go_label(&h, "1.21.4", "21.4.90", true, false), "Back up and change to NeoForge 21.4.90 on 1.21.4");
        assert_eq!(go_label(&h, "1.21.4", "21.4.90", true, true), "Change anyway to NeoForge 21.4.90 on 1.21.4");
        assert_eq!(go_label(&have("vanilla", ""), "1.21.4", "", false, false), "Change to Minecraft 1.21.4");
    }

    #[test]
    fn undo_says_what_comes_back() {
        let mut r = Record { from: have("paper", "100"), to: have("paper", "133"), ..Default::default() };
        let (body, danger) = undo_question("SMP", &r, true);
        assert!(body.contains("starts Paper 100 again") && !danger);
        r.backup = "2026-01-01.zip".into();
        let (body, danger) = undo_question("SMP", &r, true);
        assert!(body.contains("Paper 100 on Minecraft 1.21.1") && body.contains("has run since") && danger);
        assert!(!undo_question("SMP", &r, false).1);
    }

    #[test]
    fn the_check_says_which_java() {
        let j = |ok, bare, installed: Option<u32>| java_line(&json!({ "need": 21, "have": 17, "ok": ok, "bare": bare, "installed": installed }), "1.21.4");
        assert_eq!(j(true, false, None), "Java 17 fits Minecraft 1.21.4");
        assert!(j(true, true, None).starts_with("Plain java"));
        assert!(j(false, false, Some(21)).contains("installed Java 21"));
        assert!(j(false, false, None).contains("downloads Java 21"));
    }
}
