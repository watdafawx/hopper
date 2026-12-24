//! The big header over an instance (Library) or a server (Servers): its art
//! large over a blurred copy of itself, state pills, name, facts, a box of
//! figures and the actions. One look for both pages.

use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;

/// The hero's height in rem, the same on every tab.
pub const HERO: f32 = 9.5;
/// The pill row's height in rem (`widgets::pill`), kept free when the hero
/// has no pill so it is the same height with and without one.
const PILL_ROW: f32 = 1.375;
/// The folded hero's height in rem (see [`render_compact`]).
pub const HERO_COMPACT: f32 = 4.0;

/// What a hero shows.
pub struct Hero {
    /// The art, when there is a picture.
    pub art: Option<PathBuf>,
    /// The art blurred, for the backdrop (made off the UI thread).
    pub blur: Option<PathBuf>,
    /// What stands in for missing art (an icon or a letter tile).
    pub no_art: AnyElement,
    /// A click on the art changes it (a pencil shows on hover).
    pub change_art: Option<Box<dyn Fn(&mut Window, &mut App)>>,
    pub pills: Vec<AnyElement>,
    /// The sync chips (group, server), last in the pill row. They fold
    /// before the plain pills (`hopper::syncchip::plan`).
    pub chips: Vec<crate::sync_chip::Chip>,
    pub title: SharedString,
    /// Drawn in the title's place (a name that can be changed there);
    /// `title` still sizes the row and picks the backdrop.
    pub title_el: Option<AnyElement>,
    /// The facts line under the title (see [`fact`]).
    pub facts: Div,
    /// One more line under the facts (a pack's summary, a server's MOTD).
    pub summary: Option<AnyElement>,
    /// (value, label) figures, shown in one box over the actions.
    pub stats: Vec<(String, String)>,
    pub actions: Div,
    /// The actions on the title's line rather than in a column of their
    /// own, so the facts and summary lines run the name column's full width
    /// (the instance page; a server's figures box needs the column).
    pub inline_actions: bool,
    /// Quiet facts after the title on its line (`soft_facts`), with
    /// `inline_actions`: they get only the room the title leaves, and go
    /// whole from the end before the title gives way.
    pub title_extra: Option<Div>,
    /// Fits the pills and the actions to the room the page has (see
    /// [`HeroFit`]); without it they keep their full width.
    pub fit: Option<HeroFit>,
}

/// How a hero shrinks when its page is narrow (a side panel open, a small
/// window): the pills past the first few fold into a "+N" pill, and the
/// actions step through the page's own levels (`actions_max` of them,
/// see `widgets::Fit`). The name column keeps [`TITLE_MIN`] for itself.
pub struct HeroFit {
    pub pills: widgets::Fit,
    /// The pills' labels, for the "+N" pill's tooltip.
    pub pill_names: Vec<SharedString>,
    pub actions: widgets::Fit,
    pub actions_max: usize,
    /// A key for the actions' content (`widgets::fit_key`).
    pub actions_key: u64,
    /// The figures' box over the actions, fitted to the same room: its
    /// cells narrow, then the last figures go one at a time, then the box.
    /// Without it a wide action row (an "Update pack to …") left the box
    /// pushing the column past the hero's edge.
    pub stats: widgets::Fit,
    /// The main facts' texts (Minecraft, loader, version): the name column
    /// keeps room for them and the name before the actions get any.
    pub facts: Vec<String>,
    pub view: EntityId,
}

/// The name column's narrowest width in rem: the actions give way before
/// the name goes below it.
pub const TITLE_MIN: f32 = 12.;

/// The name column's least once the art has gone too: the page is so
/// narrow (zoom 200 beside Friends) that the actions, Play first, need
/// the room more than the name does; the name ends in "…".
pub const TITLE_FLOOR: f32 = 6.;

/// The room in rem the actions' last level (Play as its icon alone, with
/// its gap) needs: with less left after the art and the name column, the
/// hero drops the art (see `render`) rather than cut Play off.
pub const ACTIONS_LAST_MIN: f32 = 3.;

/// Page room in rem under which the hero drops its art (see `render`).
pub const NO_ART_ROOM: f32 = 20.;

/// The room in rem the name column asks for before the actions give way:
/// the whole name and the main facts on one line, within reason (a very
/// long name still ellipsizes rather than pushing every action into ⋯).
/// Estimated from the texts, a little generous.
pub fn name_room(title: &str, facts: &[String]) -> f32 {
    let title = title.chars().count() as f32 * 0.95;
    let facts: f32 = facts.iter().map(|f| f.chars().count() as f32 * 0.5 + 1.5).sum::<f32>()
        + facts.len().saturating_sub(1) as f32;
    title.max(facts).clamp(TITLE_MIN, 28.)
}

/// How much the main facts shrink, and how much more the quiet ones do (see
/// [`fact`]). Flex hands a row's shortage out by shrink factor times size,
/// and gives out only part of it when the factors left add up to under 1: a
/// tiny main factor (it was 0.002) left the row short, so the last main fact
/// was cut off mid-word with no "…". Each main fact keeps a whole factor; the
/// quiet ones' is so much bigger that they give up all their room first.
const SOFT_SHRINK: f32 = 1_000_000.;

/// Which main fact gives way first, as Hopper Server's header does: the pack
/// version, then the loader, the Minecraft version last. Always at least 1
/// (see above).
fn fact_shrink(icon: &IconName) -> f32 {
    match icon {
        IconName::Box => 1.,
        IconName::Blocks => 30.,
        _ => 1000.,
    }
}

/// One fact under a hero's title: a colored icon and its text. When the
/// name column is at its least (the actions took the rest), a fact that
/// runs out of room ends in "…" instead of being cut mid-word. It gives way
/// after the quiet facts ([`soft_fact`]): with their shrink so much bigger
/// they are used up first, so "Minecraft 1.21.1" keeps its version
/// while a size or an author goes.
pub fn fact(icon: IconName, color: Hsla, text: impl Into<SharedString>) -> Div {
    h_flex()
        .flex_shrink(fact_shrink(&icon))
        .min_w_0()
        // A fact with no room left goes whole, not its icon alone.
        .overflow_hidden()
        .gap_1p5()
        .child(Icon::new(icon).xsmall().text_color(color).flex_none())
        .child(div().min_w_0().truncate().child(text.into()))
}

/// A quieter fact (author, downloads, address): icon and text both muted.
/// Last in the row, it ellipsizes when the row runs out of room instead of
/// being cut mid-word; a row too short for even that drops it whole (the
/// clip keeps its icon from standing alone).
pub fn soft_fact(icon: IconName, text: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .flex_shrink(SOFT_SHRINK)
        .min_w_0()
        .overflow_hidden()
        .gap_1p5()
        .text_color(cx.theme().muted_foreground)
        .child(Icon::new(icon).xsmall().flex_none())
        .child(div().min_w_0().truncate().child(text.into()))
}

/// The quiet facts after the main ones, as whole facts or not at all: the
/// ones that don't fit wrap onto a hidden second line, from the end, so the
/// last (least important) go first and none is cut to a stub. The zero-wide
/// first item makes even the first fact wrap away rather than be cut.
/// Goes in a [`facts_row`] with `.gap_0()`; each fact keeps its gap itself.
pub fn soft_facts(facts: Vec<Div>) -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .flex_wrap()
        .h(rems(1.25))
        .overflow_hidden()
        .child(div().h(rems(1.25)))
        .children(facts.into_iter().map(|f| div().flex_none().h(rems(1.25)).flex().items_center().pl_4().child(f.flex_shrink(0.))))
}

/// The facts row a hero's facts go in.
pub fn facts_row(cx: &App) -> Div {
    h_flex()
        .gap_4()
        .min_w_0()
        .overflow_hidden()
        .text_sm()
        .text_color(cx.theme().foreground.opacity(0.8))
}

pub fn render(h: Hero, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let glass = widgets::glass(cx);
    let dark = theme.mode.is_dark();
    let taller = h.summary.is_some();
    let has_pills = !h.pills.is_empty() || !h.chips.is_empty();
    // The height never depends on what the hero holds right now: a pill or
    // a chip that comes and goes (Running, a sync chip) must not move the
    // tabs and the list under it.
    let art_rem = 6.5;
    let fit = h.fit;
    // One level past the page's own: every action is as small as it gets
    // and still doesn't fit, so the name gives up the room it kept and
    // ellipsizes instead of the actions being cut off at the edge.
    let squeezed = fit.as_ref().is_some_and(|f| f.actions.level() > f.actions_max);
    let inline = h.inline_actions;
    // Inline, the facts don't share the actions' room: the title alone
    // keeps its room before they give way.
    let room_for = |f: &HeroFit| if inline { name_room(h.title.as_ref(), &[]) } else { name_room(h.title.as_ref(), &f.facts) };
    let title_min = fit.as_ref().filter(|_| !squeezed).map_or(TITLE_MIN, room_for);
    let keep = fit.as_ref().map_or(TITLE_MIN, room_for);
    // Past that (a side panel at its widest): the name at its least still
    // leaves the actions short, so the art gives its room too.
    // Decided from the page's room, not from what the actions still lack:
    // the lower name floor below changes that shortfall, so judging by it
    // would flip the art on and off every frame.
    let rem: f32 = cx.theme().font_size.into();
    let tight = widgets::page_room_px().is_some_and(|room| room < NO_ART_ROOM * rem);
    // At the actions' last level nothing is measured (they take what they
    // are given), so `short_by` reads 0 even when the name column kept all
    // the room and the actions, Play included, are squeezed to nothing: the
    // probe's room before its floor says it. The probe's own room doesn't
    // move with the art, so this doesn't flip the art on and off.
    let starved = fit.as_ref().and_then(|f| f.actions.probe_rem()).is_some_and(|r| r < ACTIONS_LAST_MIN);
    let no_art = squeezed
        && (tight || starved || fit.as_ref().is_some_and(|f| f.actions.short_by() > keep - TITLE_MIN));
    let title_min = if no_art { TITLE_FLOOR } else { title_min };
    // Pills that don't fit fold into "+N", which names them on hover. The
    // sync chips come last and go first: their words shorten, they become
    // icons, then fold (a chip that needs the player never folds); see
    // `hopper::syncchip::plan`.
    let chips = h.chips;
    let pills: AnyElement = match &fit {
        Some(f) => {
            let n = h.pills.len();
            let plain = n.saturating_sub(1);
            // The sync chips can become one "Sync" chip; the others (Downloads,
            // ...) stand alone and follow them.
            let (sync, alone): (Vec<&crate::sync_chip::Chip>, Vec<&crate::sync_chip::Chip>) = chips.iter().partition(|c| c.look.source.is_sync());
            let fixed: Vec<bool> = sync.iter().map(|c| c.look.fixed).collect();
            let extra: Vec<bool> = alone.iter().map(|c| c.look.fixed).collect();
            let max = hopper::syncchip::max_level_with(&fixed, &extra, plain);
            // The pills' room is what the actions and the art leave the
            // name, both picked above.
            f.pills.context(f.actions.level() as u64 * 2 + no_art as u64);
            let plan = hopper::syncchip::plan_with(&fixed, &extra, plain, f.pills.level().min(max));
            let hidden_plain = plan.plain_folded;
            let hidden = hidden_plain + plan.chips_folded;
            let mut rest: Vec<String> = Vec::new();
            if plan.chips_folded > 0 {
                rest.extend(chips.iter().map(|c| c.look.label.clone()));
            }
            rest.extend(f.pill_names.iter().skip(n - hidden_plain).map(|s| s.to_string()));
            let key = widgets::fit_key(
                f.pill_names
                    .iter()
                    .map(|s| s.as_ref())
                    .chain(chips.iter().flat_map(|c| [c.look.label.as_str(), c.look.short.as_str()])),
            );
            let sync_els: Vec<AnyElement> = match (&plan.merged, sync.as_slice()) {
                (Some(form), [a, b]) => vec![crate::sync_chip::render(&crate::sync_chip::Chip::merge(a, b), *form, cx)],
                _ => sync
                    .iter()
                    .zip(plan.forms.iter())
                    .filter_map(|(c, form)| form.map(|form| crate::sync_chip::render(c, form, cx)))
                    .collect(),
            };
            // The run state's problem (stuck, crashed) sits right after its
            // own pill, before the sync chips; the others follow them.
            let (run_els, other_els): (Vec<_>, Vec<_>) = alone
                .iter()
                .zip(plan.extra_forms.iter())
                .filter_map(|(c, form)| form.map(|form| (c.look.source == hopper::syncchip::Source::Run, crate::sync_chip::render(c, form, cx))))
                .partition(|(run, _)| *run);
            let chip_els: Vec<AnyElement> =
                run_els.into_iter().chain(sync_els.into_iter().map(|e| (false, e))).chain(other_els).map(|(_, e)| e).collect();
            f.pills
                .wrap(
                    "hero-pills",
                    // Wraps for the last level, where nothing folds any more
                    // (a chip that needs the player never does): the row cuts
                    // its last pill in half otherwise. Before it the row keeps
                    // its natural width, so this never wraps while measuring.
                    h_flex()
                        .gap_1p5()
                        .flex_wrap()
                        .gap_y_1()
                        .min_w_0()
                        .children(h.pills.into_iter().take(n - hidden_plain))
                        .children(chip_els)
                        .when(hidden > 0, |r| r.child(crate::sync_chip::more_pill(hidden, rest.join(", "), cx))),
                    max,
                    key,
                    f.view,
                )
                .into_any_element()
        }
        None => h_flex()
            .gap_1p5()
            .flex_wrap()
            .children(h.pills)
            .children(chips.iter().map(|c| crate::sync_chip::render(c, hopper::syncchip::Form::Full, cx)))
            .into_any_element(),
    };
    let fx = crate::hero_drift::backdrop(h.art.as_deref(), h.title.as_ref(), cx);

    // The art: large, rounded, lifted off the backdrop.
    let art = div()
        .flex_none()
        .size(rems(art_rem))
        .rounded(theme.radius_lg)
        .overflow_hidden()
        .bg(theme.muted)
        .border_1()
        .border_color(white().opacity(0.12))
        .shadow(vec![
            BoxShadow::new(px(0.), px(14.), black().opacity(if dark { 0.5 } else { 0.25 })).blur_radius(px(32.)),
        ])
        .map(|d| match h.art.clone() {
            Some(p) => d.child(img(crate::thumbs::source_in(crate::thumbs::Cat::Banner, &p, crate::thumbs::Want::Rems(rems(art_rem)), cx)).size_full().rounded(theme.radius_lg - px(1.)).object_fit(ObjectFit::Cover)),
            None => d.flex().items_center().justify_center().child(h.no_art),
        });
    // Over a picture the pencil sits on a shade; with none it takes the
    // placeholder's place, so the two icons don't pile up.
    let (shade, pencil) = match h.art {
        Some(_) => (black().opacity(0.5), white()),
        None => (cx.theme().muted, cx.theme().foreground),
    };
    let art = match h.change_art {
        Some(change) => art
            .id("hero-art")
            .group("hero-art")
            .relative()
            .clickable(cx)
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Change icon").build(window, cx))
            .on_click(move |_, window, cx| change(window, cx))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(cx.theme().radius_lg - px(1.))
                    .bg(shade)
                    .opacity(0.)
                    .group_hover("hero-art", |s| s.opacity(1.))
                    .child(Icon::new(IconName::Pencil).large().text_color(pencil)),
            )
            .into_any_element(),
        None => art.into_any_element(),
    };

    let line = white().opacity(0.08);
    // The figures' levels: 0 as they are, 1 narrower cells, then one
    // figure fewer per level, the last level none.
    let n_stats = h.stats.len();
    let stats_max = n_stats + 1;
    let stats_key = widgets::fit_key(h.stats.iter().flat_map(|(v, l)| [v.as_str(), l.as_str()]));
    let stats_lv = fit.as_ref().filter(|_| n_stats > 0).map_or(0, |f| f.stats.level().min(stats_max));
    let tight = stats_lv >= 1;
    let acts_last = fit.as_ref().is_some_and(|f| f.actions.level() > f.actions_max);
    let keep_n = if stats_lv <= 1 { n_stats } else { n_stats.saturating_sub(stats_lv - 1) };
    let stats = (keep_n > 0).then(|| {
        h_flex()
            .flex_none()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(line)
            .bg(black().opacity(if dark { 0.3 } else { 0.08 }))
            .children(h.stats.into_iter().take(keep_n).enumerate().map(|(i, (v, l))| {
                v_flex()
                    .when(!tight, |c| c.min_w(rems(5.75)).px_4())
                    .when(tight, |c| c.px_3())
                    .py_1p5()
                    .when(i > 0, |c| c.border_l_1().border_color(line))
                    .child(div().text_base().font_weight(FontWeight::BOLD).child(v))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(l.to_uppercase()),
                    )
            }))
    });

    // Pills over the title, the facts under it; on the right the figures
    // in one box over the actions.
    let title = div()
        .text_size(rems(1.65))
        .font_weight(FontWeight::EXTRA_BOLD)
        .line_height(relative(1.15))
        .truncate()
        .child(h.title_el.unwrap_or_else(|| h.title.into_any_element()));
    let fitted_actions = |actions: Div| match &fit {
        Some(f) => f.actions.wrap("hero-actions", actions, f.actions_max + 1, f.actions_key, f.view).into_any_element(),
        None => actions.into_any_element(),
    };
    let (title_line, side_actions) = if inline {
        // The title gives way (ends in "…") before the actions, which never
        // run over it: they are its neighbours, not on top of it.
        // The title at its own width, the extras in what's left (their
        // basis is 0), bottoms together: that puts their baseline on the
        // title's (measured on screen, within 1 px).
        let name = h_flex()
            .flex_1()
            .min_w_0()
            .items_end()
            .child(title.flex_grow(0.).flex_shrink(1.).min_w(rems(title_min.min(TITLE_MIN))))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .children(h.title_extra),
            );
        let line = h_flex()
            .items_center()
            .gap_4()
            .child(name)
            .child(div().flex_none().child(fitted_actions(h.actions)));
        (line.into_any_element(), None)
    } else {
        (title.into_any_element(), Some(h.actions))
    };
    // Inline, the block is centred in the hero's usual height and the
    // summary hangs under it in the taller hero's extra room: the title's
    // line, Play with it, is in the same place on every tab.
    let summary = h.summary;
    let content = h_flex()
        .absolute()
        .map(|r| if inline { r.top_0().left_0().right_0().h(rems(HERO)) } else { r.inset_0() })
        .items_center()
        .gap_5()
        .px_6()
        .when(!no_art, |r| r.child(art))
        .child(
            v_flex()
                .flex_1()
                .map(|c| if inline { c.min_w_0().relative() } else { c.min_w(rems(title_min)) })
                .gap_1p5()
                // The pill row keeps its room when it is empty, so the name
                // doesn't slide when the first pill appears.
                .child(if has_pills { pills } else { div().h(rems(PILL_ROW)).into_any_element() })
                .child(title_line)
                .child(h.facts)
                .map(|c| match (inline, summary) {
                    (true, Some(s)) => c.child(div().absolute().top_full().left_0().right_0().pt_1p5().child(s)),
                    (_, s) => c.children(s),
                }),
        )
        .when_some(side_actions, |r, actions| r.child(
            v_flex()
                // At the actions' last level they take the room they're
                // given (a server's one-line note is cut short): the column
                // gives way too, else it keeps their full width past the
                // hero's edge.
                .map(|c| if acts_last { c.flex_shrink(1.).min_w_0() } else { c.flex_none() })
                .items_end()
                .map(|c| match &fit {
                    // The figures fit to the actions' room too; at their
                    // last level the box is gone, the gap with it.
                    Some(f) if n_stats > 0 => c.child(
                        f.stats
                            .wrap_end("hero-stats", h_flex().children(stats), stats_max, stats_key, f.view)
                            .when(keep_n > 0, |d| d.mb_3()),
                    ),
                    _ => c.children(stats.map(|s| s.mb_3())),
                })
                .child(fitted_actions(actions)),
        ))
        // The room the actions may take: the row less its padding, the art,
        // the gaps and the room the name keeps (the same at every level, so
        // the level a room settles on doesn't move the room). The figures
        // get the same room.
        .when_some(fit.as_ref(), |r, f| {
            // Inline: the art's gap and the title's (1 rem) instead of the
            // two column gaps.
            let minus = 1.5 * 2. + 6.5 + if inline { 1.25 + 1. } else { 1.25 * 2. } + keep;
            r.child(f.actions.room_probe(minus, f.actions_max + 1, f.view))
                .when(n_stats > 0, |r| r.child(f.stats.room_probe(minus, stats_max, f.view)))
        });

    let backdrop = backdrop(h.blur, fx, cx);

    div()
        .relative()
        .flex_none()
        .overflow_hidden()
        .map(|d| {
            if glass {
                // A floating translucent panel, lit along its top edge.
                d.mx_3()
                    .mt_3()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(white().opacity(if dark { 0.1 } else { 0.5 }))
                    .bg(theme.foreground.opacity(0.03))
            } else {
                d.border_b_1().border_color(theme.border)
            }
        })
        .child(backdrop)
        .child(content)
        // Its box, for layout checks: the actions must end inside it.
        .child(widgets::bounds_probe("hero"))
        .h(rems(if taller { HERO + 1.5 } else { HERO }))
        .into_any_element()
}

/// The backdrop: the art blurred and stretched, faded into the page
/// (or, on glass, into a tint that keeps text readable).
/// The art blurred (or the moving drift, `fx`, when it's on) faded into
/// the page, or on glass into a tint that keeps text readable.
fn backdrop(blur: Option<PathBuf>, fx: Option<AnyElement>, cx: &App) -> Div {
    let theme = cx.theme();
    let glass = widgets::glass(cx);
    let dark = theme.mode.is_dark();
    let base = if glass {
        if dark { black() } else { white() }
    } else {
        theme.background
    };
    let (top_a, bottom_a, side_a) = if glass {
        (0.05, 0.6, 0.5)
    } else if fx.is_some() {
        (0.1, 0.9, 0.6)
    } else {
        (0.15, 1.0, 0.85)
    };
    div()
        .absolute()
        .inset_0()
        .map(|d| match (fx, blur) {
            (Some(fx), _) => d.child(fx),
            (None, Some(p)) => d.child(img(crate::thumbs::source_in(crate::thumbs::Cat::Banner, &p, crate::thumbs::Want::Window, cx)).size_full().object_fit(ObjectFit::Cover).opacity(if dark { 0.75 } else { 0.55 })),
            (None, None) => d.bg(linear_gradient(
                135.,
                linear_color_stop(theme.primary.opacity(0.22), 0.),
                linear_color_stop(theme.primary.opacity(0.), 1.),
            )),
        })
        .child(div().absolute().inset_0().bg(linear_gradient(
            180.,
            linear_color_stop(base.opacity(top_a), 0.),
            linear_color_stop(base.opacity(bottom_a), 1.),
        )))
        .child(div().absolute().inset_0().bg(linear_gradient(
            90.,
            linear_color_stop(base.opacity(side_a), 0.),
            linear_color_stop(base.opacity(0.), 0.7),
        )))
}

/// The hero folded to one row, for the tabs past Overview: the same art,
/// name, state, facts, figures and actions, without the height. The
/// summary line and all but the first pill (the state) are left out:
/// Overview shows them.
#[allow(dead_code)] // unused since every server tab shows the full header
pub fn render_compact(h: Hero, cx: &App) -> AnyElement {
    let fx = crate::hero_drift::backdrop(h.art.as_deref(), &format!("compact:{}", h.title), cx);
    let theme = cx.theme();
    let glass = widgets::glass(cx);
    let dark = theme.mode.is_dark();
    let art = div()
        .flex_none()
        .size(rems(2.5))
        .rounded(theme.radius)
        .overflow_hidden()
        .bg(theme.muted)
        .border_1()
        .border_color(white().opacity(0.12))
        .map(|d| match h.art.clone() {
            Some(p) => d.child(img(crate::thumbs::source_in(crate::thumbs::Cat::Banner, &p, crate::thumbs::Want::Rems(rems(2.5)), cx)).size_full().rounded(theme.radius - px(1.)).object_fit(ObjectFit::Cover)),
            None => d.flex().items_center().justify_center().child(h.no_art),
        });
    // Figures as one quiet line: "0/16 players · 20.0 TPS · 17.1 GB memory".
    let stats = (!h.stats.is_empty()).then(|| {
        h_flex()
            .flex_none()
            .gap_3()
            .text_sm()
            .text_color(theme.muted_foreground)
            .children(h.stats.into_iter().map(|(v, l)| {
                h_flex()
                    .gap_1()
                    .child(div().font_weight(FontWeight::BOLD).text_color(theme.foreground).child(v))
                    .child(l.to_lowercase())
            }))
    });
    let content = h_flex()
        .absolute()
        .inset_0()
        .items_center()
        .gap_3()
        .px_6()
        .child(art)
        .child(
            div()
                .flex_none()
                .max_w(rems(18.))
                .text_size(rems(1.15))
                .font_weight(FontWeight::EXTRA_BOLD)
                .truncate()
                .child(h.title),
        )
        .child(h_flex().flex_none().gap_1p5().children(h.pills.into_iter().take(1)))
        .child(h.facts.flex_1())
        .children(stats)
        .child(h.actions);
    div()
        .relative()
        .flex_none()
        .overflow_hidden()
        .map(|d| {
            if glass {
                d.mx_3()
                    .mt_3()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(white().opacity(if dark { 0.1 } else { 0.5 }))
                    .bg(theme.foreground.opacity(0.03))
            } else {
                d.border_b_1().border_color(theme.border)
            }
        })
        .child(backdrop(h.blur, fx, cx))
        .child(content)
        .h(rems(HERO_COMPACT))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // Named, not `super::*`: that would bring GPUI's `test` macro in over the std one.
    use super::{fact_shrink, IconName, SOFT_SHRINK};

    #[test]
    fn facts_give_way_pack_then_loader_then_minecraft() {
        let (mc, loader, pack) = (fact_shrink(&IconName::Box), fact_shrink(&IconName::Blocks), fact_shrink(&IconName::Tag));
        assert!(pack > loader && loader > mc);
        assert!(mc >= 1., "a main fact keeps a whole factor, or the row is left short");
        assert!(pack < SOFT_SHRINK, "the quiet facts still go first");
    }
}
