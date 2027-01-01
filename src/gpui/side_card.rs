//! The Mods table's Side hover card: where a mod runs, how it stands on the
//! paired rig server, and the server actions for it (as in mod-sync).

use crate::widgets;
use crate::addons::{AddonsEvent, AddonsView};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::model::{DiffEntry, DiffStatus};
use hopper::rigsync::{self, ModAct};
use std::time::Duration;

/// What the card shows for one row, captured when the row renders.
#[derive(Clone)]
pub struct SideCard {
    pub view: Entity<AddonsView>,
    pub name: String,
    pub side: Option<hopper::modsides::Side>,
    pub project_id: u64,
    pub from_pack: bool,
    /// The paired server's name, when there is one.
    pub server: Option<String>,
    /// Whether the Server column (the comparison) is on.
    pub compared: bool,
    pub entry: Option<DiffEntry>,
    pub blacklisted: bool,
    /// Listed for every server, not only this one.
    pub everywhere: bool,
    pub anyway: bool,
    /// The server action under way, if any.
    pub busy: Option<ModAct>,
}

/// The side icon and what it means, saying when only Modrinth or the jar
/// tags it ("Client only (from Modrinth)", "(from the jar)").
pub fn side_of(s: Option<&hopper::modsides::Side>) -> Option<(IconName, String)> {
    let s = s?;
    let icon = match s.side.as_str() {
        "client" => IconName::Monitor,
        "server" => IconName::Server,
        "both" => IconName::ArrowLeftRight,
        _ => return None,
    };
    Some((icon, s.words()))
}

/// What the Side cell shows when a mod doesn't say where it runs: a dimmed
/// question mark in the same slot, so a blank slot doesn't read as a bug.
pub const SIDE_UNKNOWN: (IconName, &str) =
    (IconName::CircleQuestionMark, "Side unknown: the mod doesn't say if it's needed on the server");

/// `trigger` (the Side cell) opening the card on hover.
pub fn wrap(id: ElementId, trigger: impl IntoElement + 'static, card: SideCard) -> HoverCard {
    HoverCard::new(id)
        .anchor(Anchor::TopRight)
        .open_delay(Duration::from_millis(250))
        .close_delay(Duration::from_millis(200))
        .trigger(trigger)
        .content(move |_, window, cx| body(&card, window, cx))
}

fn body(c: &SideCard, _: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let note = |text: String| {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    };
    let (icon, side) = side_of(c.side.as_ref()).unwrap_or((SIDE_UNKNOWN.0, SIDE_UNKNOWN.1.to_string()));
    let origin = if c.from_pack { "From the pack" } else { "Your mod" };
    let mut card = v_flex()
        .w(rems(21.))
        .gap_2()
        .text_sm()
        .child(
            h_flex()
                .gap_2()
                .child(Icon::new(icon).small().text_color(theme.muted_foreground))
                .child(div().min_w_0().font_semibold().truncate().child(c.name.clone())),
        )
        .child(note(format!("{side} · {origin}")));

    let Some(server) = c.server.clone() else {
        return card.child(note("No paired rig server.".into())).into_any_element();
    };
    if !c.compared {
        let view = c.view.clone();
        return card
            .child(note(format!("Compare with {server} to see this mod there.")))
            .child(
                Button::new("side-compare")
                    .small()
                    .outline()
                    .icon(IconName::ArrowLeftRight)
                    .label("Compare with server")
                    .on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| this.show_server_column(cx))
                    }),
            )
            .into_any_element();
    }
    let Some(d) = c.entry.clone() else {
        return card
            .child(note(format!("Comparing with {server}…")))
            .into_any_element();
    };

    let (tag, status) = match d.status {
        _ if rigsync::is_on_here(&d) => (widgets::chip(cx.theme().warning), "Off on the server"),
        _ if rigsync::is_off_here(&d) => (widgets::chip(cx.theme().warning), "Off in this instance"),
        DiffStatus::Same => (widgets::chip(cx.theme().success), "In sync"),
        DiffStatus::OnlyClient if d.skip_reason.is_some() => (widgets::chip(cx.theme().muted_foreground), "Kept off"),
        DiffStatus::OnlyClient => (widgets::chip(cx.theme().warning), "Not on the server"),
        DiffStatus::ClientNewer => (widgets::chip(cx.theme().info), "Older on the server"),
        DiffStatus::ServerNewer => (widgets::chip(cx.theme().warning), "Newer on the server"),
        s => (widgets::chip(cx.theme().muted_foreground), rigsync::status_label(s)),
    };
    let version = |m: &Option<hopper::model::ModInfo>| {
        m.as_ref().map_or("—".to_string(), |m| {
            let v = if m.version.is_empty() { m.file_name.clone() } else { format!("v{}", m.version) };
            if m.off { format!("{v} (off)") } else { v }
        })
    };
    let line = |label: &str, value: String| {
        h_flex()
            .gap_2()
            .text_xs()
            .child(div().w(rems(5.5)).flex_none().text_color(theme.muted_foreground).child(label.to_string()))
            .child(div().min_w_0().truncate().child(value))
    };
    card = card
        .child(div().h_px().bg(theme.border))
        // On the Never sync list the mod is out of every count and list, so
        // the card says so first, in plain words, with the way back.
        .when(c.blacklisted, |c2| {
            c2.child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .p_2()
                    .rounded(theme.radius)
                    .bg(theme.secondary)
                    .child(Icon::new(IconName::EyeOff).small().flex_none().text_color(theme.muted_foreground))
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_xs().font_semibold().child("On your Never sync list"))
                            .child(note(format!(
                                "This mod is left out of syncing with {}, and out of the counts. Nothing on the server changes by itself.",
                                if c.everywhere { "every server" } else { server.as_str() },
                            ))),
                    ),
            )
        })
        .child(
            h_flex()
                .gap_2()
                .child(tag.xsmall().child(status))
                .child(note(format!("on {server}"))),
        )
        .child(line("This instance", version(&d.client)))
        .child(line("Server", version(&d.server)))
        .child(note(rigsync::explain(&d)))
        .when_some(d.skip_reason.clone(), |c, r| {
            c.child(
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(format!("Kept off the server: {r}")),
            )
        });

    let mut actions = h_flex().flex_wrap().gap_1p5().pt_1();
    for act in rigsync::mod_acts(&d) {
        let (view, d) = (c.view.clone(), d.clone());
        let newer = rigsync::newer_there(&d);
        let b = match act {
            ModAct::Pull => Button::new("side-pull")
                .primary()
                .icon(IconName::ArrowDown)
                .label("Update pack"),
            ModAct::Push => Button::new("side-push")
                .when(!newer, |b| b.primary())
                .when(newer, |b| b.outline())
                .icon(IconName::Upload)
                .label(match d.status {
                    DiffStatus::ClientNewer => "Update on server",
                    DiffStatus::ServerNewer => "Downgrade on server",
                    _ => "Copy to server",
                }),
            ModAct::RemoveFromServer => Button::new("side-remove")
                .danger()
                .outline()
                .icon(IconName::Trash)
                .label("Remove from server"),
        };
        // Its button says how it goes, as the Mods and Sync tabs' do.
        let b = match c.busy {
            Some(now) if now == act => widgets::busy_button(
                b.outline().icon(IconName::Hourglass).label(match act {
                    ModAct::Pull => "Updating pack",
                    ModAct::Push => match d.status {
                        DiffStatus::ClientNewer => "Updating",
                        DiffStatus::ServerNewer => "Downgrading",
                        _ => "Copying",
                    },
                    ModAct::RemoveFromServer => "Removing",
                }),
                None,
                cx,
            ),
            Some(_) => b.disabled(true),
            None => b,
        };
        actions = actions.child(b.small().on_click(move |_, window, cx| {
            view.update(cx, |this, cx| this.server_act(act, d.clone(), window, cx))
        }));
    }
    if rigsync::blacklist_key(&d).is_some() {
        let (view, on, entry) = (c.view.clone(), c.blacklisted, d.clone());
        actions = actions.child(
            Button::new("side-never")
                .small()
                // The way back is a real button on a listed mod, not a ghost.
                .when(on, |b| b.outline())
                .when(!on, |b| b.ghost())
                .icon(if on { IconName::Eye } else { IconName::EyeOff })
                .label(if on { "Allow syncing" } else { "Never sync" })
                .tooltip(if on {
                    "Take this mod off the Never sync list, so it syncs again"
                } else {
                    "Leave this mod out of syncing with this server, and out of the counts. The server's copy stays as it is."
                })
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.toggle_blacklist(&entry, cx))
                }),
        );
    }
    let wont = d.client.as_ref().is_some_and(|m| m.wont_sync.is_some());
    if (wont || c.anyway) && c.project_id != 0 {
        let (view, pid, on) = (c.view.clone(), c.project_id, c.anyway);
        actions = actions.child(
            Button::new("side-anyway")
                .small()
                .ghost()
                .label(if on { "Stop syncing anyway" } else { "Sync anyway" })
                .tooltip("Sync this mod even though it is marked client-side")
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.toggle_anyway(pid, cx))
                }),
        );
    }
    let view = c.view.clone();
    actions = actions.child(
        Button::new("side-open-sync")
            .small()
            .ghost()
            .icon(IconName::ArrowLeftRight)
            .label("Server sync")
            .tooltip("Compare the whole instance with the server")
            .on_click(move |_, _, cx| view.update(cx, |this, cx| this.open_rig_sync(cx))),
    );
    // A push by hand is the player's own word, so it runs even for a listed
    // mod. It doesn't take the mod off the list: say so, so a mod that stays
    // missing from the counts isn't a surprise.
    card.child(actions)
        .when(c.blacklisted && !rigsync::mod_acts(&d).is_empty(), |c2| {
            c2.child(note(
                "Copy, Update and Remove here work just this once. The mod stays on the Never sync list.".into(),
            ))
        })
        .into_any_element()
}

impl AddonsView {
    /// The card for one of the table's mods.
    pub(crate) fn side_card(&self, a: &hopper::instances::Addon, cx: &Context<Self>) -> SideCard {
        let store = self.store.read(cx);
        let settings = store.settings();
        let entry = self
            .marks
            .as_ref()
            .and_then(|(_, _, m)| m.get(&a.file_name.to_lowercase()))
            .cloned();
        SideCard {
            view: cx.entity(),
            name: a.name.clone(),
            side: hopper::modsides::side_of(a),
            project_id: a.project_id,
            from_pack: a.from_pack,
            server: self.paired.as_ref().map(|(_, name)| name.clone()),
            compared: settings.mods_server_column,
            blacklisted: entry.as_ref().is_some_and(|e| match &self.paired {
                Some((root, _)) => rigsync::is_hidden(e, &settings.never_for(root)),
                None => rigsync::is_hidden(e, &settings.sync_blacklist),
            }),
            everywhere: entry.as_ref().is_some_and(|e| rigsync::is_hidden(e, &settings.sync_blacklist)),
            anyway: a.project_id != 0 && settings.sync_anyway.contains(&a.project_id),
            busy: self.server_busy,
            entry,
        }
    }

    /// A card in a dialog, for scripted screenshots (`--dialog side`): the
    /// first mod the server lacks or has another build of.
    pub(crate) fn preview_side_card(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inst) = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)).cloned() else {
            return;
        };
        let marks = self.marks.as_ref().map(|(_, _, m)| m);
        let pick = inst
            .addons
            .iter()
            .filter(|a| a.class_id == hopper::cf::CLASS_MODS)
            .find(|a| {
                marks
                    .and_then(|m| m.get(&a.file_name.to_lowercase()))
                    .is_some_and(|e| e.status == DiffStatus::ClientNewer)
            })
            .or_else(|| inst.addons.first());
        let Some(a) = pick else { return };
        let card = self.side_card(a, cx);
        window.open_dialog(cx, move |d, window, cx| d.child(body(&card, window, cx)));
    }

    /// Turns the Server column on, which compares with the paired server.
    pub(crate) fn show_server_column(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |s, cx| s.update_settings(|st| st.mods_server_column = true, cx));
        self.marks = None;
        self.want_marks(cx);
        cx.notify();
    }

    /// Runs one server action for a mod, then compares again.
    pub(crate) fn server_act(
        &mut self,
        act: ModAct,
        d: DiffEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else { return };
        let store = self.store.read(cx);
        let (Some(server), Some(inst)) =
            (store.server_of(&root).cloned(), store.instance(&root).cloned())
        else {
            return;
        };
        let ops = rigsync::mod_ops(act, &d, &inst, &server);
        if ops.is_empty() || self.server_busy.is_some() {
            return;
        }
        self.server_busy = Some(act);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (results, carry) = cx
                .background_spawn(async move { rigsync::run_report(ops, &server.root, &inst.root) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.server_busy = None;
                let n = match rigsync::summary(&results) {
                    Ok(done) => match carry.note() {
                        Some(note) => Notification::warning(format!("{done}
{note}")),
                        None => Notification::success(done),
                    },
                    Err(failed) => Notification::error(failed.join("\n")),
                };
                window.push_notification(n, cx);
                this.marks = None;
                this.want_marks(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Puts the mod on the server's Never sync list, or takes it off (every
    /// entry that hides it, not only the one a new entry would use).
    pub(crate) fn toggle_blacklist(&mut self, d: &DiffEntry, cx: &mut Context<Self>) {
        let Some((server, _)) = self.paired.clone() else { return };
        self.store.update(cx, |s, cx| {
            s.update_settings(
                |st| {
                    let hit = rigsync::hidden_keys(d, &st.never_for(&server));
                    if hit.is_empty() {
                        st.add_never(Some(&server), rigsync::blacklist_key(d));
                    } else {
                        st.allow_never(&server, &hit);
                    }
                },
                cx,
            )
        });
        cx.notify();
    }

    pub(crate) fn toggle_anyway(&mut self, project: u64, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.update_settings(
                |st| {
                    if !st.sync_anyway.remove(&project) {
                        st.sync_anyway.insert(project);
                    }
                },
                cx,
            )
        });
        // Syncing anyway changes the comparison.
        self.marks = None;
        self.want_marks(cx);
        cx.notify();
    }

    pub(crate) fn open_rig_sync(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if let Some(s) = self.store.read(cx).server_of(&root) {
            cx.emit(AddonsEvent::Compare(s.root.clone()));
        }
    }
}
