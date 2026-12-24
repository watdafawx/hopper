//! Small presentational pieces shared by the screens.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use crate::picture::Picture;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Hopper's logo as an image.
pub fn logo() -> Img {
    static LOGO: OnceLock<Arc<Image>> = OnceLock::new();
    let image = LOGO
        .get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../assets/hopper-64.png").to_vec(),
            ))
        })
        .clone();
    img(image)
}

/// A square project or instance icon, or a placeholder while it loads (or
/// when there is none).
pub fn thumb(path: Option<&Path>, size: Rems, cx: &App) -> AnyElement {
    thumb_in(crate::thumbs::Cat::Icons, path, size, cx)
}

/// [`thumb`] counted under `cat`.
pub fn thumb_in(cat: crate::thumbs::Cat, path: Option<&Path>, size: Rems, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let frame = div()
        .size(size)
        .flex_none()
        .rounded(theme.radius)
        .overflow_hidden()
        .bg(theme.muted);
    match path {
        Some(p) => frame
            .child(
                img(crate::thumbs::source_in(cat, p, crate::thumbs::Want::Rems(size), cx))
                    .size_full()
                    // overflow_hidden clips to the rectangle only; the picture
                    // needs the frame's corners itself.
                    .rounded(theme.radius)
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element(),
        None => frame
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .child(Icon::new(gpui_kit::assets::IconName::Package).small())
            .into_any_element(),
    }
}

/// A container that fades and rises into place when it first appears. A
/// new `id` replays the motion (e.g. another instance or tab).
pub fn enter(id: impl Into<ElementId>, container: Div) -> AnyElement {
    container
        .relative()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
            |el, t| el.opacity(t).top(rems(0.5 * (1.0 - t))),
        )
        .into_any_element()
}

/// A side panel's content sliding in from the trailing edge.
pub fn slide_in(id: impl Into<ElementId>, container: Div) -> AnyElement {
    container
        .relative()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()),
            |el, t| el.opacity(t).left(rems(1.5 * (1.0 - t))),
        )
        .into_any_element()
}

/// What a split button's changelog half sits beside: it takes that
/// button's color for its icon and border.
#[derive(Clone, Copy)]
pub enum Tint {
    Primary,
    Outline,
    Success,
}

/// The action half of a split button: square on the right, so the
/// changelog half joins it.
pub fn split_lead<E: Styled>(lead: E) -> E {
    lead.rounded_tr(px(0.)).rounded_br(px(0.))
}

/// A split button: the action, and a neutral changelog half on its right
/// whose icon and border pick up the action's color.
pub fn split(
    lead: impl IntoElement,
    id: impl Into<ElementId>,
    tint: Tint,
    size: gpui_kit::component::Size,
    tip: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let color = match tint {
        Tint::Primary => theme.primary,
        Tint::Outline => theme.muted_foreground,
        Tint::Success => theme.success,
    };
    let border = match tint {
        Tint::Outline => theme.border,
        _ => color.opacity(0.45),
    };
    let tail = Button::new(id)
        .icon(Icon::new(IconName::ScrollText))
        .custom(
            gpui_kit::component::button::ButtonCustomVariant::new(cx)
                .color(theme.secondary)
                .foreground(color)
                .hover(theme.secondary_hover)
                .active(theme.secondary_active),
        )
        .with_size(size)
        .border_1()
        .border_l_0()
        .border_color(border)
        .rounded_tl(px(0.))
        .rounded_bl(px(0.))
        .tooltip(tip)
        .on_click(on_click);
    h_flex().flex_none().items_center().child(lead).child(tail)
}

/// A split button whose right half is one more action of the same kind, an
/// icon on its own (opening the project on its site, and copying its id):
/// the lead keeps its look, the half joins it in `fg` and the theme's border.
pub fn split_icon(
    lead: impl IntoElement,
    id: impl Into<ElementId>,
    icon: IconName,
    size: gpui_kit::component::Size,
    fg: Hsla,
    tip: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let tail = Button::new(id)
        .icon(Icon::new(icon))
        .outline()
        .text_color(fg)
        .with_size(size)
        .border_l_0()
        .rounded_tl(px(0.))
        .rounded_bl(px(0.))
        .tooltip(tip)
        .on_click(on_click);
    h_flex().flex_none().items_center().child(lead).child(tail)
}

/// A link to a web page as one split pill: the left half opens it, the
/// small right half copies the address. Every source link in a project's
/// page (its site, Source / GitHub, Issues, Wiki, Discord) uses this, so
/// they look and behave alike.
pub fn link_pill(
    id: impl Into<SharedString>,
    icon: impl Into<Icon>,
    label: impl Into<SharedString>,
    url: impl Into<String>,
    fg: Hsla,
) -> Div {
    let id: SharedString = id.into();
    let url: String = url.into();
    let (open_url, copy_url) = (url.clone(), url.clone());
    let lead = Button::new(ElementId::Name(format!("link:{id}").into()))
        .small()
        .outline()
        .text_color(fg)
        .icon(icon)
        .label(label)
        .tooltip(url)
        .on_click(move |_, _, cx| cx.open_url(&open_url));
    split_icon(
        split_lead(lead),
        ElementId::Name(format!("copy-link:{id}").into()),
        IconName::Copy,
        gpui_kit::component::Size::Small,
        fg,
        "Copy link",
        move |_, window, cx| {
            crate::clip_watch::ignore(&copy_url);
            cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()));
            use gpui_kit::component::WindowExt as _;
            window.push_notification(gpui_kit::component::notification::Notification::success("Copied the link."), cx);
        },
    )
}

/// A split button whose right half is a ▾ that opens `menu`: the usual
/// action on the left, the other ways to do it behind the arrow.
pub fn split_menu(
    lead: impl IntoElement,
    id: impl Into<ElementId>,
    size: gpui_kit::component::Size,
    tip: impl Into<SharedString>,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> Div {
    let tail = Button::new(id)
        .icon(Icon::new(IconName::ChevronDown))
        .outline()
        .with_size(size)
        .border_l_0()
        .rounded_tl(px(0.))
        .rounded_bl(px(0.))
        .tooltip(tip)
        .dropdown_menu(menu);
    h_flex().flex_none().items_center().child(lead).child(tail)
}

/// How wide a row's update pill is, so the changelog button that stands in
/// for it when there's no update takes the same space.
pub const SPLIT_W: f32 = 9.45;
/// The same pill with icons only, for narrow lists.
pub const SPLIT_W_COMPACT: f32 = 4.5;

/// The changelog half of a split button on its own, as wide as the pill
/// (`SPLIT_W`, or `SPLIT_W_COMPACT` and icon-only when `compact`), for rows
/// with nothing to do but read what changed.
pub fn split_alone(
    id: impl Into<ElementId>,
    compact: bool,
    size: gpui_kit::component::Size,
    tip: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    Button::new(id)
        .icon(Icon::new(IconName::ScrollText))
        .when(!compact, |b| b.label("Changelog"))
        .custom(
            gpui_kit::component::button::ButtonCustomVariant::new(cx)
                .color(theme.secondary)
                .foreground(theme.muted_foreground)
                .hover(theme.secondary_hover)
                .active(theme.secondary_active),
        )
        .with_size(size)
        .border_1()
        .border_color(theme.border)
        .w(rems(if compact { SPLIT_W_COMPACT } else { SPLIT_W }))
        .tooltip(tip)
        .on_click(on_click)
}

/// A filter that is on or off, as a neutral pill: a grey outline with muted
/// text off; a grey fill, a ✓ and full-strength text on. Grey, not orange,
/// so it never reads as one of the toolbar's action buttons.
pub fn toggle_chip(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, cx: &App) -> Button {
    let theme = cx.theme();
    let variant = gpui_kit::component::button::ButtonCustomVariant::new(cx)
        .color(theme.transparent)
        .foreground(if on { theme.foreground } else { theme.muted_foreground })
        .hover(if on { theme.secondary_active } else { theme.secondary_hover })
        .active(theme.secondary_active);
    Button::new(id)
        .small()
        .label(label)
        .custom(variant)
        .border_1()
        .when(on, |b| b.icon(IconName::Check).bg(theme.secondary_active).border_color(theme.muted_foreground.opacity(0.55)))
        .when(!on, |b| b.border_color(theme.input))
}

/// A button's label, or just its icon with the label as its tooltip once a
/// narrow page (`Fit`) needs the room.
pub fn fit_label(b: Button, label: &str, icon_only: bool) -> Button {
    if icon_only { b.tooltip(label.to_string()) } else { b.label(label.to_string()) }
}

/// A button's tooltip where it also offers "… for me only": `tip` (what
/// it already said, if anything), then a line saying what the extra does.
/// `label` is the button's own label, so the line names the same action
/// ("Update to 1.2" reads "to update for me only"). Shift-click takes the
/// extra, right-click opens the menu that lists it.
pub fn for_me_tip(tip: Option<&str>, label: &str) -> SharedString {
    let action = match label.split(' ').next() {
        Some("Install") => "install",
        Some("Update") => "update",
        Some("Roll") => "roll back",
        Some("Switch") => "switch",
        // Every button that offers the extra says one of the above; the
        // rest read as the same choice.
        _ => "install",
    };
    let extra = if label.contains("anyway") {
        format!("Shift-click or right-click to {action} anyway for me only.")
    } else {
        format!("Shift-click or right-click to {action} for me only.")
    };
    match tip.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{t}\n{extra}").into(),
        None => extra.into(),
    }
}

/// [`toggle_chip`] with its label shortened to `short` (the whole label
/// in its tooltip), or to just `icon` when `short` is None: how a toggle
/// gives way on a narrow page (`Fit`) and still says what it does.
pub fn toggle_chip_fit(
    id: impl Into<ElementId>,
    label: &str,
    short: Option<&str>,
    icon: IconName,
    on: bool,
    cx: &App,
) -> Button {
    match short {
        Some(s) if s == label => toggle_chip(id, label.to_string(), on, cx),
        Some(s) => toggle_chip(id, s.to_string(), on, cx).tooltip(label.to_string()),
        None => {
            let theme = cx.theme();
            let variant = gpui_kit::component::button::ButtonCustomVariant::new(cx)
                .color(if on { theme.secondary_active } else { theme.transparent })
                .foreground(if on { theme.foreground } else { theme.muted_foreground })
                .hover(if on { theme.secondary_active } else { theme.secondary_hover })
                .active(theme.secondary_active);
            Button::new(id)
                .small()
                .icon(icon)
                .custom(variant)
                .border_1()
                .border_color(if on { theme.muted_foreground.opacity(0.55) } else { theme.input })
                .tooltip(format!("{label}{}", if on { " (on)" } else { "" }))
        }
    }
}

/// A button to the CurseForge key in Settings, when `error` is CurseForge
/// rejecting the key; put it next to wherever a CurseForge error shows.
pub fn cf_key_fix(id: impl Into<ElementId>, error: &str) -> Option<Button> {
    hopper::cf::key_rejected_text(error).then(|| {
        Button::new(id)
            .xsmall()
            .outline()
            .icon(IconName::Settings)
            .label("Open Settings")
            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::app::OpenCfKey), cx))
    })
}

thread_local! {
    /// Wheel pixels (a touchpad) not yet worth a step.
    static WHEEL_PX: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

/// How many steps a wheel event is worth (positive: wheel up). A mouse notch
/// arrives as a few lines whatever Windows' lines-per-notch setting is, and is
/// one step; a touchpad's or free-spinning wheel's small deltas add up, a
/// step for every 40 pixels. Ctrl + wheel is the window's zoom: no steps.
pub fn wheel_steps(ev: &ScrollWheelEvent) -> f32 {
    if ev.modifiers.control || ev.modifiers.platform {
        return 0.0;
    }
    let (delta, unit) = match ev.delta {
        ScrollDelta::Lines(l) if l.y.abs() >= 1.0 => {
            WHEEL_PX.with(|w| w.set(0.0));
            return l.y.signum();
        }
        ScrollDelta::Lines(l) => (l.y * 40.0, 40.0),
        ScrollDelta::Pixels(p) => (f32::from(p.y), 40.0),
    };
    WHEEL_PX.with(|w| {
        let total = w.get() + delta;
        let n = (total / unit).trunc();
        w.set(total - n * unit);
        n
    })
}

/// A number field that the mouse wheel turns while the pointer is over it:
/// one `step` a notch (ten with Shift), up when the wheel goes up, stopping
/// at `lo` and `hi`. The page doesn't scroll under it. `whole` keeps the
/// text a whole number. Wrap the `Input` in it: `widgets::wheel_number(&state, ..., Input::new(&state))`.
pub fn wheel_number(
    state: &Entity<gpui_kit::component::input::InputState>,
    lo: Option<f64>,
    hi: Option<f64>,
    step: f64,
    whole: bool,
    input: impl IntoElement,
) -> Div {
    let state = state.clone();
    div()
        .relative()
        // The window's smoother passes notches over this untouched.
        .child(crate::smooth_scroll::stepped_area())
        .on_scroll_wheel(move |ev: &ScrollWheelEvent, window, cx| {
            // The list or page behind must not scroll under a value being turned.
            cx.stop_propagation();
            let notches = wheel_steps(ev);
            if notches == 0.0 {
                return;
            }
            let by = if ev.modifiers.shift { 10.0 } else { 1.0 };
            let text = state.read(cx).value().to_string();
            let to = hopper::configedit::stepper::step_text(&text, notches as f64 * by, step, lo, hi, whole);
            if to != text.trim() {
                state.update(cx, |s, cx| s.replace_all(to, window, cx));
            }
        })
        .child(input)
}

/// Plain text a pick with the mouse can select and copy (a project's name
/// in its panel). It takes the font, size and colour of the element it sits
/// in, so style the parent, not this. It wants a stable `id`. Don't put it
/// inside something clickable: the press would start a pick, not a click.
pub fn selectable_text(id: impl Into<ElementId>, text: impl Into<SharedString>) -> gpui_kit::base::SelectableText {
    gpui_kit::base::SelectableText::new(id, text)
}

/// A muted, small caption line.
pub fn caption(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .truncate()
        .child(text.into())
}

/// A changelog or release notes (markdown), drawn the same way everywhere:
/// headings stay close to the body size (changelogs from CurseForge come as
/// `<h2>`, from GitHub as `##`, and the default scale made them shout), and
/// `:sparkles:` shortcodes show as emoji. Selectable; it doesn't scroll by
/// itself, since the list around it does. The caller adds `on_link_click`.
pub fn changelog_text(id: impl Into<ElementId>, md: &str, cx: &App) -> gpui_kit::component::text::TextView {
    use gpui_kit::component::text::{TextView, TextViewStyle};
    let body = cx.theme().font_size;
    let style = TextViewStyle {
        heading_base_font_size: body,
        // Headings stay body-sized (bold only): a changelog sits in a dialog,
        // and its headings must not outgrow the dialog's own title.
        heading_font_size: Some(Arc::new(|_level, base| base)),
        ..TextViewStyle::default()
    };
    TextView::markdown(id, SharedString::from(hopper::emoji::shortcodes_markdown(md).into_owned()))
        .style(style)
        .selectable(true)
        .scrollable(false)
}

/// Small muted text that wraps (a [`caption`] stays on one line).
pub fn fine_print(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text.into())
}

/// The dialogs' top offset in rems, clear of the title bar: shared so every
/// dialog lines up.
pub const DIALOG_TOP: f32 = 3.5;
/// Everything around the content of a dialog without a footer, in rems:
/// the top offset, the title, padding and a bottom margin.
pub const DIALOG_CHROME: f32 = DIALOG_TOP + 6.;
/// The same with a footer of buttons.
pub const DIALOG_CHROME_FOOTER: f32 = DIALOG_TOP + 9.;

/// The tallest a dialog's content may be in this window.
pub fn dialog_room(window: &Window) -> Pixels {
    window.viewport_size().height - window.rem_size() * DIALOG_CHROME
}

/// How wide a dialog that wants `want` is in a window `viewport` wide: the
/// wanted width, or what is left after `edge` on each side. The dialog kit
/// shrinks a too-wide dialog the same way; this is the same rule for the
/// layout inside it (a side panel beside a list) to decide on the width the
/// dialog really gets.
pub fn fit_dialog_width(want: Pixels, viewport: Pixels, edge: Pixels) -> Pixels {
    want.min((viewport - edge * 2.).max(px(0.)))
}

/// [`fit_dialog_width`] for a dialog that wants `want_rems`, in this window.
pub fn dialog_width(window: &Window, cx: &App, want_rems: f32) -> Pixels {
    fit_dialog_width(window.rem_size() * want_rems, window.viewport_size().width, cx.theme().spacing_tokens().lg)
}

/// Whether a panel `panel` rems wide fits beside a list that needs at least
/// `list_min` rems, in a dialog body `inner` wide, with `gap` between them.
pub fn fits_beside(inner: Pixels, rem: Pixels, list_min: f32, gap: f32, panel: f32) -> bool {
    inner >= rem * (list_min + gap + panel)
}

/// Shared alpha steps for tints over the theme's colors, so hovers,
/// selections and tinted chips look the same on every page.
pub mod alpha {
    /// Hovered row or control: `foreground.opacity(HOVER)`.
    pub const HOVER: f32 = 0.06;
    /// Selected row: `primary.opacity(SELECTED)`.
    pub const SELECTED: f32 = 0.12;
    /// Tinted chip fill.
    pub const TINT: f32 = 0.10;
    /// Tinted chip or selection border.
    pub const LINE: f32 = 0.30;
}

/// One row of a notice's details: the sentence on the left, its buttons on
/// the right. The sentence keeps a readable width: in a narrow card (the
/// chip popover) the buttons wrap under it instead of squeezing it until the
/// text paints over them.
pub fn detail_row(text: impl IntoElement, actions: Vec<AnyElement>) -> Div {
    h_flex()
        .flex_wrap()
        .gap_x_4()
        .gap_y_1()
        .items_start()
        .text_sm()
        .child(div().flex_1().min_w(rems(14.)).child(text))
        .child(h_flex().flex_wrap().gap_2().children(actions))
}

/// A centered empty state: icon, a title, and an optional line saying
/// what to do next. Add the action button with `.child(...)`.
pub fn empty_state(icon: IconName, title: impl Into<SharedString>, body: Option<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap_2()
        .px_4()
        .py_8()
        .child(
            div()
                .size(rems(2.5))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.foreground.opacity(alpha::HOVER))
                .child(Icon::new(icon).size_5().text_color(theme.muted_foreground)),
        )
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title.into()))
        .when_some(body, |d, b| {
            d.child(
                div()
                    .max_w(rems(28.))
                    .text_xs()
                    .text_center()
                    .text_color(theme.muted_foreground)
                    .child(b),
            )
        })
}

/// How far an empty tab's message sits under the tabs above it, in rem
/// (with the page's own top padding and `empty_state`'s, its icon is 64 px
/// under the tabs, as in the web UI; measured on screen, 1.25 left it at 59.5).
pub const EMPTY_TOP: f32 = 1.55;

/// An empty tab's message (`empty_state`), a fixed way under the tabs
/// rather than centred in what's left, so it is at the same height on
/// every tab whatever the window's size.
pub fn empty_top(state: impl IntoElement) -> Div {
    v_flex().w_full().flex_1().min_h_0().items_center().pt(rems(EMPTY_TOP)).child(state)
}

/// An empty page's message centred in the space it has. When the space is
/// shorter than the message (a narrow window at a big zoom) the message
/// scrolls instead of growing up over the tabs above it: a plain
/// `justify_center` column spills out of both ends.
pub fn empty_centered(id: impl Into<ElementId>, state: impl IntoElement) -> Stateful<Div> {
    v_flex()
        .id(id)
        .size_full()
        .min_h_0()
        .overflow_y_scroll()
        .child(v_flex().w_full().min_h_full().flex_none().items_center().justify_center().child(state))
}

/// `n` placeholder rows of `height` while a list loads.
pub fn skeleton_rows(n: usize, height: Rems, cx: &App) -> Div {
    let theme = cx.theme();
    let mut col = v_flex().w_full().gap_1();
    for i in 0..n {
        col = col.child(
            h_flex()
                .h(height)
                .px_2()
                .gap_3()
                .child(div().size(rems(1.5)).rounded(theme.radius).bg(theme.skeleton))
                .child(
                    div()
                        .h(rems(0.625))
                        .w(relative(0.25 + 0.15 * ((i * 7) % 4) as f32))
                        .rounded_full()
                        .bg(theme.skeleton),
                ),
        );
    }
    col
}

/// What a mod's badge row says. Anything empty or false is left out.
#[derive(Clone, Copy, Default)]
pub struct ModTags<'a> {
    /// Unique among the rows (a file name): ids the "+n" chip's tooltip.
    pub key: &'a str,
    pub in_use: bool,
    pub new: bool,
    /// Added on top of the pack.
    pub added: bool,
    /// Who in the group changed it last, when it wasn't this PC ("Turned
    /// off by Mia").
    pub changed_by: Option<&'a str>,
    /// Kept only on this PC: friends sync leaves it alone.
    pub only_here: bool,
    /// "client" | "server" | "both" | "".
    pub env: &'a str,
    /// Who said where it runs, when it isn't CurseForge's tag (Modrinth, or
    /// the jar): its chip's tooltip says so.
    pub env_from: Option<hopper::modsides::From>,
    pub categories: &'a [String],
    pub modrinth: bool,
    /// Identified on CurseForge. Only set where a CurseForge chip is wanted
    /// (the pack tabs, where an unmarked row would look unidentified).
    pub curseforge: bool,
    /// Named in the instance's last game crash: why.
    pub crashed: Option<&'a str>,
    /// Categories shown before the rest fold into "+n" (default 2). Fewer
    /// when the line has other chips to fit, so "+n" isn't clipped off.
    pub max_categories: Option<usize>,
    /// Where the mod comes from when it's not CurseForge or Modrinth
    /// ("GitHub", "Maven", "Jenkins", "Link").
    pub source: Option<&'static str>,
    /// Its source replaced the installed release's file (same name, other
    /// contents): flagged, not installed.
    pub source_changed: bool,
    /// The line's width in rem, when known: chips past it fold into "+n"
    /// instead of being cut off mid-word.
    pub room: Option<f32>,
    /// What `added` says: "Your mod" (the default), "Your pack"...
    pub yours: &'a str,
    /// Being looked up on CurseForge and Modrinth now (a loose pack file).
    pub checking: bool,
}

/// A chip's width in rem at `text_xs`, from its label: a little generous,
/// so a chip that is kept is never clipped.
pub fn chip_w(label: &str) -> f32 {
    label.chars().count() as f32 * 0.43 + 1.0
}

/// Categories shown before the rest fold into "+n".
const MOD_TAG_CATEGORIES: usize = 2;

/// Your own mod (on top of the pack) and, when a group member changed it, who
/// did, as one pill: "＋ Your mod" in the colour that means yours, then the
/// group's words in quiet grey. Alone, the pill is just your half; a group's
/// change with nothing of yours is plain text, quieter than a chip. Both
/// halves are tags, so the pill is exactly a chip's height.
pub fn your_mod_pill(added: bool, label: &str, changed_by: Option<&str>, cx: &App) -> Div {
    let theme = cx.theme();
    let yours = crate::theme::palette::YOURS;
    let radius = crate::theme::radius_sm();
    let tag = |bg: Hsla, fg: Hsla| {
        gpui_kit::component::tag::Tag::custom(bg, fg, gpui_kit::transparent_black())
            .xsmall()
            .flex_none()
            .whitespace_nowrap()
            .map(chip_pad)
    };
    if !added {
        return div()
            .flex_none()
            .text_size(rems(0.625))
            .text_color(theme.muted_foreground)
            .child(changed_by.unwrap_or_default().to_string());
    }
    let mut own = tag(yours.opacity(alpha::TINT), crate::theme::chip_ink(yours))
        .gap_1()
        .child(Icon::new(IconName::Plus).xsmall())
        .child(label.to_string());
    // The outer corners only, so the two halves read as one pill.
    own = if changed_by.is_some() {
        own.rounded_tl(radius).rounded_bl(radius).rounded_tr(px(0.)).rounded_br(px(0.))
    } else {
        own.rounded(radius)
    };
    let mut pill = div().flex().items_stretch().flex_none().child(own);
    if let Some(by) = changed_by {
        pill = pill.child(div().w(px(1.)).bg(theme.border)).child(
            tag(theme.secondary, theme.muted_foreground)
                .rounded_tr(radius)
                .rounded_br(radius)
                .rounded_tl(px(0.))
                .rounded_bl(px(0.))
                .child(by.to_string()),
        );
    }
    pill
}

/// A mod's badges on one line, the same everywhere a mod is listed: new,
/// added, where it runs, its categories and where it came from.
pub fn mod_tags(t: ModTags, cx: &App) -> Div {
    let theme = cx.theme();
    let (warn, info, ok, bad, muted) =
        (theme.warning, theme.info, theme.success, theme.danger, theme.muted_foreground);
    let tag = |c: Hsla, text: SharedString| chip(c).child(text);
    let env = match t.env {
        "client" => Some(("Client only", warn)),
        "server" => Some(("Server only", info)),
        "both" => Some(("Client + server", muted)),
        _ => None,
    }
    .map(|(label, color)| {
        let el = div()
            .id(ElementId::Name(format!("side-tag:{}", t.key).into()))
            .flex_none()
            .child(chip(color).child(label))
            .when_some(t.env_from.and_then(|f| f.note()), |d, note| {
                let tip = SharedString::from(format!("{} ({note})", hopper::modsides::label(t.env)));
                d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
            });
        (label, el)
    });
    let shown = t.max_categories.unwrap_or(MOD_TAG_CATEGORIES).min(t.categories.len());
    let more = t.categories.len() - shown;
    let crashed = t.crashed.map(|why| {
        let why = SharedString::from(why.to_string());
        div()
            .id(ElementId::Name(format!("crashed:{}", t.key).into()))
            .flex_none()
            .child(chip(bad).child("Crashed"))
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(why.clone()).build(w, cx))
    });
    // Each chip with its label, in the order they show; the ones that
    // don't fit `room` fold into "+n" from the end.
    let mut items: Vec<(SharedString, AnyElement)> = Vec::new();
    let mut put = |label: &str, el: AnyElement| items.push((label.to_string().into(), el));
    if let Some(c) = crashed {
        put("Crashed", c.into_any_element());
    }
    if t.in_use {
        put("In use", tag(info, "In use".into()).into_any_element());
    }
    if t.new {
        put("New", tag(ok, "New".into()).into_any_element());
    }
    // Your own mod and a group member's change sit in one pill: yours loud
    // on the left, the group's quiet on the right. A group change alone
    // stays quieter than any chip.
    if t.added || t.changed_by.is_some() {
        let yours = if t.yours.is_empty() { "Your mod" } else { t.yours };
        let label = match (t.added, t.changed_by) {
            (true, Some(by)) => format!("{yours}, and {by}"),
            (true, None) => yours.to_string(),
            (false, Some(by)) => by.to_string(),
            (false, None) => String::new(),
        };
        put(&label, your_mod_pill(t.added, yours, t.changed_by, cx).into_any_element());
    }
    // Quiet, a chip's height: the row fills in when the answer lands,
    // without moving.
    if t.checking {
        let key = t.key.to_string();
        put(
            "Checking source…",
            div()
                .id(ElementId::Name(format!("checking:{key}").into()))
                .flex_none()
                .child(chip(muted).child("Checking source…"))
                .tooltip(|w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Looking this file up on CurseForge and Modrinth").build(w, cx)
                })
                .into_any_element(),
        );
    }
    if t.only_here {
        put(
            "Only on this PC",
                div()
                    .id(ElementId::Name(format!("only-here:{}", t.key).into()))
                    .flex_none()
                    .child(chip(info).child("Only on this PC"))
                    .tooltip(|w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Friends' changes skip it here, and yours stay here. Right-click to share it with friends or sync it again.")
                            .build(w, cx)
                    })
                    .into_any_element(),
        );
    }
    if let Some((label, el)) = env {
        put(label, el.into_any_element());
    }
    for c in t.categories.iter().take(shown) {
        put(c, chip(muted).child(c.clone()).into_any_element());
    }
    // Categories past the first few are only named in "+n".
    let mut hidden: Vec<SharedString> = t.categories[shown..].iter().map(|c| c.clone().into()).collect();
    if t.modrinth {
        put("Modrinth", site_tag(true).into_any_element());
    } else if t.curseforge {
        put("CurseForge", site_tag(false).into_any_element());
    }
    if let Some(s) = t.source {
        put(s, chip(info).child(s).into_any_element());
    }
    if t.source_changed {
        let key = t.key.to_string();
        put(
            "Changed at source",
            div()
                .id(ElementId::Name(format!("src-changed:{key}").into()))
                .flex_none()
                .child(chip(bad).child("Changed at source"))
                .tooltip(|w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(
                        "The file of the installed release was replaced at its source without a new release. Hopper won't install it on its own; install it from Versions if you trust the change.",
                    )
                    .build(w, cx)
                })
                .into_any_element(),
        );
    }
    let _ = more;
    // Keep what fits, leaving room for "+n" when anything folds.
    let mut keep = items.len();
    if let Some(room) = t.room {
        let gap = 0.25;
        let total = |n: usize, items: &[(SharedString, AnyElement)]| -> f32 {
            items[..n].iter().map(|(l, _)| chip_w(l) + gap).sum()
        };
        let plus = 1.75;
        while keep > 0 && total(keep, &items) + if keep < items.len() || !hidden.is_empty() { plus } else { 0. } > room {
            keep -= 1;
        }
    }
    let folded: Vec<SharedString> = items.drain(keep..).map(|(l, _)| l).collect();
    hidden.splice(0..0, folded);
    let n_hidden = hidden.len();
    h_flex_row()
        .gap_1()
        .min_w_0()
        .overflow_hidden()
        // The tags were cut to fit `room` above, so they keep their width
        // and the version chip or file name beside them gives way (a long
        // pack file name squeezed "New" to "Ne"). Only the "+n" left: it
        // stays whole the same way.
        .when(keep == 0 || t.room.is_some(), |r| r.flex_none())
        .children(items.into_iter().map(|(_, el)| el))
        .when(n_hidden > 0, |r| {
            let rest: SharedString = hidden.join(", ").into();
            r.child(
                div()
                    .id(ElementId::Name(format!("more-tags:{}", t.key).into()))
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("+{n_hidden}"))
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(rest.clone()).build(w, cx)),
            )
        })
}

/// CurseForge's orange or Modrinth's green, wherever a site is named.
pub fn site_color(modrinth: bool) -> Hsla {
    if modrinth { crate::theme::palette::modrinth() } else { crate::theme::palette::curseforge() }
}

/// A filled button in a site's color: green for Modrinth, else the theme's.
pub fn site_button(b: Button, modrinth: bool) -> Button {
    if modrinth { b.success() } else { b.primary() }
}

/// A small tag naming a site, in its color.
pub fn site_tag(modrinth: bool) -> gpui_kit::component::tag::Tag {
    chip(site_color(modrinth)).child(if modrinth { "Modrinth" } else { "CurseForge" })
}

fn h_flex_row() -> Div {
    div().flex().flex_row().items_center()
}

/// Whether the theme shows the desktop through the window (glass themes
/// have a see-through page color).
pub fn glass(cx: &App) -> bool {
    cx.theme().background.a < 0.99
}

/// A rounded status pill: `color` text (darkened on light themes, see
/// `theme::chip_ink`) on a tinted fill, no border, with a small glowing dot
/// in the plain colour when `dot`.
pub fn pill(text: impl Into<SharedString>, color: Hsla, dot: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .whitespace_nowrap()
        .gap_1p5()
        .h(rems(1.375))
        .px_2p5()
        // The small radius, like every chip.
        .rounded(crate::theme::radius_sm())
        .bg(color.opacity(alpha::TINT))
        .text_color(crate::theme::chip_ink(color))
        .text_xs()
        // The UI font's tall ascent leaves centred capitals about a pixel
        // low; a little more room below lifts them to the middle.
        .pb(px(2.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(dot, |d| {
            d.child(
                div()
                    .size_1p5()
                    .rounded_full()
                    .bg(color)
                    .shadow(vec![BoxShadow::new(px(0.), px(0.), color.opacity(0.8)).blur_radius(px(6.))]),
            )
        })
        .child(text.into())
}

/// A player's ping in the Players tab: green under 80 ms, amber under
/// 200, red above (the web UI's `pingClass` matches).
pub fn player_ping_color(ms: u32, cx: &App) -> Hsla {
    let theme = cx.theme();
    match ms {
        0..80 => theme.success,
        80..200 => theme.warning,
        _ => theme.danger,
    }
}

/// A ping's color: green with four or five bars, yellow with three, red
/// below that or when the server didn't answer.
pub fn ping_color(ms: Option<u32>, cx: &App) -> Hsla {
    let theme = cx.theme();
    match hopper::server::signal_bars(ms) {
        4.. => theme.success,
        3 => theme.warning,
        _ => theme.danger,
    }
}

/// Five rising bars for a ping, like Minecraft's server list, or a red
/// cross when the server didn't answer. `h`: the tallest bar's height.
pub fn signal_bars(ms: Option<u32>, h: Pixels, cx: &App) -> AnyElement {
    let lit = hopper::server::signal_bars(ms);
    let color = ping_color(ms, cx);
    if lit == 0 {
        return Icon::new(IconName::X).xsmall().text_color(color).into_any_element();
    }
    let off = cx.theme().foreground.opacity(0.15);
    h_flex()
        .flex_none()
        .items_end()
        .gap(px(1.5))
        .h(h)
        .children((1..=5u8).map(|i| {
            div()
                .w(px(3.))
                .h(h * (i as f32 / 5.))
                .rounded(px(1.))
                .bg(if i <= lit { color } else { off })
        }))
        .into_any_element()
}

/// A TPS reading's color: green at full speed, yellow when slowing, red
/// when it lags.
pub fn tps_color(t: &hopper::panel::Tps, cx: &App) -> Hsla {
    use hopper::panel::TpsLevel;
    let theme = cx.theme();
    match t.level() {
        TpsLevel::Good => theme.success,
        TpsLevel::Slow => theme.warning,
        TpsLevel::Bad => theme.danger,
    }
}

/// What a TPS reading's tooltip says: the time a tick takes and that 20 is
/// full speed.
pub fn tps_tip(t: &hopper::panel::Tps) -> SharedString {
    t.mspt_text()
        .map_or_else(|| "Ticks per second; 20 is full speed".to_string(), |m| format!("{m}; 20 TPS is full speed"))
        .into()
}

/// "TPS 19.9" as a tinted chip in the reading's color, with the time a
/// tick takes on hover (server rows and the Library's Server tab).
pub fn tps_chip(id: impl Into<ElementId>, t: &hopper::panel::Tps, cx: &App) -> Stateful<Div> {
    let tip = tps_tip(t);
    pill(format!("TPS {}", t.text()), tps_color(t, cx), false)
        .id(id)
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
}

/// "3/16" with the people icon: how many players a running server has,
/// as a quiet figure beside its ping and TPS. Callers show it only while
/// the server runs and its panel reports a limit
/// (`PanelStats::players_shown`). `icon: false` leaves the icon out where
/// the words around it already say it's players (a button with a tooltip).
/// `color` is the muted grey on a plain card; a selected button needs more.
pub fn players_figure(online: u32, max: u32, icon: bool, color: Hsla) -> Div {
    h_flex()
        .flex_none()
        .gap_1()
        .items_center()
        .text_sm()
        .text_color(color)
        .when(icon, |r| r.child(Icon::new(IconName::Users).xsmall().text_color(color)))
        .child(format!("{online}/{max}"))
}

/// A small figure with a caption under it, on a faint tile.
pub fn stat_tile(value: impl Into<SharedString>, label: &str, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_none()
        .min_w(rems(6.5))
        .px_3p5()
        .py_2p5()
        .rounded(theme.radius_lg)
        .bg(theme.foreground.opacity(alpha::HOVER))
        .border_1()
        .border_color(theme.foreground.opacity(alpha::SELECTED))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .line_height(rems(1.5))
                .child(value.into()),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(label.to_uppercase()),
        )
}

/// One vital of a running server on the Server tab's card ("Players",
/// "TPS", "Ping"): a small muted label over the figure, on a quiet fill.
/// Tiles in one row share its width equally; a long figure is cut, not
/// pushed past its tile. `color` tints the figure (the TPS reading's
/// color, darkened on light themes); `tip` says more on hover.
pub fn vital_tile(
    id: impl Into<ElementId>,
    label: &'static str,
    value: impl Into<SharedString>,
    color: Option<Hsla>,
    tip: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let tip: SharedString = tip.into();
    let value: SharedString = value.into();
    // Three equal tiles in a narrow side panel: a long figure ("100/100",
    // "123 ms") steps down in size so it still fits, and the row keeps its
    // height (same line height).
    let size = if value.chars().count() >= 6 { rems(0.875) } else { rems(1.0625) };
    v_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .px_2()
        .py_2()
        .rounded(theme.radius)
        .bg(theme.foreground.opacity(alpha::HOVER))
        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(label))
        .child(
            div()
                .text_size(size)
                .line_height(rems(1.375))
                .font_semibold()
                .text_color(color.map_or(theme.foreground, crate::theme::ink))
                .truncate()
                .child(value),
        )
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
}

/// The same figures as [`vital_tile`]s, for a column too narrow for three
/// side by side: one quiet block, a line each (the name on the left, the
/// figure at the end).
pub fn vital_lines(rows: Vec<(&'static str, String, Option<Hsla>, SharedString)>, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_1()
        .px_2()
        .py_2()
        .rounded(theme.radius)
        .bg(theme.foreground.opacity(alpha::HOVER))
        .children(rows.into_iter().map(|(label, value, color, tip)| {
            h_flex()
                .id(format!("vital-line-{label}"))
                .w_full()
                .min_w_0()
                .gap_2()
                .justify_between()
                .child(div().text_xs().text_color(theme.muted_foreground).child(label))
                .child(
                    div()
                        .min_w_0()
                        .text_size(rems(0.875))
                        .font_semibold()
                        .text_color(color.map_or(theme.foreground, crate::theme::ink))
                        .truncate()
                        .child(value),
                )
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
        }))
}

/// A hovered row, nav item or icon button: the theme's quiet list wash
/// (about `foreground.opacity(alpha::HOVER)`). Use it inside `.hover(..)`.
pub fn row_hover<E: Styled>(el: E, cx: &App) -> E {
    el.bg(cx.theme().list_hover)
}

/// A selected row in a vertical list: a primary wash with a 3px primary
/// bar on the left, painted inside so nothing moves.
pub fn row_selected<E: Styled>(el: E, cx: &App) -> E {
    let theme = cx.theme();
    el.bg(theme.list_active).shadow(vec![BoxShadow::new(px(3.), px(0.), theme.primary).inset()])
}

/// `row_selected` in another color (a site's, say).
pub fn row_selected_in<E: Styled>(el: E, color: Hsla) -> E {
    el.bg(color.opacity(alpha::SELECTED)).shadow(vec![BoxShadow::new(px(3.), px(0.), color).inset()])
}

/// `row_selected_in` for a card with a 1px border: the border is painted over
/// the bar's first pixel, so the bar starts one pixel wider to show 3px.
pub fn card_selected_in<E: Styled>(el: E, color: Hsla) -> E {
    el.bg(color.opacity(alpha::SELECTED)).shadow(vec![BoxShadow::new(px(4.), px(0.), color).inset()])
}

/// A selected tab or top-nav item: full-strength text and a 2px primary
/// underline, painted inside so nothing moves. No fill.
pub fn tab_selected<E: Styled>(el: E, cx: &App) -> E {
    let theme = cx.theme();
    el.text_color(theme.foreground).shadow(vec![BoxShadow::new(px(0.), px(-2.), theme.primary).inset()])
}

/// Tabs that switch what a dialog or panel shows, in the instance page's
/// look: muted labels, the open one full-strength and underlined
/// (`tab_selected`), each with an optional count after it ("Mods 1132").
/// Choosing a value (Classic or Slim, a file format) stays a segmented
/// control; these are for views.
pub fn underline_tabs(
    id: &str,
    tabs: Vec<(SharedString, Option<usize>)>,
    selected: usize,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let muted = cx.theme().muted_foreground;
    let on_pick = Rc::new(on_pick);
    h_flex().gap_1().children(tabs.into_iter().enumerate().map(|(i, (label, count))| {
        let pick = on_pick.clone();
        underline_tab(ElementId::Name(format!("{id}:{i}").into()), i == selected, cx)
            .child(label)
            .when_some(count, |t, n| t.child(div().text_xs().text_color(muted).child(n.to_string())))
            .on_click(move |_, window, cx| pick(&i, window, cx))
    }))
}

/// One of [`underline_tabs`], for a tab with more in it than a label and a
/// count (a state dot, a chip): add the children and the click.
pub fn underline_tab(id: ElementId, selected: bool, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let (fg, muted) = (theme.foreground, theme.muted_foreground);
    h_flex()
        .id(id)
        .flex_none()
        .gap_1p5()
        .px_2()
        .py_1p5()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .clickable(cx)
        .map(|t| if selected { tab_selected(t, cx) } else { t.text_color(muted).hover(move |s| s.text_color(fg)) })
        .whitespace_nowrap()
}

/// One tab of [`fit_tabs`]: its label (a count may be part of it) and the icon
/// it shrinks to.
pub struct FitTab {
    pub label: SharedString,
    pub icon: IconName,
}

/// How much of a tab row fits (see [`tabs_fit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabsFit {
    /// Every label.
    Full,
    /// Only the open tab keeps its label; the rest are icons with a tooltip.
    Icons,
    /// Icons, and the kit's overflow menu lists every tab, for a row that
    /// still doesn't fit.
    Menu,
}

// The kit's underline tab bar: tabs sit 16px apart with no padding of their own.
const TAB_GAP: f32 = 16.;
/// An icon-only tab: wide enough to hit, the icon in the middle.
const TAB_ICON_W: f32 = 24.;
const TAB_ICON: f32 = 16.;
/// Between the open tab's icon and its label.
const TAB_ICON_GAP: f32 = 6.;
/// Kept free at the end of the row, for text that measures a little narrow.
const TAB_SLACK: f32 = 8.;

/// How a row of tabs with labels `widths` (px, as laid out) draws in `avail`
/// px with tab `selected` open: every label, then icons for all but the open
/// tab, then the overflow menu. Whole rows only: a tab is never half cut off.
pub fn tabs_fit(widths: &[f32], selected: usize, avail: f32) -> TabsFit {
    if widths.is_empty() {
        return TabsFit::Full;
    }
    let gaps = TAB_GAP * (widths.len() - 1) as f32;
    let full = widths.iter().sum::<f32>() + gaps;
    if full + TAB_SLACK <= avail {
        return TabsFit::Full;
    }
    let icons = gaps
        + widths
            .iter()
            .enumerate()
            .map(|(i, w)| if i == selected { TAB_ICON + TAB_ICON_GAP + w } else { TAB_ICON_W })
            .sum::<f32>();
    if icons + TAB_SLACK <= avail { TabsFit::Icons } else { TabsFit::Menu }
}

/// The width of `text` in a tab's font.
fn tab_label_width(text: &str, window: &Window, cx: &App) -> f32 {
    let theme = cx.theme();
    let mut font = gpui::font(theme.font_family.clone());
    // The open tab is medium weight; measure every label as it, so the row
    // doesn't change size when another tab opens.
    font.weight = FontWeight::MEDIUM;
    let run = TextRun { len: text.len(), font, color: theme.foreground, background_color: None, underline: None, strikethrough: None };
    // The kit's tabs are `text_sm` (0.875 rem).
    window.text_system().layout_line(text, window.rem_size() * 0.875, &[run], None).width.into()
}

/// The kit's underline tab bar for a row that has to fit `avail` px (the
/// space the row gets, e.g. a side panel's width less its padding): full
/// labels while they fit, then icons with the open tab's label, then the
/// kit's overflow menu on top of that, never a tab cut off or wrapped.
/// The caller adds the padding and `.on_click`. Used by the mod peek's tab
/// row and its compact bar.
pub fn fit_tabs(id: impl Into<ElementId>, tabs: Vec<FitTab>, selected: usize, avail: f32, window: &Window, cx: &App) -> gpui_kit::component::tab::TabBar {
    fit_tabs_counted(id, tabs, &[], false, selected, avail, window, cx)
}

/// [`fit_tabs`] for a row whose tabs have a count after the label (muted, in
/// `counts`, one per tab or none) and, with `small`, the kit's small size
/// (the instance page's sub-tabs).
#[allow(clippy::too_many_arguments)]
pub fn fit_tabs_counted(
    id: impl Into<ElementId>,
    tabs: Vec<FitTab>,
    counts: &[Option<SharedString>],
    small: bool,
    selected: usize,
    avail: f32,
    window: &Window,
    cx: &App,
) -> gpui_kit::component::tab::TabBar {
    use gpui_kit::component::tab::{Tab, TabBar};
    let muted = cx.theme().muted_foreground;
    let count = |i: usize| counts.get(i).cloned().flatten();
    // The count's width is part of the tab's: it follows the label by a gap.
    let widths: Vec<f32> = tabs
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let w = tab_label_width(&t.label, window, cx);
            w + count(i).map_or(0., |c| TAB_ICON_GAP + tab_label_width(&c, window, cx))
        })
        .collect();
    let fit = tabs_fit(&widths, selected, avail);
    let bar = TabBar::new(id).underline().selected_index(selected).menu(fit == TabsFit::Menu).when(small, |b| b.small());
    bar.children(tabs.into_iter().enumerate().map(|(i, t)| {
        let n = count(i);
        let suffix = |n: SharedString| div().text_xs().text_color(muted).child(n);
        if fit == TabsFit::Full {
            return Tab::new().label(t.label).when_some(n, |tab, n| tab.suffix(suffix(n)));
        }
        let tip: SharedString = match &n {
            Some(c) => format!("{} {c}", t.label).into(),
            None => t.label.clone(),
        };
        let icon = Icon::new(t.icon).small();
        // The open tab keeps its words; the rest shrink to their icon, with
        // the label as the tooltip and the accessible name.
        let inner = if i == selected {
            h_flex()
                .gap(px(TAB_ICON_GAP))
                .child(icon)
                .child(t.label.clone())
                .when_some(n, |r, n| r.child(suffix(n)))
                .into_any_element()
        } else {
            tab_icon_only(ElementId::Name(format!("fit-tab-tip:{i}").into()), t.icon, tip, false).into_any_element()
        };
        Tab::new().aria_label(t.label).child(inner)
    }))
}

/// How far a tab row that folds into a "More" menu has collapsed, from the
/// level [`Fit`] picked (`TabLevel::at(level, n_tabs)`). The order follows
/// the page's rule for a row that runs out of room: labels first (only the
/// open tab keeps its words, the rest are icons with a tooltip), then tabs
/// fold into "More" from the end, and last the open tab and "More" shrink
/// to icons. Both the instance page's bar and the server page's use it, so
/// a tab is never cut to its first letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabLevel {
    /// Tabs other than the open one are icons.
    pub icons: bool,
    /// How many tabs (from the end) are in "More".
    pub folds: usize,
    /// The open tab is an icon too, and "More" has no label.
    pub tiny: bool,
}

impl TabLevel {
    /// The highest level of a row of `n` tabs: all labels, icons, one fold
    /// per tab but the open one, then tiny.
    pub fn max(n: usize) -> usize {
        n + 1
    }

    pub fn at(level: usize, n: usize) -> Self {
        let l = level.min(Self::max(n));
        TabLevel { icons: l >= 1, folds: l.saturating_sub(1).min(n.saturating_sub(1)), tiny: l >= Self::max(n) }
    }
}

/// A tab that is only its icon (the label is its tooltip), the same size in
/// every row that shrinks tabs. `dialog`: no tooltips under an open dialog,
/// where GPUI can leave one stuck.
pub fn tab_icon_only(id: ElementId, icon: IconName, label: SharedString, dialog: bool) -> Stateful<Div> {
    div().id(id).flex().justify_center().w(px(TAB_ICON_W)).child(Icon::new(icon).small()).when(!dialog, move |d| {
        d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(w, cx))
    })
}

/// The "More" button of a tab row: what folded, as a menu that opens inside
/// the window (right edges aligned). `tiny`: just the dots, with "More (n)"
/// as the tooltip. `on_pick` gets the position in `items`.
pub fn tabs_more_button(
    id: &'static str,
    items: Vec<(SharedString, IconName)>,
    tiny: bool,
    dialog: bool,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_pick = Rc::new(on_pick);
    let name = format!("More ({})", items.len());
    Button::new(id)
        .ghost()
        .small()
        .when(tiny, |b| b.icon(IconName::Ellipsis).when(!dialog, |b| b.tooltip(name.clone())))
        .when(!tiny, |b| b.label(name.clone()).dropdown_caret(true))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            items.iter().enumerate().fold(menu, |m, (i, (label, icon))| {
                let pick = on_pick.clone();
                m.item(PopupMenuItem::new(label.clone()).icon(icon.clone()).on_click(move |_, window, cx| pick(i, window, cx)))
            })
        })
}

/// One option of a [`Segmented`] control. Built like gpui_kit's `Tab`
/// (`SegItem::new().label("Slim").disabled(busy)`), and an interactive
/// element itself, so drag-pick's `paint_option` can hook its press.
pub struct SegItem {
    base: Div,
    label: SharedString,
    disabled: bool,
    // Rail mode (`Segmented::rail`): the icon, the count, whether this is
    // an on/off toggle that is on, a count badge while collapsed, and a thin
    // separator before it.
    icon: Option<IconName>,
    // A loader's own logo, before the label.
    logo: Option<PickIcon>,
    count: Option<usize>,
    on: bool,
    badge: bool,
    gap_before: bool,
}

impl SegItem {
    pub fn new() -> Self {
        Self {
            base: div(),
            label: SharedString::default(),
            disabled: false,
            icon: None,
            logo: None,
            count: None,
            on: false,
            badge: false,
            gap_before: false,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn logo(mut self, logo: Option<PickIcon>) -> Self {
        self.logo = logo;
        self
    }

    pub fn count(mut self, count: Option<usize>) -> Self {
        self.count = count;
        self
    }

    /// A toggle that is on: shown like a picked option plus a thin ring, so
    /// it reads as combining with the picked one.
    pub fn toggled(mut self, on: bool) -> Self {
        self.on = on;
        self
    }

    /// Keep a count badge on the icon while collapsed (Updates).
    pub fn badge(mut self, badge: bool) -> Self {
        self.badge = badge;
        self
    }

    /// A thin separator before this option.
    pub fn gap_before(mut self) -> Self {
        self.gap_before = true;
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl InteractiveElement for SegItem {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

/// The control for choosing one of a few values (Classic or Slim, a loader,
/// a file format): a framed row of options, the chosen one in the selected
/// tint (`alpha::SELECTED` of primary, like `row_selected`), the others
/// muted with the quiet hover wash. Each option is a Tab stop with the
/// focus ring. Views (what a dialog shows) use `underline_tabs` instead.
/// Same builder as gpui_kit's segmented `TabBar`: `.child`/`.children` of
/// [`SegItem`]s, `.selected_index`, `.xsmall()`, `.on_click`.
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    items: Vec<SegItem>,
    selected: Option<usize>,
    xsmall: bool,
    rail: bool,
    wrap: bool,
    on_click: Option<Rc<dyn Fn(&usize, &mut Window, &mut App)>>,
}

impl Segmented {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self { id: id.into(), items: Vec::new(), selected: None, xsmall: false, rail: false, wrap: false, on_click: None }
    }

    /// Icon buttons in one rounded group: only the picked (or toggled-on)
    /// option shows its label and count, the rest are icons with a tooltip
    /// ("Label · count") and an `aria`-style name. Arrow keys move across it.
    pub fn rail(mut self) -> Self {
        self.rail = true;
        self
    }

    pub fn child(mut self, item: SegItem) -> Self {
        self.items.push(item);
        self
    }

    pub fn children(mut self, items: impl IntoIterator<Item = SegItem>) -> Self {
        self.items.extend(items);
        self
    }

    pub fn selected_index(mut self, ix: usize) -> Self {
        self.selected = Some(ix);
        self
    }

    /// Options that don't fit the width go on to more rows inside the
    /// frame, for a long set of choices (the skin preview's poses).
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// The smaller size, for controls inside list rows.
    pub fn xsmall(mut self) -> Self {
        self.xsmall = true;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let (fg, muted, border, wash) = (theme.foreground, theme.muted_foreground, theme.border, theme.list_hover);
        let tint = theme.primary.opacity(alpha::SELECTED);
        let (id, selected, xsmall, wrap, on_click) = (self.id, self.selected, self.xsmall, self.wrap, self.on_click);
        if self.rail {
            return rail_view(id, self.items, selected, on_click, cx).into_any_element();
        }
        // A row around the frame keeps it as wide as its options inside a
        // full-width column (a form field), instead of stretching.
        // Wrapping, the frame may shrink to the room it has.
        h_flex().when(wrap, |r| r.min_w_0().max_w_full()).child(
        h_flex()
            .id(id.clone())
            .map(|f| if wrap { f.flex_wrap().min_w_0() } else { f.flex_none() })
            .p(px(2.))
            .gap(px(2.))
            .border_1()
            .border_color(border)
            .rounded(px(crate::theme::RADIUS))
            .children(self.items.into_iter().enumerate().map(|(i, item)| {
                let on = selected == Some(i);
                let pick = on_click.clone();
                let SegItem { base, label, disabled, icon, logo, .. } = item;
                // Small: 26px options in a 32px frame, an input's height.
                base.id(ElementId::Integer(i as u64))
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded(px(crate::theme::RADIUS_SM))
                    .map(|el| if xsmall { el.h(px(20.)).px_2().text_xs() } else { el.h(px(26.)).px_2p5().text_sm() })
                    .when(on, |el| el.bg(tint).text_color(fg).font_weight(FontWeight::MEDIUM))
                    .when(!on && !disabled, |el| el.text_color(muted).hover(move |s| s.bg(wash).text_color(fg)))
                    .when(disabled, |el| el.text_color(muted).opacity(0.7))
                    .when(!disabled, |el| {
                        el.clickable(cx).on_click(move |_, window, cx| {
                            if let Some(f) = &pick {
                                f(&i, window, cx)
                            }
                        })
                    })
                    .when_some(icon, |el, icon| {
                        el.gap_1p5().child(Icon::new(icon).map(|i| if xsmall { i.xsmall() } else { i.small() }))
                    })
                    .when_some(logo.and_then(|l| l.icon()), |el, logo| {
                        el.gap_1p5().child(if xsmall { logo.xsmall() } else { logo.small() })
                    })
                    .child(label)
            })),
        )
        .into_any_element()
    }
}

/// The tooltip and accessible name of a rail option: "Label · count".
pub fn rail_tip(label: &str, count: Option<usize>) -> String {
    match count {
        Some(n) => format!("{label} · {n}"),
        None => label.to_string(),
    }
}

/// [`Segmented::rail`]: see there. The group is one rounded track with a
/// faint fill and no border; each button is 26px. A picked option (or a
/// toggle that is on) gets the selected tint and shows icon, label and
/// count; a toggle that is on also gets a 1px primary ring.
fn rail_view(
    id: ElementId,
    items: Vec<SegItem>,
    selected: Option<usize>,
    on_click: Option<Rc<dyn Fn(&usize, &mut Window, &mut App)>>,
    cx: &mut App,
) -> impl IntoElement {
    let theme = cx.theme();
    let (fg, muted, wash, primary) = (theme.foreground, theme.muted_foreground, theme.list_hover, theme.primary);
    let on_primary = theme.primary_foreground;
    let rem: f32 = theme.font_size.into();
    let tint = primary.opacity(alpha::SELECTED);
    let track = fg.opacity(0.06);
    let n = items.len();
    h_flex().child(
        h_flex()
            .id(id)
            .flex_none()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(crate::theme::RADIUS))
            .bg(track)
            .children(items.into_iter().enumerate().flat_map(|(i, item)| {
                let SegItem { base, label, disabled, icon, count, on: toggled, badge, gap_before, .. } = item;
                let on = selected == Some(i) || toggled;
                let pick = on_click.clone();
                let tip = rail_tip(&label, count);
                let tip2 = tip.clone();
                let sep = gap_before.then(|| div().flex_none().w_px().h(px(14.)).mx(px(2.)).bg(fg.opacity(0.18)).into_any_element());
                let el = base
                    .id(ElementId::Integer(i as u64))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    // 18px options in a 22px frame: the height of the small
                    // buttons and search box it sits beside in the toolbar.
                    .h(px(18.))
                    .px(px(7.))
                    .text_sm()
                    .rounded(px(crate::theme::RADIUS_SM))
                    .when(on, |el| el.bg(tint).text_color(fg).font_weight(FontWeight::MEDIUM))
                    // A toggle that is on: the same tint plus a 1px ring.
                    .when(on && toggled, |el| el.shadow(vec![BoxShadow::new(px(0.), px(0.), primary.opacity(0.5)).spread_radius(px(1.)).inset()]))
                    .when(!on && !disabled, |el| el.text_color(muted).hover(move |s| s.bg(wash).text_color(fg)))
                    .when(disabled, |el| el.text_color(muted).opacity(0.7))
                    .when(icon.is_some(), |el| {
                        el.child(div().relative().child(Icon::new(icon.unwrap()).small()).when(badge && !on && count.is_some_and(|c| c > 0), |d| {
                            // Anchored by its left edge so more digits grow to the
                            // right; the button's right padding (below) makes room.
                            d.child(count_badge(count.unwrap_or(0).to_string(), primary, on_primary, cx).absolute().top(px((RAIL_BADGE_TOP * rem).round())).left(px((RAIL_BADGE_LEFT * rem).round())))
                        }))
                    })
                    .when(badge && !on && count.is_some_and(|c| c > 0), |el| {
                        el.pr(px(7. + rail_badge_extra(count.unwrap_or(0), rem)))
                    })
                    .when(on, |el| {
                        // The label and count fade in when the option opens.
                        el.child(
                            h_flex()
                                .gap_1p5()
                                .child(label.clone())
                                .when_some(count, |el, c| el.child(div().text_xs().text_color(muted).child(c.to_string())))
                                .with_animation(
                                    ElementId::Name(format!("rail-open-{label}-{i}").into()),
                                    Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                                    |el, t| el.opacity(t),
                                ),
                        )
                    })
                    .when(!on, |el| {
                        el.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip2.clone()).build(w, cx))
                    })
                    .when(!disabled, |el| {
                        el.clickable(cx)
                            .on_click(move |_, window, cx| {
                                if let Some(f) = &pick {
                                    f(&i, window, cx)
                                }
                            })
                            // Arrow keys move across the rail; Enter / Space press.
                            .on_key_down(move |ev, window, cx| match ev.keystroke.key.as_str() {
                                "right" | "down" if i + 1 < n => {
                                    window.focus_next(cx);
                                    cx.stop_propagation();
                                }
                                "left" | "up" if i > 0 => {
                                    window.focus_prev(cx);
                                    cx.stop_propagation();
                                }
                                _ => {}
                            })
                    });
                [sep, Some(el.into_any_element())].into_iter().flatten()
            })),
    )
}

/// Pixel sizes of a [`count_badge`], all derived from the rem so the badge
/// scales with the zoom exactly like its digits (0.75 rem). A fixed pixel box
/// stops fitting the digits as soon as the zoom is not 100%. Whole pixels
/// only: a half-pixel box blurs the pill's edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadgeMetrics {
    /// Pill height (and minimum width: one digit is a circle).
    pub h: f32,
    /// Padding left and right of the digits.
    pub pad: f32,
    /// Width one more digit adds (the UI font's digits are all this wide).
    pub digit: f32,
}

pub fn badge_metrics(rem: f32) -> BadgeMetrics {
    // The digits are about 0.54 rem tall; the pill leaves an equal gap above
    // and below them, so its height has the same parity as the digits.
    let digits = (rem * BADGE_DIGIT_H).round();
    let gap = ((rem * BADGE_H - digits) / 2.).round().max(2.);
    BadgeMetrics { h: digits + 2. * gap, pad: (rem * BADGE_PAD).round().max(3.), digit: rem * BADGE_ADV }
}
const BADGE_DIGIT_H: f32 = 0.54;
const BADGE_H: f32 = 0.9333;
const BADGE_PAD: f32 = 0.2667;
const BADGE_ADV: f32 = 0.41;

/// A small solid count badge (the orange number on an icon): one digit is a
/// circle, more digits widen it into a pill. Never wraps, never shrinks, so
/// a count of any length stays on one line. Callers position it. `on_fill` is
/// the theme's own text colour for the fill (`primary_foreground` on
/// `primary`): a light theme colour gets dark digits, a dark one white, as the
/// theme's filled buttons do, so the number is readable in every theme.
/// Used by the rail's Updates icon and the History button, so both read alike
/// at every zoom.
///
/// It is painted by hand, not laid out: a layout puts the pill and the text
/// at whatever fractional pixel its parents land on, and the font's own
/// ascent then leaves the digits a pixel high or low depending on the zoom
/// and the place. Here the pill snaps to whole pixels and the digits' top and
/// bottom are placed from the font's cap height, so the gap above and below
/// is the same everywhere.
pub fn count_badge(text: impl Into<SharedString>, fill: Hsla, on_fill: Hsla, cx: &App) -> Div {
    let rem: f32 = cx.theme().font_size.into();
    let m = badge_metrics(rem);
    let text: SharedString = text.into();
    let n = text.chars().count();
    let w = count_badge_width(n, rem);
    let font_size = px(rem * 0.75);
    div().flex_none().w(px(w)).h(px(m.h)).child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let s = window.scale_factor();
                let snap = |v: Pixels| px((f32::from(v) * s).round() / s);
                let origin = point(snap(bounds.origin.x), snap(bounds.origin.y));
                let size = size(px(w), px(m.h));
                window.paint_quad(PaintQuad { corner_radii: (px(m.h / 2.)).into(), ..gpui::fill(Bounds { origin, size }, fill) });
                let mut font = window.text_style().font();
                font.weight = FontWeight::BOLD;
                let ts = window.text_system().clone();
                let cap = ts.cap_height(ts.resolve_font(&font), font_size);
                let run = TextRun { len: text.len(), font, color: on_fill, background_color: None, underline: None, strikethrough: None };
                let line = ts.shape_line(text.clone(), font_size, &[run], None);
                // Digit ink: `cap` rows tall, standing on the baseline. Put
                // the same number of rows above and below it (the extra row
                // of an odd gap goes below, where the eye forgives it).
                let cap_px = (f32::from(cap) * s).round() / s;
                let top_gap = ((m.h - cap_px) / 2.).floor();
                let baseline = origin.y + px(top_gap + cap_px);
                let x = origin.x + (px(w) - line.width) / 2.;
                // Line height = ascent + descent, so the baseline sits `ascent` below the origin.
                let _ = line.paint(point(x, baseline - line.ascent), line.ascent + line.descent, TextAlign::default(), None, window, cx);
            },
        )
        .size_full(),
    )
}

/// Width of a [`count_badge`] holding `n` digits.
fn count_badge_width(n: usize, rem: f32) -> f32 {
    let m = badge_metrics(rem);
    let digits = n.max(1) as f32;
    (digits * m.digit + 2. * m.pad).round().max(m.h)
}

/// Where a rail badge starts, from its icon's left edge and top (in rems).
const RAIL_BADGE_LEFT: f32 = 0.6;
const RAIL_BADGE_TOP: f32 = -0.2;

/// Extra right padding a rail button needs so its badge (starting 0.6 rem into
/// the 1 rem icon) doesn't reach the next button.
pub fn rail_badge_extra(count: usize, rem: f32) -> f32 {
    // The badge is as wide as the count has digits, not as the count is big.
    let digits = count.to_string().len();
    (RAIL_BADGE_LEFT * rem + count_badge_width(digits, rem) - rem - rem * 0.4667).max(0.)
}

/// Buttons inside a clickable header that opens and closes its section
/// (Restore, Delete, Open folder): their clicks stop here, so pressing
/// one doesn't also fold or unfold the section.
pub fn row_actions(id: impl Into<ElementId>) -> Stateful<Div> {
    h_flex().id(id).flex_none().gap_2().on_click(|_, _, cx| cx.stop_propagation())
}

/// A row's action that shows only while the row (`.group(row)`) is hovered
/// or the action has keyboard focus: a Follow button, a hide ✕, a ⋯ menu.
/// It stays laid out, so nothing moves when it appears. A hidden element
/// drops out of the Tab order, so this one is see-through instead and Tab
/// still reaches it. `id` keeps its focus between frames.
pub fn reveal_on_hover(row: impl Into<SharedString>, id: impl Into<ElementId>, el: impl IntoElement, window: &mut Window, cx: &mut App) -> Div {
    let focus = window.use_keyed_state(id, cx, |_, cx| cx.focus_handle().tab_stop(false)).read(cx).clone();
    let shown = focus.contains_focused(window, cx);
    let row = row.into();
    div().flex_none().track_focus(&focus).when(!shown, |d| d.opacity(0.).group_hover(row, |s| s.opacity(1.))).child(el)
}

/// Faces side by side, each overlapping the one before by a third, with a
/// ring in `ring` (the background they sit on) so the edges stay apart.
/// `corner` is the faces' own corner radius: the ring follows it, so a
/// square head's corners don't poke out of a round ring.
/// Every face but the last sits in a slot two thirds its width and spills
/// out under the next one (a negative margin would leave the stack with no
/// width of its own, and the text beside it would run over the faces).
pub fn face_stack(faces: Vec<AnyElement>, ring: Hsla, size: Rems, corner: Pixels) -> Div {
    let last = faces.len().saturating_sub(1);
    h_flex().flex_none().children(faces.into_iter().enumerate().map(|(i, f)| {
        div()
            .flex_none()
            .when(i < last, |d| d.w(rems(0.68 * size.0)))
            .child(div().flex_none().rounded(corner + px(2.)).border_2().border_color(ring).child(f))
    }))
}

/// The focus ring: 2px in the theme's `ring` color, just inside the edge
/// (an outer shadow would show through see-through elements as a fill).
/// For a custom `.focus_visible(..)` style; `clickable` already adds it.
pub fn focus_shadow(cx: &App) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(0.), cx.theme().ring).spread_radius(px(2.)).inset()]
}

/// The theme's focus ring on `el` when `focused`.
pub fn focus_ring<E: Styled>(el: E, focused: bool, cx: &App) -> E {
    if !focused {
        return el;
    }
    el.shadow(focus_shadow(cx))
}

/// A hand-built clickable element (a div with an id and `on_click`):
/// a pointer cursor, a Tab stop, and the focus ring while it has keyboard
/// focus. GPUI runs its `on_click` on Enter or Space when focused.
pub fn clickable<E: InteractiveElement + Styled>(el: E, cx: &App) -> E {
    let ring = focus_shadow(cx);
    el.cursor_pointer().tab_index(0).focus_visible(move |s| s.shadow(ring))
}

/// [`clickable`] for an element whose ring would sit on its own content: an
/// image fills the inset ring (only the corners show), a bare text link gives
/// it no air. This adds 4px/2px of padding and takes the same back with a
/// negative margin, so nothing moves, and the ring then runs around the
/// content. Use it for icons, text links and mod names.
pub fn clickable_roomy<E: InteractiveElement + Styled>(el: E, cx: &App) -> E {
    clickable(el, cx).px(px(4.)).py(px(2.)).mx(px(-4.)).my(px(-2.)).rounded(crate::theme::radius_sm())
}

/// `widgets::clickable` as a method: `div().id(..).clickable(cx).on_click(..)`.
pub trait Clickable: InteractiveElement + Styled + Sized {
    fn clickable(self, cx: &App) -> Self {
        clickable(self, cx)
    }

    /// See [`clickable_roomy`].
    fn clickable_roomy(self, cx: &App) -> Self {
        clickable_roomy(self, cx)
    }
}

impl<E: InteractiveElement + Styled> Clickable for E {}

/// A person with no face to show: their initial on a tinted tile (`color`'s
/// tint). History's rows and the sync cards use it.
pub fn letter_tile(label: &str, color: Hsla, size: Rems, cx: &App) -> AnyElement {
    let initial: String = label.chars().find(|c| c.is_alphanumeric()).into_iter().flat_map(char::to_uppercase).collect();
    div()
        .flex_none()
        .size(size)
        .rounded(cx.theme().radius)
        .bg(color.opacity(alpha::TINT * 2.))
        // Worked out on the muted fill the tile usually sits on (the worse
        // case in both themes), so the initial reads at 4.5:1 or more.
        .text_color(crate::theme::ink_on(color, cx.theme().muted, alpha::TINT * 2.))
        .text_size(rems(size.0 * 0.5))
        .font_semibold()
        // The UI font's tall ascent leaves a centred capital about 4% of the
        // tile low (measured); the padding lifts it to the middle.
        .pb(rems(size.0 * 0.07))
        .flex()
        .items_center()
        .justify_center()
        .child(initial)
        .into_any_element()
}

/// A chip: `color` text (darkened on light themes, see `theme::chip_ink`) on a
/// faint fill of it, no border, the small radius. gpui_kit's xsmall tag size; `.small()` still works.
pub fn chip(color: Hsla) -> gpui_kit::component::tag::Tag {
    gpui_kit::component::tag::Tag::custom(color.opacity(alpha::TINT), crate::theme::chip_ink(color), gpui_kit::transparent_black())
        .xsmall()
        .flex_none()
        // A count or label in a chip stays on one line, however long.
        .whitespace_nowrap()
        .rounded(crate::theme::radius_sm())
        .map(chip_pad)
}

/// A chip's vertical padding: gpui_kit's tag total, a pixel less above than
/// below. Centred as laid out, the UI font's tall ascent leaves capitals
/// about a pixel low; this lifts the label to the middle.
pub fn chip_pad<E: Styled>(el: E) -> E {
    el.pt(px(1.)).pb(px(3.))
}

/// A hand-built chip sized by its text (no vertical padding of its own):
/// the same height as `chip`, its label lifted to the middle like it.
pub fn chip_lift<E: Styled>(el: E) -> E {
    el.h(rems(1.2)).pb(px(2.)).whitespace_nowrap()
}

/// CurseForge's pick for a project ("Hidden gem", "Popular", "Sponsored",
/// see `cf::Mod::featured`), as a chip beside its name.
pub fn featured_chip(m: &hopper::cf::Mod, cx: &App) -> Option<AnyElement> {
    let label = m.featured()?;
    let theme = cx.theme();
    let (icon, color) = match label {
        "Hidden gem" => (IconName::Gem, theme.info),
        "Popular" => (IconName::Flame, theme.warning),
        _ => (IconName::Megaphone, theme.muted_foreground),
    };
    Some(
        chip(color)
            .child(h_flex().gap_1().child(Icon::new(icon).xsmall()).child(label))
            .into_any_element(),
    )
}

/// "Server files" chip for a pack version that ships a server pack (see
/// `cf::File::has_server_files`), for every list of pack versions.
/// `id` keeps its tooltip apart from other chips on the row.
pub fn server_files_chip(id: impl Into<SharedString>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .child(
            chip(theme.info)
                .child(h_flex().gap_1().child(Icon::new(IconName::Server).xsmall()).child("Server files")),
        )
        .tooltip(|w, cx| {
            gpui_kit::component::tooltip::Tooltip::new("This version has a server pack").build(w, cx)
        })
        .into_any_element()
}

/// "One file for many Minecraft versions (1.20.5 to 26.2)": the line under a
/// file's name in the Files tab and in the install box (`text` comes from
/// `cf::File::many_versions_text`, so both apps word it the same). Wraps
/// under its icon in a narrow panel instead of being cut off. The ink is the
/// chips' (darkened on light themes): plain info blue is only 3.8:1 there.
pub fn many_versions_line(text: impl Into<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .gap_1()
        .items_start()
        .text_xs()
        .text_color(crate::theme::chip_ink(theme.info))
        .child(Icon::new(IconName::Layers).xsmall().flex_none().mt(px(1.)))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// A tinted bar across a page with an icon at its start, for a notice or
/// an offer (`color`: info blue, warning…); add its text and buttons.
pub fn notice_bar(color: Hsla, icon: IconName, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .px_4()
        .py_2()
        .gap_3()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(color.opacity(0.3))
        .bg(color.opacity(0.08))
        .child(Icon::new(icon).small().flex_none().text_color(color))
}

/// The words of a notice that has a button (or more) beside them. They
/// take the room left and wrap by words, but never get narrower than half
/// the row: a row too narrow for both wraps (see [`notice_row`]) and the
/// button drops under the words, instead of the words being squeezed to one
/// letter a line when a zoomed-in page leaves them no room. Half the row,
/// not a fixed size, so it can't overflow a narrow box.
pub fn notice_text(text: impl IntoElement) -> Div {
    notice_words(text).text_sm()
}

/// [`notice_text`] in the size its row already sets (a dialog's warning, a
/// card's note): the words wrap by words beside a button, never narrower than
/// half the row. Put `.flex_wrap()` on the row so the button can drop under.
pub fn notice_words(text: impl IntoElement) -> Div {
    div().flex_1().min_w(relative(0.5)).child(text)
}

/// A row of [`notice_text`] and its buttons: the buttons wrap under the
/// words when the row is too narrow for both.
pub fn notice_row() -> Div {
    h_flex().flex_wrap().items_center().gap_x_3().gap_y_2()
}

/// What a closed notice leaves behind.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Its title as a one-line chip with "Show": problems and warnings, so
    /// the player never loses track of one.
    Chip,
    /// Nothing: tips and offers.
    Gone,
}

/// A notice (a `callout`, a `notice_bar` or a hand-built box) with a ✕ in
/// its top-right corner. `key` (`hopper::settings::notice_key`) remembers
/// the closing per place and per what the notice says, so a changed notice
/// shows again. `None` when it is closed and leaves nothing.
pub fn closable_notice<E, V: 'static>(
    body: E,
    key: String,
    closed: Closed,
    title: impl Into<SharedString>,
    color: Hsla,
    store: &Entity<crate::store::Store>,
    cx: &Context<V>,
) -> Option<AnyElement>
where
    E: Styled + ParentElement + IntoElement,
{
    let id = SharedString::from(format!("notice-{key}"));
    let store = store.clone();
    // Not every view redraws when the store changes: tell this one.
    let view = cx.entity_id();
    if store.read(cx).notice_hidden(&key) {
        return (closed == Closed::Chip).then(|| {
            h_flex()
                .child(
                    clickable(
                        h_flex()
                            .id(id)
                            .flex_none()
                            .gap_1p5()
                            .px_2()
                            .map(chip_pad)
                            .rounded(crate::theme::radius_sm())
                            .bg(color.opacity(alpha::TINT))
                            .text_xs()
                            .text_color(crate::theme::chip_ink(color))
                            .child(Icon::new(IconName::TriangleAlert).xsmall())
                            .child(title.into())
                            .child(div().opacity(0.6).child("·"))
                            .child(div().font_semibold().child("Show")),
                        cx,
                    )
                    .hover(|s| s.bg(color.opacity(alpha::TINT * 2.)))
                    .on_click(move |_, _, cx| {
                        store.update(cx, |s, cx| s.show_notice(&key, cx));
                        cx.notify(view);
                    })
                )
                .into_any_element()
        });
    }
    Some(
        body.relative()
            .pr_10()
            .child(
                div().absolute().top_2().right_2().child(
                    Button::new(id)
                        .xsmall()
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("Dismiss")
                        .on_click(move |_, _, cx| {
                            store.update(cx, |s, cx| s.hide_notice(&key, cx));
                            cx.notify(view);
                        }),
                ),
            )
            .into_any_element(),
    )
}

/// One line of a summary ("242 mods: 17 added…"): a tinted icon, `body`,
/// and "Show ›" / "Hide ⌄" at the end when it opens a list (`open` is
/// `Some`). Add the click with `.on_click`.
pub fn summary_row(
    id: impl Into<ElementId>,
    icon: IconName,
    color: Hsla,
    body: impl IntoElement,
    open: Option<bool>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (muted, accent) = (theme.muted_foreground, theme.primary);
    h_flex()
        .id(id)
        .gap_2p5()
        .py_1()
        .text_sm()
        .child(
            div()
                .flex_none()
                .size(rems(1.25))
                .rounded(crate::theme::radius_sm())
                .bg(color.opacity(alpha::TINT))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).xsmall().text_color(color)),
        )
        .child(h_flex().flex_1().min_w_0().gap_1p5().flex_wrap().child(body))
        .when_some(open, |r, open| {
            clickable(r, cx)
                .hover(move |s| s.text_color(crate::theme::ink(accent)))
                .child(
                    h_flex()
                        .flex_none()
                        .gap_0p5()
                        .text_xs()
                        .text_color(if open { accent } else { muted })
                        .child(if open { "Hide" } else { "Show" })
                        .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall()),
                )
        })
}

/// The list a [`summary_row`] opens, indented under it.
pub fn expand_area(cx: &App) -> Div {
    v_flex()
        .ml(rems(1.9))
        .mb_2()
        .pt_2()
        .gap_2()
        .border_t_1()
        .border_color(cx.theme().border)
}

/// A small round status dot (a server's state: green running, grey
/// stopped, red crashed).
pub fn status_dot(color: Hsla) -> Div {
    div().flex_none().size_2().rounded_full().bg(color)
}

/// A soft colored glow under `el` (a button), stronger on glass themes.
pub fn glow(el: impl IntoElement, color: Hsla, cx: &App) -> Div {
    let strength = if glass(cx) { 0.55 } else { 0.3 };
    div()
        .flex_none()
        .rounded(cx.theme().radius)
        .shadow(vec![
            BoxShadow::new(px(0.), px(6.), color.opacity(strength)).blur_radius(px(20.)),
        ])
        .child(el)
}

/// A tiny line chart of `values` (oldest first), scaled to `max` (or to
/// the largest value when `max` is 0), with a faint fill under the line.
pub fn sparkline(values: Vec<f32>, max: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if values.len() < 2 {
                return;
            }
            let top = if max > 0.0 {
                max
            } else {
                values.iter().cloned().fold(0.0, f32::max).max(1.0)
            };
            let (w, h) = (bounds.size.width, bounds.size.height);
            let step = w / (values.len() - 1) as f32;
            let at = |i: usize, v: f32| {
                let y = 1.0 - (v / top).clamp(0.0, 1.0);
                point(
                    bounds.origin.x + step * i as f32,
                    bounds.origin.y + px(2.) + (h - px(4.)) * y,
                )
            };
            let mut fill = PathBuilder::fill();
            fill.move_to(point(bounds.origin.x, bounds.origin.y + h));
            for (i, v) in values.iter().enumerate() {
                fill.line_to(at(i, *v));
            }
            fill.line_to(point(bounds.origin.x + w, bounds.origin.y + h));
            fill.close();
            if let Ok(p) = fill.build() {
                window.paint_path(
                    p,
                    linear_gradient(
                        180.,
                        linear_color_stop(color.opacity(0.3), 0.),
                        linear_color_stop(color.opacity(0.), 1.),
                    ),
                );
            }
            let mut line = PathBuilder::stroke(px(1.5));
            line.move_to(at(0, values[0]));
            for (i, v) in values.iter().enumerate().skip(1) {
                line.line_to(at(i, *v));
            }
            if let Ok(p) = line.build() {
                window.paint_path(p, color);
            }
        },
    )
    .w_full()
    .h(rems(2.25))
}

/// A full-width dropdown button listing `items` (label, checked).
pub fn picker(
    id: impl Into<ElementId>,
    label: String,
    items: Vec<(String, bool)>,
    rem: Pixels,
    on_pick: Rc<dyn Fn(usize, &mut Window, &mut App)>,
) -> impl IntoElement {
    picker_with(id, label, None, items.into_iter().map(|(l, c)| (l, c, None)).collect(), rem, on_pick)
}

/// What a [`picker_with`] entry shows before its name: a single-color
/// logo (asset path and color) or a picture file.
#[derive(Clone)]
pub enum PickIcon {
    Svg(&'static str, Hsla),
    Image(std::path::PathBuf),
}

impl PickIcon {
    fn icon(&self) -> Option<Icon> {
        match self {
            PickIcon::Svg(path, color) => Some(Icon::new(IconName::Box).path(*path).text_color(*color)),
            PickIcon::Image(_) => None,
        }
    }
}

/// [`picker`] with an icon or picture beside each entry, and the picked
/// one's logo on the button.
pub fn picker_with(
    id: impl Into<ElementId>,
    label: String,
    lead: Option<PickIcon>,
    items: Vec<(String, bool, Option<PickIcon>)>,
    rem: Pixels,
    on_pick: Rc<dyn Fn(usize, &mut Window, &mut App)>,
) -> impl IntoElement {
    picker_sized(id, label, lead, items, rem, on_pick, false)
}

/// [`field_picker`] with a logo before the picked value.
pub fn field_picker_with(
    id: impl Into<ElementId>,
    label: String,
    lead: Option<PickIcon>,
    items: Vec<(String, bool)>,
    rem: Pixels,
    on_pick: Rc<dyn Fn(usize, &mut Window, &mut App)>,
) -> impl IntoElement {
    picker_sized(id, label, lead, items.into_iter().map(|(l, c)| (l, c, None)).collect(), rem, on_pick, true)
}

/// [`picker`] at a text input's full height, for dialog forms where it
/// sits in a column of inputs (New instance, New server).
pub fn field_picker(
    id: impl Into<ElementId>,
    label: String,
    items: Vec<(String, bool)>,
    rem: Pixels,
    on_pick: Rc<dyn Fn(usize, &mut Window, &mut App)>,
) -> impl IntoElement {
    picker_sized(id, label, None, items.into_iter().map(|(l, c)| (l, c, None)).collect(), rem, on_pick, true)
}

fn picker_sized(
    id: impl Into<ElementId>,
    label: String,
    lead: Option<PickIcon>,
    items: Vec<(String, bool, Option<PickIcon>)>,
    rem: Pixels,
    on_pick: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    field: bool,
) -> impl IntoElement {
    Button::new(id)
        .outline()
        .map(|b| if field { b } else { b.small() })
        .w_full()
        // Logo and name as one child, so the caret's spacing keeps them
        // together on the left.
        .map(|b| match lead.and_then(|l| l.icon()) {
            Some(i) => b.child(
                h_flex()
                    .min_w_0()
                    .gap_1p5()
                    .child(i.small().flex_none())
                    .child(div().min_w_0().truncate().child(label)),
            ),
            // Truncates instead of pushing the caret out of a narrow row.
            None => b.child(div().min_w_0().truncate().child(label)),
        })
        .dropdown_caret(true)
        .dropdown_menu(move |menu: PopupMenu, _, _| {
            let mut menu = menu
                .min_w(rems(13.).to_pixels(rem))
                .max_h(rems(26.).to_pixels(rem))
                .scrollable(true);
            // Still being fetched: say so rather than open empty.
            if items.is_empty() {
                menu = menu.item(PopupMenuItem::new("Loading versions…").disabled(true));
            }
            for (ix, (l, checked, icon)) in items.iter().enumerate() {
                let f = on_pick.clone();
                let item = match icon {
                    Some(PickIcon::Image(path)) => {
                        let (path, l) = (path.clone(), l.clone());
                        PopupMenuItem::element(move |_, _| {
                            h_flex()
                                .gap_2()
                                .child(img(path.clone()).size(rems(1.25)).rounded(crate::theme::radius_sm()).flex_none())
                                .child(l.clone())
                        })
                    }
                    Some(i) => PopupMenuItem::new(l.clone()).when_some(i.icon(), |it, i| it.icon(i)),
                    None => PopupMenuItem::new(l.clone()),
                };
                menu = menu.item(item.checked(*checked).on_click(move |_, w, cx| f(ix, w, cx)));
            }
            menu
        })
}

/// A small filter dropdown ("Side ▾"): `name` while the first (no filter)
/// option is picked, else the picked option; a check by the picked one.
pub fn filter_menu(
    id: impl Into<ElementId>,
    name: &'static str,
    options: Vec<&'static str>,
    picked: usize,
    on_pick: Rc<dyn Fn(usize, &mut Window, &mut App)>,
) -> impl IntoElement {
    let label = match options.get(picked).filter(|_| picked != 0) {
        Some(o) => o.to_string(),
        None => name.to_string(),
    };
    Button::new(id)
        .small()
        .outline()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu(move |menu: PopupMenu, _, _| {
            options.iter().enumerate().fold(menu.label(name), |m, (ix, l)| {
                let f = on_pick.clone();
                m.item(PopupMenuItem::new(*l).checked(ix == picked).on_click(move |_, w, cx| f(ix, w, cx)))
            })
        })
}

/// One of the filters [`filters_menu`] folds together: its name, its
/// options (the first means no filter), the picked one and what a pick does.
pub struct FilterGroup {
    pub name: &'static str,
    pub options: Vec<&'static str>,
    pub picked: usize,
    pub on_pick: Rc<dyn Fn(usize, &mut Window, &mut App)>,
}

/// Several [`filter_menu`]s as one "Filters ▾" button, for a toolbar with
/// no room left for each: the same choices, a section per filter. Says
/// how many filters are on, so a narrowed list isn't a surprise.
pub fn filters_menu(id: impl Into<ElementId>, groups: Vec<FilterGroup>) -> impl IntoElement {
    let on = groups.iter().filter(|g| g.picked != 0).count();
    let label = if on > 0 { format!("Filters {on}") } else { "Filters".to_string() };
    let groups = Rc::new(groups);
    Button::new(id)
        .small()
        .outline()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu(move |menu: PopupMenu, _, _| {
            groups.iter().enumerate().fold(menu, |m, (gi, g)| {
                let m = if gi > 0 { m.separator() } else { m };
                g.options.iter().enumerate().fold(m.label(g.name), |m, (ix, l)| {
                    let f = g.on_pick.clone();
                    m.item(PopupMenuItem::new(*l).checked(ix == g.picked).on_click(move |_, w, cx| f(ix, w, cx)))
                })
            })
        })
}

/// "332.8K downloads".
pub fn downloads_label(count: f64) -> String {
    match count as u64 {
        n if n >= 1_000_000 => format!("{:.1}M downloads", n as f64 / 1e6),
        n if n >= 1_000 => format!("{:.1}K downloads", n as f64 / 1e3),
        n => format!("{n} downloads"),
    }
}

/// The page of the modpack an instance came from, as CurseForge or
/// Modrinth shows it: name, author, summary and the full description, with
/// a button to the site. `None` while nothing has been asked for yet.
/// Without `head`, only the description (the instance banner has the rest).
/// `desc` draws the description, its GIFs playing: give it the pack with
/// `DescView::show_pack` first.
pub fn pack_page(
    page: Option<&crate::store::PackPage>,
    icon: Option<&Path>,
    desc: &Entity<DescView>,
    head: bool,
    cx: &App,
) -> AnyElement {
    use crate::store::PackPage;
    use gpui_kit::assets::IconName;
    use gpui_kit::component::h_flex;
    let theme = cx.theme();
    let m = match page {
        Some(PackPage::Ready(m, ..)) => m,
        Some(PackPage::Failed(e)) => {
            return caption(format!("Couldn't load the pack's page: {}", hopper::plain_error::plain(format!("{e}"))), cx).into_any_element();
        }
        _ => return caption("Loading the pack's page…", cx).into_any_element(),
    };
    let site = if m.modrinth.is_some() { "Modrinth" } else { "CurseForge" };
    let url = m.page();
    let downloads = downloads_label(m.download_count);
    v_flex()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.foreground.opacity(0.025))
        .when(head, |c| c.child(
            h_flex()
                .gap_4()
                .p_4()
                .items_center()
                .border_b_1()
                .border_color(theme.border)
                .child(thumb(icon, rems(3.5), cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().text_lg().font_weight(FontWeight::BOLD).truncate().child(m.name.clone()))
                                .child(pill(site, theme.primary, false)),
                        )
                        .child(caption(
                            format!("by {} · {downloads}", m.author()),
                            cx,
                        ))
                        .when(!m.summary.is_empty(), |c| {
                            c.child(div().text_sm().line_clamp(2).child(m.summary.clone()))
                        }),
                )
                .child(
                    Button::new("pack-site")
                        .small()
                        .outline()
                        .text_color(site_color(m.modrinth.is_some()))
                        .icon(IconName::ExternalLink)
                        .label(format!("Open on {site}"))
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                ),
        ))
        .child(div().p_4().child(desc.clone()))
        .into_any_element()
}

/// `md` with each image in `failed` (by key) replaced by its alt text, so a
/// picture that can't be fetched leaves its words (still inside its link)
/// instead of an invisible link.
fn failed_images_as_alt(md: &str, failed: &[&str]) -> String {
    let mut out = md.to_string();
    for key in failed {
        let tail = format!("](<{key}>)");
        let mut from = 0;
        while let Some(rel) = out[from..].find(&tail) {
            let end = from + rel + tail.len();
            let close = from + rel;
            let Some(start) = out[..close].rfind("![") else { break };
            let alt = out[start + 2..close].trim();
            let alt = if alt.is_empty() { "image" } else { alt };
            let alt = alt.to_string();
            out.replace_range(start..end, &alt);
            from = start + alt.len();
        }
    }
    out
}

/// A 1x1 transparent PNG: what a description image shows until the store
/// has cached it (GPUI would otherwise fetch it itself, uncached).
fn blank_image() -> Arc<Image> {
    static BLANK: OnceLock<Arc<Image>> = OnceLock::new();
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0b, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60,
        0x00, 0x02, 0x00, 0x00, 0x05, 0x00, 0x01, 0x7a, 0x5e, 0xab, 0x3f, 0x00, 0x00, 0x00, 0x00,
        0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    BLANK
        .get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, PNG.to_vec())))
        .clone()
}

/// The pixel size of a local image, read from its header once per path.
pub fn image_size(path: &Path) -> Option<(u32, u32)> {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    static SIZES: OnceLock<Mutex<HashMap<PathBuf, Option<(u32, u32)>>>> = OnceLock::new();
    let mut sizes = SIZES.get_or_init(Default::default).lock().ok()?;
    *sizes
        .entry(path.to_path_buf())
        // SVGs (shields, badge sets) have no pixels to read: use their own size.
        .or_insert_with(|| image::image_dimensions(path).ok().or_else(|| hopper::imgcache::svg_size(path)))
}

/// A bar over author-written text (changelogs, descriptions) that isn't in
/// English: translate it on this PC, see how far along that is, or go back
/// to the original. `what` names the text ("This changelog"). Nothing shows
/// (and nothing is detected) unless translation is on in Settings.
///
/// The texts themselves show translated through
/// `store.translations().shown(md)`.
pub fn translate_bar(
    id: impl Into<SharedString>,
    what: &str,
    texts: Vec<SharedString>,
    store: &Entity<crate::store::Store>,
    cx: &App,
) -> Option<AnyElement> {
    use crate::translation::BarState;
    let s = store.read(cx);
    if !s.settings().translate || texts.iter().all(|t| t.trim().is_empty()) {
        return None;
    }
    let tr = s.translations();
    let lang = tr.lang(&texts)?;
    let installed = hopper::translate::installed(lang);
    let always = s.settings().translate_always.iter().any(|c| c == lang.code);
    let download = s.tr_download(lang);
    // "Always translate": straight to English once the model is here.
    if always && installed && download.is_none() && !tr.asked(&texts) {
        tr.request(texts.iter().map(|t| t.to_string()).collect(), lang);
    }
    let state = match &download {
        Some(j) if j.done => BarState::Failed(j.error.clone().unwrap_or_default()),
        Some(j) => BarState::Downloading(j.progress),
        None => tr.bar(&texts),
    };
    let id: SharedString = id.into();
    let theme = cx.theme();
    let color = theme.info;
    let texts = Rc::new(texts);
    let start = {
        let (store, texts) = (store.clone(), texts.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            store.read(cx).translations().clear_failed(&texts);
            let t = texts.iter().map(|t| t.to_string()).collect();
            store.update(cx, |s, cx| s.tr_start(t, lang, cx));
        }
    };
    let busy = |label: String| {
        h_flex()
            .gap_2()
            .child(gpui_kit::component::spinner::Spinner::new().small())
            .child(div().text_sm().child(label))
    };
    // Text first, controls after it; they wrap under it in a narrow panel.
    let row = || h_flex().flex_1().min_w_0().flex_wrap().gap_x_3().gap_y_1();
    let text = |t: String| div().flex_1().min_w(rems(12.)).text_sm().child(t);
    let body = match state {
        BarState::Idle => row()
            .child(text(format!("{what} is in {}.", lang.name)))
            .child(
                gpui_kit::component::checkbox::Checkbox::new(SharedString::from(format!("{id}-always")))
                    .label(format!("Always translate {}", lang.name))
                    .small()
                    .checked(always)
                    .on_click({
                        let (store, texts) = (store.clone(), texts.clone());
                        move |v: &bool, _, cx| {
                            let v = *v;
                            store.update(cx, |s, cx| {
                                // Ticking it translates what's shown now too.
                                if v {
                                    s.tr_start(texts.iter().map(|t| t.to_string()).collect(), lang, cx);
                                }
                                s.update_settings(
                                    |st| {
                                        st.translate_always.retain(|c| c != lang.code);
                                        if v {
                                            st.translate_always.push(lang.code.to_string());
                                        }
                                    },
                                    cx,
                                )
                            });
                        }
                    }),
            )
            .child(
                Button::new(SharedString::from(format!("{id}-go")))
                    .label(if installed {
                        "Translate".to_string()
                    } else {
                        format!("Translate ({} MB download)", lang.download >> 20)
                    })
                    .when(!installed, |b| {
                        b.tooltip(format!(
                            "Downloads the {} to English model once from Hugging Face. Translation runs on this PC; no text is sent anywhere.",
                            lang.name
                        ))
                    })
                    .outline()
                    .small()
                    .on_click(start),
            )
            .into_any_element(),
        BarState::Downloading(p) => busy(match p {
            Some(p) => format!("Downloading the {} model, {:.0}%", lang.name, p * 100.),
            None => format!("Downloading the {} model", lang.name),
        })
        .into_any_element(),
        BarState::Working => busy("Translating on this PC".into()).into_any_element(),
        BarState::Done => row()
            .child(text(format!(
                "Translated from {} on this PC. Machine translation can get game terms wrong.",
                lang.name
            )))
            .child(
                Button::new(SharedString::from(format!("{id}-orig")))
                    .label("Show original")
                    .ghost()
                    .small()
                    .on_click({
                        let (store, texts) = (store.clone(), texts.clone());
                        move |_, _, cx| store.read(cx).translations().show_original(&texts)
                    }),
            )
            .into_any_element(),
        BarState::Failed(e) => row()
            .child(text(format!("Couldn't translate: {}", hopper::plain_error::plain(format!("{e}")))).text_color(theme.danger))
            .child(
                Button::new(SharedString::from(format!("{id}-retry")))
                    .label("Try again")
                    .outline()
                    .small()
                    .on_click(start),
            )
            .into_any_element(),
    };
    Some(
        h_flex()
            .id(id)
            .w_full()
            .gap_2()
            .px_3()
            .py_1p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(color.opacity(0.3))
            .bg(color.opacity(0.08))
            .child(Icon::new(IconName::Languages).small().text_color(color))
            .child(body)
            .into_any_element(),
    )
}

/// How long until an animated image of this description (one the store
/// decoded, see `Store::want_anim`) shows its next frame: when the page
/// showing it should redraw.
pub fn description_wait(images: &[String], store: &crate::store::Store) -> Option<std::time::Duration> {
    images.iter().filter_map(|k| store.anim(k)).map(|c| c.wait_now()).min()
}

/// Opens a project a description link points at (the link as clicked, and
/// as read), where it was clicked. The page resolves it, so it can show the
/// project's panel at once while the lookup runs.
pub type OnProject = Arc<dyn Fn(String, hopper::source::ProjectLink, &mut Window, &mut App) + Send + Sync>;

/// A link in a description: a CurseForge or Modrinth project page opens
/// that project in Hopper (`on_project`, else Browse); anything else, or a
/// project that can't be found, opens in the browser.
pub fn open_desc_link(
    url: &str,
    on_project: Option<OnProject>,
    store: &Entity<crate::store::Store>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(link) = hopper::source::project_link(url) else {
        cx.open_url(url);
        return;
    };
    if let Some(f) = on_project {
        f(url.to_string(), link, window, cx);
        return;
    }
    let (store, url) = (store.clone(), url.to_string());
    window
        .spawn(cx, async move |cx| {
            let r = cx
                .background_spawn(async move { hopper::source::project_from_link(&link) })
                .await;
            cx.update(|_, cx| match r {
                Ok(project) => store.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::Project(project))),
                Err(e) => {
                    log::warn!("description link {url}: {e:#}");
                    cx.open_url(&url);
                }
            })
            .ok();
        })
        .detach();
}

/// What a link opens in Hopper itself on a left-click (a project's panel,
/// the image viewer); listed first in the link's right-click menu.
pub type InApp = Rc<dyn Fn(&mut Window, &mut App)>;

/// The right-click menu now showing: a link's items, a picture's, or both.
#[derive(Clone)]
struct LinkMenu {
    link: Option<(String, Option<InApp>)>,
    picture: Option<Picture>,
    /// Whether the picture can be copied as one (an SVG badge can't).
    can_copy: bool,
    at: Point<Pixels>,
    /// What had the keyboard, given back after a choice (the image
    /// viewer's arrow keys).
    focus: Option<FocusHandle>,
}

thread_local! {
    static LINK_MENU: std::cell::RefCell<Option<LinkMenu>> = const { std::cell::RefCell::new(None) };
}

fn show_menu(link: Option<(String, Option<InApp>)>, picture: Option<Picture>, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let can_copy = picture.as_ref().is_some_and(Picture::copyable);
    let focus = window.focused(cx);
    LINK_MENU.with(|m| *m.borrow_mut() = Some(LinkMenu { link, picture, can_copy, at, focus }));
    window.refresh();
}

/// Closes the right-click menu, as when the dialog under it goes.
pub fn close_menu() {
    LINK_MENU.with(|m| *m.borrow_mut() = None);
}

/// The aux-click handler of a picture that isn't a link: right-click opens
/// the menu with Copy image and Copy image address.
pub fn picture_aux(picture: Picture) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |event, window, cx| {
        if let ClickEvent::Mouse(c) = event
            && c.up.button == MouseButton::Right
        {
            cx.stop_propagation();
            show_menu(None, Some(picture.clone()), c.up.position, window, cx);
        }
    }
}

/// Whether `event` is a plain left click (or a keyboard / touch activation),
/// which keeps doing what the link always did.
pub fn is_primary_click(event: &ClickEvent) -> bool {
    match event {
        ClickEvent::Mouse(c) => c.up.button == MouseButton::Left,
        _ => true,
    }
}

/// The other mouse buttons on a link, for every link in the app: middle
/// opens `url` in the browser at once, right opens a small menu (Open in
/// Hopper when `in_app` is set, Open in browser, Copy link). A link marked
/// as around a picture (`richtext::mark_link`) adds Copy image and Copy
/// image address; a picture that only links to itself gets those alone.
/// Returns false for a left click, which the caller handles as before.
pub fn aux_link_click(url: &str, event: &ClickEvent, in_app: Option<InApp>, window: &mut Window, cx: &mut App) -> bool {
    let ClickEvent::Mouse(c) = event else { return false };
    let (url, picture) = hopper::richtext::split_picture(url);
    match c.up.button {
        MouseButton::Middle => {
            log::info!("link: middle-click opens {url} in the browser");
            cx.open_url(url)
        }
        MouseButton::Right => {
            log::info!("link: menu for {url}");
            let link = (picture != Some(url)).then(|| (url.to_string(), in_app));
            show_menu(link, picture.map(|p| Picture::Web(p.to_string())), c.up.position, window, cx);
        }
        _ => return false,
    }
    true
}

/// The click handler of a link element: left clicks run `primary`, middle
/// and right ones go to [`aux_link_click`]. `in_app` is `primary` when it
/// does something other than open the browser.
pub fn link_click(
    url: &str,
    event: &ClickEvent,
    in_app: Option<InApp>,
    primary: impl FnOnce(&mut Window, &mut App),
    window: &mut Window,
    cx: &mut App,
) {
    if is_primary_click(event) {
        primary(window, cx);
    } else {
        aux_link_click(url, event, in_app, window, cx);
    }
}

/// Makes `el` (a clickable link built by hand) react to middle and right
/// clicks like every other link. `web` is the page it points at; `in_app`
/// its left-click action, if that isn't just the browser.
pub fn link_aux<E: StatefulInteractiveElement>(el: E, web: String, in_app: Option<InApp>) -> E {
    el.on_aux_click(move |event, window, cx| {
        aux_link_click(&web, event, in_app.clone(), window, cx);
    })
}

/// The right-click menu, drawn over the whole window, dialogs included;
/// the app's root adds it. Any click outside closes it.
pub fn link_menu_overlay(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let LinkMenu { link, picture, can_copy, at, focus } = LINK_MENU.with(|m| m.borrow().clone())?;
    let close = |window: &mut Window| {
        close_menu();
        window.refresh();
    };
    let theme = cx.theme();
    let (bg, border, radius) = (theme.popover, theme.border, theme.radius);
    let anchor = Bounds::new(at, size(px(0.), px(0.)));
    let hover = theme.list_hover;
    let place = anchored_popover(anchor, window);
    let item = |id: &'static str, icon: IconName, label: &'static str, run: Rc<dyn Fn(&mut Window, &mut App)>, cx: &App| {
        let focus = focus.clone();
        h_flex()
            .id(id)
            .gap_2()
            .px_2()
            .py_1()
            .rounded(radius)
            .text_sm()
            .clickable(cx)
            .hover(move |s| s.bg(hover))
            .child(Icon::new(icon).small())
            .child(label)
            .on_click(move |_, window, cx| {
                close(window);
                if let Some(f) = &focus {
                    window.focus(f, cx);
                }
                run(window, cx);
            })
    };
    let mut items: Vec<AnyElement> = Vec::new();
    if let Some((url, in_app)) = link {
        if let Some(f) = in_app {
            items.push(item("link-hopper", IconName::Package, "Open in Hopper", f, cx).into_any_element());
        }
        let web = url.clone();
        items.push(item("link-browser", IconName::ExternalLink, "Open in browser", Rc::new(move |_, cx| cx.open_url(&web)), cx).into_any_element());
        items.push(
            item("link-copy", IconName::Copy, "Copy link", Rc::new(move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(url.clone()))), cx)
                .into_any_element(),
        );
    }
    if let Some(picture) = picture {
        if !items.is_empty() {
            items.push(div().h(px(1.)).bg(border).into_any_element());
        }
        let address = picture.address().map(str::to_string);
        if can_copy {
            items.push(
                item("image-copy", IconName::Image, "Copy image", Rc::new(move |w, cx| crate::picture::copy_image(picture.clone(), w, cx)), cx)
                    .into_any_element(),
            );
        }
        if let Some(address) = address {
            items.push(
                item("image-address", IconName::Link, "Copy image address", Rc::new(move |w, cx| crate::picture::copy_address(&address, w, cx)), cx)
                    .into_any_element(),
            );
        }
    }
    if items.is_empty() {
        return None;
    }
    let menu = v_flex()
        .id("link-menu")
        .occlude()
        .p_1()
        .gap_0p5()
        .bg(bg)
        .border_1()
        .border_color(border)
        .rounded(radius)
        .shadow_md()
        .children(items);
    let backdrop = div()
        .id("link-menu-backdrop")
        .absolute()
        .size_full()
        .top_0()
        .left_0()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, _| close(window))
        .on_mouse_down(MouseButton::Right, move |_, window, _| close(window))
        .on_mouse_down(MouseButton::Middle, move |_, window, _| close(window))
        .child(place.apply(menu, 9., 14., window));
    // Over dialogs (10 and up) and their popups (100); under toasts.
    Some(deferred(backdrop).with_priority(200).into_any_element())
}

/// The `on_link_click` handler for a text view's links: left clicks run
/// `open`, middle ones open the browser, right ones show the link menu.
/// With `project_aware`, links `open` shows inside Hopper (CurseForge and
/// Modrinth projects) get "Open in Hopper" in that menu.
pub fn link_handler(
    open: Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>,
    project_aware: bool,
) -> impl Fn(&SharedString, &ClickEvent, &mut Window, &mut App) + Send + Sync + 'static {
    move |url, event, window, cx| {
        let u = hopper::richtext::split_picture(url).0.to_string();
        let in_app = (project_aware && hopper::source::project_link(&u).is_some()).then(|| {
            let (open, u) = (open.clone(), u.clone());
            Rc::new(move |w: &mut Window, cx: &mut App| open(&u, w, cx)) as InApp
        });
        // `url`, not `u`: the menu reads the picture from the mark.
        link_click(url, event, in_app, |w, cx| open(&u, w, cx), window, cx)
    }
}

/// What a description link does, for its hover tip: a project page opens
/// in Hopper unless the project can't be found (unlisted ones can't), and
/// anything else opens in the browser.
fn desc_link_tip(target: &str) -> &'static str {
    if hopper::source::project_link(target).is_some() {
        "Opens in Hopper, or in your browser if Hopper can't find it"
    } else {
        "Opens in your browser"
    }
}

/// The middle / right click handler of an image link in a description;
/// `picture` is the image shown (none when it failed to load).
fn desc_aux(
    target: &str,
    picture: Option<&str>,
    open: impl Fn(&str, &mut Window, &mut App) + Clone + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let marked = picture.map_or_else(|| target.to_string(), |p| hopper::richtext::mark_link(target, p));
    let target = target.to_string();
    move |event, window, cx| {
        let (open, t) = (open.clone(), target.clone());
        let in_app = hopper::source::project_link(&target).is_some().then(|| {
            Rc::new(move |w: &mut Window, cx: &mut App| open(&t, w, cx)) as InApp
        });
        aux_link_click(&marked, event, in_app, window, cx);
    }
}

/// The widest an SVG badge is drawn, in pixels: narrower than any peek panel.
const BADGE_MAX_W: f32 = 320.;

/// A project description (from `richtext::to_segments`) with its images
/// served from the store's cache (stills of animated ones, unless the store
/// decoded them to play, scaled to the width the page gave them) and opened in Hopper's image viewer on click;
/// links to CurseForge or Modrinth projects open them in Hopper (see
/// [`open_desc_link`]), other links open in the browser. Rows of badges
/// sit side by side, wrapping. `images` are the description's image keys,
/// as `richtext::images` lists them. It does not scroll by itself, so it
/// can sit in a scrolling column. `width` is how wide it is on screen (see
/// [`DescView`], which measures it): pictures are decoded no bigger.
fn description_view(
    id: ElementId,
    segments: &[hopper::richtext::Segment],
    images: &[String],
    store: &Entity<crate::store::Store>,
    on_project: Option<OnProject>,
    width: f32,
    cx: &App,
) -> AnyElement {
    use hopper::richtext::Segment;
    let s = store.read(cx);
    let failed: Vec<&str> = images.iter().map(String::as_str).filter(|k| s.image_failed(k)).collect();
    let cached: Arc<std::collections::HashMap<String, Arc<Path>>> = Arc::new(
        images
            .iter()
            .filter_map(|u| Some((u.clone(), Arc::from(s.image(u)?))))
            .collect(),
    );
    // Each draw shows the frame for now (asked only for images drawn); the
    // page redraws on the next one.
    let clips: Arc<std::collections::HashMap<String, Arc<crate::anim::Clip>>> = Arc::new(
        images
            .iter()
            .filter_map(|k| Some((k.clone(), s.anim(k)?.clone())))
            .collect(),
    );
    // The viewer shows the full-size originals, video posters aside.
    let posters: Vec<&str> = segments
        .iter()
        .filter_map(|s| match s {
            Segment::Video(v) => v.thumb.as_deref(),
            _ => None,
        })
        .collect();
    let gallery: Arc<Vec<crate::image_viewer::Shot>> = Arc::new(
        images
            .iter()
            .filter(|k| !posters.contains(&k.as_str()))
            .map(|k| crate::image_viewer::Shot {
                url: hopper::imgcache::split_width(k).0.to_string(),
                // The copy the page shows stands in while the full one loads.
                thumb: Some(k.clone()),
                title: String::new(),
            })
            .collect(),
    );
    let open = {
        let store = store.clone();
        let gallery = gallery.clone();
        move |url: &str, window: &mut Window, cx: &mut App| {
            // A picture's own link carries its cache key (maybe with a width
            // suffix), the viewer's list the plain address.
            let plain = hopper::imgcache::split_width(url).0;
            match gallery.iter().position(|s| s.url == plain) {
                Some(i) => {
                    crate::image_viewer::open(store.clone(), (*gallery).clone(), i, window, cx)
                }
                None => open_desc_link(url, on_project.clone(), &store, window, cx),
            }
        }
    };
    let texts: Vec<SharedString> = segments
        .iter()
        .filter_map(|s| match s {
            Segment::Markdown(md) => Some(SharedString::from(md.clone())),
            _ => None,
        })
        .collect();
    let bar = translate_bar(format!("{id}:tr"), "This description", texts, store, cx);
    let tr = store.read(cx).translations();
    v_flex()
        .w_full()
        .when_some(bar, |v, bar| v.child(div().pb_2().child(bar)))
        .children(segments.iter().enumerate().map(|(i, seg)| match seg {
            // GPUI Base's own view: the component wrapper has no image hook.
            Segment::Markdown(md) => {
                let cached = cached.clone();
                let clips = clips.clone();
                let open = open.clone();
                let pics = crate::thumbs::cache(cx);
                let shown = tr.shown(md);
                let is_shown = shown.is_some();
                let text = shown.unwrap_or_else(|| SharedString::from(md.clone()));
                // Pictures that failed to load become their alt text.
                let text = if failed.is_empty() { text } else { SharedString::from(failed_images_as_alt(&text, &failed)) };
                // So a right-click on a picture can offer to copy it.
                let text = SharedString::from(hopper::richtext::mark_pictures(&text));
                gpui_kit::base::TextView::markdown(
                    ElementId::Name(format!("{id}:{i}{}", if is_shown { ":en" } else { "" }).into()),
                    text,
                )
                .scrollable(false)
                .selectable(true)
                .image_source(move |uri| {
                    if let Some(c) = clips.get(uri.as_ref()) {
                        return ImageSource::Render(c.frame_now());
                    }
                    // Through the picture cache, not GPUI's own, which keeps
                    // every picture (and its GPU copy) until the app quits:
                    // a run of description pages held hundreds of MB. The
                    // text view sizes a picture by its pixels, so it is
                    // decoded no narrower than the description (never smaller
                    // than it can be shown, so it looks and lays out the
                    // same).
                    match cached.get(uri.as_ref()) {
                        Some(p) => pics.source(crate::thumbs::Cat::Gallery, p, crate::thumbs::Want::Shown(width)),
                        None => ImageSource::Image(blank_image()),
                    }
                })
                .on_link_click(link_handler(Arc::new(move |u, w, cx| open(u, w, cx)), true))
                .into_any_element()
            }
            Segment::Badges(badges) => gpui_kit::component::h_flex()
                .flex_wrap()
                .gap_2()
                .py_2()
                .children(badges.iter().enumerate().map(|(j, b)| {
                    let path = cached.get(&b.key).cloned();
                    let natural = path.as_deref().and_then(image_size).filter(|(nw, nh)| *nw > 0 && *nh > 0);
                    // The page's width, else its height at the image's
                    // shape (`<img height="48">` badges), else its own size.
                    let ratio = natural.map(|(nw, nh)| nw as f32 / nh as f32);
                    let w = match (b.width, b.height, ratio) {
                        (Some(w), _, _) => w as f32,
                        (None, Some(h), Some(r)) => h as f32 * r,
                        (None, Some(h), None) => h as f32,
                        (None, None, _) => natural.map_or(88., |n| n.0 as f32),
                    }
                    .max(1.);
                    let h = match (b.width, b.height, ratio) {
                        (None, Some(h), _) => h as f32,
                        (_, _, Some(r)) => w / r,
                        // An SVG has no size we can read: the page's own.
                        (Some(_), Some(h), None) => h as f32,
                        _ => 20.,
                    };
                    let target = b.link.clone().unwrap_or_else(|| b.url.clone());
                    let frame = clips.get(&b.key).map(|c| c.frame_now());
                    let open = open.clone();
                    // A picture that can't be fetched leaves its alt text.
                    if failed.contains(&b.key.as_str()) {
                        return div()
                            .id(ElementId::NamedInteger(format!("{id}:{i}").into(), j as u64))
                            .flex_none()
                            // Looks like the description's other links.
                            .text_color(cx.theme().link)
                            .underline()
                            .clickable(cx)
                            .hover(|s| s.opacity(0.85))
                            .tooltip({
                                let tip = desc_link_tip(&target);
                                move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx)
                            })
                            .on_click({
                                let (open, target) = (open.clone(), target.clone());
                                move |_, window, cx| open(&target, window, cx)
                            })
                            .on_aux_click(desc_aux(&target, None, open.clone()))
                            .child(if b.alt.is_empty() { "image".to_string() } else { b.alt.clone() })
                            .into_any_element();
                    }
                    // A badge wider than the panel shrinks, keeping its shape.
                    // An SVG has no pixel size to size its box by, so its
                    // box gets the height too (the aspect ratio alone let a
                    // 40 px logo draw over the text below it); one wider than
                    // `BADGE_MAX_W` is scaled down to it.
                    let svg = path.as_deref().is_some_and(hopper::imgcache::is_svg);
                    let (w, h) = if svg { hopper::richtext::fit_badge(w, h, BADGE_MAX_W) } else { (w, h) };
                    div()
                        .id(ElementId::NamedInteger(format!("{id}:{i}").into(), j as u64))
                        .flex_none()
                        .w(px(w))
                        .max_w_full()
                        .aspect_ratio(w / h)
                        .when(svg, |d| d.h(px(h)))
                        .clickable(cx)
                        .hover(|s| s.opacity(0.85))
                        .on_click({
                            let (open, target) = (open.clone(), target.clone());
                            move |_, window, cx| open(&target, window, cx)
                        })
                        .on_aux_click(desc_aux(&target, Some(&b.url), open.clone()))
                        .when_some(path, |d, p| {
                            let src = match frame {
                                Some(f) => ImageSource::Render(f),
                                None => {
                                    // A banner counts as a picture: decoded
                                    // for the room it gets.
                                    let want = if w > BADGE_MAX_W {
                                        crate::thumbs::Want::Shown(w.min(width))
                                    } else {
                                        crate::thumbs::Want::Px(w)
                                    };
                                    crate::thumbs::source_in(crate::thumbs::Cat::Gallery, &p, want, cx)
                                }
                            };
                            d.child(img(src).size_full().object_fit(ObjectFit::Contain))
                        })
                        .into_any_element()
                }))
                .into_any_element(),
            // A table of screenshots: cells share the width evenly, each
            // image fills its cell (at its shape, never past its own size
            // or a width the page gave it) and cells wrap onto their own
            // lines rather than shrink to icons. Small images keep their
            // size and line up side by side, wrapping like text.
            Segment::Grid(rows) => {
                const MIN_CELL: f32 = 160.;
                v_flex()
                    .w_full()
                    .gap_2()
                    .py_2()
                    .children(rows.iter().enumerate().map(|(r, row)| {
                        gpui_kit::component::h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap_2()
                            .items_start()
                            .children(row.iter().enumerate().filter(|(_, c)| !c.is_empty()).map(|(c, cell)| {
                                let tiles: Vec<(AnyElement, f32)> = cell
                                    .iter()
                                    .enumerate()
                                    .map(|(j, b)| {
                                        let path = cached.get(&b.key).cloned();
                                        let natural =
                                            path.as_deref().and_then(image_size).filter(|(nw, nh)| *nw > 0 && *nh > 0);
                                        let ratio = match (natural, b.width, b.height) {
                                            (Some((nw, nh)), _, _) => nw as f32 / nh as f32,
                                            (None, Some(w), Some(h)) => w as f32 / h as f32,
                                            _ => 16. / 9.,
                                        };
                                        // The widest it may get: the page's width,
                                        // or its height at its shape, else its own
                                        // size (a picture never grows past it).
                                        let cap = match (b.width, b.height) {
                                            (Some(w), _) => Some(w as f32),
                                            (None, Some(h)) => Some(h as f32 * ratio),
                                            _ => natural.map(|n| n.0 as f32),
                                        };
                                        // A small picture the page gave no size
                                        // (a row of link icons) stays that size and
                                        // sits in a line with its neighbours; a big
                                        // one fills the cell.
                                        let small = cap.is_some_and(|w| w < MIN_CELL);
                                        let target = b.link.clone().unwrap_or_else(|| b.url.clone());
                                        let frame = clips.get(&b.key).map(|c| c.frame_now());
                                        let open = open.clone();
                                        // A picture that can't be fetched leaves its alt text, as a link.
                                        if failed.contains(&b.key.as_str()) {
                                            let el = div()
                                                .id(ElementId::NamedInteger(format!("{id}:{i}:{r}:{c}").into(), j as u64))
                                                .flex_none()
                                                .text_color(cx.theme().link)
                                                .underline()
                                                .clickable(cx)
                                                .hover(|s| s.opacity(0.85))
                                                .tooltip({
                                                    let tip = desc_link_tip(&target);
                                                    move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx)
                                                })
                                                .on_click({
                                                    let (open, target) = (open.clone(), target.clone());
                                                    move |_, window, cx| open(&target, window, cx)
                                                })
                                                .on_aux_click(desc_aux(&target, None, open.clone()))
                                                .child(if b.alt.is_empty() { "image".to_string() } else { b.alt.clone() })
                                                .into_any_element();
                                            return (el, 40.);
                                        }
                                        let tile = div()
                                            .id(ElementId::NamedInteger(format!("{id}:{i}:{r}:{c}").into(), j as u64))
                                            .when(!small, |d| d.w_full())
                                            .when(small, |d| d.flex_none().w(px(cap.unwrap_or(1.).max(1.))).max_w_full())
                                            .when_some(cap, |d, w| d.max_w(px(w.max(1.))))
                                            .aspect_ratio(ratio)
                                            .clickable(cx)
                                            .hover(|s| s.opacity(0.85))
                                            .on_click({
                                                let (open, target) = (open.clone(), target.clone());
                                                move |_, window, cx| open(&target, window, cx)
                                            })
                                            .on_aux_click(desc_aux(&target, Some(&b.url), open.clone()))
                                            .when_some(path, |d, p| {
                                                let src = match frame {
                                                    Some(f) => ImageSource::Render(f),
                                                    None => crate::thumbs::source_in(
                                                        crate::thumbs::Cat::Gallery,
                                                        &p,
                                                        // Its own size is often far wider
                                                        // than the page.
                                                        crate::thumbs::Want::Shown(cap.map_or(width, |c| c.min(width))),
                                                        cx,
                                                    ),
                                                };
                                                d.child(img(src).size_full().object_fit(ObjectFit::Contain))
                                            })
                                            .into_any_element();
                                        (tile, cap.map_or(MIN_CELL, |w| w.min(MIN_CELL)))
                                    })
                                    .collect();
                                // A cell of small images doesn't hold out for a wide column.
                                let min = tiles.iter().map(|t| t.1).fold(MIN_CELL, f32::min);
                                gpui_kit::component::h_flex()
                                    .flex_1()
                                    .min_w(px(min))
                                    .flex_wrap()
                                    .items_start()
                                    .gap_2()
                                    .children(tiles.into_iter().map(|t| t.0))
                            }))
                    }))
                    .into_any_element()
            }
            Segment::Video(v) => video_tile(
                ElementId::NamedInteger(format!("{id}:video").into(), i as u64),
                v,
                v.thumb.as_ref().and_then(|t| cached.get(t).cloned()),
                cx,
            ),
        }))
        .into_any_element()
}

/// A description's video: its poster (or a plain panel naming the site) at
/// 16:9 with a play button; a click plays it right there, in a player
/// window kept over the tile (`crate::video`), with a bar below to stop it.
fn video_tile(
    id: ElementId,
    v: &hopper::richtext::Video,
    poster: Option<Arc<Path>>,
    cx: &App,
) -> AnyElement {
    use gpui_kit::assets::IconName;
    let theme = cx.theme();
    let video = v.clone();
    let site = v.site();
    if crate::video::playing(&v.url) {
        let url = v.url.clone();
        let keep_id = ElementId::Name(format!("{id}:keep").into());
        let page = v.url.clone();
        return v_flex()
            .id(id.clone())
            .my_2()
            .w_full()
            .max_w(px(640.))
            .gap_1()
            .child(
                div()
                    .w_full()
                    .aspect_ratio(16. / 9.)
                    .rounded(theme.radius)
                    .overflow_hidden()
                    .bg(gpui_kit::black())
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                window.use_keyed_state(keep_id, cx, {
                                    let url = url.clone();
                                    |_, _| crate::video::TileKeep(url)
                                });
                                let mask = window.content_mask().bounds;
                                let visible = bounds.intersect(&mask);
                                crate::video::place(&url, bounds, visible, window.scale_factor());
                            },
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    ),
            )
            .child(
                gpui_kit::component::h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(match site {
                                "video" => "Playing".to_string(),
                                s => format!("Playing from {s}"),
                            }),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("{id}:browser").into()))
                            .ghost()
                            .small()
                            .icon(IconName::ExternalLink)
                            .label("Open in browser")
                            .on_click(move |_, _, cx| {
                                crate::video::stop();
                                cx.open_url(&page);
                            }),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("{id}:stop").into()))
                            .ghost()
                            .small()
                            .icon(IconName::X)
                            .label("Close")
                            .on_click(|_, window, _| {
                                crate::video::stop();
                                window.refresh();
                            }),
                    ),
            )
            .into_any_element();
    }
    div()
        .id(id)
        .relative()
        .my_2()
        .w_full()
        .max_w(px(640.))
        .aspect_ratio(16. / 9.)
        .rounded(theme.radius)
        .overflow_hidden()
        .bg(theme.muted)
        .clickable(cx)
        .on_click(move |_, window, cx| crate::video::play(&video, window, cx))
        .when_some(poster, |d, p| {
            d.child(
                img(crate::thumbs::source_in(crate::thumbs::Cat::Gallery, &p, crate::thumbs::Want::Px(640.), cx))
                    .absolute()
                    .size_full()
                    .rounded(theme.radius)
                    .object_fit(ObjectFit::Cover),
            )
        })
        .child(
            v_flex()
                .absolute()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .size(px(64.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui_kit::black().opacity(0.6))
                        .border_2()
                        .border_color(gpui_kit::white().opacity(0.85))
                        .child(
                            Icon::new(IconName::Play)
                                .size(px(28.))
                                .text_color(gpui_kit::white()),
                        ),
                )
                .when(v.thumb.is_none(), |d| {
                    d.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(match site {
                                "video" => "Video".to_string(),
                                s => format!("{s} video"),
                            }),
                    )
                }),
        )
        .hover(|s| s.opacity(0.9))
        .into_any_element()
}

// ---- downloads and finished actions in lists --------------------------------
//
// One way everywhere a list has a button per row that downloads or changes
// something: the button fills as it works, turns into a green mark when
// done, and done rows stay put while the user keeps clicking; once they
// stop (or move off the list), the done rows fade out together.

/// How long without a click before done rows go.
pub const SETTLE: Duration = Duration::from_millis(1200);
/// Done rows fade out over this long.
pub const FADE: Duration = Duration::from_millis(350);

/// When the user last clicked a row's action, and whether the pointer is
/// over the list: done rows wait while they're busy clicking.
#[derive(Clone, Copy, Default)]
pub struct Settle {
    pub last_click: Option<std::time::Instant>,
    pub pointer_in: bool,
}

impl Settle {
    pub fn clicked(&mut self) {
        self.last_click = Some(std::time::Instant::now());
    }

    /// Done rows may go now.
    pub fn settled(&self) -> bool {
        !self.pointer_in || self.last_click.is_none_or(|t| t.elapsed() >= SETTLE)
    }
}

/// `el` with progress `p` (0..=1) drawn over it from the left, while known.
pub fn progress_fill(el: impl IntoElement, p: Option<f32>, cx: &App) -> Div {
    let color = cx.theme().primary.opacity(0.28);
    div().relative().child(el).when_some(p, |d, p| {
        d.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(relative(p.clamp(0.0, 1.0)))
                .rounded(px(crate::theme::RADIUS))
                .bg(color),
        )
    })
}

/// A button whose job is running: it can't be clicked, but it keeps full
/// contrast (the disabled look fades the label to near nothing) and the
/// job's progress `p` fills it from the left, while known. No spinner: an
/// animation redraws the whole column it sits in every frame.
pub fn busy_button(b: Button, p: Option<f32>, cx: &App) -> Button {
    let theme = cx.theme();
    let rest = theme.primary.opacity(0.1);
    // A caller's own colors outlast the disabled styling.
    let b = b.disabled(true).text_color(theme.foreground).border_color(theme.primary.opacity(0.55));
    match p {
        Some(p) => {
            let p = p.clamp(0.0, 1.0);
            b.bg(linear_gradient(
                90.,
                linear_color_stop(theme.primary.opacity(0.45), p),
                linear_color_stop(rest, p),
            ))
        }
        None => b.bg(rest),
    }
}

/// A running job's detail as a button label, with its percent:
/// "Downloading 42% · 311 MB of 740 MB · 13.5 MB/s" (the file name and time
/// left dropped, for room), or "Updating mods 83% · 40/48".
pub fn job_label(detail: &str, p: Option<f32>) -> String {
    let pct = p.map(|p| format!(" {}%", (p.clamp(0.0, 1.0) * 100.0).floor() as u32)).unwrap_or_default();
    // "Downloading <file>: <size> · <speed> · about N s left"
    if let Some(rest) = detail.strip_prefix("Downloading ").and_then(|d| d.split_once(": ").map(|(_, r)| r)) {
        let parts: Vec<&str> = rest.split(" · ").filter(|s| !s.starts_with("about ")).collect();
        return format!("Downloading{pct} · {}", parts.join(" · "));
    }
    // "Updating mods (40/48)"
    if let Some((verb, count)) = detail.strip_suffix(')').and_then(|d| d.rsplit_once(" (")) {
        return format!("{verb}{pct} · {count}");
    }
    format!("{detail}{pct}")
}

/// A finished action's mark where its button was: a check and a word.
pub fn done_mark(id: impl Into<ElementId>, label: impl Into<SharedString>, small: bool, cx: &App) -> Stateful<Div> {
    let ok = cx.theme().success;
    h_flex()
        .id(id)
        .flex_none()
        .map(|d| if small { d.h(rems(1.375)).px_2().text_xs() } else { d.h(rems(1.75)).px_3().text_sm() })
        .gap_1p5()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(ok.opacity(0.5))
        .bg(ok.opacity(0.14))
        .text_color(ok)
        .font_medium()
        .child(Icon::new(IconName::Check).small())
        .child(label.into())
}

/// `el` fading out (and nudged right) over [`FADE`]: a done row leaving.
pub fn fade_out(id: impl Into<ElementId>, el: impl IntoElement) -> AnyElement {
    div()
        .relative()
        .child(el)
        .with_animation(id, Animation::new(FADE).with_easing(ease_in_out), |d, t| {
            d.opacity(1.0 - t).left(rems(1.0 * t))
        })
        .into_any_element()
}

/// Where a mod's name starts from the row's left: the icon (1.25 rem) and the gap after it.
pub const MOD_NAME_INDENT: Rems = rems(1.625);

/// A mod's icon and name, the way every list shows a mod. Callers add the
/// click that opens its page (`.on_click`) where it has one.
pub fn mod_name(id: impl Into<ElementId>, name: impl Into<SharedString>, icon: Option<&Path>, cx: &App) -> Stateful<Div> {
    h_flex()
        .id(id)
        .min_w_0()
        .gap_1p5()
        .child(thumb(icon, rems(1.25), cx))
        .child(div().min_w_0().truncate().child(name.into()))
}

/// [`mod_name`] that opens the mod's page on click (when `project` isn't 0).
pub fn mod_link(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    icon: Option<&Path>,
    project: u64,
    open: impl Fn(u64, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let accent = cx.theme().primary;
    let open = Rc::new(open);
    mod_name(id, name, icon, cx).when(project != 0, |d| {
        let (peek, aux) = (open.clone(), open);
        let d = d
            .clickable_roomy(cx)
            .hover(move |s| s.text_color(crate::theme::ink(accent)))
            .on_click(move |_, window, cx| peek(project, window, cx));
        // CurseForge sends a project id to the project's page.
        link_aux(
            d,
            format!("https://www.curseforge.com/projects/{project}"),
            Some(Rc::new(move |w: &mut Window, cx: &mut App| aux(project, w, cx))),
        )
    })
}

/// [`mod_name`] for a mod whose project isn't known (yet): it is always
/// clickable, and `open` finds the project (a lookup by the mod's id) and
/// opens its page, or searches Browse for it when none is found.
pub fn mod_link_lookup(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    icon: Option<&Path>,
    open: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let accent = cx.theme().primary;
    mod_name(id, name, icon, cx)
        .clickable_roomy(cx)
        .hover(move |s| s.text_color(crate::theme::ink(accent)))
        .on_click(move |_, window, cx| open(window, cx))
}

/// What a [`DescView`] shows.
enum Shown {
    /// A project, its description and the description's images.
    Desc(u64, Rc<Vec<hopper::richtext::Segment>>, Rc<Vec<String>>),
    /// The description of the modpack with this project id, from the
    /// store's pack pages (see [`pack_page`]).
    Pack(u64),
}

/// A project description (see [`description_view`]) whose GIFs play:
/// it redraws itself when one changes frame, only while it is drawn in a
/// focused window. GPUI's own GIFs redraw every display frame; these, at
/// the GIF's pace, and without redrawing the page around them.
pub struct DescView {
    store: Entity<crate::store::Store>,
    shown: Option<Shown>,
    /// Where a link to a project opens it; Browse when unset.
    pub on_project: Option<OnProject>,
    /// A redraw is set for the next GIF frame.
    anim_due: bool,
    /// How wide it last was on screen (see [`width_step`]), 0 before its
    /// first draw. Pictures are decoded for this.
    width: f32,
    _focus: Subscription,
    /// Redraws when a translation of the description finishes.
    _translated: Subscription,
}

impl DescView {
    pub fn new(store: Entity<crate::store::Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tick = store.read(cx).tr_tick().clone();
        Self {
            store,
            shown: None,
            on_project: None,
            anim_due: false,
            width: 0.,
            // Paused GIFs pick up again when the window is focused.
            _focus: cx.observe_window_activation(window, |_, _, cx| cx.notify()),
            _translated: cx.observe(&tick, |_, _, cx| cx.notify()),
        }
    }

    /// Sets what to show; called as the page draws, so the view draws it
    /// straight after without being told.
    pub fn show(&mut self, id: u64, segments: Rc<Vec<hopper::richtext::Segment>>, images: Rc<Vec<String>>) {
        self.shown = Some(Shown::Desc(id, segments, images));
    }

    /// Shows the page of modpack `id` once the store has it (see
    /// `Store::want_pack_page`); like [`Self::show`], called as the page draws.
    pub fn show_pack(&mut self, id: u64) {
        self.shown = Some(Shown::Pack(id));
    }

    fn anim_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Frames replaced last draw are off screen now.
        // (This window's: `cx.drop_image` would reach into it mid-draw.)
        for f in self.store.read(cx).take_shown_frames() {
            window.drop_image(f).ok();
        }
        if self.anim_due || !window.is_window_active() {
            return;
        }
        let store = self.store.read(cx);
        let images: &[String] = match &self.shown {
            Some(Shown::Desc(_, _, images)) => images,
            Some(Shown::Pack(id)) => match store.pack_page(*id) {
                Some(crate::store::PackPage::Ready(_, _, images)) => images,
                _ => return,
            },
            None => return,
        };
        // The store lets go of clips no page has drawn for a while (see
        // `Store::trim_anims`); one this page shows again is asked for again.
        let gone: Vec<String> = images.iter().filter(|k| !store.anim_known(k)).cloned().collect();
        let wait = description_wait(images, store);
        if !gone.is_empty() {
            let store = self.store.clone();
            cx.defer(move |cx| store.update(cx, |s, _| gone.iter().for_each(|k| s.want_anim(k))));
        }
        let Some(wait) = wait else {
            return;
        };
        // At most 25 redraws a second, however many GIFs are out of step.
        let wait = wait.max(Duration::from_millis(40));
        self.anim_due = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.anim_due = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// A description's width as its pictures are decoded for: up to the next 64
/// pixels, so dragging a panel wider decodes them a few times, not on every
/// step of the drag.
fn width_step(width: f32) -> f32 {
    (width / 64.).ceil() * 64.
}

impl Render for DescView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.anim_tick(window, cx);
        let body = match &self.shown {
            Some(Shown::Desc(id, segments, images)) => description_view(
                ElementId::Name(format!("desc:{id}").into()),
                segments,
                images,
                &self.store,
                self.on_project.clone(),
                self.width,
                cx,
            ),
            Some(Shown::Pack(id)) => match self.store.read(cx).pack_page(*id) {
                Some(crate::store::PackPage::Ready(m, md, images)) => description_view(
                    ElementId::Name(format!("pack-desc:{}", m.id).into()),
                    md,
                    images,
                    &self.store,
                    self.on_project.clone(),
                    self.width,
                    cx,
                ),
                _ => div().into_any_element(),
            },
            None => div().into_any_element(),
        };
        let view = cx.entity();
        let measure = canvas(
            move |bounds, window, cx| {
                let width = width_step(f32::from(bounds.size.width));
                view.update(cx, |this, _| {
                    if this.width != width {
                        this.width = width;
                        // Drawn again with it: a notify mid-draw is lost.
                        window.request_animation_frame();
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .w_full()
        .h_0();
        div().w_full().child(measure).child(body)
    }
}

// ---- resizable side panels -------------------------------------------------

/// Which edge of a side panel its drag handle sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEdge {
    /// A panel on the leading side: the handle is on its right.
    Right,
    /// A panel on the trailing side: the handle is on its left.
    Left,
}

/// A resizable side panel: where its width is saved and its limits, in rem.
#[derive(Clone, Copy, Debug)]
pub struct PanelSpec {
    /// Key in `Settings::panel_widths`.
    pub key: &'static str,
    pub default: f32,
    pub min: f32,
    pub max: f32,
    /// Let go narrower than `.0`, it collapses to a rail `.1` wide.
    pub rail: Option<(f32, f32)>,
    pub edge: PanelEdge,
    /// The most of the window it takes when open.
    pub share: f32,
}

impl PanelSpec {
    pub const fn new(key: &'static str, default: f32, min: f32, max: f32) -> Self {
        Self { key, default, min, max, rail: None, edge: PanelEdge::Right, share: PANEL_MAX_SHARE }
    }

    /// Takes up to `share` of the window instead of the usual 40%.
    pub const fn share(mut self, share: f32) -> Self {
        self.share = share;
        self
    }

    /// Collapses to a rail `width` wide when let go narrower than `below`.
    pub const fn rail(mut self, below: f32, width: f32) -> Self {
        self.rail = Some((below, width));
        self
    }

    /// Docked on the trailing side, its handle on the left.
    pub const fn trailing(mut self) -> Self {
        self.edge = PanelEdge::Left;
        self
    }
}

/// The most of the window an open side panel takes, so the page beside it
/// keeps room at the 960px minimum.
const PANEL_MAX_SHARE: f32 = 0.4;

/// Dragging a side panel's edge; carries the panel's key.
pub struct PanelDrag(pub &'static str);

/// What a panel drag shows under the pointer: nothing.
struct PanelGhost;

impl Render for PanelGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A side panel's width right now, in rem.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelLayout {
    pub width: f32,
    pub collapsed: bool,
}

/// A resizable side panel's live state, kept in the view that draws it
/// with [`side_panel`]. The width is saved per key in the settings; a
/// negative value means collapsed, remembering the open width.
pub struct SidePanel {
    pub spec: PanelSpec,
    /// The width while the edge is dragged.
    drag: Option<f32>,
    /// The most the page beside it lets it take, in rem (see `cap_to`).
    cap: std::cell::Cell<Option<f32>>,
    /// Folded to its rail for now (see `fold_for`), not saved.
    folded: std::cell::Cell<bool>,
}

impl SidePanel {
    pub const fn new(spec: PanelSpec) -> Self {
        Self { spec, drag: None, cap: std::cell::Cell::new(None), folded: std::cell::Cell::new(false) }
    }

    /// For a list beside a page with a dock on its other side: folds the
    /// list to its rail, for as long as `fold` holds, so the page keeps
    /// its least room (the dock gives way first, down to its minimum).
    /// The fold isn't saved: the list opens again when the dock closes.
    /// A list being dragged keeps the width it's dragged to. True when it
    /// changed.
    pub fn fold_for(&self, fold: bool) -> bool {
        let fold = fold && self.spec.rail.is_some() && self.drag.is_none();
        self.folded.replace(fold) != fold
    }

    /// Set by the page it docks beside, before it reads the width: the
    /// window's share alone can't say what's left once the page's own
    /// list takes its part, and a panel at its widest could leave the page
    /// no room at all. Never below the panel's minimum. True when it
    /// changed: a cached panel then needs a redraw at its new width.
    pub fn cap_to(&self, rem: Option<f32>) -> bool {
        self.cap.replace(rem) != rem
    }

    /// Saved (collapsed, open width).
    fn saved(&self, s: &hopper::settings::Settings) -> (bool, f32) {
        let v = s.panel_widths.get(self.spec.key).copied().unwrap_or(self.spec.default);
        (v < 0. && self.spec.rail.is_some(), v.abs().clamp(self.spec.min, self.spec.max))
    }

    /// The width to draw: the live drag, else the saved one, kept within
    /// the limits and the window.
    pub fn layout(&self, s: &hopper::settings::Settings, window: &Window) -> PanelLayout {
        let spec = &self.spec;
        let (collapsed, w) = match self.drag {
            Some(w) if spec.rail.is_some_and(|(below, _)| w < below) => (true, w),
            Some(w) => (false, w),
            None => {
                let (c, w) = self.saved(s);
                (c || self.folded.get(), w)
            }
        };
        if let (true, Some((_, rail))) = (collapsed, spec.rail) {
            return PanelLayout { width: rail, collapsed: true };
        }
        let window_w = window.viewport_size().width / window.rem_size();
        let share = window_w * spec.share;
        // A dock may go below its usual minimum, down to DOCK_FLOOR, when the
        // window is narrow or the zoom high; the page is never squeezed
        // under its readable room for it (see `dock_overlay`).
        let cap = self.cap.get().map_or(share, |c| c.min(share)).max(spec.min.min(DOCK_FLOOR));
        PanelLayout { width: w.clamp(spec.min, spec.max).min(cap), collapsed: false }
    }

    /// The edge is being dragged.
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Collapses to the rail, or opens again at the width it had.
    pub fn set_collapsed(&self, collapsed: bool, store: &Entity<crate::store::Store>, cx: &mut App) {
        let (spec, open) = (self.spec, self.saved(store.read(cx).settings()).1);
        save_panel(spec, collapsed, open, store, cx);
    }

    /// The edge was let go: collapse below the threshold, else keep the width.
    fn end_drag(&mut self, store: &Entity<crate::store::Store>, cx: &mut App) {
        let Some(w) = self.drag.take() else { return };
        let spec = self.spec;
        match spec.rail {
            Some((below, _)) if w < below => {
                let open = self.saved(store.read(cx).settings()).1;
                save_panel(spec, true, open, store, cx)
            }
            _ => save_panel(spec, false, w.clamp(spec.min, spec.max), store, cx),
        }
    }
}

fn save_panel(spec: PanelSpec, collapsed: bool, open: f32, store: &Entity<crate::store::Store>, cx: &mut App) {
    let v = if collapsed { -open } else { open };
    store.update(cx, |s, cx| {
        s.update_settings(
            |st| {
                // The default width needs no entry.
                if v == spec.default {
                    st.panel_widths.remove(spec.key);
                } else {
                    st.panel_widths.insert(spec.key.to_string(), v);
                }
            },
            cx,
        )
    });
}

/// A side panel `panel.layout(..)` wide holding `content`, with the shared
/// handle on its edge: a thin bar that lights up on hover and while
/// dragged. Drag between the limits (below the rail threshold it
/// collapses); double-click resets. `lens` finds the panel in the view.
/// Add the background and border to what this returns; pass the rail as
/// `content` when the layout says collapsed.
pub fn side_panel<V: 'static>(
    id: impl Into<ElementId>,
    panel: &SidePanel,
    lens: fn(&mut V) -> &mut SidePanel,
    store: &Entity<crate::store::Store>,
    content: impl IntoElement,
    window: &Window,
    cx: &mut Context<V>,
) -> Div {
    let spec = panel.spec;
    let layout = panel.layout(store.read(cx).settings(), window);
    let (bar, active) = (cx.theme().primary, panel.dragging());
    let left = spec.edge == PanelEdge::Left;
    // Moves are seen wherever the pointer is; the width is measured from
    // the panel's fixed edge.
    let drag_move = cx.listener(move |this: &mut V, e: &DragMoveEvent<PanelDrag>, window, cx| {
        if e.drag(cx).0 != spec.key {
            return;
        }
        let x = e.event.position.x;
        let w = if left { e.bounds.right() - x } else { x - e.bounds.left() };
        lens(this).drag = Some(w / window.rem_size());
        cx.notify();
    });
    // Let go anywhere, over the panel or not.
    let end = {
        let store = store.clone();
        move |this: &mut V, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<V>| {
            if lens(this).dragging() {
                lens(this).end_drag(&store, cx);
                cx.notify();
            }
        }
    };
    let reset = {
        let store = store.clone();
        cx.listener(move |this: &mut V, e: &ClickEvent, _, cx| {
            if e.click_count() == 2 {
                lens(this).drag = None;
                save_panel(spec, false, spec.default, &store, cx);
                cx.notify();
            }
        })
    };
    div()
        .relative()
        .flex_none()
        .h_full()
        .w(rems(layout.width))
        .on_drag_move(drag_move)
        .capture_any_mouse_up(cx.listener(end.clone()))
        .on_mouse_up_out(MouseButton::Left, cx.listener(end))
        .child(div().size_full().overflow_hidden().child(content))
        .child(
            div()
                .id(id)
                .absolute()
                .top_0()
                .bottom_0()
                .map(|d| if left { d.left(rems(-0.25)) } else { d.right(rems(-0.25)) })
                .w(rems(0.5))
                .cursor_col_resize()
                .when(active, |d| d.bg(bar.opacity(0.5)))
                .hover(move |s| s.bg(bar.opacity(0.35)))
                .on_click(reset)
                .on_drag(PanelDrag(spec.key), |_, _, _, cx| cx.new(|_| PanelGhost)),
        )
}

/// The dock down the window's right side: the mod peek and the Friends
/// panel. One spec, so each opens at the same width and a drag on either
/// moves both. Up to 70% of the window: a project page needs the room.
pub const DOCK: PanelSpec = PanelSpec::new("dock", 32., 26., 64.).trailing().share(0.7);

/// The least room an instance or server page keeps beside a docked panel,
/// in rem: about where its header, tabs and toolbars have folded as far
/// as they go. The dock gives way first, then the page's list folds to
/// its rail.
pub const PAGE_MIN: f32 = 30.0;

/// The narrowest a dock gets, in rem, when the window (or the zoom) leaves
/// the page no more room: below its usual minimum, still wide enough for a
/// title and a row of buttons (the project page's link pills need about 20).
pub const DOCK_FLOOR: f32 = 20.0;

/// The least a page keeps to stay readable beside a dock, in rem: a list
/// row's name, its switch and a button. Under it the dock floats over the
/// page instead of squeezing it (`dock_overlay`).
pub const PAGE_READABLE: f32 = 15.0;

/// True when a docked panel, even at its floor, would leave the page beside
/// it less than `readable` (the window `win` wide, `used` taken by lists and
/// rails that stay; all rem, so it follows the zoom): the dock then floats
/// over the page's right edge on a shadow and takes nothing from it.
pub fn dock_overlay(win: f32, used: f32, readable: f32) -> bool {
    win - used - DOCK_FLOOR < readable
}

/// The most a docked panel may take beside a page that wants `comfy` rem:
/// what's left, never under the floor.
pub fn dock_cap(win: f32, used: f32, comfy: f32) -> f32 {
    (win - used - comfy).max(DOCK_FLOOR)
}

/// The most a floating dock takes of the window: 60%, so a strip of the page
/// stays visible beside it (a click there closes the dock), never under the floor.
pub fn dock_float_cap(win: f32) -> f32 {
    (win * 0.6).max(DOCK_FLOOR)
}

/// A docked panel floating over the page's right edge, `width` rem wide:
/// goes in the page's `relative` row in place of a flex child. Clicks on it
/// don't reach the page.
pub fn float_dock(panel: impl IntoElement, width: f32, cx: &App) -> Div {
    div().absolute().top_0().bottom_0().right_0().w(rems(width)).occlude().shadow_lg().bg(cx.theme().sidebar).child(panel)
}

#[cfg(test)]
mod dock_fit_tests {
    use super::{DOCK_FLOOR, PAGE_MIN, PAGE_READABLE, dock_cap, dock_overlay};

    // 960 px: 30 rem at zoom 200, 40 at 150, 60 at 100.
    #[test]
    fn overlay_only_when_the_page_would_be_unreadable() {
        // Library's rail is 4.5 rem.
        assert!(dock_overlay(30., 4.5, PAGE_READABLE), "zoom 200 floats");
        assert!(!dock_overlay(40., 4.5, PAGE_READABLE), "zoom 150 squeezes: page keeps 15.5 rem");
        assert!(!dock_overlay(60., 4.5, PAGE_READABLE));
    }

    #[test]
    fn cap_never_under_the_floor() {
        assert_eq!(dock_cap(60., 4.5, PAGE_MIN), 25.5);
        assert_eq!(dock_cap(40., 4.5, PAGE_MIN), DOCK_FLOOR);
        assert_eq!(dock_cap(30., 4.5, PAGE_MIN), DOCK_FLOOR);
    }
}

/// How many app-level overlays that are not gpui dialogs are up (today the
/// Ctrl+K palette). `window.has_active_dialog` can't see them, so a click in
/// one would count as "a click beside the panel" for a docked panel.
#[derive(Default)]
struct Overlays(usize);
impl Global for Overlays {}

impl Overlays {
    fn opened(&mut self) {
        self.0 += 1;
    }

    /// A stray close (more closes than opens) never goes below none up.
    fn closed(&mut self) {
        self.0 = self.0.saturating_sub(1);
    }

    fn any(&self) -> bool {
        self.0 > 0
    }
}

/// An overlay that is not a gpui dialog opened. Pair every call with
/// [`overlay_closed`].
pub fn overlay_opened(cx: &mut App) {
    cx.default_global::<Overlays>().opened();
}

/// The overlay closed.
pub fn overlay_closed(cx: &mut App) {
    cx.default_global::<Overlays>().closed();
}

/// A press that belongs to something drawn over the page: a dialog or sheet
/// (opened from a docked panel, say) or an overlay counted by
/// [`overlay_opened`]. A docked panel that closes on a click beside it
/// ignores these presses (`LibraryView::dock_ignores_press`, the mod page's
/// `BrowseView::frame`); the overlay's own backdrop handles them.
pub fn press_is_modal(window: &mut Window, cx: &mut App) -> bool {
    use gpui_kit::component::WindowExt as _;
    window.has_active_dialog(cx)
        || window.has_active_sheet(cx)
        || cx.try_global::<Overlays>().is_some_and(Overlays::any)
}

#[cfg(test)]
mod overlay_tests {
    use super::Overlays;

    #[test]
    fn counts_overlays_and_never_goes_negative() {
        let mut o = Overlays::default();
        assert!(!o.any());
        o.opened();
        assert!(o.any());
        // Two overlays up: closing one leaves the other.
        o.opened();
        o.closed();
        assert!(o.any());
        o.closed();
        assert!(!o.any());
        // A stray close must not make the next open look closed.
        o.closed();
        assert!(!o.any());
        o.opened();
        assert!(o.any());
    }
}

/// A panel in the right-hand dock ([`DOCK`]): [`side_panel`] with the dock's
/// border and background, sliding in whenever `id` changes. `content`
/// fills its height and scrolls its own body.
pub fn dock<V: 'static>(
    id: impl Into<ElementId>,
    panel: &SidePanel,
    lens: fn(&mut V) -> &mut SidePanel,
    store: &Entity<crate::store::Store>,
    content: impl IntoElement,
    window: &Window,
    cx: &mut Context<V>,
) -> Div {
    let (border, bg) = (cx.theme().border, cx.theme().sidebar);
    let body = slide_in(id, div().size_full().child(content));
    side_panel("dock-resize", panel, lens, store, body, window, cx).border_l_1().border_color(border).bg(bg)
}

// ---- anchored popovers -------------------------------------------------------

/// Kept between a popover and the window's edge.
const POPOVER_MARGIN: f32 = 8.;
/// Between the control and its popover.
const POPOVER_GAP: f32 = 6.;

/// Where a popover goes beside the control that opened it, in window
/// coordinates: under a control in the top half (above one lower down),
/// right edges lined up for a control on the right half (left edges
/// otherwise), always 8px inside the window.
#[derive(Clone, Copy, Debug)]
pub struct Anchored {
    pub left: Option<Pixels>,
    pub right: Option<Pixels>,
    pub top: Option<Pixels>,
    pub bottom: Option<Pixels>,
    /// The widest and tallest it can be and stay in the window.
    pub max_w: Pixels,
    pub max_h: Pixels,
}

/// The place for a popover opened by the control at `anchor` (window
/// coordinates, e.g. from a `canvas` in the control). Draw the popover
/// absolute in a window-sized root at the origin and [`Anchored::apply`] it.
pub fn anchored_popover(anchor: Bounds<Pixels>, window: &Window) -> Anchored {
    let view = window.viewport_size();
    let (m, gap) = (px(POPOVER_MARGIN), px(POPOVER_GAP));
    let (left, right, max_w) = if anchor.center().x > view.width / 2. {
        let r = (view.width - anchor.right()).max(m);
        (None, Some(r), view.width - r - m)
    } else {
        let l = anchor.left().max(m);
        (Some(l), None, view.width - l - m)
    };
    let (top, bottom, max_h) = if anchor.center().y <= view.height / 2. {
        let t = anchor.bottom() + gap;
        (Some(t), None, view.height - t - m)
    } else {
        let b = view.height - anchor.top() + gap;
        (None, Some(b), view.height - b - m)
    };
    Anchored { left, right, top, bottom, max_w: max_w.max(px(0.)), max_h: max_h.max(px(0.)) }
}

impl Anchored {
    /// Positions `el` and caps it to the window: its width follows the
    /// content between `min_w` and `max_w` rem, never past the window.
    pub fn apply<E: Styled>(&self, el: E, min_w: f32, max_w: f32, window: &Window) -> E {
        let rem = window.rem_size();
        let max = (rem * max_w).min(self.max_w);
        let min = (rem * min_w).min(max);
        let mut el = el.absolute().min_w(min).max_w(max).max_h(self.max_h);
        if let Some(l) = self.left {
            el = el.left(l);
        }
        if let Some(r) = self.right {
            el = el.right(r);
        }
        if let Some(t) = self.top {
            el = el.top(t);
        }
        if let Some(b) = self.bottom {
            el = el.bottom(b);
        }
        el
    }
}

#[cfg(test)]
mod tests {
    use super::{badge_metrics, count_badge_width, fit_dialog_width, fits_beside, for_me_tip, job_label, rail_badge_extra};
    use gpui_kit::px;

    #[test]
    fn a_dialog_keeps_its_width_when_the_window_is_wide_and_shrinks_when_not() {
        // 42 rem at zoom 100 (16 px): the window is wide, the width is exact.
        assert_eq!(fit_dialog_width(px(672.), px(1680.), px(16.)), px(672.));
        // Zoom 200 in a 960 pt window: 42 rem = 1344 pt, the window leaves 928.
        assert_eq!(fit_dialog_width(px(1344.), px(960.), px(16.)), px(928.));
        // Exactly fits: no change either side of the boundary.
        assert_eq!(fit_dialog_width(px(928.), px(960.), px(16.)), px(928.));
        assert_eq!(fit_dialog_width(px(929.), px(960.), px(16.)), px(928.));
        // A window narrower than the margins is zero, never negative.
        assert_eq!(fit_dialog_width(px(672.), px(20.), px(16.)), px(0.));
    }

    #[test]
    fn a_panel_goes_beside_the_list_only_when_both_fit() {
        // 74 rem dialog at zoom 100 in 960 pt: body 56 rem >= 16 + 1 + 30.
        assert!(fits_beside(px(56. * 16.), px(16.), 16., 1., 30.));
        // Zoom 200, 960 pt: the dialog is 28 rem, the body 26.
        assert!(!fits_beside(px(26. * 32.), px(32.), 16., 1., 30.));
        // The boundary is inclusive.
        assert!(fits_beside(px(47. * 16.), px(16.), 16., 1., 30.));
        assert!(!fits_beside(px(47. * 16. - 1.), px(16.), 16., 1., 30.));
    }

    #[test]
    fn for_me_tip_names_the_extra_in_the_buttons_own_words() {
        assert_eq!(
            for_me_tip(Some("Install"), "Install").as_ref(),
            "Install\nShift-click or right-click to install for me only."
        );
        assert_eq!(
            for_me_tip(None, "Update to 1.2").as_ref(),
            "Shift-click or right-click to update for me only."
        );
        // A file row's own words carry through, and a tip stays above.
        assert_eq!(
            for_me_tip(Some("+2 deps"), "Roll back to 1.20.1").as_ref(),
            "+2 deps\nShift-click or right-click to roll back for me only."
        );
        // The menu says "Install anyway for me only"; the tip says the same.
        assert_eq!(
            for_me_tip(Some("Locked."), "Install anyway").as_ref(),
            "Locked.\nShift-click or right-click to install anyway for me only."
        );
        // No tip: no blank line above.
        assert_eq!(
            for_me_tip(Some("  "), "Switch").as_ref(),
            "Shift-click or right-click to switch for me only."
        );
    }

    #[test]
    fn rail_badge_makes_room_as_digits_grow() {
        for rem in [15., 18.75, 30.] {
            // One digit fits in the button's own padding; more push it wider.
            assert!(rail_badge_extra(1, rem) <= 0.1 * rem);
            assert!(rail_badge_extra(99, rem) < rail_badge_extra(175, rem));
            assert!(rail_badge_extra(175, rem) > 0.);
            assert!(rail_badge_extra(12345, rem) > rail_badge_extra(1234, rem));
            // 16 updates is a 2-digit badge: same room as 99, not 16 digits' worth.
            assert_eq!(rail_badge_extra(16, rem), rail_badge_extra(99, rem));
            assert!(rail_badge_extra(16, rem) < 1.5 * rem);
            assert!(count_badge_width(1, rem) >= badge_metrics(rem).h);
        }
    }

    #[test]
    fn badge_is_whole_pixels_with_a_balanced_gap_at_every_zoom() {
        for zoom in [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200] {
            let rem = 15. * zoom as f32 / 100.;
            let m = badge_metrics(rem);
            assert_eq!(m.h.fract(), 0., "height at {zoom}%");
            // The same look as before at 100%: 14px pill, 4px sides.
            if zoom == 100 {
                assert_eq!((m.h, m.pad), (14., 4.));
            }
            // Grows with the zoom, never shrinks the pill below the digits.
            assert!(m.h >= (rem * 0.75 * 0.7).floor());
        }
    }

    #[test]
    fn job_label_shortens_job_details() {
        assert_eq!(
            job_label("Downloading LL8 Server Files v1.78.1.zip: 311.4 MB of 740.2 MB · 13.5 MB/s · about 32 s left", Some(0.42)),
            "Downloading 42% · 311.4 MB of 740.2 MB · 13.5 MB/s"
        );
        assert_eq!(job_label("Updating mods (40/48)", Some(0.833)), "Updating mods 83% · 40/48");
        assert_eq!(job_label("Comparing files", None), "Comparing files");
    }
}

/// A search or filter field that empties when right-clicked, like the search
/// boxes in Minecraft's creative inventory and JEI. Players expect it there,
/// so search fields get it instead of the cut / copy / paste menu.
pub fn search_input(
    state: &Entity<gpui_kit::component::input::InputState>,
) -> gpui_kit::component::input::Input {
    search_input_plain(state).prefix(Icon::new(IconName::Search).small())
}

/// [`search_input`] without the magnifier, for a box that draws its own.
pub fn search_input_plain(
    state: &Entity<gpui_kit::component::input::InputState>,
) -> gpui_kit::component::input::Input {
    let st = state.clone();
    // The custom menu runs on right-click; it clears the field and returns no
    // items, and an empty menu isn't shown.
    gpui_kit::component::input::Input::new(state).context_menu(move |menu, window, cx| {
        clear_search(&st, window, cx);
        menu
    })
}

/// The words of a search box, lower-case, for `marked`.
pub fn search_words(q: &str) -> Vec<String> {
    q.split_whitespace().map(str::to_lowercase).collect()
}

/// `text` with every place a search word appears tinted, so a hit shows why
/// it matched. Plain text when nothing matches.
pub fn marked(text: impl Into<SharedString>, words: &[String], cx: &App) -> StyledText {
    let text: SharedString = text.into();
    let mut at: Vec<std::ops::Range<usize>> = Vec::new();
    let lower = text.to_lowercase();
    // Lower-casing can change byte lengths outside ASCII; then the offsets
    // wouldn't line up, and the text shows unmarked.
    if lower.len() == text.len() {
        for w in words.iter().filter(|w| !w.is_empty()) {
            let mut from = 0;
            while let Some(i) = lower[from..].find(w.as_str()) {
                let (s, e) = (from + i, from + i + w.len());
                if text.is_char_boundary(s) && text.is_char_boundary(e) {
                    at.push(s..e);
                }
                from = e;
            }
        }
    }
    if at.is_empty() {
        return StyledText::new(text);
    }
    at.sort_by_key(|r| r.start);
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for r in at {
        match merged.last_mut() {
            Some(m) if r.start <= m.end => m.end = m.end.max(r.end),
            _ => merged.push(r),
        }
    }
    let theme = cx.theme();
    let style = HighlightStyle { background_color: Some(theme.primary.opacity(0.28)), color: Some(theme.foreground), ..Default::default() };
    StyledText::new(text).with_highlights(merged.into_iter().map(|r| (r, style)).collect::<Vec<_>>())
}

/// Empties a search field the way deleting the text by hand would: the
/// field's change event fires, so whatever filters on it refreshes, and
/// Ctrl+Z brings the text back.
pub fn clear_search(
    state: &Entity<gpui_kit::component::input::InputState>,
    window: &mut Window,
    cx: &mut App,
) {
    state.update(cx, |s, cx| {
        if !s.value().is_empty() {
            s.replace_all("", window, cx);
        }
    });
}

/// A small round mark on a tab that has something unseen: red for a crash,
/// amber for problems the game will hit at loading.
pub fn tab_dot(color: Hsla) -> Div {
    div().flex_none().size(px(TAB_DOT)).rounded_full().bg(color)
}

const TAB_DOT: f32 = 7.;

/// Fits a row of controls to the room it really has, by stepping through
/// levels the caller defines: level 0 is the full row, each level after it
/// gives up a little more (a long label shortens, then a button goes icon
/// only, then secondary buttons fold into the row's ⋯ menu). Both the room
/// and the row are measured after layout; the window's width alone can't
/// say what a docked panel leaves.
///
/// A row that doesn't fit steps up a level; one whose level below was seen
/// to fit the room it has now steps back down. Widths seen at each level
/// are kept per row `key` (its labels), so a stable room settles on one
/// level without flickering between two.
///
/// Measuring after layout alone would leave the row one frame behind the
/// room: while a panel's edge or the window is dragged every frame would be
/// painted at the level the last frame needed (clipped, or with room left
/// over), and a jump of several levels would take as many frames. So the
/// page tells Fit how much room it has as it renders ([`set_page_room`]):
/// the row's room keeps a fixed distance to it, learned when the row was
/// measured, and with the widths already seen at each level the row picks
/// the level that fits before it is laid out. Measuring stays the fallback
/// for a level not seen yet.
#[derive(Clone, Default)]
pub struct Fit(Rc<std::cell::RefCell<FitState>>);

#[derive(Default)]
struct FitState {
    level: usize,
    /// The row's own width at each level, seen when it overflowed.
    need: Vec<Option<f32>>,
    /// The row's box width this frame, till the room it's held to is known.
    last_w: Option<f32>,
    /// Room given from outside (`room_probe`), else measured around the row.
    outer_room: Option<f32>,
    /// `room_probe`'s room before it's floored at 0: how far short a
    /// region is, for a caller with a step past the row's own levels.
    /// With the rem size it was measured at.
    probe_raw: Option<(f32, f32)>,
    room: f32,
    key: u64,
    /// `need` for the last few other keys: a row whose content flips with the
    /// window's width (the Mods bar's hint) would otherwise learn its widths
    /// again, a wrong frame per level, every time the width crosses over.
    others: Vec<(u64, Vec<Option<f32>>)>,
    /// The page's room less the row's, when the row was last measured
    /// (with a probe: less its room before the floor, which `short_by`
    /// reads too, so it keeps up with a dragged edge like the level does).
    offset: Option<f32>,
    /// What `short_by` last told the caller, to redraw when it's stale.
    short_drawn: Option<f32>,
    /// What else in the row moves this row's room, as the caller sees it
    /// this frame (the header's actions level and whether the art shows,
    /// beside the name's pills): `offset` is kept per context too, else
    /// every time it changed this row would be drawn one frame against the
    /// room the old one left.
    context: u64,
    offsets: Vec<(u64, f32)>,
}

thread_local! {
    static PAGE_ROOM: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// The width (px) the page holding [`Fit`] rows has this frame: the window
/// less the side panels beside it, as the page works it out while it renders
/// (a panel being dragged included). Set before the rows render.
pub fn set_page_room(px: f32) {
    PAGE_ROOM.with(|r| r.set(Some(px)));
}

/// [`page_room`] for callers that pick a layout by how much room the page has.
pub fn page_room_px() -> Option<f32> {
    page_room()
}

fn page_room() -> Option<f32> {
    PAGE_ROOM.with(|r| r.get())
}

impl FitState {
    fn learn_offset(&mut self, off: f32) {
        self.offset = Some(off);
        let k = self.context;
        match self.offsets.iter_mut().find(|(c, _)| *c == k) {
            Some(o) => o.1 = off,
            None => {
                self.offsets.push((k, off));
                if self.offsets.len() > 16 {
                    self.offsets.remove(0);
                }
            }
        }
    }

    /// The page's room less the row's for this frame: the one learned in
    /// the context it's in now, else the last one learned.
    fn offset_now(&self) -> Option<f32> {
        self.offsets.iter().find(|(c, _)| *c == self.context).map(|o| o.1).or(self.offset)
    }

    /// How many rems the row, at its level, is wider than `raw` px.
    fn short(&self, raw: f32, rem: f32) -> f32 {
        match self.need.get(self.level).copied().flatten() {
            Some(n) if rem > 0. => ((n - raw) / rem).max(0.),
            _ => 0.,
        }
    }

    /// The row's content changed: keeps the widths seen for the old content
    /// and takes back any seen for the new.
    fn switch_key(&mut self, key: u64) {
        let old = std::mem::take(&mut self.need);
        if !old.is_empty() {
            self.others.retain(|(k, _)| *k != self.key);
            self.others.insert(0, (self.key, old));
            self.others.truncate(4);
        }
        if let Some(i) = self.others.iter().position(|(k, _)| *k == key) {
            self.need = self.others.remove(i).1;
        }
        self.key = key;
    }

    /// The level `room` calls for by the widths seen: down while the level
    /// below was seen to fit, up while this one was seen not to. It only
    /// goes where measuring would also take it, so the two never disagree
    /// and flicker; a level with no width seen is left to measuring.
    fn predict(&self, room: f32) -> usize {
        let top = self.need.len() - 1;
        let mut l = self.level.min(top);
        while l > 0 && self.need[l - 1].is_some_and(|n| n <= room + 0.5) {
            l -= 1;
        }
        while l < top && self.need[l].is_some_and(|n| n > room + 0.5) {
            l += 1;
        }
        l
    }

    /// Takes in this frame's row width against `room`; true when the level
    /// changed. The row's box grows to fill the room, so only a row wider
    /// than the room shows its own width: that is the one kept, and one
    /// kept that now fits a smaller room is forgotten (its content changed).
    fn decide(&mut self, room: f32, max: usize) -> bool {
        let Some(w) = self.last_w.take() else { return false };
        self.room = room;
        // A box squeezed to nothing no longer moves with the page; a probe
        // learned it from its room before the floor (`room_probe`).
        if let Some(page) = page_room()
            && room > 0.5
            && self.probe_raw.is_none()
        {
            self.learn_offset(page - room);
        }
        if self.need.len() <= max {
            self.need.resize(max + 1, None);
        }
        let l = self.level.min(max);
        if w > room + 0.5 {
            self.need[l] = Some(w);
        } else if self.need[l].is_some_and(|n| n > room + 0.5) {
            self.need[l] = None;
        }
        let next = if w > room + 0.5 && l < max {
            l + 1
        } else if l > 0 && self.need[l - 1].is_none_or(|n| n <= room + 0.5) {
            l - 1
        } else {
            l
        };
        self.level = next;
        next != l
    }
}

impl Fit {
    /// The level to render this frame: the one the page's room this frame
    /// calls for, when the row has been measured against it before.
    pub fn level(&self) -> usize {
        let mut st = self.0.borrow_mut();
        if let (Some(page), Some(offset)) = (page_room(), st.offset_now())
            && !st.need.is_empty()
        {
            let room = page - offset;
            let p = st.predict(room);
            st.level = p;
        }
        st.level
    }

    /// For a row whose room moves with other parts of the layout, not only
    /// the page (see `FitState::context`): a key for how those are drawn
    /// this frame. Set before [`Fit::level`].
    pub fn context(&self, key: u64) {
        self.0.borrow_mut().context = key;
    }

    /// How many rems the row, at the level it's on, is wider than the room
    /// `room_probe` measured (0 when it fits or nothing was measured).
    pub fn short_by(&self) -> f32 {
        let mut st = self.0.borrow_mut();
        let Some((raw, rem)) = st.probe_raw else { return 0. };
        // This frame's room, from the page's, when the probe was seen
        // against it; else the room the probe last measured.
        let raw = match (page_room(), st.offset_now()) {
            (Some(page), Some(off)) => page - off,
            _ => raw,
        };
        let short = st.short(raw, rem);
        st.short_drawn = Some(short);
        short
    }

    /// The room `room_probe` found, in rem, before it is floored at 0 (so
    /// negative when what the region must keep leaves the row less than
    /// nothing), against this frame's page room like [`Fit::short_by`].
    /// At the row's last level nothing is measured any more (it takes what
    /// it is given), so this is the only way to see it has no room left.
    pub fn probe_rem(&self) -> Option<f32> {
        let st = self.0.borrow();
        let (raw, rem) = st.probe_raw?;
        let raw = match (page_room(), st.offset_now()) {
            (Some(page), Some(off)) => page - off,
            _ => raw,
        };
        (rem > 0.).then(|| raw / rem)
    }

    /// Wraps `row` (laid out at its natural width, never squeezed) in a box
    /// that takes whatever room its parent gives, clipped. `max` is the
    /// highest level the caller has; `key` changes when the row's content
    /// does (widths are kept per key, so flipping back is free).
    pub fn wrap(&self, id: impl Into<SharedString>, row: impl IntoElement, max: usize, key: u64, view: EntityId) -> Stateful<Div> {
        self.wrap_at(id, row, max, key, view, false)
    }

    /// [`Fit::wrap`] for a row that sits at the end of its box (a column
    /// aligned to the right, as the hero's figures over its actions).
    pub fn wrap_end(&self, id: impl Into<SharedString>, row: impl IntoElement, max: usize, key: u64, view: EntityId) -> Stateful<Div> {
        self.wrap_at(id, row, max, key, view, true)
    }

    fn wrap_at(&self, id: impl Into<SharedString>, row: impl IntoElement, max: usize, key: u64, view: EntityId, end: bool) -> Stateful<Div> {
        {
            let mut st = self.0.borrow_mut();
            if st.key != key {
                st.switch_key(key);
            }
            st.level = st.level.min(max);
        }
        let fit = self.clone();
        let id: SharedString = id.into();
        // At the last level the row takes the room it's given and copes
        // itself (a tab bar scrolls); before it, it keeps its natural width
        // so it can be measured against the room.
        let last = self.level() >= max;
        let rid = id.clone();
        h_flex()
            .relative()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            // At the end, the row keeps its own width (it doesn't grow into
            // a box another row made wider), so what's measured is its own.
            .when(end, |d| d.justify_end())
            .child(
                div()
                    .flex()
                    .when(!end, |d| d.flex_grow(1.))
                    .map(|d| if last { d.flex_shrink(1.).min_w_0() } else { d.flex_shrink_0() })
                    .child(row),
            )
            .child(canvas(|_, _, _| {}, |_, _, _, _| {}).absolute().inset_0())
            .on_children_prepainted(move |b, _, cx| {
                let (Some(inner), Some(outer)) = (b.first(), b.get(1)) else { return };
                let changed = {
                    let mut st = fit.0.borrow_mut();
                    st.last_w = Some(f32::from(inner.size.width));
                    // With a probe the room is known once the probe, later
                    // in this frame, has been laid out: it decides then.
                    st.outer_room.is_none() && st.decide(f32::from(outer.size.width), max)
                };
                fit_seen(&rid, &fit, max, inner, outer);
                if changed {
                    notify_after_frame(view, cx);
                }
            })
            .id(ElementId::Name(id))
    }

    /// For a row whose room isn't its box (a column that hugs its content):
    /// an invisible element filling the region the row may use; `minus` is
    /// what else in that region (in rem) the row must leave room for.
    pub fn room_probe(&self, minus: f32, max: usize, view: EntityId) -> impl IntoElement {
        let fit = self.clone();
        canvas(
            move |bounds, window, cx| {
                let raw = f32::from(bounds.size.width - window.rem_size() * minus);
                let room = raw.max(0.);
                let rem = f32::from(window.rem_size());
                let mut st = fit.0.borrow_mut();
                let moved = st.probe_raw.replace((raw, rem)).is_none_or(|(w, _)| (w - raw).abs() > 0.5);
                if let Some(page) = page_room() {
                    st.learn_offset(page - raw);
                }
                st.outer_room = Some(room);
                // The row wasn't laid out this frame (its part was reused)
                // but the room moved: judge it by the width it last showed.
                if moved && st.last_w.is_none() {
                    st.last_w = Some(st.need.get(st.level).copied().flatten().unwrap_or(0.));
                }
                let changed = st.decide(room, max);
                // Even at the same level: a caller reading `short_by` draws
                // differently for the new room, so it redraws when what it
                // drew this frame is no longer right.
                // Once per read: a caller that stopped reading it (the
                // header no longer squeezed) mustn't be redrawn every frame.
                let short = st.short(raw, rem);
                let stale = st.short_drawn.is_some_and(|d| (d - short).abs() > 0.01);
                if stale {
                    st.short_drawn = None;
                }
                if changed || stale {
                    notify_after_frame(view, cx);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

/// An invisible element filling its parent that tells `view` how wide the
/// parent really is (px, kept in `seen`), and redraws `view` when that moves.
/// For a list whose rows fold parts away by the room they have: the room is
/// the list's box, which doesn't depend on what the rows show, so the fold
/// can't flicker between two levels (unlike a row measured against its own
/// width, see [`Fit`]). The parent must be `relative()`.
pub fn width_probe(seen: Rc<std::cell::Cell<f32>>, view: EntityId) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            let w = f32::from(bounds.size.width);
            if (seen.get() - w).abs() > 0.5 {
                seen.set(w);
                notify_after_frame(view, cx);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// A notify from inside a frame (prepaint) marks the view dirty but not the
/// cached parts it draws through, and the dirty marks are cleared when the
/// frame ends, so the next frame can reuse a part still showing the old
/// level (a tab bar left clipped). Sent once the frame is done, it redraws
/// like any other change.
fn notify_after_frame(view: EntityId, cx: &mut App) {
    cx.defer(move |cx| cx.notify(view));
}

/// What a fitted row looked like on its last frame, in window pixels: the
/// MCP `state` reports these so a test can check a row from its real
/// bounds (one line, inside its box) instead of reading pixels off a
/// screenshot, where a backdrop gradient blurs the edges.
#[derive(Clone)]
struct FitSeen {
    at: std::time::Instant,
    level: usize,
    max: usize,
    room: f32,
    row: Bounds<Pixels>,
    host: Bounds<Pixels>,
}

static FIT_SEEN: std::sync::Mutex<Vec<(SharedString, FitSeen)>> = std::sync::Mutex::new(Vec::new());

fn fit_seen(id: &SharedString, fit: &Fit, max: usize, row: &Bounds<Pixels>, host: &Bounds<Pixels>) {
    let st = fit.0.borrow();
    let seen = FitSeen { at: std::time::Instant::now(), level: st.level, max, room: st.room, row: *row, host: *host };
    if let Ok(mut all) = FIT_SEEN.lock() {
        match all.iter_mut().find(|(k, _)| k == id) {
            Some((_, s)) => *s = seen,
            None => all.push((id.clone(), seen)),
        }
    }
}

/// The fitted rows drawn in the last second (see [`FitSeen`]): each one's
/// level, the room it had and the bounds of the row and of its box.
/// `right_gap` is the box's right edge less the row's (negative: clipped).
pub fn fit_report() -> serde_json::Value {
    let r = |x: Pixels| (f32::from(x) * 10.).round() / 10.;
    let all = FIT_SEEN.lock().map(|a| a.clone()).unwrap_or_default();
    let rows: Vec<_> = all
        .iter()
        .filter(|(_, s)| s.at.elapsed() < Duration::from_secs(1))
        .map(|(id, s)| {
            serde_json::json!({
                "id": id.as_ref(),
                "level": s.level,
                "max": s.max,
                "room": (s.room * 10.).round() / 10.,
                "row": [r(s.row.origin.x), r(s.row.origin.y), r(s.row.size.width), r(s.row.size.height)],
                "box": [r(s.host.origin.x), r(s.host.origin.y), r(s.host.size.width), r(s.host.size.height)],
                "right_gap": r(s.host.right() - s.row.right()),
            })
        })
        .collect();
    serde_json::Value::Array(rows)
}

/// Reports an element's bounds under `id` beside the fitted rows (see
/// [`fit_report`]), for a check that needs a box the rows don't give: the
/// page a row must stay inside, or the column beside it.
pub fn bounds_probe(id: &'static str) -> impl IntoElement {
    canvas(
        move |b, _, _| {
            let seen = FitSeen { at: std::time::Instant::now(), level: 0, max: 0, room: f32::from(b.size.width), row: b, host: b };
            if let Ok(mut all) = FIT_SEEN.lock() {
                match all.iter_mut().find(|(k, _)| k.as_ref() == id) {
                    Some((_, s)) => *s = seen,
                    None => all.push((id.into(), seen)),
                }
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// A key for [`Fit::wrap`] from the texts a row shows.
pub fn fit_key<'a>(parts: impl IntoIterator<Item = &'a str>) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for p in parts {
        p.hash(&mut h);
    }
    h.finish()
}

/// Toasts with a button. The kit's `Notification::action` puts the button
/// beside the words, so a long label (or a long name in the title) leaves
/// the words a narrow column that wraps every word or two. This puts the
/// button under the words, right-aligned, and keeps the words full width.
pub trait ToastAction {
    fn action_below<F>(self, action: F) -> Self
    where
        F: Fn(
                &mut gpui_kit::component::notification::Notification,
                &mut Window,
                &mut Context<gpui_kit::component::notification::Notification>,
            ) -> Button
            + 'static;
}

impl ToastAction for gpui_kit::component::notification::Notification {
    fn action_below<F>(self, action: F) -> Self
    where
        F: Fn(
                &mut gpui_kit::component::notification::Notification,
                &mut Window,
                &mut Context<gpui_kit::component::notification::Notification>,
            ) -> Button
            + 'static,
    {
        // Like the kit's action: a toast that asks something stays until
        // it's answered or closed.
        self.autohide(false).content(move |note, window, cx| {
            h_flex().w_full().justify_end().pt_2().child(action(note, window, cx).small()).into_any_element()
        })
    }
}

/// A name cut to `max` characters with an ellipsis, for a toast or a button
/// label that has no room for a long server or friend name (GPUI breaks a
/// word too long for its line in the middle).
pub fn short_label(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_string();
    }
    let cut: String = name.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod fit_tests {
    use super::{Fit, set_page_room};

    /// The row's own width at levels 0..=3; the last level squeezes.
    const NATURAL: [f32; 4] = [500., 400., 300., 200.];
    const MAX: usize = 3;
    /// What the page has beyond the row's room (padding, other controls).
    const AROUND: f32 = 120.;

    /// One frame: the page renders (level picked), the row is laid out in
    /// a box that grows to the room, and Fit takes in what it measured.
    /// Returns the level painted and whether that frame was the wrong one.
    fn frame(fit: &Fit, room: f32) -> (usize, bool) {
        set_page_room(room + AROUND);
        let l = fit.level().min(MAX);
        let w = if l == MAX { NATURAL[l].min(room) } else { NATURAL[l].max(room) };
        let mut st = fit.0.borrow_mut();
        st.last_w = Some(w);
        (l, st.decide(room, MAX))
    }

    fn settle(fit: &Fit, room: f32) -> usize {
        for _ in 0..10 {
            if !frame(fit, room).1 {
                return frame(fit, room).0;
            }
        }
        panic!("no level settles at {room}");
    }

    #[test]
    fn learns_once_then_keeps_up_in_the_same_frame() {
        let fit = Fit::default();
        assert_eq!(settle(&fit, 600.), 0);
        // First time narrower than a level: measured, one frame late.
        assert_eq!(settle(&fit, 450.), 1);
        assert_eq!(settle(&fit, 350.), 2);
        assert_eq!(settle(&fit, 250.), 3);
        assert_eq!(settle(&fit, 600.), 0);
        // Seen before: every frame of a drag is drawn at the right level.
        for room in [580., 480., 450., 390., 320., 299., 250., 180., 260., 310., 420., 520., 700.] {
            let (l, wrong) = frame(&fit, room);
            let want = NATURAL[..MAX].iter().position(|n| *n <= room).unwrap_or(MAX);
            assert_eq!((l, wrong), (want, false), "room {room}");
        }
        // A jump of several levels at once too.
        assert_eq!(frame(&fit, 150.), (3, false));
        assert_eq!(frame(&fit, 900.), (0, false));
    }

    /// At its last level a row takes what it is given, so `short_by` can't
    /// tell it has none left; `probe_rem` does, even below zero (the hero
    /// drops its art on it, else Play is cut off).
    #[test]
    fn the_probes_room_before_its_floor_shows_a_row_with_none_left() {
        let fit = Fit::default();
        // A probe 16 rem wide at 16 px per rem that must leave 24 rem.
        fit.0.borrow_mut().probe_raw = Some((16. * 16. - 24. * 16., 16.));
        assert_eq!(fit.probe_rem(), Some(-8.));
        assert_eq!(fit.short_by(), 0.);
        // The page narrower by 2 rem than when the probe learned its offset.
        set_page_room(500.);
        fit.0.borrow_mut().offset = Some(500. - (16. * 16. - 24. * 16.));
        set_page_room(500. - 32.);
        assert_eq!(fit.probe_rem(), Some(-10.));
        // Nothing measured yet: no opinion.
        assert_eq!(Fit::default().probe_rem(), None);
    }

    #[test]
    fn a_steady_room_stays_put() {
        let fit = Fit::default();
        settle(&fit, 600.);
        settle(&fit, 350.);
        for _ in 0..5 {
            assert_eq!(frame(&fit, 350.), (2, false));
        }
    }

    #[test]
    fn content_flipping_back_keeps_what_it_learned() {
        let fit = Fit::default();
        for room in [600., 450., 350., 250., 600.] {
            settle(&fit, room);
        }
        let learned = fit.0.borrow().need.clone();
        fit.0.borrow_mut().switch_key(1);
        assert!(fit.0.borrow().need.is_empty());
        fit.0.borrow_mut().switch_key(0);
        assert_eq!(fit.0.borrow().need, learned);
        assert_eq!(frame(&fit, 320.), (2, false));
    }

    /// A row whose room is what a row beside it leaves (the header's pills
    /// beside its actions): once both have been seen at a level, a drag
    /// that moves the other row's level is drawn right in the same frame.
    #[test]
    fn a_row_beside_another_keeps_up_with_its_level() {
        let (actions, pills) = (Fit::default(), Fit::default());
        // The actions take 300 at level 0 and 100 from level 1, so the
        // pills' room jumps up by 200 as the page gets narrower.
        let acts = |l: usize| if l == 0 { 300. } else { 100. };
        let one = |page: f32, learn: bool| -> (usize, usize, bool) {
            set_page_room(page);
            let la = actions.level().min(MAX);
            pills.context(la as u64);
            let lp = pills.level().min(MAX);
            let (ra, rp) = (page - 50. - 100., page - 50. - acts(la));
            let w = |l: usize, r: f32| if l == MAX { NATURAL[l].min(r) } else { NATURAL[l].max(r) };
            let wrong_p = {
                let mut st = pills.0.borrow_mut();
                st.last_w = Some(w(lp, rp));
                st.decide(rp, MAX)
            };
            let wrong_a = {
                let mut st = actions.0.borrow_mut();
                st.last_w = Some(if la == 0 { 300f32.max(ra) } else { 100f32.max(ra) });
                st.decide(ra, 1)
            };
            if !learn {
                assert!(!wrong_a && !wrong_p, "page {page}: actions {la}, pills {lp}");
            }
            (la, lp, wrong_a || wrong_p)
        };
        let pages = [1000., 900., 820., 780., 700., 600., 520., 440., 400., 380.];
        for _ in 0..3 {
            for p in pages.iter().chain(pages.iter().rev()) {
                while one(*p, true).2 {}
            }
        }
        for p in pages.iter().chain(pages.iter().rev()) {
            one(*p, false);
        }
    }

    /// A row held to a probe at its last level, still short: `short_by`
    /// follows the page's room this frame, not the one the probe last saw.
    #[test]
    fn short_by_keeps_up_with_the_page() {
        let fit = Fit::default();
        for room in [600., 450., 350., 150.] {
            settle(&fit, room);
        }
        {
            let mut st = fit.0.borrow_mut();
            st.need[MAX] = Some(200.);
            st.probe_raw = Some((150., 10.));
            st.offset = Some(150. + AROUND - 150.);
        }
        set_page_room(150. + AROUND);
        assert_eq!(fit.short_by(), 5.);
        // The edge is dragged 30 px narrower: short by 3 rem more at once.
        set_page_room(120. + AROUND);
        assert_eq!(fit.short_by(), 8.);
        set_page_room(400. + AROUND);
        assert_eq!(fit.short_by(), 0.);
    }
}

/// What of `text` stays with the thing before it (a space, a comma, a period)
/// and the words after, each with its own space.
fn flow_split(text: &str) -> (&str, Vec<&str>) {
    let at = text.find(|c: char| !" ,.;:)".contains(c)).unwrap_or(text.len());
    let (lead, rest) = text.split_at(at);
    (lead, rest.split_inclusive(' ').collect())
}

/// Adds `text` to a wrapping line word by word. Punctuation after a mod's
/// name stays on the name's line, never alone at the start of the next.
pub fn flow_words(items: &mut Vec<AnyElement>, text: &str) {
    let (lead, words) = flow_split(text);
    let word = |w: &str| div().flex_none().child(w.to_string()).into_any_element();
    if !lead.is_empty() {
        match items.pop() {
            Some(before) => items.push(h_flex().max_w_full().min_w_0().items_center().child(before).child(word(lead)).into_any_element()),
            None => items.push(word(lead)),
        }
    }
    items.extend(words.into_iter().map(word));
}

#[cfg(test)]
mod flow_tests {
    use super::flow_split;

    #[test]
    fn punctuation_stays_with_what_came_before() {
        assert_eq!(flow_split(", which isn't here."), (", ", vec!["which ", "isn't ", "here."]));
        assert_eq!(flow_split(" needs "), (" ", vec!["needs "]));
        assert_eq!(flow_split("."), (".", vec![]));
        assert_eq!(flow_split("Mia removed "), ("", vec!["Mia ", "removed "]));
    }
}

#[cfg(test)]
mod short_label_tests {
    use super::short_label;

    #[test]
    fn cuts_long_names_only() {
        assert_eq!(short_label("dg", 24), "dg");
        assert_eq!(short_label("abcdefghij", 10), "abcdefghij");
        assert_eq!(short_label("abcdefghijk", 10), "abcdefghi…");
        // No space left before the ellipsis, and counted in characters.
        assert_eq!(short_label("Drunk Gamblers Server", 7), "Drunk…");
        assert_eq!(short_label("ÄÖÜäöüßÄÖÜ!", 10), "ÄÖÜäöüßÄÖ…");
    }
}

#[cfg(test)]
mod fit_tabs_tests {
    use super::{TabLevel, TabsFit, tabs_fit};

    // Widths (px) of "Description", "Files 87", "Dependencies 0", "Comments 0", "Issues".
    const W: [f32; 5] = [80., 55., 100., 85., 45.];

    #[test]
    fn full_labels_while_they_fit() {
        // 365 of labels + 4 gaps of 16 = 429.
        assert_eq!(tabs_fit(&W, 0, 500.), TabsFit::Full);
        assert_eq!(tabs_fit(&W, 0, 437.), TabsFit::Full);
        // Needs 8px free at the end: one pixel less and it shrinks.
        assert_eq!(tabs_fit(&W, 0, 436.), TabsFit::Icons);
    }

    #[test]
    fn icons_keep_the_open_tab_label() {
        // Open tab: 16 + 6 + 80, four icons of 24, four gaps: 262.
        assert_eq!(tabs_fit(&W, 0, 352.), TabsFit::Icons);
        assert_eq!(tabs_fit(&W, 0, 270.), TabsFit::Icons);
        assert_eq!(tabs_fit(&W, 0, 269.), TabsFit::Menu);
        // A longer open label needs more room.
        assert_eq!(tabs_fit(&W, 2, 280.), TabsFit::Menu);
    }

    #[test]
    fn menu_when_even_icons_do_not_fit() {
        assert_eq!(tabs_fit(&W, 0, 120.), TabsFit::Menu);
        assert_eq!(tabs_fit(&[], 0, 0.), TabsFit::Full);
    }

    #[test]
    fn tab_levels_go_labels_then_icons_then_fold_then_tiny() {
        // Eight tabs: level 0 is every label, 1 the icons, 2..=8 fold one
        // more tab each (never the last one), 9 is the icon-only open tab.
        let at = |l| TabLevel::at(l, 8);
        assert_eq!(at(0), TabLevel { icons: false, folds: 0, tiny: false });
        assert_eq!(at(1), TabLevel { icons: true, folds: 0, tiny: false });
        assert_eq!(at(2), TabLevel { icons: true, folds: 1, tiny: false });
        assert_eq!(at(8), TabLevel { icons: true, folds: 7, tiny: false });
        assert_eq!(at(9), TabLevel { icons: true, folds: 7, tiny: true });
        assert_eq!(TabLevel::max(8), 9);
        // Past the top it stays there; one tab has icons, then tiny.
        assert_eq!(at(40), at(9));
        assert_eq!(TabLevel::at(1, 1), TabLevel { icons: true, folds: 0, tiny: false });
        assert_eq!(TabLevel::at(2, 1), TabLevel { icons: true, folds: 0, tiny: true });
    }
}

/// One of the Overview's stat cards: icon and small caps label on top, the
/// caller adds the figure. Shared by the server stat cards and the relay
/// card.
pub fn stat_card(id: &'static str, icon: IconName, label: &str, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    v_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .gap_1()
        .px_4()
        .py_3()
        .rounded(theme.radius_lg)
        .bg(theme.foreground.opacity(0.03))
        .border_1()
        .border_color(theme.border)
        .hover(|st| {
            st.border_color(theme.muted_foreground.opacity(0.45))
                .shadow(vec![BoxShadow::new(px(0.), px(8.), black().opacity(0.25)).blur_radius(px(24.))])
        })
        .child(
            h_flex()
                .gap_1p5()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(Icon::new(icon).xsmall())
                .child(label.to_uppercase()),
        )
}
