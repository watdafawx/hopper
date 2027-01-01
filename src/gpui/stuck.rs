//! A game that hangs while it starts: the watch (run from the store's
//! running-games tick), what it found, and the one-line strip on the
//! instance's (and a server's) page, like the crash strip: what's stuck,
//! the mod most likely behind it, "See why →" to Logs & crashes (the dump
//! and the full list are there), restart and wait. The finding itself is
//! `hopper::stuckstart`'s; servers watch themselves in `LocalServer`.

use crate::notice_slot::{self, Notice, Tier};
use crate::store::{Msg, MsgTx, Store};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::*;
use hopper::stuckstart::{Games, StuckReport};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// How long "Wait" waits before asking again.
const SNOOZE_SECS: i64 = 300;

/// What to do once a stuck game has ended.
#[derive(Clone, Debug, Default)]
struct AfterStop {
    /// Turn this jar off first.
    turn_off: Option<String>,
}

#[derive(Default)]
pub struct StuckState {
    /// Shared with the running-games tick, which looks at each game.
    pub games: Arc<Mutex<Games>>,
    reports: HashMap<PathBuf, StuckReport>,
    after_stop: HashMap<PathBuf, AfterStop>,
    /// The strip asks "Stop it?" before stopping (its turn-off jar, if any).
    confirm: HashMap<PathBuf, Option<String>>,
    /// Servers' stuck notices the player hid: (folder, report time).
    hidden: std::collections::HashSet<(PathBuf, i64)>,
}

/// One look at each running game, from the store's tick (a background
/// thread): a game that just went stuck is dumped and read on a thread of
/// its own, then reported with [`Msg::Stuck`].
pub fn look(
    games: &Mutex<Games>,
    running: &HashMap<PathBuf, hopper::game::Running>,
    tx: &MsgTx,
) {
    let mut g = games.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(&running.keys().cloned().collect::<Vec<_>>());
    let now = hopper::time::now();
    for (root, r) in running {
        let Some(stall) = g.look(root, r.pid, r.started, now) else { continue };
        let (root, pid, tx) = (root.clone(), r.pid, tx.clone());
        std::thread::spawn(move || {
            let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let report = hopper::stuckstart::investigate(&root, &name, pid, &stall, now);
            log::info!("{}: {} ({})", root.display(), report.headline, report.summary);
            let _ = tx.send(Msg::Stuck(root, report));
        });
    }
}

impl Store {
    pub(crate) fn stuck_found(&mut self, root: PathBuf, report: StuckReport, cx: &mut Context<Self>) {
        // The game may have ended (or started over) while the dump was read.
        if self.running(&root).is_none_or(|r| r.pid != report.pid) {
            return;
        }
        let name = self.instance(&root).map(|i| i.name.clone()).unwrap_or_default();
        let headline = if name.is_empty() { report.headline.clone() } else { report.headline.replacen(&file_name(&root), &name, 1) };
        crate::tray::notify(&headline, &report.summary, true);
        self.stuck.reports.insert(root, StuckReport { headline, ..report });
        cx.notify();
    }

    /// Games that ended: their notice goes, and a stop the notice asked for
    /// finishes (turn the mod off, start again).
    pub(crate) fn stuck_ended(&mut self, ended: &[PathBuf], cx: &mut Context<Self>) {
        for root in ended {
            self.stuck.reports.remove(root);
            self.stuck.confirm.remove(root);
            let Some(next) = self.stuck.after_stop.remove(root) else { continue };
            if let Some(jar) = next.turn_off
                && let Err(e) = self.set_enabled(root, &[jar.clone()], false)
            {
                log::warn!("turning off {jar} after a stuck start: {e}");
            }
            if let Err(e) = self.play(root) {
                log::warn!("starting {} again after a stuck start: {e}", root.display());
                crate::tray::notify("Couldn't start it again", &e, true);
            }
        }
        cx.notify();
    }

    /// `--mcp` only (`navigate {"stuck": "<instance name>"}`, "off" clears
    /// it): a made-up stuck report for an instance that isn't running, to
    /// see the chip and its popover without a game that really hangs.
    pub fn preview_stuck(&mut self, name: &str, out_of_memory: bool, cx: &mut Context<Self>) {
        self.stuck.reports.clear();
        if let Some(root) = self.instances().iter().find(|i| i.name == name).map(|i| i.root.clone()) {
            let report = StuckReport {
                root: root.clone(),
                when: hopper::time::now(),
                headline: format!("{name} looks stuck while loading mods (no progress for 4 min, CPU idle)"),
                summary: "Made up for a screenshot.".into(),
                out_of_memory,
                ..StuckReport::default()
            };
            self.stuck.reports.insert(root, report);
        }
        cx.notify();
    }

    /// The game in `root` looks stuck: what its thread dump showed.
    pub fn stuck(&self, root: &Path) -> Option<&StuckReport> {
        self.stuck.reports.get(root)
    }

    /// "Wait": hides the notice and asks again after more quiet time.
    pub fn snooze_stuck(&mut self, root: &Path) {
        self.stuck.reports.remove(root);
        self.stuck.confirm.remove(root);
        self.stuck.games.lock().unwrap_or_else(|e| e.into_inner()).snooze(root, hopper::time::now(), SNOOZE_SECS);
    }

    /// Ends the stuck game, then (once it's gone) turns `turn_off` off and
    /// starts it again.
    pub fn restart_stuck(&mut self, root: &Path, turn_off: Option<String>) {
        self.stuck.confirm.remove(root);
        self.stuck.after_stop.insert(root.to_path_buf(), AfterStop { turn_off });
        self.stop(root);
    }
}

fn file_name(root: &Path) -> String {
    root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The mod a report blames first (not one only waiting), for the strip.
fn top(r: &StuckReport) -> Option<&hopper::crashdetect::Suspect> {
    r.suspects.iter().find(|x| !x.knock_on)
}

/// The notice's line when no mod is behind it.
const OUT_OF_MEMORY: &str = "It ran out of memory";

/// The notice's main button when it ran out of memory: a restart alone
/// would only run out again.
fn memory_button(store: &Entity<Store>, root: &Path, fit: notice_slot::Fit) -> Button {
    let (st, rt) = (store.clone(), root.to_path_buf());
    notice_slot::main_button(Button::new("stuck-memory").small(), fit)
        .icon(IconName::MemoryStick)
        .label("Change memory")
        .tooltip("It won't finish on its own; give it more memory, then restart it")
        .on_click(move |_, _, cx| st.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::ShowMemory(rt.clone()))))
}

/// "<mod> [Likely]"; the reason is in its tooltip.
fn blamed(id: &'static str, link: AnyElement, s: &hopper::crashdetect::Suspect, cx: &App) -> AnyElement {
    let why = SharedString::from(s.why.clone());
    h_flex()
        .id(id)
        .gap_1p5()
        .min_w_0()
        .text_sm()
        .child(link)
        .child(crate::crash_view::suspect_tag(s, cx))
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(why.clone()).build(w, cx))
        .into_any_element()
}

/// The notice on the instance's page while its game looks stuck. `see`
/// opens its Logs & crashes on the saved dump.
pub fn stuck_bar<V: 'static>(
    store: &Entity<Store>,
    root: &Path,
    see: impl Fn(Option<PathBuf>, &mut Window, &mut App) + 'static,
    cx: &mut Context<V>,
) -> Option<Notice> {
    let s = store.read(cx);
    let r = s.stuck(root)?.clone();
    let confirming = s.stuck.confirm.contains_key(root);
    let title = r.headline.split(" (").next().unwrap_or(&r.headline).to_string();
    let subject = top(&r).map(|x| format!("{} ({})", r.name_of(x), x.certainty.label())).or(r.out_of_memory.then(|| OUT_OF_MEMORY.to_string()));
    let what = top(&r).map(|x| blamed("stuck-blamed", crate::logs::mod_ref(store, root, &x.file_name, "stuck-top", cx), x, cx));
    // The strip's own line: the same mod with its icon, opening its page.
    let line = top(&r).map(|x| blamed("stuck-blamed-line", crate::logs::mod_ref(store, root, &x.file_name, "stuck-top-line", cx), x, cx));
    let (st, rt) = (store.clone(), root.to_path_buf());
    let (st2, rt2) = (store.clone(), root.to_path_buf());
    let dump = r.dump.clone();
    let mut n = Notice::new("stuck", Tier::Stop, title).icon(IconName::Clock).since(r.when);
    n = match line {
        Some(line) => n.subject_rich(subject.unwrap_or_default(), line),
        None => n.subject(subject.unwrap_or_default()),
    };
    if confirming {
        n = n
            .primary(move |_| {
                Button::new("stuck-confirm").small().danger().label("Stop and start again").on_click(move |_, _, cx| {
                    st.update(cx, |s, cx| {
                        s.restart_stuck(&rt, None);
                        cx.notify();
                    })
                })
            })
            .action(Button::new("stuck-cancel").small().ghost().label("Cancel").on_click(move |_, _, cx| {
                st2.update(cx, |s, cx| {
                    s.stuck.confirm.remove(&rt2);
                    cx.notify();
                })
            }));
    } else {
        let again = move |b: Button, fit: notice_slot::Fit| {
            b.icon(IconName::RotateCcw).label(if fit.narrow { "Restart…" } else { "Stop and start again…" }).on_click(move |_, _, cx| {
                st.update(cx, |s, cx| {
                    s.stuck.confirm.insert(rt.clone(), None);
                    cx.notify();
                })
            })
        };
        n = if r.out_of_memory {
            let (st, rt) = (store.clone(), root.to_path_buf());
            n.primary(move |fit| memory_button(&st, &rt, fit)).action_fit(move |fit| again(Button::new("stuck-restart").small().outline(), fit))
        } else {
            n.primary(move |fit| {
                again(notice_slot::main_button(Button::new("stuck-restart").small(), fit), fit).tooltip("It won't finish on its own; starting again usually gets past it")
            })
        };
        n = n
            .action(Button::new("stuck-see").small().outline().label("See why →").on_click(move |_, w, cx| see(dump.clone(), w, cx)))
            // Not a dismiss: it asks again in 5 minutes if still stuck.
            .action(
                Button::new("stuck-wait")
                    .small()
                    .ghost()
                    .label("Wait")
                    .tooltip("Hides this and asks again in 5 minutes if it's still stuck")
                    .on_click(move |_, _, cx| {
                        st2.update(cx, |s, cx| {
                            s.snooze_stuck(&rt2);
                            cx.notify();
                        })
                    }),
            );
    }
    Some(match what {
        Some(w) => n.details(w),
        None => n,
    })
}

impl Store {
    /// "Wait" on a server's stuck strip: hides it and tells the server to
    /// ask again after [`SNOOZE_SECS`] more quiet time, as Hopper Server's
    /// page does.
    pub fn snooze_server_stuck(&mut self, root: &Path, when: i64, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::notification::Notification;
        self.stuck.hidden.insert((root.to_path_buf(), when));
        let local = self.local_panel().get(&hopper::hosting::local_api::LocalApi::id_of(root));
        let root = root.to_path_buf();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let r = root.clone();
            let done = cx
                .background_spawn(async move {
                    if let Some(l) = hopper::hopperd::locate(&r) {
                        let (c, id, _) = l?;
                        c.post(&hopper::hopperd::Client::server_path(&id, "/stuck/snooze"), serde_json::json!({}))?;
                    } else {
                        local.ok_or_else(|| anyhow::anyhow!("The server isn't running."))?.snooze_stuck(SNOOZE_SECS);
                    }
                    anyhow::Ok(())
                })
                .await;
            if done.is_err() {
                this.update(cx, |this, cx| {
                    this.stuck.hidden.remove(&(root.clone(), when));
                    cx.notify();
                })
                .ok();
            }
            let note = match done {
                Ok(()) => Notification::success("Hopper asks again in 5 minutes if it is still stuck."),
                Err(e) => Notification::warning(format!("{e:#}")),
            };
            let _ = handle.update(cx, |_, window, cx| window.push_notification(note, cx));
        })
        .detach();
    }

    fn server_stuck_hidden(&self, root: &Path, when: i64) -> bool {
        self.stuck.hidden.contains(&(root.to_path_buf(), when))
    }
}

/// The dump's path under its folder ("crash-reports/stuck-….txt").
fn dump_rel(r: &StuckReport) -> Option<String> {
    let p = r.dump.as_ref()?.to_string_lossy().replace('\\', "/");
    p.rfind("crash-reports/").map(|i| p[i..].to_string())
}

/// The same notice on a server's page (Hopper's own servers and Hopper
/// Server's), from its stats. Restart goes through the server page's own
/// confirm (`ServerControl::request`); `see` opens its Logs & crashes on
/// the saved dump (its path under the server folder).
pub fn server_stuck_bar(
    store: &Entity<Store>,
    root: &Path,
    stats: Option<&hopper::panel::PanelStats>,
    control: &Entity<crate::server_control::ServerControl>,
    see: impl Fn(Option<String>, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> Option<Notice> {
    let r = stats.filter(|s| s.starting)?.stuck.clone()?;
    if store.read(cx).server_stuck_hidden(root, r.when) {
        return None;
    }
    let doing = r.headline.split(" looks stuck ").nth(1).and_then(|t| t.split(" (").next()).unwrap_or("while starting");
    let title = format!("{} looks stuck {doing}", file_name(root));
    let subject = top(&r).map(|x| format!("{} ({})", r.name_of(x), x.certainty.label())).or(r.out_of_memory.then(|| OUT_OF_MEMORY.to_string()));
    let what = top(&r).map(|x| blamed("stuck-blamed", widgets::mod_name("srv-stuck-top", r.name_of(x), None, cx).into_any_element(), x, cx));
    let rel = dump_rel(&r);
    let ctl = control.clone();
    let (st, rt, when) = (store.clone(), root.to_path_buf(), r.when);
    let n = Notice::new("srv-stuck", Tier::Stop, title)
        .icon(IconName::Clock)
        .since(r.when)
        .subject(subject.unwrap_or_default());
    let again = move |b: Button| {
        b.icon(IconName::RotateCcw)
            .label("Restart server…")
            .on_click(move |_, window, cx| ctl.update(cx, |c, cx| c.request(hopper::panel::PanelAction::Restart, window, cx)))
    };
    let n = if r.out_of_memory {
        let (st, rt) = (store.clone(), root.to_path_buf());
        n.primary(move |fit| memory_button(&st, &rt, fit)).action(again(Button::new("srv-stuck-restart").small().outline()))
    } else {
        n.primary(move |fit| again(notice_slot::main_button(Button::new("srv-stuck-restart").small(), fit)))
    };
    let n = n
        .action(Button::new("srv-stuck-see").small().outline().label("See why →").on_click(move |_, w, cx| see(rel.clone(), w, cx)))
        // Not a dismiss: it asks again if the server is still stuck.
        .action(
            Button::new("srv-stuck-hide")
                .small()
                .ghost()
                .label("Wait")
                .tooltip("Hides this and asks again in 5 minutes if it's still stuck")
                .on_click(move |_, window, cx| {
                    st.update(cx, |s, cx| {
                        s.snooze_server_stuck(&rt, when, window, cx);
                        cx.notify();
                    })
                }),
        );
    Some(match what {
        Some(w) => n.details(w),
        None => n,
    })
}
