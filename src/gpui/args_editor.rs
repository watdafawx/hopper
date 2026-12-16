//! The Java arguments box as a small code editor: each flag coloured
//! (prefix, name, value; unknown, clashing and malformed flags underlined),
//! a hover card saying what the flag does and what's wrong with it, and
//! suggestions while typing `-XX:`, `-X` or `-D`. The marks and suggestions
//! come from hopper-core's `jvm_editor`, which Hopper Server's panel uses too.

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use crate::widgets;
use gpui_kit::component::input::{
    EditorState, Escape, HoverProvider, IndentInline, MoveDown, MoveUp, Rope, RopeExt as _, TextDecoration,
    TextDecorationCollection,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::jvm_args::Target;
use hopper::jvm_editor::{self, Level, Memory};
use lsp_types::{Hover, HoverContents, MarkupContent, MarkupKind};
use std::cell::RefCell;
use std::rc::Rc;

/// What the marks depend on besides the text.
#[derive(Clone, Copy, PartialEq)]
pub struct Context {
    pub target: Target,
    pub memory: Memory,
    /// A group copy that shares its arguments: what this Java can't use is
    /// left out when the game starts and stays in the text for the group, so
    /// those lines are greyed, not marked wrong.
    pub shared: bool,
}

/// The box's height in rows: never less than this.
const MIN_ROWS: f32 = 3.;
/// Fitted to the flags, it grows up to this many rows, then scrolls.
const AUTO_ROWS: f32 = 12.;
/// Dragged taller, it stops here.
const MAX_ROWS: f32 = 40.;
/// Padding and border above and below the rows, in rems so it grows with the
/// zoom. Any less and the rows overflow the box, which then keeps the wheel
/// from scrolling the page.
const PAD: f32 = 1.25;

fn pad(cx: &App) -> Pixels {
    cx.theme().font_size * PAD
}

/// Dragging the box's bottom edge.
pub struct Resize;

struct ResizeGhost;

impl Render for ResizeGhost {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The editor plus what its hover card reads. It shows one flag per line;
/// [`jvm_editor::compact`] turns that back into the one-line saved value.
pub struct ArgsEditor {
    pub state: Entity<EditorState>,
    ctx: Rc<RefCell<Context>>,
    marks: RefCell<Option<TextDecorationCollection>>,
    /// (text, context, theme colours) the marks were drawn for; a theme switch redraws them.
    drawn: RefCell<Option<(String, Context, (Hsla, Hsla))>>,
    /// Rows while the bottom edge is dragged.
    drag: Option<f32>,
    /// The suggestions under the caret while a flag is typed.
    menu: Entity<Menu>,
}

/// The list of known flags under the caret, drawn above everything, inside
/// the window whatever the window's size or where the caret is.
pub struct Menu {
    editor: Entity<EditorState>,
    open: Option<Open>,
}

/// An open list: where the typed word starts in the text, the matches and
/// the highlighted one.
struct Open {
    start: usize,
    items: Vec<jvm_editor::Suggestion>,
    selected: usize,
    /// The first row on show.
    top: usize,
}

/// Rows the list shows at most; more scroll with the highlight.
const MENU_ROWS: usize = 8;

/// The highlight after moving `by` rows, wrapping at both ends.
fn step(selected: usize, len: usize, by: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (selected as isize + by).rem_euclid(len as isize) as usize
}

/// The first row to show when `shown` rows fit: where it was, moved only as
/// far as it takes to keep the highlighted row on show.
fn first_row(top: usize, selected: usize, shown: usize, len: usize) -> usize {
    let top = if selected < top { selected } else if selected >= top + shown { selected + 1 - shown } else { top };
    top.min(len.saturating_sub(shown))
}

impl ArgsEditor {
    pub fn new(placeholder: &'static str, window: &mut Window, cx: &mut App) -> Self {
        let ctx = Rc::new(RefCell::new(Context { target: Target::default(), memory: Memory::Free, shared: false }));
        let hover_ctx = ctx.clone();
        let state = cx.new(|cx| {
            // One flag per line with its number; a long one scrolls sideways
            // rather than wrapping in the middle of the flag.
            let mut s = EditorState::new(window, cx)
                .line_number(true)
                .folding(false)
                .auto_close(false)
                .smart_indent(false)
                .searchable(false)
                .soft_wrap(false)
                // A small box: the default empty rows below let the wheel
                // scroll every argument out of it.
                .scroll_beyond_last_line(Some(0))
                .placeholder(placeholder);
            let lsp = s.lsp_mut();
            // The suggestions are Hopper's own list ([`Menu`]): the editor's
            // can't be kept inside a small window.
            lsp.hover_provider = Some(Rc::new(Explain(hover_ctx)));
            s
        });
        let menu = cx.new(|_| Menu { editor: state.clone(), open: None });
        Self { state, ctx, marks: RefCell::new(None), drawn: RefCell::new(None), drag: None, menu }
    }

    /// Shows `args` (a saved value) one flag per line.
    pub fn show(&self, args: &str, window: &mut Window, cx: &mut App) {
        let lines = jvm_editor::one_per_line(args);
        self.state.update(cx, |s, cx| {
            if s.value().as_ref() != lines {
                s.set_value(lines, window, cx);
            }
        });
    }

    /// The text as it's saved: the flags on one line.
    pub fn saved(&self, cx: &App) -> String {
        jvm_editor::compact(self.state.read(cx).value().as_ref())
    }

    /// Puts flags typed side by side (or pasted) back on lines of their own.
    /// Called when the box loses focus, so the caret never jumps while typing.
    pub fn tidy(&self, window: &mut Window, cx: &mut App) {
        let now = self.state.read(cx).value().to_string();
        self.show(&now, window, cx);
    }

    /// The list of suggestions: a child of the view that draws the editor.
    pub fn menu(&self) -> Entity<Menu> {
        self.menu.clone()
    }

    /// Looks at the word before the caret after the text changed: opens the
    /// list when it's the start of a known flag, closes it when not. Only
    /// while the box has the focus, so a preset or a saved value filling it
    /// never pops the list up.
    pub fn suggest(&self, window: &Window, cx: &mut App) {
        let focused = self.state.focus_handle(cx).is_focused(window);
        let s = self.state.read(cx);
        let wanted = focused && s.selected_range().is_empty();
        let text = s.value().to_string();
        let (start, word) = jvm_editor::word_at(&text, s.cursor());
        let items = if wanted { jvm_editor::complete(word) } else { Vec::new() };
        self.menu.update(cx, |m, cx| {
            m.open = (!items.is_empty()).then_some(Open { start, items, selected: 0, top: 0 });
            cx.notify();
        });
    }

    /// Closes the list (the box lost the focus).
    pub fn close_menu(&self, cx: &mut App) {
        self.menu.update(cx, |m, cx| {
            if m.open.take().is_some() {
                cx.notify();
            }
        });
    }

    /// Up and Down move the highlight; Tab and Enter pick it (no indent, no
    /// new line after the flag); Esc closes the list. Only while it's open.
    /// Put on an element around the editor.
    pub fn keys<E: InteractiveElement>(&self, el: E) -> E {
        fn on<E: InteractiveElement, A: Action>(
            el: E,
            menu: &Entity<Menu>,
            f: impl Fn(&mut Menu, &mut Window, &mut gpui_kit::Context<Menu>) + 'static,
        ) -> E {
            let menu = menu.clone();
            el.capture_action(move |_: &A, window, cx| {
                if menu.read(cx).open.is_some() {
                    menu.update(cx, |m, cx| {
                        f(m, window, cx);
                        cx.notify();
                    });
                    cx.stop_propagation();
                }
            })
        }
        let by = |d: isize| {
            move |m: &mut Menu, _: &mut Window, _: &mut gpui_kit::Context<Menu>| {
                if let Some(o) = &mut m.open {
                    o.selected = step(o.selected, o.items.len(), d);
                }
            }
        };
        let pick = |m: &mut Menu, window: &mut Window, cx: &mut gpui_kit::Context<Menu>| m.accept(window, cx);
        let el = on::<_, MoveUp>(el, &self.menu, by(-1));
        let el = on::<_, MoveDown>(el, &self.menu, by(1));
        let el = on::<_, IndentInline>(el, &self.menu, pick);
        let el = on::<_, gpui_kit::component::input::Enter>(el, &self.menu, pick);
        // The window's own Esc (closing a panel, leaving Settings) would take
        // the key first: with the list open Esc closes only the list.
        let el = on::<_, crate::app::ClosePanel>(el, &self.menu, |m, _, _| m.open = None);
        on::<_, Escape>(el, &self.menu, |m, _, _| m.open = None)
    }

    /// Recolours the flags when the text or what they're checked against
    /// changed. Cheap to call on every render.
    pub fn refresh(&self, ctx: Context, cx: &mut App) {
        let text = self.state.read(cx).value().to_string();
        let text = text.as_str();
        if self.drawn.borrow().as_ref().is_some_and(|(t, c, k)| t == text && *c == ctx && *k == (cx.theme().muted_foreground, cx.theme().blue)) {
            return;
        }
        *self.ctx.borrow_mut() = ctx;
        *self.drawn.borrow_mut() = Some((text.to_string(), ctx, (cx.theme().muted_foreground, cx.theme().blue)));
        let theme = cx.theme();
        let (muted, name, value, warn, error) =
            (theme.muted_foreground, theme.blue, theme.yellow, theme.warning, theme.red);
        let mut decos = Vec::new();
        let color = |c: Hsla| HighlightStyle { color: Some(c), ..Default::default() };
        let skipped = skipped_here(text, ctx);
        for s in jvm_editor::analyze(text, ctx.target, ctx.memory) {
            if skipped.iter().any(|(r, _)| r.start <= s.range.start && s.range.end <= r.end) {
                decos.push(TextDecoration::new(
                    s.range.clone(),
                    HighlightStyle { color: Some(muted), font_style: Some(FontStyle::Italic), ..Default::default() },
                ));
                continue;
            }
            let line = match s.level {
                Level::Ok => None,
                Level::Unknown => Some((muted, false)),
                Level::Warn => Some((warn, true)),
                Level::Error => Some((error, true)),
            };
            if s.name.start > s.range.start {
                decos.push(TextDecoration::new(s.range.start..s.name.start, color(muted)));
            }
            if s.level != Level::Unknown && !s.name.is_empty() {
                decos.push(TextDecoration::new(s.name.clone(), color(name)));
            }
            if let Some(v) = &s.value {
                if v.start > s.name.end {
                    decos.push(TextDecoration::new(s.name.end..v.start, color(muted)));
                }
                if s.level != Level::Unknown && !v.is_empty() {
                    decos.push(TextDecoration::new(v.clone(), color(value)));
                }
            }
            if let Some((c, wavy)) = line {
                decos.push(TextDecoration::new(
                    s.range.clone(),
                    HighlightStyle {
                        underline: Some(UnderlineStyle { thickness: px(1.), color: Some(c), wavy }),
                        ..Default::default()
                    },
                ));
            }
        }
        let mut marks = self.marks.borrow_mut();
        match marks.as_ref() {
            Some(m) => m.set(decos, cx),
            None => *marks = Some(self.state.update(cx, |s, cx| s.create_decorations_collection(decos, cx))),
        }
    }

    fn line_height(&self, cx: &App) -> Pixels {
        self.state.read(cx).line_height().unwrap_or(px(20.))
    }

    /// Height for the box: the dragged or saved rows (`saved_rows`, 0 for
    /// none), else fitted to the flags up to [`AUTO_ROWS`], then it scrolls.
    pub fn height(&self, saved_rows: f32, cx: &App) -> Pixels {
        let rows = match self.drag.or((saved_rows > 0.).then_some(saved_rows)) {
            Some(r) => r.clamp(MIN_ROWS, MAX_ROWS),
            None => (self.state.read(cx).display_map().wrap_row_count() as f32).clamp(MIN_ROWS, AUTO_ROWS),
        };
        self.line_height(cx) * rows + pad(cx)
    }

    /// The player set the height (dragging now, or `saved_rows` from an
    /// earlier drag): that height wins over any fitting to the page.
    pub fn sized(&self, saved_rows: f32) -> bool {
        self.drag.is_some() || saved_rows > 0.
    }

    /// The box's height for `rows` rows.
    pub fn rows_height(&self, rows: f32, cx: &App) -> Pixels {
        self.line_height(cx) * rows + pad(cx)
    }

    /// The editor `h` tall, for a page that sizes it itself (no handle).
    pub fn filled(&self, editor: impl IntoElement, h: Pixels) -> Stateful<Div> {
        div().id("java-args").relative().w_full().h(h).child(div().size_full().child(editor))
    }

    /// The editor `h` tall with a handle on its bottom edge: drag it to set
    /// the height (saved in the settings), double-click it to fit the flags
    /// again. `lens` finds this editor in the view that draws it.
    pub fn with_handle<V: 'static>(
        &self,
        editor: impl IntoElement,
        h: Pixels,
        lens: fn(&mut V) -> &mut ArgsEditor,
        store: &Entity<crate::store::Store>,
        cx: &mut gpui_kit::Context<V>,
    ) -> Stateful<Div> {
        let (bar, active) = (cx.theme().primary, self.drag.is_some());
        let grip = cx.theme().muted_foreground.opacity(0.45);
        let drag_move = cx.listener(move |this: &mut V, e: &DragMoveEvent<Resize>, _, cx| {
            let ed = lens(this);
            let rows = (e.event.position.y - e.bounds.top() - pad(cx)) / ed.line_height(cx);
            ed.drag = Some(rows.round().clamp(MIN_ROWS, MAX_ROWS));
            cx.notify();
        });
        let save = |store: &Entity<crate::store::Store>, rows: f32, cx: &mut App| {
            store.update(cx, |s, cx| s.update_settings(|st| st.java_args_rows = rows, cx));
        };
        let end = {
            let store = store.clone();
            move |this: &mut V, _: &MouseUpEvent, _: &mut Window, cx: &mut gpui_kit::Context<V>| {
                if let Some(rows) = lens(this).drag.take() {
                    save(&store, rows, cx);
                    cx.notify();
                }
            }
        };
        let reset = {
            let store = store.clone();
            cx.listener(move |this: &mut V, e: &ClickEvent, _, cx| {
                if e.click_count() == 2 {
                    lens(this).drag = None;
                    save(&store, 0., cx);
                    cx.notify();
                }
            })
        };
        div()
            .id("java-args")
            .relative()
            .w_full()
            .h(h)
            .on_drag_move(drag_move)
            .capture_any_mouse_up(cx.listener(end.clone()))
            .on_mouse_up_out(MouseButton::Left, cx.listener(end))
            .child(div().size_full().child(editor))
            .child(
                div()
                    .id("java-args-resize")
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(-4.))
                    .h(px(9.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .cursor_row_resize()
                    .rounded(crate::theme::radius_sm())
                    .when(active, |d| d.bg(bar.opacity(0.5)))
                    .hover(move |s| s.bg(bar.opacity(0.35)))
                    .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Drag to resize, double-click to fit").build(w, cx))
                    .child(div().w(px(36.)).h(px(3.)).rounded_full().bg(grip))
                    .on_click(reset)
                    .on_drag(Resize, |_, _, _, cx| cx.new(|_| ResizeGhost)),
            )
    }
}

/// The arguments of `text` this Java can't use, when the copy shares them
/// with a group: where they are and why ([`hopper::jvm_share::skipped_ranges`]).
fn skipped_here(text: &str, ctx: Context) -> Vec<(std::ops::Range<usize>, String)> {
    if ctx.shared { hopper::jvm_share::skipped_ranges(text, ctx.target) } else { Vec::new() }
}

/// The sentence cut to fit beside the flag in the list.
fn short(text: &str) -> String {
    let first = text.split([':', ';']).next().unwrap_or(text);
    if first.chars().count() > 48 {
        format!("{}…", first.chars().take(47).collect::<String>().trim_end())
    } else {
        first.to_string()
    }
}

impl Menu {
    /// Types the highlighted flag in place of the word being typed.
    fn accept(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<Self>) {
        let Some(o) = self.open.take() else { return };
        let Some(pick) = o.items.get(o.selected) else { return };
        let insert = pick.insert.clone();
        self.editor.update(cx, |s, cx| {
            let end = s.cursor();
            s.set_selected_range(o.start..end, cx);
            s.replace(insert, window, cx);
        });
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        let Some(geometry) = self.editor.read(cx).prepaint_caret_geometry() else { return div().into_any_element() };
        let Some(open) = &mut self.open else { return div().into_any_element() };
        // The caret's own box: the list goes under it, or above it in the
        // lower half of the window, and stays inside the window either way.
        let caret = Bounds::new(
            point(geometry.cursor_bounds().origin.x - px(4.), geometry.cursor_bounds().origin.y + geometry.scroll_offset().y),
            size(px(1.), geometry.line_height()),
        );
        let place = widgets::anchored_popover(caret, window);
        let (theme, rem) = (cx.theme().clone(), window.rem_size());
        let row_h = rem * 1.75;
        // The one-sentence explanation under the list takes about 4 rem.
        let room = ((place.max_h - rem * 5.) / row_h).floor().max(2.) as usize;
        let shown = open.items.len().min(MENU_ROWS).min(room);
        open.top = first_row(open.top, open.selected, shown, open.items.len());
        let word = {
            let s = self.editor.read(cx);
            jvm_editor::word_at(s.value().as_ref(), s.cursor()).1.to_ascii_lowercase()
        };
        let me = cx.entity();
        // The typed part of each suggestion in blue, dark (or light) enough to
        // read on the row under it: the selected row's tint is darker than
        // the list, and the plain blue was 4.2:1 there on a light theme.
        let hit_on = |selected: bool| {
            let bg = if selected { crate::theme::over(theme.popover, theme.list_active) } else { theme.popover };
            crate::theme::ink_over(theme.blue, bg)
        };
        let (hit_plain, hit_selected) = (hit_on(false), hit_on(true));
        let rows = open.items.iter().enumerate().skip(open.top).take(shown).map(|(i, sug)| {
            let hit = sug.insert.to_ascii_lowercase().find(&word).filter(|_| !word.is_empty());
            let color = if i == open.selected { hit_selected } else { hit_plain };
            let label = StyledText::new(sug.insert.clone()).with_highlights(hit.map(|a| {
                (a..a + word.len(), HighlightStyle { color: Some(color), ..Default::default() })
            }));
            let me = me.clone();
            h_flex()
                .id(("flag-row", i))
                .h(row_h)
                .px_2()
                .gap_3()
                .items_center()
                .rounded(theme.radius)
                .text_sm()
                .cursor_pointer()
                .when(i == open.selected, |r| widgets::row_selected(r, cx))
                .when(i != open.selected, |r| r.hover(|s| widgets::row_hover(s, cx)))
                .child(div().flex_none().font_family(theme.mono_font_family.clone()).child(label))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(short(sug.detail)))
                // Pressed, not clicked: the box keeps the focus.
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    me.update(cx, |m, cx| {
                        if let Some(o) = &mut m.open {
                            o.selected = i;
                        }
                        m.accept(window, cx);
                        cx.notify();
                    });
                })
        });
        let explain = open.items.get(open.selected).map(|s| s.detail).unwrap_or_default();
        let count = open.items.len();
        let panel = v_flex()
            .id("flag-menu")
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .shadow_lg()
            .occlude()
            .p_1()
            .gap_1()
            .child(v_flex().children(rows))
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .pb_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(explain),
            )
            .when(count > shown, |p| {
                p.child(div().px_2().text_xs().text_color(theme.muted_foreground).child(format!("{count} matches")))
            });
        let popup = place.apply(panel, 26., 40., window);
        // A window-sized layer at the window's corner holds it, so the
        // placement above is in window coordinates.
        deferred(
            anchored().position(point(px(0.), px(0.))).child(div().w(window.viewport_size().width).h(window.viewport_size().height).child(popup)),
        )
        .with_priority(500)
        .into_any_element()
    }
}

/// The hover card: what the flag does and what's wrong with it.
struct Explain(Rc<RefCell<Context>>);

impl HoverProvider for Explain {
    fn hover(&self, text: &Rope, offset: usize, _: &mut Window, _: &mut App) -> Task<anyhow::Result<Option<Hover>>> {
        let s = text.to_string();
        let ctx = *self.0.borrow();
        let spans = jvm_editor::analyze(&s, ctx.target, ctx.memory);
        let Some(span) = spans.into_iter().find(|sp| sp.range.start <= offset && offset < sp.range.end) else {
            return Task::ready(Ok(None));
        };
        let mut md = format!("**{}**", &s[span.range.clone()]);
        if let Some((_, why)) = skipped_here(&s, ctx).into_iter().find(|(r, _)| r.start <= span.range.start && span.range.end <= r.end) {
            md.push_str(&format!("\n\n**Skipped here:** {why} The group keeps it, and your other edits don't remove it."));
            let range = lsp_types::Range::new(text.offset_to_position(span.range.start), text.offset_to_position(span.range.end));
            return Task::ready(Ok(Some(Hover {
                contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: md }),
                range: Some(range),
            })));
        }
        if let Some(e) = &span.explain {
            md.push_str(&format!("\n\n{e}"));
        }
        for p in &span.problems {
            match span.level {
                Level::Error => md.push_str(&format!("\n\n**Won't work:** {p}")),
                Level::Warn => md.push_str(&format!("\n\n**Note:** {p}")),
                _ => md.push_str(&format!("\n\n*{p}*")),
            }
        }
        let range = lsp_types::Range::new(text.offset_to_position(span.range.start), text.offset_to_position(span.range.end));
        Task::ready(Ok(Some(Hover {
            contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: md }),
            range: Some(range),
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::{first_row, step};

    #[test]
    fn the_highlight_wraps_at_both_ends() {
        assert_eq!(step(0, 5, -1), 4);
        assert_eq!(step(4, 5, 1), 0);
        assert_eq!(step(2, 5, 1), 3);
        assert_eq!(step(0, 0, 1), 0);
    }

    #[test]
    fn the_list_scrolls_only_as_far_as_the_highlight_needs() {
        // 12 matches, 8 on show.
        assert_eq!(first_row(0, 7, 8, 12), 0);
        assert_eq!(first_row(0, 8, 8, 12), 1);
        // Moving back up inside the shown rows doesn't scroll.
        assert_eq!(first_row(1, 3, 8, 12), 1);
        assert_eq!(first_row(1, 0, 8, 12), 0);
        // Wrapping to the last match shows the last rows, never past them.
        assert_eq!(first_row(0, 11, 8, 12), 4);
        // Fewer rows on show than matches after the window shrank.
        assert_eq!(first_row(4, 5, 3, 12), 4);
        assert_eq!(first_row(0, 5, 3, 12), 3);
    }
}
