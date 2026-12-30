//! Start / Stop / Restart for any listed server, from its row's right-click
//! menu in the server list (the web panel's list has the same). Asks first
//! exactly as the server page's buttons do (`PanelAction::confirm_text`).

use crate::store::Store;
use crate::widgets::ToastAction as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use hopper::panel::{PanelAction, ServerPanel};
use std::path::PathBuf;
use std::sync::Arc;

/// Marks the "accept the EULA" toast, one per server, so asking twice shows
/// one toast.
struct EulaToast;

/// Marks the "this copy was moved" toast, one per server.
struct MovedToast;

/// A power action that failed, as a toast. Plain words for what went wrong
/// (the raw error goes to the log). When the server only needs the Minecraft
/// EULA accepted, the toast has an Accept button that accepts it and starts
/// the server, so the player doesn't hunt for eula.txt. A copy that was moved
/// away has Keep using this copy.
pub fn failed(e: &anyhow::Error, name: &str, panel: Arc<dyn ServerPanel>, id: String, window: &mut Window, cx: &mut App) {
    let text = format!("{e:#}");
    if hopper::hosting::process::is_moved_refusal(&text) {
        let name = name.to_string();
        let note = Notification::warning(hopper::plain_error::plain(text))
            .id1::<MovedToast>(SharedString::from(id.clone()))
            .action_below(move |_, _, cx| {
                let (panel, id, name) = (panel.clone(), id.clone(), name.clone());
                Button::new("toast-keep-copy").label(KEEP_COPY).primary().on_click(cx.listener(move |note, _, window, cx| {
                    note.dismiss(window, cx);
                    keep_copy(panel.clone(), id.clone(), name.clone(), window, cx).detach();
                }))
            });
        window.push_notification(note, cx);
        return;
    }
    if !hopper::hosting::eula_needed(&text) {
        log::warn!("{name}: {text}");
        window.push_notification(Notification::error(hopper::plain_error::plain(text)), cx);
        return;
    }
    let name = name.to_string();
    let note = Notification::warning(format!(
        "{name} needs the Minecraft EULA accepted before it can start. Accept means you agree to it (aka.ms/MinecraftEULA)."
    ))
    .id1::<EulaToast>(SharedString::from(id.clone()))
    .action_below(move |_, _, cx| {
        let (panel, id, name) = (panel.clone(), id.clone(), name.clone());
        Button::new("eula-accept").label("Accept and start").primary().on_click(cx.listener(move |note, _, window, cx| {
            note.dismiss(window, cx);
            accept(panel.clone(), id.clone(), name.clone(), window, cx);
        }))
    });
    window.push_notification(note, cx);
}

pub const KEEP_COPY: &str = "Keep using this copy";

/// Keeps a moved server's old copy, in the web panel's words. No question
/// first, as there: it only lets the server start again.
pub fn keep_copy(panel: Arc<dyn ServerPanel>, id: String, name: String, window: &mut Window, cx: &mut App) -> Task<()> {
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let r = cx.background_spawn(async move { panel.keep_copy(&id) }).await;
        handle
            .update(cx, |_, window, cx| {
                let note = match r {
                    Ok(()) => Notification::success(format!("{name} can start here again.")),
                    Err(e) => Notification::error(hopper::plain_error::plain(format!("{e:#}"))),
                };
                window.push_notification(note, cx);
            })
            .ok();
    })
}

/// Accepts the EULA on the player's click, then starts the server.
fn accept(panel: Arc<dyn ServerPanel>, id: String, name: String, window: &mut Window, cx: &mut App) {
    window.push_notification(Notification::info(format!("Starting {name}.")), cx);
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let (p2, id2) = (panel.clone(), id.clone());
        let r = cx
            .background_spawn(async move {
                panel.accept_eula(&id)?;
                panel.act(&id, PanelAction::Start)
            })
            .await;
        if let Err(e) = r {
            handle.update(cx, |_, window, cx| failed(&e, &name, p2, id2, window, cx)).ok();
        }
    })
    .detach();
}

/// The row's power items: Start for a stopped server, Restart and Stop for
/// a running one; none when no panel can reach it.
pub fn menu_items(store: &Entity<Store>, root: &PathBuf, cx: &App) -> Vec<(&'static str, gpui_kit::assets::IconName, PanelAction)> {
    use gpui_kit::assets::IconName;
    let s = store.read(cx);
    let Some(srv) = s.servers().iter().find(|x| &x.root == root) else { return Vec::new() };
    if crate::mcp_servers::panel_for(s, srv).is_none() {
        return Vec::new();
    }
    match s.panel_stats(root) {
        Some(p) if p.running || p.starting => {
            vec![("Restart", IconName::RotateCcw, PanelAction::Restart), ("Stop", IconName::Square, PanelAction::Stop)]
        }
        _ => vec![("Start", IconName::Play, PanelAction::Start)],
    }
}

/// Asks as the page's buttons do, then sends `action` to the server's panel.
pub fn request(store: Entity<Store>, root: PathBuf, action: PanelAction, window: &mut Window, cx: &mut App) {
    let s = store.read(cx);
    let Some(srv) = s.servers().iter().find(|x| x.root == root) else { return };
    let name = srv.name.clone();
    let ask = match s.panel_stats(&root) {
        Some(p) => action.confirm_text(&name, Some(p.online), &p.players),
        None => action.confirm_text(&name, None, &[]),
    };
    let Some(text) = ask else {
        run(store, root, action, window, cx);
        return;
    };
    let (title, body) = crate::server_control::question_parts(action, &name, &text);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (store, root) = (store.clone(), root.clone());
        alert
            .title(title.clone())
            .description(body.clone())
            .button_props(
                gpui_kit::component::dialog::DialogButtonProps::default()
                    .ok_text(action.label())
                    .ok_variant(gpui_kit::component::button::ButtonVariant::Primary)
                    .show_cancel(true),
            )
            .on_ok(move |_, window, cx| {
                run(store.clone(), root.clone(), action, window, cx);
                true
            })
    });
}

fn run(store: Entity<Store>, root: PathBuf, action: PanelAction, window: &mut Window, cx: &mut App) {
    let s = store.read(cx);
    let Some(srv) = s.servers().iter().find(|x| x.root == root).cloned() else { return };
    let Some(panel) = crate::mcp_servers::panel_for(s, &srv) else {
        window.push_notification(Notification::error(format!("Hopper can't reach {}'s panel.", srv.name)), cx);
        return;
    };
    crate::hero_drift::kick(1.6, 0.);
    let doing = match action {
        PanelAction::Start => "Starting",
        PanelAction::Stop => "Stopping",
        _ => "Restarting",
    };
    window.push_notification(Notification::info(format!("{doing} {}.", srv.name)), cx);
    let handle = window.window_handle();
    let (srv_name, panel2) = (srv.name.clone(), panel.clone());
    cx.spawn(async move |cx| {
        // The id comes with the answer: the toast's Accept needs it.
        let (id, r) = cx
            .background_spawn(async move {
                match crate::mcp_servers::panel_id(&*panel, &srv) {
                    Ok(id) => {
                        let r = panel.act(&id, action);
                        (id, r)
                    }
                    Err(e) => (String::new(), Err(anyhow::Error::msg(e))),
                }
            })
            .await;
        if let Err(e) = r {
            handle.update(cx, |_, window, cx| failed(&e, &srv_name, panel2, id, window, cx)).ok();
        }
    })
    .detach();
}
