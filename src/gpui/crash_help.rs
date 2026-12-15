//! An instance's Crash help: a small grey line under the crash card that says
//! Crash Assistant, a separate mod, exists. Hopper only checks whether the mod
//! is there; the diagnosis on the card is Hopper's own.

use crate::store::Store;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use std::path::{Path, PathBuf};

const MODRINTH: &str = "https://modrinth.com/mod/crash-assistant";

/// Puts back the older copy of a mod the last crash's error names (the
/// newer one goes to Backups) and re-reads the instance. Says why in a
/// notification when it can't. True when it's back.
pub fn put_back_changed(
    store: &Entity<Store>,
    root: &Path,
    ch: &hopper::crashdetect::Changed,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    use gpui_kit::component::WindowExt as _;
    match hopper::crashdetect::put_back(root, ch) {
        Ok(back) => {
            let r = root.to_path_buf();
            // The mod's record still names the newer jar (now in Backups):
            // identify the jar that's back so the record follows it.
            let jar: Vec<String> = back.file_name().map(|n| n.to_string_lossy().into_owned()).into_iter().collect();
            store.update(cx, |s, cx| {
                s.spawn(move || crate::store::Msg::InstanceChanged(r));
                s.identify_jars(root, jar);
                cx.notify();
            });
            true
        }
        Err(e) => {
            window.push_notification(gpui_kit::component::notification::Notification::warning(format!("{e:#}")), cx);
            false
        }
    }
}

/// Undoes the History entry of a mod change a crash names ("Undo the
/// Vista update"), as History's own Undo does: a mod from a site downloads
/// again with its old entry, and what's there now goes to History. Runs in
/// the background; says why in a notification when it can't.
pub fn undo_changed(store: &Entity<Store>, root: &Path, ch: &hopper::crashdetect::Changed, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::notification::Notification;
    let s = store.read(cx);
    let Some(mut inst) = s.instance(root).cloned() else { return };
    let saved = hopper::backups::list(root).into_iter().flat_map(|s| s.files).find(|f| f.path == ch.backup);
    let Some(saved) = saved else {
        window.push_notification(Notification::warning(format!("The older copy of {} isn't in History any more.", ch.name)), cx);
        return;
    };
    // Another task on the instance: this waits its turn behind it.
    let (r2, ch2) = (root.to_path_buf(), ch.clone());
    let slot = s.queue_work(root, format!("Rolling back {}", ch.name), move |_| {
        crate::store::fresh(&mut inst);
        // A kept copy with no site file behind it: History's own undo would
        // put it beside the newer jar, so swap the two instead.
        if saved.src.is_none() {
            hopper::crashdetect::put_back(&r2, &ch2)
        } else {
            hopper::undo::undo(&mut inst, &saved)
        }
        .map_err(|e| format!("{e:#}"))
    });
    let (store, root, name) = (store.clone(), root.to_path_buf(), ch.name.clone());
    let from = ch.from.clone();
    window
        .spawn(cx, async move |cx| {
            let Some(done) = crate::store::work_done(cx.background_executor().clone(), slot).await else { return };
            cx.update(|window, cx| match done {
                Ok(p) => {
                    let jars: Vec<String> = p.file_name().map(|n| n.to_string_lossy().into_owned()).into_iter().collect();
                    store.update(cx, |s, cx| {
                        s.reload_instance(&root, cx);
                        s.identify_jars(&root, jars);
                    });
                    let to = if from.is_empty() { String::new() } else { format!(" to {from}") };
                    window.push_notification(Notification::success(format!("Rolled back {name}{to}.")), cx);
                }
                Err(e) => window.push_notification(Notification::error(format!("{name}: {e}")), cx),
            })
            .ok();
        })
        .detach();
}

/// A bordered, tinted box that calls attention to one thing.
pub fn callout(color: Hsla, cx: &App) -> Div {
    v_flex()
        .gap_2()
        .p_4()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(color.opacity(0.6))
        .bg(color.opacity(0.06))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Present {
    On,
    Off,
    Missing,
}

/// Whether a jar in `mods/` is Crash Assistant, by its file name.
fn crash_assistant(root: &Path) -> Present {
    let mut found = Present::Missing;
    for e in std::fs::read_dir(root.join("mods")).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if !name.replace(['-', '_', ' '], "").contains("crashassistant") {
            continue;
        }
        if name.ends_with(".jar") {
            return Present::On;
        }
        if name.ends_with(".jar.disabled") {
            found = Present::Off;
        }
    }
    found
}

pub struct CrashHelp {
    store: Entity<Store>,
    root: Option<PathBuf>,
    present: Present,
    /// The mods folder's time when `present` was read from it.
    read_at: Option<std::time::SystemTime>,
    _subscriptions: Vec<Subscription>,
}

impl CrashHelp {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        // An install or a change in Mods shows here at once.
        let sub = cx.observe(&store, |this, _, cx| this.recheck(cx));
        Self { store, root: None, present: Present::Missing, read_at: None, _subscriptions: vec![sub] }
    }

    pub fn show(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.root.as_ref() != Some(&root) {
            self.read_at = None;
        }
        self.root = Some(root);
        self.recheck(cx);
    }

    /// The store changes many times a second: the folder is read again only
    /// once its time moved (a jar added, removed, or turned on or off).
    fn recheck(&mut self, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        let at = std::fs::metadata(root.join("mods")).and_then(|m| m.modified()).ok();
        if at.is_some() && at == self.read_at {
            return;
        }
        self.read_at = at;
        let now = crash_assistant(root);
        if now != self.present {
            self.present = now;
            cx.notify();
        }
    }
}

impl Render for CrashHelp {
    /// A small grey line under the crash card, in our own words: Hopper's card
    /// is the explanation; this only says a separate in-game mod exists.
    /// Nothing at all when the mod is already on, or the player hid the line.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (text, key_part) = match self.present {
            Present::On => return div().into_any_element(),
            Present::Off => ("Crash Assistant is in this instance's mods but turned off. Turn it on in Mods if you want its in-game crash window.", "off"),
            Present::Missing => ("Want more detail inside the game? A separate mod called Crash Assistant can explain crashes while you play.", "missing"),
        };
        let place = self.root.as_ref().map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
        let key = hopper::settings::notice_key(&place, "crash-assistant-line", key_part);
        if self.store.read(cx).notice_hidden(&key) {
            return div().into_any_element();
        }
        let store = self.store.clone();
        h_flex()
            .id("crash-assistant")
            .flex_wrap()
            .gap_x_2()
            .items_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            // Wraps inside the card instead of running past its edge.
            .child(div().min_w_0().max_w_full().child(text))
            .when(self.present == Present::Missing, |r| {
                r.child(
                    Button::new("ca-modrinth")
                        .link()
                        .xsmall()
                        .label("See it on Modrinth")
                        .on_click(|_, _, cx| cx.open_url(MODRINTH)),
                )
            })
            .child(
                Button::new("ca-hide")
                    .link()
                    .xsmall()
                    .label("Hide this")
                    .text_color(theme.muted_foreground)
                    .on_click(move |_, _, cx| store.update(cx, |s, cx| s.hide_notice(&key, cx))),
            )
            .into_any_element()
    }
}
use gpui_kit::prelude::FluentBuilder as _;
