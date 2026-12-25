//! Toasts for work that runs in the background once its dialog closed (a
//! pack update, a repair, a server pack update): how it ended, and when the
//! download window behind Hopper needs the player. The words come from the
//! job (`hopper::jobs::toast_of`), so every job that sets them says it the
//! same way.

use crate::store::Store;
use crate::widgets::ToastAction as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::*;
use hopper::jobs::{JobState, ToastKind};
use std::path::PathBuf;

/// Marks a finished job's toast so its timer can close it.
struct JobDone;

/// How long a finished job's toast with a button stays, as the "Updated"
/// toast does (a button turns the kit's own autohide off).
const DONE_SECS: u64 = 15;

/// Marks the "waiting for you" toasts, one per file page, so the one for a
/// page closes when the page moves on.
struct WaitingOnPlayer;

/// Shows the toast for job `j` that just ended, if it asked for one.
pub fn ended(store: &Entity<Store>, j: &JobState, window: &mut Window, cx: &mut App) {
    let Some((kind, title, body)) = hopper::jobs::toast_of(j) else { return };
    // What an install brought in, for Undo (a failed job has none to take out).
    let undo = j.toast.as_ref().filter(|_| kind != ToastKind::Failed).and_then(|t| t.root.clone().map(|r| (r, t.undo.clone()))).filter(|(_, f)| !f.is_empty());
    // A pack update that ended with its panel closed: Show opens it again.
    let pack = j.toast.as_ref().and_then(|t| t.root.clone()).filter(|r| store.read(cx).pack_done_job(r) == Some(j.id));
    let with_undo = |n: Notification| match (&undo, &pack) {
        (Some((root, files)), _) => with_undo(n, store.clone(), root.clone(), files.clone()),
        (None, Some(root)) if kind == ToastKind::Done => with_show(n, store.clone(), root.clone()),
        _ => n,
    };
    let timed = hides_later(kind, undo.is_some(), pack.is_some());
    let push = |n: Notification, window: &mut Window, cx: &mut App| {
        if !timed {
            window.push_notification(n, cx);
            return;
        }
        let key = SharedString::from(j.id.to_string());
        window.push_notification(n.id1::<JobDone>(key.clone()), cx);
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(DONE_SECS)).await;
                cx.update(|window, cx| window.remove_notification1::<JobDone>(key, cx)).ok();
            })
            .detach();
    };
    // With nothing more to say, the title alone is the message: a title over
    // an empty body leaves a blank line in the toast.
    if body.is_empty() && kind == ToastKind::Done {
        push(with_undo(Notification::success(title)), window, cx);
        return;
    }
    let n = match kind {
        ToastKind::Done => Notification::success(body).title(title),
        ToastKind::Failed => Notification::error(body).title(title),
        ToastKind::Info => Notification::info(body).title(title),
        // Some website files didn't come: Retry opens the window again for
        // the ones the instance still waits for.
        ToastKind::Missing => {
            let n = Notification::warning(body).title(title);
            match j.toast.as_ref().and_then(|t| t.root.clone()) {
                Some(root) => with_retry(n, store.clone(), root),
                None => n,
            }
        }
    };
    push(with_undo(n), window, cx);
}

/// Whether a finished job's toast needs its own timer: with an Undo or Show
/// button the kit keeps it up for good. Without one it hides by itself
/// already, and a "files didn't come" toast stays, as it wants something done.
fn hides_later(kind: ToastKind, undo: bool, show: bool) -> bool {
    match kind {
        ToastKind::Done => undo || show,
        ToastKind::Info => undo,
        ToastKind::Failed | ToastKind::Missing => false,
    }
}

/// Undo takes out the files the install brought in, all together.
fn with_undo(n: Notification, store: Entity<Store>, root: PathBuf, files: Vec<String>) -> Notification {
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    n.action_below(move |_, _, cx| {
        let (store, root, files, done) = (store.clone(), root.clone(), files.clone(), done.clone());
        Button::new("job-toast-undo")
            .label("Undo")
            .small()
            .outline()
            .on_click(cx.listener(move |note, _, window, cx| {
                if !done.replace(true) {
                    crate::addons::take_out(&store, &root, &files, window, cx);
                }
                note.dismiss(window, cx);
            }))
    })
}

fn with_show(n: Notification, store: Entity<Store>, root: PathBuf) -> Notification {
    n.action_below(move |_, _, cx| {
        let (store, root) = (store.clone(), root.clone());
        Button::new("job-toast-show").label("Show").small().outline().on_click(cx.listener(move |note, _, window, cx| {
            store.update(cx, |s, cx| {
                s.ask_pack_done(root.clone());
                cx.notify();
            });
            note.dismiss(window, cx);
        }))
    })
}

fn with_retry(n: Notification, store: Entity<Store>, root: PathBuf) -> Notification {
    n.action_below(move |_, _, cx| {
        let (store, root) = (store.clone(), root.clone());
        Button::new("job-toast-retry")
            .label("Retry")
            .small()
            .outline()
            .tooltip("Opens the download window again for the files that didn't come")
            .on_click(cx.listener(move |note, _, window, cx| {
                let urls = hopper::modpack::pending_urls_at(&root);
                if !urls.is_empty() {
                    store.read(cx).fetch_pages(&root, urls, None);
                }
                note.dismiss(window, cx);
            }))
    })
}

/// The download window opens behind Hopper and never takes focus, so when
/// CurseForge asks the player to prove they're not a bot, Hopper says so.
pub fn waiting(inst: &str, url: &str, file: &str, window: &mut Window, cx: &mut App) {
    let title = format!("{} is waiting for you", crate::widgets::short_label(inst, 40));
    let body = format!(
        "CurseForge wants to check you're not a bot before it hands over {file}. Tick the box on its page."
    );
    let n = Notification::warning(body).title(title).id1::<WaitingOnPlayer>(SharedString::from(url.to_string())).action_below(
        |_, _, cx| {
            Button::new("job-toast-show").label("Show window").small().primary().on_click(cx.listener(|note, _, window, cx| {
                crate::fetch_progress::show_window();
                note.dismiss(window, cx);
            }))
        },
    );
    window.push_notification(n, cx);
}

/// Closes the "waiting for you" toast of a page that moved on.
pub fn not_waiting(url: &str, window: &mut Window, cx: &mut App) {
    window.remove_notification1::<WaitingOnPlayer>(SharedString::from(url.to_string()), cx);
}

#[cfg(test)]
mod tests {
    use super::{ToastKind, hides_later};

    #[::core::prelude::v1::test]
    fn a_done_toast_with_a_button_hides_later() {
        assert!(hides_later(ToastKind::Done, true, false));
        assert!(hides_later(ToastKind::Done, false, true));
        assert!(hides_later(ToastKind::Info, true, false));
        // No button: the kit hides it.
        assert!(!hides_later(ToastKind::Done, false, false));
        // Files still to get: it stays.
        assert!(!hides_later(ToastKind::Missing, true, false));
        assert!(!hides_later(ToastKind::Failed, false, false));
    }
}
