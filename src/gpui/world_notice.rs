//! The notice about world damage after a power cut (`hopper::worldcheck`),
//! the same for an instance and a server, as Hopper Server's web UI words it.

use crate::notice_slot::{Notice, Tier};
use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;
use gpui_kit::assets::IconName;
use hopper::worldcheck::{Choice, Status};
use std::rc::Rc;

/// Does what was picked; `true`: start the game or server after it.
pub type Pick = Rc<dyn Fn(Choice, bool, &mut Window, &mut App)>;

/// `stopped`: nothing is running, so the files can change. `may`: this
/// person may act on it (a panel's viewers may not).
pub fn notice(status: &Status, stopped: bool, may: bool, pick: Pick, cx: &App) -> Option<Notice> {
    let places = |n: usize| if n == 1 { "1 damaged place".to_string() } else { format!("{n} damaged places") };
    let when = |secs: Option<u64>| secs.map(|s| hopper::snapshots::when_label(s as i64)).unwrap_or_default();
    let broken = !status.damaged.is_empty();
    if !broken && status.fixed.is_empty() {
        return None;
    }
    let button = |id: &'static str, label: String, choice: Choice, start: bool| {
        let pick = pick.clone();
        Button::new(id).small().label(label).disabled(!stopped).on_click(move |_, window, cx| pick(choice, start, window, cx))
    };
    let n = if broken {
        let mut n = Notice::new("world-damaged", Tier::Stop, "The power cut damaged this world").icon(IconName::TriangleAlert).subject(format!("{} can't be read", places(status.damaged.len())));
        if may && status.backup_at.is_some() {
            let label = if status.damaged.len() == 1 { "Fix this place".into() } else { format!("Fix these {} places", status.damaged.len()) };
            let fix = button("world-fix", label, Choice::Fix, false);
            n = n.primary(move |fit| crate::notice_slot::main_button(fix, fit));
        }
        if may {
            n = n.action(button("world-anyway", "Start anyway".into(), Choice::StartAnyway, true).outline());
        }
        n
    } else {
        let mut n = Notice::new("world-fixed", Tier::Info, format!("Fixed {} after the power cut", places(status.fixed.len())))
            .icon(IconName::Check)
            .subject(format!("From the backup of {}", when(status.fixed_from)));
        if may && status.can_undo {
            n = n.action(button("world-undo", "Undo".into(), Choice::Undo, false).outline());
        }
        if may {
            let pick = pick.clone();
            n = n.dismiss(move |window, cx| pick(Choice::Dismiss, false, window, cx));
        }
        n
    };
    let about = if !broken {
        "The damaged files are kept in .hopper-backups/before-restore.".to_string()
    } else if status.backup_at.is_some() {
        format!("Starting now would replace these places with new terrain. The fix puts back only these places, from the backup of {}.", when(status.backup_at))
    } else {
        "No backup from before the power cut has these places. Starting replaces them with new terrain.".to_string()
    };
    let list = if broken { &status.damaged } else { &status.fixed };
    let auto = pick.clone();
    let details = div()
        .flex()
        .flex_col()
        .gap_1p5()
        .text_sm()
        .children(list.iter().map(|p| div().child(SharedString::from(p.clone()))))
        .child(div().text_color(cx.theme().muted_foreground).child(about))
        .child(
            Switch::new("world-auto")
                .checked(status.auto)
                .disabled(!may)
                .label("Fix damage by itself after a power cut")
                .on_click(move |on: &bool, window, cx| auto(Choice::Auto { on: *on }, false, window, cx)),
        );
    Some(n.details(details))
}
