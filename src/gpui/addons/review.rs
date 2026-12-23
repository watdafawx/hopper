//! The review before Update all.

use super::AddonsView;
use crate::drag_pick;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::install::{Risk, Update, load_problems};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

impl AddonsView {
    /// Update all, reviewed first: the updates grouped by how big a jump
    /// they are, each one skippable.
    pub(super) fn review_updates(&mut self, all: Vec<Update>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inst) = self.table.inst.clone() else { return };
        let store = self.store.read(cx);
        let mut skip = HashSet::new();
        let mut held = HashSet::new();
        // Copies of one pack (the instance's and Paxi's) are one row: its
        // tick updates each copy in its own folder.
        let mut grouped: Vec<(Update, Vec<Update>)> = Vec::new();
        for u in all {
            match grouped.iter_mut().find(|(f, _)| f.project_id != 0 && f.project_id == u.project_id) {
                Some((_, more)) => more.push(u),
                None => grouped.push((u, Vec::new())),
            }
        }
        let updating: HashSet<String> = grouped
            .iter()
            .filter_map(|(u, _)| inst.addons.iter().find(|a| a.project_id == u.project_id))
            .map(|a| a.name.to_lowercase())
            .collect();
        let mut rows: Vec<ReviewRow> = grouped
            .into_iter()
            .map(|(u, more)| {
                let a = inst.addons.iter().find(|a| a.project_id == u.project_id);
                let risk = Risk::of(&u);
                // A test version in place of a release is left out at first.
                if risk == Risk::Pre && a.is_none_or(|a| a.release_type <= 1) {
                    skip.insert(u.project_id);
                }
                let (mut issues, missing) = load_problems(&inst, &u.file);
                // One that would stop another mod loading is held too.
                // Not when that mod is updating too: the downloaded jars
                // settle it, and whatever can't load stays behind.
                for (n, r) in store.update_breaks(&inst.root, u.project_id).iter().filter(|(n, _)| !updating.contains(&n.to_lowercase())) {
                    issues.push(format!("stops {n} loading (it needs {r})"));
                }
                if let Some(n) = store.update_needs(&inst.root, u.project_id, &u.file.file_name) {
                    issues.push(format!("needs {n}"));
                }
                // A version the user locked out is left out.
                if a.is_some_and(|a| !a.locked_version.is_empty() && a.locked_version == u.file.file_name) {
                    skip.insert(u.project_id);
                }
                // So is one whose new file would stop the game loading.
                if (!issues.is_empty() || !missing.is_empty()) && skip.insert(u.project_id) {
                    held.insert(u.project_id);
                }
                let (from, to) = u.versions();
                let name = a.map_or(u.name.clone(), |a| a.name.clone());
                ReviewRow {
                    icon: a.and_then(|a| store.image(&a.icon)).map(Path::to_path_buf),
                    name: if more.is_empty() { name } else { format!("{name} ({} copies)", more.len() + 1) },
                    from,
                    to,
                    risk,
                    issues,
                    missing: missing.into_iter().map(|id| (id, None)).collect(),
                    update: u,
                    more,
                }
            })
            .collect();
        rows.sort_by_key(|r| r.name.to_lowercase());
        // Every file that changes, like Update all's count.
        let total: usize = rows.iter().map(|r| 1 + r.more.len()).sum();
        // Required mods the instance lacks are known only by id: their
        // names come from the sites, and one installed from the other site
        // (another id) turns out fine.
        let lookup: Vec<u64> = {
            let mut ids: Vec<u64> = rows.iter().flat_map(|r| r.missing.iter().map(|(id, _)| *id)).collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        let review = cx.new(|_| UpdateReview::new(rows, skip, held));
        if !lookup.is_empty() {
            let (inst, review) = ((*inst).clone(), review.clone());
            window
                .spawn(cx, async move |cx| {
                    let found = cx
                        .background_spawn(async move {
                            lookup
                                .into_iter()
                                .map(|id| match hopper::source::get_mod(id) {
                                    Ok(m) if hopper::browse::installed_addon(&inst, &m).is_some_and(|a| a.enabled) => {
                                        (id, None)
                                    }
                                    Ok(m) => (id, Some(m.name)),
                                    // Unknown: the warning stays, unnamed.
                                    Err(_) => (id, Some(String::new())),
                                })
                                .collect::<Vec<_>>()
                        })
                        .await;
                    cx.update(|window, cx| {
                        review.update(cx, |r, cx| {
                            r.resolve(&found);
                            cx.notify();
                        });
                        // The footer's count is the dialog's.
                        window.refresh();
                    })
                    .ok();
                })
                .detach();
        }
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            let n = review.read(cx).chosen().len();
            let (view, review) = (view.clone(), review.clone());
            let rem = window.rem_size();
            dialog
                .title(if total == 1 { "Review 1 update".to_string() } else { format!("Review {total} updates") })
                .w(rems(40.).to_pixels(rem))
                // Under the title bar like every dialog (see versions.rs).
                .margin_top(rems(crate::widgets::DIALOG_TOP).to_pixels(rem))
                .child(review.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("review-cancel").ghost().label("Cancel")))
                        .child(DialogAction::new().child(
                            Button::new("review-go")
                                .primary()
                                .icon(IconName::Download)
                                .label(format!("Update {n}"))
                                .disabled(n == 0),
                        )),
                )
                .on_ok(move |_, window, cx| {
                    let chosen = review.read(cx).chosen();
                    if chosen.is_empty() {
                        return false;
                    }
                    view.update(cx, |v, cx| v.start_bulk(chosen, window, cx));
                    true
                })
        });
    }

    /// Runs reviewed updates; once they end, says how it went and offers
    /// Undo (the old files are in `.hopper-backups`).
    fn start_bulk(&mut self, updates: Vec<Update>, window: &mut Window, cx: &mut Context<Self>) {
        self.run_updates_toasted(updates, window, cx);
    }
}

/// How Risk shows in the review (the kind itself is hopper::install::Risk).
trait RiskUi {
    fn tag(self, cx: &App) -> gpui_kit::component::tag::Tag;
}

impl RiskUi for Risk {
    /// A tinted chip, like every chip.
    fn tag(self, cx: &App) -> gpui_kit::component::tag::Tag {
        let theme = cx.theme();
        match self {
            Risk::Patch => widgets::chip(theme.success).child(self.name()),
            Risk::Major => widgets::chip(theme.warning).child(self.name()),
            Risk::Pre => widgets::chip(theme.danger).child(self.name()),
        }
    }
}

/// One update in the review.
struct ReviewRow {
    update: Update,
    /// The same update for other copies of the pack (Paxi's, a world's),
    /// each replacing its own file.
    more: Vec<Update>,
    risk: Risk,
    name: String,
    icon: Option<PathBuf>,
    from: String,
    to: String,
    /// What would stop the game loading, by name (see [`load_problems`]).
    issues: Vec<String>,
    /// Required projects the instance lacks: id and, once looked up, the
    /// name (empty when the lookup failed).
    missing: Vec<(u64, Option<String>)>,
}

impl ReviewRow {
    /// One line on what would stop the game loading, if anything.
    fn problem(&self) -> Option<String> {
        let mut parts = self.issues.clone();
        for (_, name) in &self.missing {
            parts.push(match name.as_deref() {
                Some(n) if !n.is_empty() => format!("needs {n}, which isn't installed"),
                _ => "needs a mod that isn't installed".to_string(),
            });
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// The review before Update all: every pending update, grouped, with a box
/// to skip each one or a whole group.
struct UpdateReview {
    rows: Vec<ReviewRow>,
    /// Skipped, by project.
    skip: HashSet<u64>,
    /// Skipped only for a problem, and not touched since: ticked again if
    /// the problem turns out not to be one.
    held: HashSet<u64>,
    /// Ticks dragged down the list.
    paint: drag_pick::Paint,
    /// The list builds only the lines in view: Update all on a big pack
    /// reviews hundreds of mods, and drawing every one took frames.
    list: ListState,
    lines: Vec<ReviewLine>,
}

/// A line of the review: a group's heading or a mod in it.
#[derive(Clone, Copy)]
enum ReviewLine {
    Head(Risk),
    Row(usize),
}

impl UpdateReview {
    fn new(rows: Vec<ReviewRow>, skip: HashSet<u64>, held: HashSet<u64>) -> Self {
        // The groups in order, each heading over its mods.
        let lines: Vec<ReviewLine> = [Risk::Patch, Risk::Major, Risk::Pre]
            .into_iter()
            .flat_map(|g| {
                let ix: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].risk == g).collect();
                (!ix.is_empty()).then(|| std::iter::once(ReviewLine::Head(g)).chain(ix.into_iter().map(ReviewLine::Row))).into_iter().flatten()
            })
            .collect();
        let list = ListState::new(lines.len(), ListAlignment::Top, px(400.));
        Self { rows, skip, held, paint: Default::default(), list, lines }
    }

    /// Names the required projects looked up; `None` is one that's
    /// installed after all (from the other site).
    fn resolve(&mut self, found: &[(u64, Option<String>)]) {
        for r in &mut self.rows {
            r.missing.retain_mut(|(id, name)| match found.iter().find(|(f, _)| f == id) {
                Some((_, None)) => false,
                Some((_, Some(n))) => {
                    *name = Some(n.clone());
                    true
                }
                None => true,
            });
            let pid = r.update.project_id;
            if r.issues.is_empty() && r.missing.is_empty() && self.held.remove(&pid) {
                self.skip.remove(&pid);
            }
        }
        // A row whose problem went is a line shorter.
        self.list.reset(self.lines.len());
    }

    fn chosen(&self) -> Vec<Update> {
        self.rows
            .iter()
            .filter(|r| !self.skip.contains(&r.update.project_id))
            .flat_map(|r| std::iter::once(&r.update).chain(&r.more).cloned())
            .collect()
    }

    fn set_group(&mut self, risk: Risk, on: bool) {
        for r in self.rows.iter().filter(|r| r.risk == risk) {
            self.held.remove(&r.update.project_id);
            if on {
                self.skip.remove(&r.update.project_id);
            } else {
                self.skip.insert(r.update.project_id);
            }
        }
    }
}

impl Render for UpdateReview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rem = window.rem_size();
        let row_h = rems(2.);
        let groups: Vec<(Risk, Vec<&ReviewRow>)> = [Risk::Patch, Risk::Major, Risk::Pre]
            .into_iter()
            .map(|g| (g, self.rows.iter().filter(|r| r.risk == g).collect::<Vec<_>>()))
            .filter(|(_, rows)| !rows.is_empty())
            .collect();
        // Rows whose new file would stop the game loading.
        let n_bad = self.rows.iter().filter(|r| r.problem().is_some()).count();
        // As tall as the list, up to the window less the dialog's top
        // offset, title and footer (the same math as every dialog, see
        // versions.rs); then the list scrolls.
        let want = row_h.to_pixels(rem) * self.rows.len() as f32
            + rem * (4. + 3. * groups.len() as f32 + n_bad as f32 + if n_bad > 0 { 1.5 } else { 0. });
        let room = (window.viewport_size().height - rem * crate::widgets::DIALOG_CHROME_FOOTER).max(rem * 12.);
        let summary = h_flex().gap_2().flex_wrap().children(groups.iter().map(|(g, rows)| {
            let picked = rows.iter().filter(|r| !self.skip.contains(&r.update.project_id)).count();
            h_flex()
                .gap_1()
                .child(g.tag(cx))
                .child(widgets::caption(format!("{picked} of {}", rows.len()), cx).text_xs())
        }));
        let bad_note = (n_bad > 0).then(|| {
            h_flex()
                .gap_1p5()
                .text_sm()
                .text_color(theme.danger)
                .child(Icon::new(IconName::TriangleAlert).small().flex_none())
                .child(
                    div().min_w_0().child("Some updates conflict with installed mods. Any that still can't load after downloading stay as they are."),
                )
        });
        v_flex()
            .h(want.min(room))
            .gap_3()
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().text_color(cx.theme().muted_foreground).child(
                        "You can undo it from History when it's done.",
                    ))
                    .child(summary)
                    .children(bad_note),
            )
            .child(
                div().flex_1().min_h_0().child(list(self.list.clone(), {
                    let view = cx.entity().downgrade();
                    move |ix, _, cx| view.update(cx, |this, cx| this.line(ix, cx)).unwrap_or_else(|_| div().into_any_element())
                })
                .size_full())
                .vertical_scrollbar(&self.list),
            )
    }
}

impl UpdateReview {
    fn line(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.lines.get(ix) {
            // Groups after the first keep the gap they had as sections.
            Some(ReviewLine::Head(g)) => div().when(ix > 0, |d| d.pt_3()).child(self.head(*g, cx)).into_any_element(),
            Some(ReviewLine::Row(i)) => self.rows.get(*i).map_or_else(|| div().into_any_element(), |r| self.row(r, cx)),
            None => div().into_any_element(),
        }
    }

    /// A group's heading: its tick for every mod in it, and what it holds.
    fn head(&self, g: Risk, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<&ReviewRow> = self.rows.iter().filter(|r| r.risk == g).collect();
        let picked = rows.iter().filter(|r| !self.skip.contains(&r.update.project_id)).count();
        let key = match g {
            Risk::Patch => "patch",
            Risk::Major => "major",
            Risk::Pre => "pre",
        };
        h_flex()
            .gap_2()
            .py_1()
            .child(
                Checkbox::new(ElementId::Name(format!("review-group:{key}").into()))
                    .checked(picked == rows.len())
                    .on_click(cx.listener(move |this, v: &bool, window, cx| {
                        this.set_group(g, *v);
                        // The footer's count is the dialog's.
                        window.refresh();
                        cx.notify();
                    })),
            )
            .child(g.tag(cx))
            .child(widgets::caption(g.note(rows.len()), cx).text_xs().min_w_0())
            .into_any_element()
    }

    fn row(&self, r: &ReviewRow, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let row_h = rems(2.);
        let pid = r.update.project_id;
        let on = !self.skip.contains(&pid);
        let problem = r.problem();
        // Skipped rows fade; their warning stays readable.
        let dim = |d: Div| if on { d } else { d.opacity(0.55) };
        // Press a box and drag down the list: the rows crossed
        // take its new state.
        let view = cx.entity();
        let set = std::rc::Rc::new(move |v: usize, window: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                let changed = if v == 1 { this.skip.remove(&pid) } else { this.skip.insert(pid) };
                if changed {
                    this.held.remove(&pid);
                    window.refresh();
                    cx.notify();
                }
            })
        });
        let (s1, s2, paint) = (set.clone(), set.clone(), self.paint.clone());
        drag_pick::paint_row(h_flex(), &self.paint, "review", move |v, w, cx| s1(v, w, cx))
            .min_h(row_h)
            .pl_6()
            .gap_2()
            .child(drag_pick::paint_option(div(), &self.paint, "review", usize::from(!on), move |v, w, cx| s2(v, w, cx)).child(
                Checkbox::new(("review-row", pid as usize))
                    .checked(on)
                    .on_click(cx.listener(move |this, v: &bool, window, cx| {
                        // The press already set it.
                        if paint.active(&"review".into()) {
                            return;
                        }
                        this.held.remove(&pid);
                        if *v {
                            this.skip.remove(&pid);
                        } else {
                            this.skip.insert(pid);
                        }
                        window.refresh();
                        cx.notify();
                    })),
            ))
            .child(dim(div().flex_none().child(widgets::thumb(r.icon.as_deref(), rems(1.25), cx))))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(dim(div().text_sm().truncate().child(r.name.clone())))
                    .when_some(problem, |c, p| {
                        let tip = SharedString::from(p.clone());
                        c.child(
                            h_flex()
                                .id(("review-problem", pid as usize))
                                .gap_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme.danger)
                                .child(Icon::new(IconName::TriangleAlert).xsmall().flex_none())
                                .child(div().min_w_0().truncate().child(p))
                                .tooltip(move |w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(format!(
                                        "{tip}. Hopper doesn't add or turn on mods with an update."
                                    ))
                                    .build(w, cx)
                                }),
                        )
                    }),
            )
            .child(dim(
                // The versions on a tinted chip, like the mods list's.
                h_flex()
                    .flex_none()
                    .max_w(rems(14.))
                    .min_w_0()
                    .gap_1()
                    .px_1p5()
                    .rounded(crate::theme::radius_sm())
                    .bg(theme.primary.opacity(widgets::alpha::TINT))
                    .text_xs()
                    .child(div().min_w_0().truncate().text_color(crate::theme::chip_ink(theme.muted_foreground)).child(r.from.clone()))
                    .child(Icon::new(IconName::ArrowRight).xsmall().flex_none().text_color(theme.primary))
                    .child(div().min_w_0().truncate().text_color(crate::theme::chip_ink(theme.primary)).child(r.to.clone())),
            ))
            .into_any_element()
    }
}
