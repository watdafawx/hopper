//! A tracked file's row, with its chips, markers and buttons.

use super::{AddonsView, AddonsEvent, ROW_H, ROW_GROUP};
use crate::drag_pick::{self, Sweep};
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use crate::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::install::Update;
use hopper::instances::Addon;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use super::columns::col_trash_s;
// (`kept` here is "Only on this PC".)
use super::model::kept as kept_disk;
use super::row_menu::SrcMenu;
use super::updates::{pill_now, pill_words};
use super::columns::{Col, col_action, col_author, col_check, col_date, col_env, in_col_order};

/// Where a click on a row's problem goes. `Ok`: the page's dock and the
/// notice in it; `Err`: a chip to open.
type ProblemTarget = Result<(String, &'static str), String>;

fn old_copies(n: usize) -> String {
    if n == 1 { "Old copy".to_string() } else { format!("{n} old copies") }
}

/// Whether the update has "breaks" or "needs" chips, and so Lock beside them.
fn breaking_line(breaks: &[(String, String)], needs: Option<&str>) -> bool {
    !breaks.is_empty() || needs.is_some()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Lock {
    Full,
    Icon,
    Gone,
}

/// How a row's tag line fits its room ([`fit_line`]).
#[derive(Clone, Copy, Debug, PartialEq)]
struct LineFit {
    /// The tags' share, in rem: past it they fold into "+n".
    tags: f32,
    /// The installed version, before the offered one.
    old: bool,
    /// "Needs X", "breaks X", "Old copy" as their icons.
    marks_short: bool,
    lock: Lock,
}

/// The version chip's widest, in rem.
const VERSION_MAX: f32 = 22.0;

/// Fits a row's tag line into `room` rem (beside an open panel it is about a
/// third of the wide one). The tags fold first; then Lock's words, the
/// installed version, and the words of what's wrong with the mod give way,
/// each only when it has to. What stays is whole: a squeezed version chip
/// read "… → …", and "Needs X" ran off the end.
/// `version`: the installed (with an update) and the shown version's chips;
/// `lock`: Lock's chip and whether it may go (the locked tag may not);
/// `marks`: the other chips' widths.
fn fit_line(room: f32, version: (Option<f32>, f32), lock: Option<(f32, bool)>, marks: &[f32]) -> LineFit {
    const GAP: f32 = 0.5;
    const ICON: f32 = 1.75;
    // "+n"; and enough for "New" and a side before Lock's words matter more.
    const PLUS: f32 = 1.75;
    const TAGS: f32 = 10.0;
    let rest = |old: bool, short: bool, l: Lock| -> f32 {
        // An update's chip has an arrow too, and one chip's padding less.
        let v = match version {
            // Two long ones would both end in "…": the offered one alone.
            (Some(o), new) if old && o + new + 0.5 > VERSION_MAX => f32::INFINITY,
            (Some(o), new) if old => o + new + 0.5,
            (Some(_), new) => new + 1.75,
            (None, v) => v,
        };
        let lock_w = match (lock, l) {
            (None, _) | (_, Lock::Gone) => 0.,
            (Some((w, _)), Lock::Full) => GAP + w,
            (Some(_), Lock::Icon) => GAP + ICON,
        };
        GAP + v + lock_w + marks.iter().map(|w| GAP + if short { ICON } else { *w }).sum::<f32>()
    };
    let may_go = lock.is_some_and(|(_, may)| may);
    let steps = [
        (TAGS, true, false, Lock::Full),
        (PLUS, true, false, Lock::Icon),
        (PLUS, false, false, Lock::Icon),
        (PLUS, false, false, Lock::Gone),
        (PLUS, true, true, Lock::Icon),
        (PLUS, false, true, Lock::Icon),
        (PLUS, false, true, Lock::Gone),
    ];
    let mut last = (false, true, if may_go { Lock::Gone } else { Lock::Icon });
    for (tags, old, short, l) in steps {
        // Without Lock's words to drop, the tags fold all the way first.
        let tags = if lock.is_none() { PLUS } else { tags };
        if (l == Lock::Gone && !may_go) || rest(old, short, l) + tags > room {
            continue;
        }
        last = (old, short, l);
        break;
    }
    let (old, marks_short, lock) = last;
    LineFit { tags: (room - rest(old, marks_short, lock)).max(PLUS), old, marks_short, lock }
}

impl AddonsView {
    pub(super) fn addon_row(
        &self,
        a: &Addon,
        update: Option<&Update>,
        flags: Flags,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stop = self.row_problem(&a.file_name, cx);
        let copies = self.table.extra.get(&a.file_name).map_or(0, Vec::len);
        // Packs in one list: the grip in the row's padding (their place is a
        // chip by the name). Resource packs in game order: grip, place, ↑↓.
        let grip = self.where_mode().then(|| self.where_grip(&a.file_name, &a.name, cx));
        let order_cell = (!self.where_mode() && self.order_mode()).then(|| self.order_cell(&a.file_name, &a.name, flags.rank, cx));
        let order_menu = if self.where_mode() { self.where_order_menu(&a.file_name, cx) } else { None };
        // Packs: copies, the modpack's own, its worlds.
        let where_chips = if self.where_mode() { self.where_chips(&a.file_name, cx) } else { Vec::new() };
        let pill = self.where_mode().then(|| self.where_pill(&a.file_name, cx));
        let shader_on = self.class == cf::CLASS_SHADERS && self.is_active_shader(&a.file_name);
        // Iris and Oculus run one pack: a choice, not switches.
        let shader_radio = (self.class == cf::CLASS_SHADERS).then(|| {
            let id = ElementId::Name(format!("use:{}", a.file_name).into());
            self.shader_radio(id, Some(a.file_name.clone()), shader_on, cx)
        });
        let store = self.store.read(cx);
        let theme = cx.theme();
        // A global folder's pack, or one the instance doesn't track.
        let global = self.copy_elsewhere(a);
        // `Some(true)` downloading now, `Some(false)` queued. The instance's
        // update job: a copy elsewhere of the same project isn't in it.
        let updating = self.root.as_ref().filter(|_| !global).and_then(|r| store.update_state(r, a.project_id));
        // Its new file is with the download window (the author allows
        // downloads from CurseForge's website only).
        let from_web = a.project_id != 0
            && self.root.as_ref().is_some_and(|r| store.pending(r).iter().any(|p| p.project_id == a.project_id));
        // A Paxi pack no site knows shows its own pack.png.
        let icon = store.image(&a.icon).map(Path::to_path_buf).or_else(|| {
            (global && !a.icon.starts_with("http") && kept_disk(&self.table.icon_files, &a.icon, || Path::new(&a.icon).is_file()))
                .then(|| PathBuf::from(&a.icon))
        });
        let file = a.file_name.clone();
        // The row whose project page is open beside the table is marked like a
        // picked one, found by project so a re-sort keeps it on the right row.
        let peeked = a.shown_project() != 0 && self.peek.read(cx).selected_id() == Some(a.shown_project());
        let picked = self.selected.contains(&file);
        // Resource packs of the instance: on is "used in game".
        let on = self.row_on(a);
        let dim = !on;
        let id = |p: &str| ElementId::Name(format!("{p}:{file}").into());
        let (f_sel, f_on, f_rm, f_menu) = (file.clone(), file.clone(), file.clone(), file.clone());
        let also = self.table.also.get(&a.file_name.trim_end_matches(".disabled").to_lowercase()).cloned();

        // The Server column: this mod's state on the paired server.
        let mark = self
            .marks
            .as_ref()
            .and_then(|(_, _, m)| m.get(&a.file_name.to_lowercase()))
            .map(|e| {
                use hopper::model::DiffStatus::*;
                // A mod on the Never sync list says so, not a state syncing ignores.
                let st = self.store.read(cx).settings();
                if self.paired.as_ref().is_some_and(|(root, _)| hopper::rigsync::is_hidden(e, &st.never_for(root))) {
                    return (theme.muted_foreground, SharedString::from("Server: on your Never sync list, left out of syncing"));
                }
                let (color, text) = match (e.status, &e.skip_reason) {
                    _ if hopper::rigsync::is_off_here(e) => (theme.warning, "Turned off here, still on".to_string()),
                    (Same, _) => (theme.success, "On the server".to_string()),
                    (ClientNewer, _) => (theme.info, "The server has an older version".to_string()),
                    (ServerNewer, _) => (theme.warning, "The server has a newer version".to_string()),
                    (OnlyClient, Some(r)) => (theme.muted_foreground, format!("Kept off the server: {r}")),
                    (OnlyClient, None) => (theme.primary, "Not on the server yet".to_string()),
                    _ => (theme.muted_foreground, String::new()),
                };
                (color, SharedString::from(format!("Server: {text}")))
            });
        let resolved = hopper::modsides::side_of(a);
        let side = crate::side_card::side_of(resolved.as_ref());
        let side_known = side.is_some();
        let side = side.map_or(crate::side_card::SIDE_UNKNOWN.0, |s| s.0);
        // The Side cell, in its column or (narrow) by the name.
        let side_el = (self.cols.side || self.cols.side_inline).then(|| {
            let card = self.side_card(a, cx);
            let theme = cx.theme();
            crate::side_card::wrap(
                id("side-card"),
                h_flex()
                    .id(id("side"))
                    .flex_none()
                    .gap_1()
                    .px_1()
                    .py_0p5()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .hover(|s| widgets::row_hover(s, cx))
                    .child(
                        // A fixed slot, so the server dot lines up on every row.
                        div()
                            .size_4()
                            .flex_none()
                            .text_color(if side_known { theme.muted_foreground } else { theme.muted_foreground.opacity(0.75) })
                            .child(Icon::new(side).small()),
                    )
                    .when_some(mark, |c, (color, _)| {
                        c.child(div().size_2().rounded_full().bg(color))
                    }),
                card,
            )
        });
        let (side_inline, side_col) = if self.cols.side_inline { (side_el, None) } else { (None, side_el) };
        // The Author column gone: the name's tooltip says it.
        let by = (!self.cols.author && !a.author.is_empty()).then(|| format!("by {}", a.author));

        // The offered file locked out (the user keeps this version), and
        // the mods the update would stop loading.
        let vlocked = update.is_some_and(|u| a.locks_out(&u.file.file_name));
        let breaks: Vec<(String, String)> = match (&self.root, update) {
            (Some(r), Some(_)) => store.update_breaks(r, a.project_id).to_vec(),
            _ => Vec::new(),
        };
        // Reverted because its newer versions need a newer mod: what they need.
        let needs: Option<String> = match (&self.root, update) {
            (Some(r), Some(u)) => store.update_needs(r, a.project_id, &u.file.file_name).map(str::to_string),
            _ => None,
        };
        // What the tag line has room for: the name column less its right
        // padding. Every chip on it is counted, so none is cut off.
        let versions = update.map(|u| u.versions());
        let marks: Vec<f32> = [
            needs.as_ref().filter(|_| !vlocked).map(|n| widgets::chip_w(&format!("needs {n}")) + 1.0),
            breaks.first().filter(|_| !vlocked).map(|(n, _)| {
                let more = if breaks.len() > 1 { " +9" } else { "" };
                widgets::chip_w(&format!("breaks {n}{more}")) + 2.35
            }),
            stop.as_ref().map(|(p, _)| widgets::chip_w(&p.label())),
            (copies > 0).then(|| widgets::chip_w(&old_copies(copies))),
        ]
        .into_iter()
        .flatten()
        .collect();
        let fit = fit_line(
            self.name_w - 1.0,
            match &versions {
                Some((old, new)) => (Some(widgets::chip_w(old)), widgets::chip_w(new)),
                None => (None, widgets::chip_w(&hopper::scan::short_version(&a.file_name))),
            },
            versions.as_ref().filter(|_| vlocked || breaking_line(&breaks, needs.as_deref())).map(|(_, new)| {
                (widgets::chip_w(&if vlocked { format!("{new} locked") } else { format!("Lock {new}") }) + 1.0, !vlocked)
            }),
            &marks,
        );
        let problem = stop.map(|s| self.problem_marker(&a.file_name, s, fit.marks_short, cx));
        let old_copy = self.old_copy_chip(a, fit.marks_short, cx);
        // "breaks" / "needs" / Lock chips share the tag line: categories
        // fold into "+n" to give them room.
        let lock_line = update.is_some() && (vlocked || !breaks.is_empty() || needs.is_some());
        // A group pack kept both ways: who changed this mod last.
        let changed_by = self.root.as_ref().and_then(|r| store.group_mark(r, a));
        // The lock icon says who locked it, when a group member did.
        let lock_tip: SharedString = match self.root.as_ref().and_then(|r| store.group_lock_mark(r, a)) {
            Some(who) => format!("{who}. Updates ignored. Right-click to allow them.").into(),
            None => "Updates ignored. Right-click to allow them.".into(),
        };
        // Kept only on this PC; and in a pack friends keep the same, the
        // row menu offers to keep it (or sync it again).
        let kept = !global && self.root.as_ref().and_then(|r| store.instance(r)).is_some_and(|i| hopper::onlyhere::is_kept(i, a));
        let keep_menu = (!global && (kept || self.root.as_ref().is_some_and(|r| store.synced_with(r).is_some()))).then_some(kept);
        let tags = widgets::mod_tags(
            widgets::ModTags {
                key: &file,
                // Shaders say "Active" instead.
                in_use: flags.in_use && self.class != cf::CLASS_SHADERS,
                // One marker: "Your mod" says it's new to the pack already.
                new: flags.new && !flags.added,
                added: flags.added,
                yours: match self.class {
                    cf::CLASS_RESOURCE_PACKS | cf::CLASS_DATAPACKS => "Your pack",
                    cf::CLASS_SHADERS => "Your shader",
                    _ => "Your mod",
                },
                checking: a.checking,
                changed_by: changed_by.as_deref(),
                only_here: kept,
                env: resolved.as_ref().map_or("", |s| s.side.as_str()),
                env_from: resolved.as_ref().map(|s| s.from),
                // Narrow, the categories give the version chip room.
                categories: if self.compact { &[] } else { store.categories(a) },
                modrinth: hopper::instances::modrinth_tag(self.root.as_ref().and_then(|r| store.instance(r)).and_then(|i| i.pack.as_ref()), &a.mr_project, a.from_pack),
                // Packs say which site named them; mods keep the quiet default.
                curseforge: a.is_pack_class() && a.on_curseforge(),
                crashed: self.crashed.get(&a.file_name.trim_end_matches(".disabled").to_lowercase()).map(String::as_str),
                // One category fewer next to who changed it.
                max_categories: if lock_line { Some(0) } else { (changed_by.is_some() || kept).then_some(1) },
                source: a.source.as_ref().map(|s| s.kind.label()),
                source_changed: update.is_some_and(|u| u.file.source.as_ref().is_some_and(|s| s.changed)),
                room: Some(fit.tags),
            },
            cx,
        );
        let name_line = h_flex()
            .gap_1p5()
            .child({
                // A pack's own override jar has no project but shows as the
                // pack's entry for the mod: same icon, same peek.
                let pid = a.shown_project();
                let tip: Option<SharedString> = match (by, pid != 0) {
                    (Some(by), true) => Some(format!("{by}
Details").into()),
                    (Some(by), false) => Some(by.into()),
                    (None, true) => Some("Details".into()),
                    (None, false) => None,
                };
                div()
                    .id(id("name"))
                    .min_w_0()
                    .text_sm()
                    .font_medium()
                    .truncate()
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                    })
                    .when(pid != 0, |d| {
                        d.clickable_roomy(cx)
                            .hover(|s| s.text_color(crate::theme::ink(theme.primary)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_peek(pid, cx);
                            }))
                    })
                    .child(a.name.clone())
            })
            .children(side_inline)
            .when(shader_on, |r| r.child(widgets::chip(theme.success).child("Active")))
            .children(where_chips)
            // Added though its own metadata says it may not run here.
            .when(!a.doubt.is_empty(), |r| {
                let why: SharedString = a.doubt.clone().into();
                let chip = widgets::chip(theme.warning);
                r.child(
                    div()
                        .id(id("doubt"))
                        .flex_none()
                        .child(if fit.marks_short { chip.child(Icon::new(IconName::TriangleAlert).xsmall()) } else { chip.child("May not work") })
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(why.clone()).build(w, cx)),
                )
            })
            .when_some(also, |r, also| {
                r.child(
                    div()
                        .id(id("also"))
                        .flex_none()
                        .child(widgets::chip(theme.primary).child(format!("Also in: {also}")))
                        .tooltip(|w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("The same file is in these places too").build(w, cx)
                        }),
                )
            })
            .when(a.locked, |r| {
                r.child(
                    div()
                        .id(id("locked"))
                        .text_color(theme.muted_foreground)
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(lock_tip.clone()).build(w, cx))
                        .child(Icon::new(IconName::Lock).xsmall()),
                )
            });

        // An unknown jar: a quiet way to follow its source. A source that
        // came with a pack or sync: a way to turn its updates on (on a
        // Hopper Server, whether the panel trusts it).
        let src_prompt: Option<(SharedString, Option<hopper::sources::ModSource>)> =
            if self.class != cf::CLASS_MODS || global || !store.settings().allow_sources {
                None
            } else if hopper::packjar::is_unknown(self.root.as_ref().and_then(|r| store.instance(r)).and_then(|i| i.pack.as_ref()), a) {
                Some(("Add a source to get updates".into(), None))
            } else {
                a.source
                    .as_ref()
                    .filter(|s| self.root.as_deref().is_some_and(|r| !crate::source_dialog::trusted(r, &a.file_name, s)))
                    .map(|s| (format!("Turn on updates from {}", s.publisher).into(), Some(s.clone())))
            };
        let name_line = name_line.when_some(src_prompt, |r, (label, src)| {
            let (f, n) = (a.file_name.clone(), a.name.clone());
            r.child(
                Button::new(id("src-prompt"))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Link)
                    .label(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let Some(root) = this.root.clone() else { return };
                        let store = this.store.clone();
                        match &src {
                            Some(s) => crate::source_dialog::confirm_trust(store, root, f.clone(), s.clone(), window, cx),
                            None => crate::source_dialog::open_follow(store, root, f.clone(), n.clone(), String::new(), window, cx),
                        }
                    })),
            )
        });
        // Updated: this row's own file changed, not another copy's.
        let done = self.just_updated(a, !global);
        let breaking = (!breaks.is_empty() || needs.is_some()) && !vlocked;
        // A newer file of a mod the pack ships (a Hopper Server's): its own
        // Update only, after a confirm.
        let pack_only = update.is_some() && !self.table.updates.contains(a) && self.table.pack_ups.contains(a);
        // "Update for me only": a plain update of a mod in a pack kept the
        // same as friends, one not already kept here (that stays here as it
        // is). Locked, breaking, held and website-only ones keep their own
        // steps and don't offer it.
        let for_me_update = update
            .filter(|_| {
                keep_menu == Some(false)
                    && !vlocked
                    && !breaking
                    && !pack_only
                    && updating.is_none()
                    && !from_web
                    && !done
                    && [cf::CLASS_MODS, cf::CLASS_RESOURCE_PACKS, cf::CLASS_SHADERS].contains(&self.class)
            })
            .cloned();
        // A drag across switches or Update buttons: what letting go does.
        let sweep = self.pick.sweeping();
        let swept = self.swept.contains(&file);
        let swept_update = swept && sweep == Some(Sweep::Action);
        let swept_switch = swept && sweep == Some(Sweep::Switch);
        // Hover-only controls stay shown on a picked row, the key cursor's
        // row and the row whose menu is open.
        let shown = picked
            || (self.keys && self.cursor.and_then(|c| self.row_file(c)).as_deref() == Some(file.as_str()))
            || self.menu_for.as_deref() == Some(file.as_str());
        let progress = self
            .root
            .as_ref()
            .filter(|_| updating == Some(true))
            .and_then(|r| store.update_progress(r, a.project_id));
        // The new file comes through the download window: its step on the
        // button, which shows the window (or retries once it failed).
        let fetch = self.root.as_ref().and_then(|r| store.fetch_view(Some(r), a.project_id)).filter(|_| from_web);
        let progress = progress.or_else(|| fetch.as_ref().filter(|v| v.running()).and_then(|v| v.progress));
        // Its download runs: the layer over the page follows it (the fill
        // and "Updating 42%"), so the table isn't drawn again for each step.
        let live = self.root.clone().filter(|_| progress.is_some_and(|p| p < 1.0)).map(|root| {
            let (store, pid) = (self.store.clone(), a.project_id);
            Rc::new(move |cx: &App| pill_now(store.read(cx), &root, pid, from_web)) as Rc<dyn Fn(&App) -> (Option<f32>, String)>
        });
        let compact = self.compact;
        let pill_w = rems(if compact { widgets::SPLIT_W_COMPACT } else { widgets::SPLIT_W });
        // The author archived the installed file (the CurseForge app warns
        // about these too): a warning beside Update, or a chip with no update.
        let archived = self.table.archived.contains(&a.project_id) && !done;
        // A newer beta of a mod that takes releases only: flagged here, not
        // counted as an update. Clicking shows its notes, with the button
        // that installs it. Nothing while an update waits: the row stays
        // quiet, and a beta still newer shows once it's in.
        let beta = (!done && update.is_none() && fetch.is_none())
            .then(|| self.root.as_ref().and_then(|r| store.beta(r, a.project_id, &a.file_name)).map(|u| u.file.clone()))
            .flatten();
        let beta_flag = beta.map(|f| {
            let (pid, view) = (a.project_id, cx.entity());
            let tip: SharedString = format!("A beta is out: {}\nClick to see what changed.", f.file_name).into();
            let color = cx.theme().magenta;
            Button::new(id("beta"))
                .small()
                .ghost()
                .icon(Icon::new(IconName::FlaskConical).text_color(color))
                .when(!compact, |b| b.min_w(pill_w).child(div().text_color(color).child("Beta available")))
                .tooltip(tip)
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    view.update(cx, |this, cx| this.versions_at(pid, None, Some(f.clone()), window, cx))
                })
        });
        let has_beta = beta_flag.is_some();
        let action = col_action(compact).when(done, |c| {
            // Updated: a quiet green mark where the button was, until the
            // row goes.
            c.child(widgets::done_mark(id("updated"), "Updated", false, cx))
        }).when(archived, |c| {
            let color = cx.theme().warning;
            let (tip, tint) = if update.is_some() {
                ("The author archived this version. Update to get the newer one.", false)
            } else {
                ("The author archived this version. No newer version on CurseForge.", true)
            };
            c.child(
                div()
                    .id(id("archived"))
                    .flex_none()
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
                    .child(if tint {
                        widgets::chip(color).child("Archived").into_any_element()
                    } else {
                        Icon::new(IconName::TriangleAlert).small().text_color(color).into_any_element()
                    }),
            )
        }).when_some(update.cloned().filter(|_| !done), |c, u| {
            let tip = if pack_only {
                format!("{}  →  {}\nThe pack ships this mod: updating it here makes the server differ from players' copies.", u.from, u.file.file_name)
            } else {
                format!("{}  →  {}", u.from, u.file.file_name)
            };
            let (pid, file) = (u.project_id, u.file.clone());
            let view = cx.entity();
            let f_sweep = a.file_name.clone();
            let (for_me_click, for_me_btn, for_me_ctx, view_ctx) = (for_me_update.clone(), for_me_update.clone(), for_me_update.clone(), view.clone());
            let can_run = updating.is_none() && !from_web;
            // Its new file waits for the website but no window is on it (Hopper
            // restarted, or the player picked it by hand): a click starts one.
            let web_url = self
                .root
                .as_ref()
                .filter(|_| from_web && fetch.is_none())
                .and_then(|r| store.pending(r).iter().find(|p| p.project_id == a.project_id && !p.url.is_empty()))
                .map(|p| p.url.clone());
            let (fetch, fetch_tip) = (fetch.clone(), fetch.as_ref().map(|v| {
                if v.running() {
                    format!("{}. Click to show the download window", v.detail())
                } else {
                    format!("{}. Click to open the download window again", v.detail())
                }
            }));
            // Drag-updates pass over a locked or breaking update, and over
            // the pack's own mods (each asks first).
            let sweepable = can_run && !vlocked && breaks.is_empty() && !pack_only;
            let lead = {
                // Pressed and dragged across rows: their Update buttons too.
                let lead = drag_pick::handle(div().id(id("update-sweep")).flex_1().flex(), cx, move |this, _, cx| {
                    if sweepable {
                        this.sweep_down(&f_sweep, Sweep::Action, true, cx)
                    }
                })
                .child(widgets::split_lead(
                        Button::new(id("update"))
                            .flex_1()
                            .small()
                            .map(|b| {
                                if swept_update {
                                    b.primary()
                                } else if breaking {
                                    b.with_variant(ButtonVariant::Warning).outline()
                                } else {
                                    b.outline()
                                }
                            })
                            .when(vlocked, |b| b.opacity(0.6))
                            // No spinner: it would draw the whole page again each frame.
                            .icon(if updating == Some(true) {
                                IconName::Hourglass
                            } else if let Some(v) = &fetch {
                                if v.running() { IconName::Hourglass } else { IconName::RefreshCw }
                            } else if vlocked {
                                IconName::Lock
                            } else if breaking {
                                IconName::TriangleAlert
                            } else {
                                IconName::Download
                            })
                            // Narrow, the icon alone (the tooltip says the rest).
                            .when(!compact, |b| match live.clone() {
                                Some(now) => b.child(crate::logos::live_text(&self.logos, "Updating 100%", move |cx| now(cx).1.into())),
                                None => b.label(pill_words(updating, progress, fetch.as_ref(), from_web)),
                            })
                            .tooltip({
                              let base = if let Some(t) = fetch_tip {
                                t
                            } else if from_web && updating.is_none() {
                                "The author only allows downloads from CurseForge's website. Click to get it through Hopper's download window; a file you download yourself is picked up from Downloads too".to_string()
                            } else if vlocked {
                                let (old, new) = u.versions();
                                format!("{new} is locked: you keep {old}.\nShift+click to update anyway, or click the lock tag to unlock.")
                            } else if let Some(n) = needs.as_ref().filter(|_| breaking && breaks.is_empty()) {
                                format!("{tip}\nIt needs {n}: Hopper went back to this version for that.")
                            } else if breaking {
                                format!(
                                    "{tip}\nThis stops {} loading: {}",
                                    breaks.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "),
                                    breaks.iter().map(|(n, r)| format!("{n} needs {r}")).collect::<Vec<_>>().join("; ")
                                )
                            } else if dim {
                                // Updating keeps it off (see install::apply_updates).
                                format!("{tip}
It stays disabled after updating: turn it on in the On column.")
                            } else {
                                tip
                            };
                              // Where Update can be kept off friends: the way
                              // there, as in the browser's Install.
                              if for_me_btn.is_some() {
                                  widgets::for_me_tip(Some(&base), "Update")
                              } else {
                                  base.into()
                              }
                            })
                            .disabled(!can_run && fetch.is_none() && web_url.is_none())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if drag_pick::click_swallowed(this) {
                                    return;
                                }
                                if let Some(v) = &fetch {
                                    crate::fetch_progress::click(&this.store, v, cx);
                                    return;
                                }
                                if let (Some(u), Some(r)) = (&web_url, this.root.clone()) {
                                    this.store.read(cx).fetch_pages(&r, vec![u.clone()], None);
                                    return;
                                }
                                // A locked version installs only with Shift.
                                if vlocked && !window.modifiers().shift {
                                    window.push_notification(
                                        Notification::info("This version is locked: Shift+click Update to install it anyway."),
                                        cx,
                                    );
                                    return;
                                }
                                // One the pack ships: asked first, then on its own.
                                if pack_only {
                                    this.confirm_pack_update(u.clone(), window, cx);
                                    return;
                                }
                                this.settle.clicked();
                                // Shift: kept off friends, where that's offered.
                                let only_here = for_me_click.is_some() && window.modifiers().shift;
                                this.run_updates_as(vec![u.clone()], only_here, window, cx);
                            })),
                ));
                // Right-click: the same two choices, as in the browser's Install.
                match for_me_ctx {
                    Some(u) => {
                        let (view, u2) = (view_ctx.clone(), u.clone());
                        lead.context_menu(move |menu, _, _| {
                            let (v1, v2, u1, u2) = (view.clone(), view.clone(), u.clone(), u2.clone());
                            menu.item(PopupMenuItem::new("Update").icon(IconName::Download).on_click(move |_, window, cx| {
                                v1.update(cx, |this, cx| {
                                    this.settle.clicked();
                                    this.run_updates_as(vec![u1.clone()], false, window, cx);
                                })
                            }))
                            .item(PopupMenuItem::new("Update for me only").icon(IconName::Monitor).on_click(move |_, window, cx| {
                                v2.update(cx, |this, cx| {
                                    this.settle.clicked();
                                    this.run_updates_as(vec![u2.clone()], true, window, cx);
                                })
                            }))
                        })
                        .into_any_element()
                    }
                    None => lead.into_any_element(),
                }
            };
            let split = widgets::split(
                lead,
                id("changes"),
                widgets::Tint::Outline,
                gpui_kit::component::Size::Small,
                "What changed",
                move |_, window, cx| view.update(cx, |this, cx| this.versions(pid, Some(file.clone()), window, cx)),
                cx,
            );
            // The download fills the button from the left.
            match live.clone() {
                Some(now) => c.child(crate::logos::progress_fill(&self.logos, split.min_w(pill_w), move |cx| now(cx).0, cx)),
                None => c.child(widgets::progress_fill(split.min_w(pill_w), progress, cx)),
            }
        })
        // Its new file comes through the download window (the update itself
        // finished): the window's step in the pill's place.
        .when_some(fetch.clone().filter(|_| update.is_none() && !done), |c, v| {
            let store = self.store.clone();
            let b = Button::new(id("fetch")).small().outline().min_w(pill_w);
            let v2 = v.clone();
            c.child(crate::fetch_progress::button(b, &v, cx).on_click(move |_, _, cx| {
                cx.stop_propagation();
                crate::fetch_progress::click(&store, &v2, cx)
            }))
        })
        // Nothing to update: the changelog alone, in the pill's place, only
        // on the hovered or selected row so the column stays quiet.
        .when(update.is_none() && !done && a.project_id != 0 && fetch.is_none() && !has_beta, |c| {
            let (pid, view) = (a.project_id, cx.entity());
            c.child(
                div()
                    .when(!shown, |d| d.invisible().group_hover(ROW_GROUP, |s| s.visible()))
                    .child(widgets::split_alone(
                        id("changes"),
                        compact,
                        gpui_kit::component::Size::Small,
                        "Versions and changelogs",
                        move |_, window, cx| view.update(cx, |this, cx| this.versions(pid, None, window, cx)),
                        cx,
                    )),
            )
        });

        // Beside an "Archived" chip when there is one.
        let action = action.when_some(beta_flag, |c, b| c.flex().items_center().gap_1().child(b));

        let view = cx.entity();
        // Copy to / Move to: the other places packs of this kind can be.
        let places = self.other_places();
        // A mod of the instance: its config can be reset.
        let reset_cfg = (!global && self.class == cf::CLASS_MODS)
            .then(|| self.root.clone())
            .flatten()
            .map(|r| {
                // A group pack kept both ways: its settings can be shared.
                let st = self.store.read(cx);
                let share = (st.settings_sharing() && !self.remote).then(|| st.group_of(&r)).flatten().map(|g| (st.settings_shared_jar(&r, &a.file_name), g));
                (self.store.clone(), r, a.project_id, a.file_name.clone(), share)
            });
        let (pid_menu, update_file) = (a.project_id, update.map(|u| u.file.clone()));
        // "Open in Browse" also goes to the pack's mod a row only shows as.
        let (browse, page, locked, mr, has_project) = (
            a.shown_project(),
            a.page.clone(),
            a.locked,
            !a.mr_project.is_empty(),
            a.project_id != 0,
        );
        // Following a source (or able to): only mods of the instance itself.
        let src_menu = (!global && self.class == cf::CLASS_MODS).then(|| SrcMenu {
            name: a.name.clone(),
            source: a.source.as_ref().map(|s| (s.kind.label(), s.page())),
        });
        let menu_fn = Self::row_menu(
            view,
            f_menu,
            places,
            page,
            update_file,
            reset_cfg,
            (pid_menu, browse, locked, mr, has_project, global, on, !global && !self.remote && self.class != cf::CLASS_DATAPACKS),
            update.map(|u| (u.versions(), u.file.file_name.clone(), vlocked)),
            src_menu,
            keep_menu,
            // Only a plain update: locked, breaking, held or website-only
            // ones need the column's tooltip and its extra steps.
            update
                .filter(|_| !self.cols.action && !vlocked && !breaking && updating.is_none() && !from_web && !done)
                .cloned(),
            for_me_update.clone().filter(|_| keep_menu == Some(false)),
        );
        // A pack in a ranked group: Move up / Move down after the rest.
        let menu_fn: Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu> = match order_menu {
            Some(extra) => Rc::new(move |m, w, cx| extra(menu_fn(m, w, cx))),
            None => menu_fn,
        };
        h_flex()
            .id(id("row"))
            .group(ROW_GROUP)
            .h(rems(ROW_H))
            .w_full()
            .pl_3()
            .pr_2()
            .map(|r| if self.cols.slim { r.gap_1p5() } else { r.gap_3() })
            .relative()
            .rounded(theme.radius_lg)
            // A clear border so a selection's edge doesn't shift the row.
            .border_1()
            .border_color(theme.transparent)
            .when(picked || peeked, |r| widgets::row_selected(r, cx))
            // A quiet wash, no outline.
            .when(!(picked || peeked), |r| r.hover(|s| widgets::row_hover(s, cx)))
            // Additions on top of the pack get a stripe on the leading edge.
            .when(flags.added, |r| {
                r.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_2()
                        .bottom_2()
                        .w_0p5()
                        .rounded_full()
                        .bg(theme.warning),
                )
            })
            .children(grip)
            .child(
                drag_pick::handle(
                    col_check().id(id("pick")).h_full().flex().items_center().cursor_pointer(),
                    cx,
                    move |this, e, cx| this.pick_down(&f_sel, e.modifiers.shift, cx),
                )
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(Checkbox::new(id("sel")).checked(picked)),
            )
            .children(order_cell)
            .when(!self.cols.slim, |r| r.child({
                let pid = a.shown_project();
                div()
                    .id(id("thumb"))
                    // Dimmed logos stay still: the layer paints at full strength.
                    .when(dim, |d| d.opacity(0.45))
                    .when(pid != 0, |d| {
                        d.clickable_roomy(cx).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_peek(pid, cx);
                        }))
                    })
                    .child(crate::logos::thumb(&self.logos, (!dim).then_some(a.icon.as_str()), icon.as_deref(), rems(2.5), cx))
            }))
            .child(
                self.name_cell()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    // A row that is off fades, but its text stays at 4.5:1:
                    // the name a little, the file name and chips less (they
                    // are already muted, and fading both dropped them to 3:1).
                    .child(name_line.when(dim, |d| d.opacity(0.65)))
                    .child(h_flex().gap_2().min_w_0().overflow_hidden().when(dim, |d| d.opacity(0.95)).child(tags).child({
                        // File name and version chip. Click either to pick
                        // another version.
                        let (pid, upd) = (a.project_id, update.map(|u| u.file.clone()));
                        let primary = if breaking {
                            theme.warning
                        } else if vlocked {
                            theme.muted_foreground
                        } else {
                            theme.primary
                        };
                        // It narrows with a squeezed name cell (beside a
                        // mod's page) instead of being cut at its edge.
                        let chip = h_flex()
                            .flex_shrink(1.)
                            .max_w(rems(VERSION_MAX))
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1()
                            .px_1p5()
                            .map(widgets::chip_lift)
                            .rounded(crate::theme::radius_sm())
                            .text_xs();
                        let chip = match update.map(|u| u.versions()) {
                            // The update inline: installed → offered.
                            Some((old, new)) => Some(
                                chip.bg(primary.opacity(widgets::alpha::TINT))
                                    .group_hover("file", move |s| s.bg(primary.opacity(widgets::alpha::TINT * 2.)))
                                    // Short of room, the offered one alone
                                    // (the tooltip says both).
                                    .when(fit.old, |c| {
                                        c.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(crate::theme::chip_ink(theme.muted_foreground))
                                                .child(old),
                                        )
                                    })
                                    .child(
                                        Icon::new(IconName::ArrowRight)
                                            .xsmall()
                                            .flex_none()
                                            .text_color(primary),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(crate::theme::chip_ink(primary))
                                            .child(new),
                                    ),
                            ),
                            None => {
                                let mut v = if global {
                                    hopper::instance_ops::pack_version_label(&a.file_name)
                                } else {
                                    hopper::scan::short_version(&a.file_name)
                                };
                                // A name that doesn't say ("foxstweaks-1.18.0+neoforge-1.21.1"
                                // reads as two Minecraft versions): the jar's, else the release's.
                                if v.is_empty() && !global && let Some(inst) = &self.table.inst {
                                    v = kept_disk(&self.table.versions, &a.file_name, || hopper::sources::looks::version_for(inst, &a.file_name));
                                }
                                (!v.is_empty()).then(|| {
                                    chip.bg(theme.muted)
                                        .text_color(crate::theme::chip_ink(theme.muted_foreground))
                                        .group_hover("file", move |s| {
                                            s.bg(primary.opacity(widgets::alpha::TINT)).text_color(crate::theme::chip_ink(primary))
                                        })
                                        .child(div().min_w_0().truncate().child(v))
                                })
                            }
                        };
                        // The chip says the version: the file name moves to
                        // the tooltip rather than repeat it.
                        let has_chip = chip.is_some();
                        let tip: SharedString = if let Some((old, new)) = versions.as_ref().filter(|_| !fit.old) {
                            format!("{}\n{old} → {new}\nChange version", a.file_name).into()
                        } else if has_chip {
                            format!("{}
Change version", a.file_name).into()
                        } else {
                            "Change version".into()
                        };
                        // What answers hover and click is the chip itself:
                        // its bounds are what it draws, while the row around
                        // it can be squeezed narrower than the chip (then only
                        // the chip's start answered). Without a chip, the
                        // file name.
                        let target: Stateful<Div> = match chip {
                            Some(c) => c.id(id("file")),
                            None => div().id(id("file")).min_w_0().child(
                                widgets::caption(a.file_name.clone(), cx)
                                    .text_xs()
                                    .min_w_0()
                                    .group_hover("file", move |s| s.text_color(crate::theme::ink(primary))),
                            ),
                        };
                        target.when(pid != 0, |d| {
                            d.clickable(cx)
                                .group("file")
                                .child(
                                    div()
                                        .flex_none()
                                        .invisible()
                                        .group_hover("file", |s| s.visible())
                                        .text_color(primary)
                                        .child(Icon::new(IconName::ChevronDown).xsmall()),
                                )
                                .tooltip(move |w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.versions(pid, upd.clone(), window, cx)
                                }))
                        })
                    }).children(self.lock_tags(a, update, &breaks, needs.as_deref(), vlocked, fit, cx))
                    .children(problem)
                    .children(old_copy)),
            )
            .when(self.show_action(), |r| r.child(action))
            .children(self.spacer())
            .children(in_col_order(&self.col_order, {
            let mut cells: Vec<(Col, AnyElement)> = Vec::new();
            if self.cols.author {
                // A mod from GitHub or a link: who made it, and the repo
                // (or host) it comes from on hover.
                let from: Option<SharedString> = a
                    .source
                    .as_ref()
                    .filter(|s| !s.publisher.is_empty())
                    .map(|s| format!("From {}: {}", s.kind.label(), s.publisher).into());
                let author = if a.author.is_empty() {
                    a.source.as_ref().map(|s| s.publisher.clone()).unwrap_or_default()
                } else {
                    a.author.clone()
                };
                // Its author's other projects, when the mod is a project on
                // CurseForge or Modrinth (a jar from nowhere, or from GitHub
                // or a link, has no author page to list).
                let by_pid = (!a.author.is_empty() && a.project_id != 0 && !hopper::sources::is_src(a.project_id)).then_some(a.project_id);
                let accent = theme.primary;
                let author_text = div()
                    .id(id("author-link"))
                    .min_w_0()
                    .max_w_full()
                    .truncate()
                    .when_some(by_pid, |d, pid| {
                        d.clickable_roomy(cx)
                            .hover(move |s| s.text_color(crate::theme::ink(accent)).underline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // Not a click on the row under it.
                                cx.stop_propagation();
                                this.open_author(pid, cx);
                            }))
                    })
                    .child(author);
                cells.push((Col::Author,
                    col_author()
                        .id(id("author"))
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(h_flex().child(author_text))
                        .when_some(from, |d, from| {
                            d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(from.clone()).build(w, cx))
                        })
                        .into_any_element(),
                ));
            }
            if let Some(el) = side_col {
                cells.push((Col::Side, col_env().child(el).into_any_element()));
            }
            cells.push((Col::On, self.col_on().child(if let Some(radio) = shader_radio {
                radio
            } else if let Some(pill) = pill {
                pill
            } else {
                let order = self.order_mode();
                let f_sweep = f_on.clone();
                // Pressed and dragged across rows: their switches too, all
                // switched (and checked for what they need) on letting go.
                drag_pick::handle(div().id(id("on-sweep")), cx, move |this, _, cx| {
                    this.sweep_down(&f_sweep, Sweep::Switch, !on, cx)
                })
                .child(
                    Switch::new(id("on"))
                        .small()
                        // While dragging: the state letting go will set.
                        .checked(on != swept_switch)
                        .tooltip(match (order, on) {
                            (true, true) => "Stop using it in game",
                            (true, false) => "Use it in game (adds it at the top)",
                            (false, true) => "Turn off",
                            (false, false) => "Turn on",
                        })
                        .on_change(cx.listener(move |this, v: &bool, w, cx| {
                            if drag_pick::click_swallowed(this) {
                                return;
                            }
                            this.toggle(vec![f_on.clone()], *v, w, cx)
                        })),
                )
                .into_any_element()
            }).into_any_element()));
            if self.cols.date {
                let exact = hopper::time::date_of(&a.date_added);
                cells.push((Col::Added, col_date()
                    .id(id("added"))
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .when(!exact.is_empty(), |d| {
                        d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(exact.clone()).build(w, cx))
                    })
                    .child(hopper::time::relative(&a.date_added))
                    .into_any_element()));
            }
            cells
            }))
            .child(
                col_trash_s(self.cols.rm, self.cols.slim)
                    .children(self.config_button(a, shown, cx))
                    .child(
                        // The right-click menu, for those who don't right-click.
                        div()
                            .when(!shown, |d| d.invisible().group_hover(ROW_GROUP, |s| s.visible()))
                            .child({
                                let (m, v, f) = (menu_fn.clone(), cx.entity(), file.clone());
                                Button::new(id("more"))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Ellipsis)
                                    .tooltip("More")
                                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, w, cx| m(menu, w, cx))
                                    .on_open_change(move |open, _, cx| {
                                        let f = f.clone();
                                        v.update(cx, |this, cx| {
                                            if *open {
                                                this.menu_for = Some(f);
                                            } else if this.menu_for.as_ref() == Some(&f) {
                                                this.menu_for = None;
                                            }
                                            cx.notify();
                                        })
                                    })
                            }),
                    )
                    .when(self.cols.rm, |c| {
                        c.child(
                            Button::new(id("rm"))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Trash)
                                .tooltip("Remove (undo from History)")
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.remove_picked(vec![f_rm.clone()], w, cx)
                                })),
                        )
                    }),
            )
            .map(|r| if self.where_mode() { self.where_drop(r, &file, cx) } else { self.order_drop(r, &file, flags.rank, cx) })
            .context_menu(move |menu, w, cx| menu_fn(menu, w, cx))
            .into_any_element()
    }

    /// What stops play about this mod, or differs from the paired server, and
    /// what a click on its marker shows ([`ProblemTarget`]).
    pub(super) fn row_problem(&self, file_name: &str, cx: &App) -> Option<(hopper::syncchip::RowProblem, ProblemTarget)> {
        use hopper::syncchip::RowProblem;
        let root = self.root.as_ref()?;
        let bare = file_name.trim_end_matches(".disabled");
        Some(match self.row_stop(file_name) {
            // The page's own notice, in the dock as the instance page or the server page keys it.
            Some(p) => {
                let page = if self.store.read(cx).instance(root).is_some() { "instance" } else { "server" };
                let notice = if matches!(p, RowProblem::Needs(_)) { "missing" } else { "blockers" };
                (p, Ok((format!("{page}:{}", root.display()), notice)))
            }
            None => {
                let (shown, _) = self.paired.as_ref()?;
                let lacks = self
                    .store
                    .read(cx)
                    .pre_join_with(root, shown)
                    .filter(|p| p.add.iter().any(|d| d.client.as_ref().is_some_and(|c| c.file_name.eq_ignore_ascii_case(bare))))
                    .map(|p| p.server.clone());
                (RowProblem::NotOnServer(lacks?), Err("server".to_string()))
            }
        })
    }

    /// [`Self::row_problem`] as a marker beside the mod's name: "Needs X",
    /// "Stops loading", "Not on <server>"; its icon alone when `short`.
    /// A click shows what lists it: the notice's strip in the page's dock
    /// (flashed, its details open), or the server chip's popover.
    pub(super) fn problem_marker(&self, file_name: &str, (problem, target): (hopper::syncchip::RowProblem, ProblemTarget), short: bool, cx: &Context<Self>) -> AnyElement {
        use hopper::groupstatus::Tone;
        use hopper::syncchip::RowProblem;
        let theme = cx.theme();
        let color = match problem.tone() {
            Tone::Bad => theme.danger,
            _ => theme.warning,
        };
        let label = problem.label();
        let tip = match &problem {
            RowProblem::NotOnServer(server) => format!("This mod is in the pack but not on {server}. Click to see what to do."),
            _ => format!("{label}. Click to see what to do."),
        };
        div()
            .id(SharedString::from(format!("row-problem:{file_name}")))
            .flex_none()
            .clickable(cx)
            .rounded(px(crate::theme::RADIUS))
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
            .on_click(cx.listener(move |_, _, window, cx| {
                cx.stop_propagation();
                match &target {
                    Ok((dock, notice)) => crate::notice_slot::flash(dock, Some(notice), true, cx),
                    Err(chip_id) => crate::sync_chip::request_open(chip_id),
                }
                window.refresh();
            }))
            .child(if short { widgets::chip(color).child(Icon::new(IconName::CircleAlert).xsmall()) } else { widgets::chip(color).child(label) })
            .into_any_element()
    }

    /// "Old copy": the mod is in twice, an older file kept turned off beside
    /// this one. Clicking it offers to remove the extra file.
    fn old_copy_chip(&self, a: &Addon, short: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let extra = self.table.extra.get(&a.file_name)?.clone();
        let n = extra.len();
        let tip = format!(
            "Also here, turned off: {}. It's an older copy of this mod, so the list showed the mod twice. Click to remove {}.",
            extra.join(", "),
            if n == 1 { "it" } else { "them" }
        );
        let warn = cx.theme().warning;
        Some(
            div()
                .id(SharedString::from(format!("old-copy:{}", a.file_name)))
                .flex_none()
                .clickable(cx)
                .rounded(px(crate::theme::RADIUS))
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.remove_picked(extra.clone(), window, cx);
                }))
                .child(if short { widgets::chip(warn).child(Icon::new(IconName::Copy).xsmall()) } else { widgets::chip(warn).child(old_copies(n)) })
                .into_any_element(),
        )
    }

    /// Beside the version chip: what the update breaks (each mod with its
    /// icon, opening its page) and Lock, or the locked tag (a click unlocks).
    fn lock_tags(
        &self,
        a: &Addon,
        update: Option<&Update>,
        breaks: &[(String, String)],
        needs: Option<&str>,
        vlocked: bool,
        fit: LineFit,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(u) = update else { return Vec::new() };
        let theme = cx.theme().clone();
        let (_, new) = u.versions();
        let file = a.file_name.clone();
        let key = |p: &str| ElementId::Name(format!("{p}:{}", a.file_name).into());
        let mut out = Vec::new();
        if vlocked {
            let (f, tip) = (file.clone(), SharedString::from(format!("{new} is locked: you keep this version. Click to unlock.")));
            out.push(
                div()
                    .id(key("vlocked"))
                    .flex_none()
                    .clickable(cx)
                    .child(
                        widgets::chip(theme.muted_foreground)
                            .child(h_flex().gap_1().child(Icon::new(IconName::Lock).xsmall()).when(fit.lock == Lock::Full, |r| r.child(format!("{new} locked")))),
                    )
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.lock_version(f.clone(), None, window, cx)
                    }))
                    .into_any_element(),
            );
            return out;
        }
        if breaks.is_empty() && needs.is_none() {
            return out;
        }
        if let Some(n) = needs {
            let tip = SharedString::from(format!("{new} needs {n}. Hopper went back to this version for that."));
            let warn = theme.warning;
            out.push(
                h_flex()
                    .id(key("needs"))
                    .flex_none()
                    .gap_1()
                    .px_1p5()
                    .map(widgets::chip_lift)
                    .rounded(crate::theme::radius_sm())
                    .text_xs()
                    .bg(warn.opacity(widgets::alpha::TINT))
                    .text_color(crate::theme::chip_ink(warn))
                    .child(Icon::new(IconName::TriangleAlert).xsmall())
                    .when(!fit.marks_short, |r| r.child(format!("needs {n}")))
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                    .into_any_element(),
            );
        }
        if !breaks.is_empty() {
            let inst = self.table.inst.clone();
            // "breaks X": the first mod with its icon (its page on click), and
            // how many more in the tooltip.
            let (first, range) = (breaks[0].0.clone(), breaks[0].1.clone());
            let found = inst.as_ref().and_then(|i| i.addons.iter().find(|x| x.name == first)).map(|x| (x.shown_project(), x.icon.clone()));
            let icon = found.as_ref().and_then(|(_, i)| self.store.read(cx).image(i)).map(std::path::Path::to_path_buf);
            let tip: SharedString = breaks
                .iter()
                .map(|(n, r)| format!("{n} needs {r}"))
                .collect::<Vec<_>>()
                .join("\n")
                .into();
            let more = breaks.len() - 1;
            let pid = found.map_or(0, |(p, _)| p);
            let warn = theme.warning;
            out.push(
                h_flex()
                    .id(key("breaks"))
                    .flex_none()
                    .gap_1()
                    .px_1p5()
                    .map(widgets::chip_lift)
                    .rounded(crate::theme::radius_sm())
                    .text_xs()
                    .bg(warn.opacity(widgets::alpha::TINT))
                    .text_color(crate::theme::chip_ink(warn))
                    .child(Icon::new(IconName::TriangleAlert).xsmall())
                    .when(!fit.marks_short, |r| {
                        r.child("breaks")
                            .child(widgets::thumb(icon.as_deref(), rems(0.85), cx))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(first.clone()))
                            .when(more > 0, |r| r.child(format!("+{more}")))
                    })
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(format!("{tip}\n(needs {range} now)")).build(w, cx))
                    .when(pid != 0, |d| {
                        d.clickable(cx).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_peek(pid, cx)
                        }))
                    })
                    .into_any_element(),
            );
        }
        // The row's ⋯ menu has it too.
        if fit.lock == Lock::Gone {
            return out;
        }
        let lock_file = u.file.file_name.clone();
        let lock_tip = SharedString::from(format!("Lock {new}: the update stays listed, but only installs with Shift+click"));
        out.push(
            div()
                .id(key("lock-this"))
                .flex_none()
                .clickable(cx)
                .child(
                    widgets::chip(theme.muted_foreground)
                        .child(h_flex().gap_1().child(Icon::new(IconName::Lock).xsmall()).when(fit.lock == Lock::Full, |r| r.child(format!("Lock {new}")))),
                )
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(lock_tip.clone()).build(w, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.lock_version(file.clone(), Some(lock_file.clone()), window, cx)
                }))
                .into_any_element(),
        );
        out
    }

    /// A mod's config button: orange when you changed its config (always
    /// shown), grey on hover when it has config files, none without.
    fn config_button(&self, a: &Addon, shown: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let idx = self.cfg_index.as_ref()?;
        let key = a.file_name.trim_end_matches(".disabled");
        let files = idx.mod_files(key);
        if files.is_empty() {
            return None;
        }
        let changed = idx.mod_changed(key);
        let open = self.config_open.as_deref() == Some(key);
        let theme = cx.theme();
        let (accent, root, file, pid) = (theme.primary, self.root.clone()?, key.to_string(), a.project_id);
        let n = files.len();
        let tip = match (changed, n) {
            (0, 1) => "Config (1 file)".to_string(),
            (0, n) => format!("Config ({n} files)"),
            (c, _) => format!("Config: {c} setting{} not at default", if c == 1 { "" } else { "s" }),
        };
        let id = ElementId::Name(format!("cfg:{}", a.file_name).into());
        Some(
            div()
                .when(!shown && changed == 0 && !open, |d| d.invisible().group_hover(ROW_GROUP, |s| s.visible()))
                .child(
                    Button::new(id)
                        .xsmall()
                        .map(|b| if open { b.outline() } else { b.ghost() })
                        .icon(Icon::new(IconName::SlidersHorizontal).when(changed > 0 || open, |i| i.text_color(accent)))
                        .tooltip(tip)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            // The side panel reads files here; a Hopper
                            // Server's open in the config dialog, through its panel.
                            if this.remote {
                                crate::config_editor::open_for_mod(this.store.clone(), root.clone(), pid, file.clone(), window, cx);
                            } else {
                                cx.emit(AddonsEvent::Config { root: root.clone(), file: file.clone() })
                            }
                        })),
                )
                .into_any_element(),
        )
    }
}

/// Badges for a row.
#[derive(Clone, Copy)]
pub(super) struct Flags {
    /// Added by the user on top of the instance's modpack.
    pub(super) added: bool,
    /// Switched on in game (resource pack or shader).
    pub(super) in_use: bool,
    /// Added in the last three days.
    pub(super) new: bool,
    /// A resource pack in use: its place in game order.
    pub(super) rank: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::{Lock, fit_line};

    #[test]
    fn the_tag_line_gives_way_in_order_and_never_past_its_room() {
        // Chips as `chip_w` has them: "21.1.1 → 21.1.11", "Needs Bookshelf +1".
        let (old, new, needs) = (3.58, 4.01, 8.74);
        // Wide: everything, and the tags get the rest.
        let f = fit_line(39., (Some(old), new), None, &[needs]);
        assert!(f.old && !f.marks_short && f.tags > 20.);
        // Beside a panel: the installed version goes before what's wrong does.
        let f = fit_line(18., (Some(old), new), None, &[needs]);
        assert!(!f.old && !f.marks_short);
        // Narrower: "Needs" as its icon, so both versions fit again.
        let f = fit_line(13., (Some(old), new), None, &[needs]);
        assert!(f.old && f.marks_short);
        let f = fit_line(10.5, (Some(old), new), None, &[needs]);
        assert!(!f.old && f.marks_short);
        // Lock's words go first, then Lock itself; a locked version's tag stays.
        assert_eq!(fit_line(39., (Some(old), new), Some((8., true)), &[needs]).lock, Lock::Full);
        assert_eq!(fit_line(24., (Some(old), new), Some((8., true)), &[needs]).lock, Lock::Icon);
        assert_eq!(fit_line(10.5, (Some(old), new), Some((8., true)), &[needs]).lock, Lock::Gone);
        assert_eq!(fit_line(5., (Some(old), new), Some((8., false)), &[]).lock, Lock::Icon);
        // Two versions too long for the chip: never both cut, however wide.
        assert!(!fit_line(60., (Some(12.), 12.), None, &[]).old);
        // No update: only the tags and the marks.
        let f = fit_line(12., (None, 3.58), None, &[needs]);
        assert!(f.marks_short && f.tags > 5.);
    }
}
