//! Memory, Java and argument fields, shared by an instance's settings and
//! the global defaults.

use crate::store::Store;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::form::{Field, Form};
use gpui_kit::component::input::{Editor, Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use crate::args_editor::{self, ArgsEditor};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use crate::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::java::{JavaInstall, Side, recommended_major};
use hopper::jvm_advice;
use hopper::jvm_args::{self, Control, Options, Pick, Target};
use hopper::jvm_editor;
use hopper::settings::JavaPreset;
use std::rc::Rc;

mod side;

/// What a form's values are: memory MB, Java path, arguments.
pub type Values = (u32, String, String);

/// The three values a change from outside (a group's sync) can reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Memory,
    Java,
    Args,
}

impl Part {
    const ALL: [Part; 3] = [Part::Memory, Part::Java, Part::Args];

    fn ix(self) -> usize {
        self as usize
    }

    /// Reads after "changed".
    fn what(self) -> &'static str {
        match self {
            Part::Memory => "the memory",
            Part::Java => "the Java",
            Part::Args => "these arguments",
        }
    }

    fn of(self, v: &Values) -> String {
        match self {
            Part::Memory => v.0.to_string(),
            Part::Java => v.1.clone(),
            Part::Args => v.2.clone(),
        }
    }

    fn put(self, into: &mut Values, from: &Values) {
        match self {
            Part::Memory => into.0 = from.0,
            Part::Java => into.1 = from.1.clone(),
            Part::Args => into.2 = from.2.clone(),
        }
    }
}

/// The memory and the arguments can come from different sides (one taken,
/// one kept): the arguments' `-Xmx` moves to the slider. `mine_mb` is the
/// slider before.
fn fit_args(next: &mut Values, theirs: &Values, mine_mb: u32) {
    let from = if next.2 == theirs.2 { theirs.0 } else { mine_mb };
    next.2 = hopper::jvm_args::move_memory(&next.2, from, next.0);
}

/// A change that came in while the player had edited the same value: it
/// waits for "Use theirs" or "Keep mine". `by` is who made it.
struct Late {
    by: Option<String>,
}

/// A change taken at once: the quiet line under the field, shown while the
/// field still has `shown`.
struct Took {
    note: String,
    shown: String,
}

/// What the preset name box is for.
#[derive(Clone, Copy, PartialEq)]
enum Naming {
    New,
    Rename(usize),
}

pub struct JavaForm {
    store: Entity<Store>,
    /// Two thumbs: -Xms (start) and -Xmx (end), in GB.
    memory: Entity<SliderState>,
    memory_mb: u32,
    /// -Xms in MB; 0 leaves it to Hopper (256 MB).
    xms_mb: u32,
    /// Slider minimum in GB: 0 is "Default" for an instance.
    min_gb: f32,
    java_path: String,
    args: ArgsEditor,
    args_text: String,
    /// Minecraft version, for the recommended Java (None for the defaults).
    game_version: Option<String>,
    /// What 0 memory / blank arguments fall back to (None: no fallback).
    fallback_memory: Option<u32>,
    /// What the slider's left end is called: "Default" (Settings), or
    /// "Auto" for an instance whose memory Hopper picks.
    fallback_label: &'static str,
    /// Under the slider while it's at the left end: why Hopper picked that
    /// amount (an instance whose memory Hopper picks).
    memory_hint: Option<String>,
    /// Narrow (no room for the Generator's column): the Generator shows in
    /// the editor's place.
    gen_tab: bool,
    /// Under the arguments: Suggestions (true) or Problems as the player
    /// picked; None until then (Problems while there are any).
    below: Option<bool>,
    /// The arguments carry their own "Java arguments" title (a page with no
    /// label beside them: an instance's Java section).
    titled: bool,
    /// The width of the arguments field on the last frame, in pixels.
    region_w: Rc<std::cell::Cell<f32>>,
    /// The editor's top and bottom on the last frame (window pixels; equal
    /// when it wasn't drawn), and the bottom of what sits under it.
    editor_y: Rc<std::cell::Cell<(f32, f32)>>,
    under_bottom: Rc<std::cell::Cell<f32>>,
    /// The editor height that keeps Problems in view under it (0: not
    /// measured yet), worked out from the last frame.
    room: Rc<std::cell::Cell<f32>>,
    /// Wide, on the last frame: the height of the editor's column content
    /// and of the Generator's, and the columns' top in the page (scroll
    /// independent), so the shorter editor column can stay in view while
    /// the page scrolls down the Generator.
    left_h: Rc<std::cell::Cell<f32>>,
    gen_h: Rc<std::cell::Cell<f32>>,
    col_top: Rc<std::cell::Cell<f32>>,
    /// Without the page's scroll: the columns' top in the view on the last
    /// frame (moves as the page scrolls).
    in_view: Rc<std::cell::Cell<f32>>,
    /// How far the editor's column is moved down this frame to stay in view.
    shift: Rc<std::cell::Cell<f32>>,
    /// The height of the page's view (its scroll's viewport) on the last frame.
    view_h: Rc<std::cell::Cell<f32>>,
    /// The page's scroll, so the room is measured from the page's top
    /// rather than from wherever it is scrolled to (None: from the
    /// arguments' own title).
    page_scroll: Option<ScrollHandle>,
    /// The arguments shown one by one, each explained on hover or click.
    show_flags: bool,
    /// Every problem listed, not just the first few.
    problems_open: bool,
    /// The flag whose explanation shows (clicked).
    explained: Option<String>,
    /// The saved presets show as a list to rename, update or delete.
    managing: bool,
    /// The Java the arguments are for when the form doesn't pick it (a
    /// server's Settings, which shows its own Java row).
    target: Option<Target>,
    /// An instance's arguments or a server's: their presets and advice differ.
    side: Side,
    naming: Option<Naming>,
    name: Entity<InputState>,
    /// The arguments are shared with a group copy's group: flags this Java
    /// can't use are greyed in the box ([`args_editor::Context::shared`]).
    shared_args: bool,
    /// What the form last took from the saved copy (the instance): a value
    /// that moved on there is a change from outside, told from an edit by
    /// comparing the form with this.
    base: Option<Values>,
    /// The saved copy as the last [`Self::follow`] saw it: what "Use theirs" takes.
    theirs: Values,
    /// Changes kept apart from the player's edit, by [`Part`].
    late: [Option<Late>; 3],
    /// Changes taken at once, by [`Part`].
    took: [Option<Took>; 3],
    _subscriptions: Vec<Subscription>,
}

impl JavaForm {
    pub fn new(
        store: Entity<Store>,
        fallback_memory: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let min = if fallback_memory.is_some() { 0. } else { 1. };
        let memory = cx.new(|_| {
            SliderState::new()
                .min(min)
                .max(32.)
                .step(0.5)
                .default_value((min, min))
        });
        let args = ArgsEditor::new(
            if fallback_memory.is_some() {
                "Blank: the Settings default"
            } else {
                "Extra Java arguments"
            },
            window,
            cx,
        );
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Preset name"));
        let subs = vec![
            cx.subscribe_in(&name, window, |this, _, e: &InputEvent, window, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    this.commit_name(window, cx);
                }
            }),
            cx.subscribe_in(&memory, window, |this, _, e: &SliderEvent, window, cx| {
                if let SliderEvent::Change(v) = e {
                    this.memory_moved(v.start(), v.end(), window, cx);
                }
            }),
            cx.subscribe_in(&args.state, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    // The box shows one flag per line; the saved value has them on one.
                    this.args_text = this.args.saved(cx);
                    this.args.suggest(window, cx);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.args.close_menu(cx);
                    this.args.tidy(window, cx)
                }
                _ => {}
            }),
        ];
        store.update(cx, |s, _| s.want_javas());
        Self {
            store,
            memory,
            memory_mb: 0,
            xms_mb: 0,
            min_gb: min,
            java_path: String::new(),
            args,
            args_text: String::new(),
            game_version: None,
            fallback_memory,
            fallback_label: "Default",
            memory_hint: None,
            gen_tab: false,
            below: None,
            titled: false,
            region_w: Rc::default(),
            editor_y: Rc::default(),
            under_bottom: Rc::default(),
            room: Rc::default(),
            left_h: Rc::default(),
            gen_h: Rc::default(),
            col_top: Rc::default(),
            in_view: Rc::default(),
            shift: Rc::default(),
            view_h: Rc::default(),
            page_scroll: None,
            show_flags: false,
            problems_open: false,
            explained: None,
            managing: false,
            target: None,
            side: Side::Client,
            naming: None,
            name,
            shared_args: false,
            base: None,
            theirs: Default::default(),
            late: Default::default(),
            took: Default::default(),
            _subscriptions: subs,
        }
    }

    /// Makes it a server's form: a slider from 1 GB up to `max_gb` in place
    /// of the instance one, and the server presets and advice. Call before
    /// [`Self::set`].
    pub fn set_server(&mut self, max_gb: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.side = Side::Server;
        let min = self.min_gb;
        self.memory = cx.new(|_| SliderState::new().min(min).max(max_gb.max(min + 1.)).step(0.5).default_value((min, min)));
        self._subscriptions.push(cx.subscribe_in(&self.memory, window, |this, _, e: &SliderEvent, window, cx| {
            if let SliderEvent::Change(v) = e {
                this.memory_moved(v.start(), v.end(), window, cx);
            }
        }));
    }

    /// The Java the arguments are for, when the form's own Java row isn't
    /// shown (a server's: its panel says which).
    pub fn set_target(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        self.target = target;
        cx.notify();
    }

    /// Says whether the arguments are shared with a group (so flags this Java
    /// can't use are greyed, not marked wrong).
    pub fn set_shared_args(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.shared_args != on {
            self.shared_args = on;
            cx.notify();
        }
    }

    /// What an instance at 0 memory gets: `label` ("Default" or "Auto"),
    /// the amount, and the line under the slider that says why (None: none).
    pub fn set_fallback(&mut self, label: &'static str, memory_mb: u32, hint: Option<String>, cx: &mut Context<Self>) {
        if (self.fallback_label, self.fallback_memory, &self.memory_hint) == (label, Some(memory_mb), &hint) {
            return;
        }
        self.fallback_label = label;
        self.fallback_memory = Some(memory_mb);
        self.memory_hint = hint;
        cx.notify();
    }

    /// Loads the saved copy to edit: the form starts clean, with nothing waiting.
    pub fn set(
        &mut self,
        memory_mb: u32,
        java_path: &str,
        args: &str,
        game_version: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.put(memory_mb, java_path, args, game_version, window, cx);
        self.base = Some(self.values());
        self.late = Default::default();
        self.took = Default::default();
    }

    fn put(
        &mut self,
        memory_mb: u32,
        java_path: &str,
        args: &str,
        game_version: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.memory_mb = memory_mb;
        self.xms_mb = hopper::jvm_args::memory(args).0.unwrap_or(0).min(memory_mb);
        self.java_path = java_path.to_string();
        self.args_text = args.to_string();
        self.game_version = game_version;
        self.memory.update(cx, |s, cx| {
            let xmx = memory_mb as f32 / 1024.;
            let xms = if self.xms_mb == 0 { self.min_gb } else { self.xms_mb as f32 / 1024. };
            s.set_value((xms.min(xmx), xmx), window, cx)
        });
        self.args.show(args, window, cx);
        // Loading changes nothing: the value stays as saved until edited.
        self.args_text = args.to_string();
        cx.notify();
    }

    /// The saved copy now (memory, Java, arguments), seen while the form is
    /// open. A value that moved on there since the form last took it is a
    /// change from outside (a group's sync): a value the player hasn't touched
    /// shows the new one at once with a quiet "Updated by Mia"; one they
    /// edited keeps their text and offers the new one ("Mia changed these
    /// arguments": Use theirs / Keep mine). Never saves, never drops an edit.
    /// `by` says who made each change. True when a field took one.
    pub fn follow(
        &mut self,
        saved: Values,
        by: &dyn Fn(Part, &App) -> Option<String>,
        game_version: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use hopper::form_follow::{Step, step, updated_note};
        // The Minecraft version ranks the Javas offered.
        if self.game_version != game_version {
            self.game_version = game_version.clone();
            cx.notify();
        }
        let form = self.values();
        let Some(base) = self.base.replace(saved.clone()) else { return false };
        if base == saved && self.late.iter().all(Option::is_none) {
            return false;
        }
        self.theirs = saved.clone();
        let mut next = form.clone();
        let mut take = false;
        for p in Part::ALL {
            let (b, s, f) = (p.of(&base), p.of(&saved), p.of(&form));
            // Arguments whose -Xmx alone moved: the memory changed, not them.
            let from_memory = p == Part::Args && hopper::jvm_args::only_xmx_differs(&b, &s);
            match step(&b, &s, &f) {
                Step::Take => {
                    p.put(&mut next, &saved);
                    take = true;
                    self.late[p.ix()] = None;
                    let who = by(if from_memory { Part::Memory } else { p }, cx);
                    self.took[p.ix()] = Some(Took { note: updated_note(who.as_deref()), shown: s });
                }
                // The player's own arguments stay; the slider's choice is
                // the only one to make.
                Step::Clash if from_memory => {}
                Step::Clash => self.late[p.ix()] = Some(Late { by: by(p, cx) }),
                // Already the same, or the player edited it back to theirs.
                Step::Same if f == s => self.late[p.ix()] = None,
                Step::Same => {}
            }
        }
        if take {
            let args_taken = next.2 != form.2;
            fit_args(&mut next, &saved, form.0);
            if let Some(t) = self.took[Part::Args.ix()].as_mut().filter(|_| args_taken) {
                t.shown = next.2.trim().to_string();
            }
            self.put(next.0, &next.1, &next.2, game_version, window, cx);
        }
        cx.notify();
        take
    }

    /// A change waits for "Use theirs" or "Keep mine".
    pub fn has_late(&self) -> bool {
        self.late.iter().any(Option::is_some)
    }

    /// The form was saved: what it shows is the saved copy now, so a change
    /// that lands next is told from an edit by this, not by the older load.
    pub fn saved(&mut self, cx: &mut Context<Self>) {
        self.base = Some(self.values());
        self.late = Default::default();
        self.took = Default::default();
        cx.notify();
    }

    /// "Use theirs": the saved copy's value in place of the player's edit.
    fn use_theirs(&mut self, p: Part, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.values();
        let mine_mb = next.0;
        p.put(&mut next, &self.theirs);
        if p != Part::Java {
            fit_args(&mut next, &self.theirs, mine_mb);
        }
        self.late[p.ix()] = None;
        self.put(next.0, &next.1, &next.2, self.game_version.clone(), window, cx);
    }

    /// The change that came in, or the quiet line about the one taken, for
    /// a field (None: nothing to say).
    fn note(&self, p: Part, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        if let Some(late) = &self.late[p.ix()] {
            let line = div().text_xs().text_color(theme.foreground).child(hopper::form_follow::changed_note(p.what(), late.by.as_deref()));
            let theirs = Button::new(("late-theirs", p.ix())).small().outline().label("Use theirs").on_click(cx.listener(move |this, _, w, cx| this.use_theirs(p, w, cx)));
            let mine = Button::new(("late-mine", p.ix())).small().ghost().label("Keep mine").on_click(cx.listener(move |this, _, _, cx| {
                this.late[p.ix()] = None;
                cx.notify();
            }));
            return Some(h_flex().w_full().min_w_0().flex_wrap().items_center().gap_2().child(line).child(h_flex().gap_1().child(theirs).child(mine)).into_any_element());
        }
        let took = self.took[p.ix()].as_ref().filter(|t| p.of(&self.values()) == t.shown)?;
        Some(widgets::fine_print(took.note.clone(), cx).into_any_element())
    }

    /// A field with its note (or the choice) under it; `above` puts it over.
    fn with_note(&self, p: Part, field: AnyElement, above: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(note) = self.note(p, cx) else { return field };
        let col = v_flex().w_full().min_w_0().gap_1p5();
        if above { col.child(note).child(field) } else { col.child(field).child(note) }.into_any_element()
    }

    /// (memory MB, Java path, arguments)
    pub fn values(&self) -> (u32, String, String) {
        (
            self.memory_mb,
            self.java_path.clone(),
            self.args_text.trim().to_string(),
        )
    }

    fn set_args(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.args.show(text, window, cx);
        self.args_text = jvm_editor::compact(text);
        cx.notify();
    }

    /// The slider moved: -Xms and -Xmx in the arguments follow it, so what
    /// the box shows is what Java gets.
    fn memory_moved(&mut self, start: f32, end: f32, window: &mut Window, cx: &mut Context<Self>) {
        let mb = |gb: f32| (gb * 1024.).round() as u32;
        self.memory_mb = mb(end);
        // A thumb at the very start sets nothing: Hopper's 256 MB start,
        // and for an instance at 0 the default memory.
        self.xms_mb = if start <= self.min_gb { 0 } else { mb(start) };
        let xmx = (self.memory_mb > 0).then_some(self.memory_mb);
        let xms = (self.xms_mb > 0 && xmx.is_some()).then_some(self.xms_mb);
        let had = hopper::jvm_args::memory(&self.args_text);
        // Arguments left blank (falling back to the defaults) stay blank
        // until there's a start size to keep.
        if had == (xms, xmx) || (self.args_text.trim().is_empty() && xms.is_none()) {
            cx.notify();
            return;
        }
        let args = hopper::jvm_args::set_memory(&self.args_text, xms, xmx);
        self.set_args(&args, window, cx);
    }

    /// Rebuilds the arguments after a pick on a generator row (the same
    /// rebuild Hopper Server's panel runs).
    fn edit(&mut self, target: Target, id: &str, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let args = jvm_args::regenerate(&self.args_text, target, id, pick);
        if args != self.args_text {
            self.set_args(&args, window, cx);
        }
    }

    fn presets(&self, cx: &App) -> Vec<JavaPreset> {
        self.store.read(cx).settings().java_presets.clone()
    }

    fn edit_presets(&self, f: impl FnOnce(&mut Vec<JavaPreset>), cx: &mut Context<Self>) {
        self.store
            .update(cx, |s, cx| s.update_settings(|st| f(&mut st.java_presets), cx));
    }

    fn start_naming(&mut self, naming: Naming, window: &mut Window, cx: &mut Context<Self>) {
        let value = match naming {
            Naming::New => String::new(),
            Naming::Rename(i) => self.presets(cx).get(i).map(|p| p.name.clone()).unwrap_or_default(),
        };
        self.naming = Some(naming);
        self.name.update(cx, |s, cx| {
            s.set_value(value, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    /// Saves the name box: a new preset of the current arguments (replacing
    /// one of the same name), or a rename.
    fn commit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        let Some(naming) = self.naming else { return };
        if name.is_empty() {
            return;
        }
        let args = self.args_text.trim().to_string();
        self.edit_presets(
            |ps| match naming {
                Naming::New => match ps.iter_mut().find(|p| p.name.eq_ignore_ascii_case(&name)) {
                    Some(p) => p.args = args,
                    None => ps.push(JavaPreset { name, args }),
                },
                Naming::Rename(i) => {
                    if let Some(p) = ps.get_mut(i) {
                        p.name = name;
                    }
                }
            },
            cx,
        );
        self.naming = None;
        self.name.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn picked(&self, javas: Option<&[JavaInstall]>) -> Option<JavaInstall> {
        if self.java_path.is_empty() {
            return None;
        }
        javas
            .and_then(|js| {
                js.iter()
                    .find(|j| {
                        j.exe
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&self.java_path)
                    })
                    .cloned()
            })
            .or_else(|| hopper::java::inspect(std::path::Path::new(&self.java_path)))
    }

    /// Says the arguments carry their own "Java arguments" title (a page
    /// with no label beside them).
    pub fn set_titled(&mut self, on: bool) {
        self.titled = on;
    }

    /// The scroll of the page the form is on: the editor is sized so that,
    /// with the page at its top, Problems shows under it.
    pub fn set_page_scroll(&mut self, scroll: ScrollHandle) {
        self.page_scroll = Some(scroll);
    }

    /// An instance's Java section: Java and Memory on one line over the
    /// arguments, Memory above the Generator's column; stacked when narrow.
    fn section(&self, rem: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let [memory, java, args] = self.parts(rem, cx);
        let wide = self.is_wide(rem);
        let theme = cx.theme().clone();
        // Only while Hopper picks: a dragged slider is the player's own amount.
        let hint = self.memory_hint.clone().filter(|_| self.memory_mb == 0);
        let memory = v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            // As tall as the Java picker, so the slider sits level with its label.
            .child(h_flex().h(rems(2.25)).child(memory))
            .children(self.note(Part::Memory, cx))
            .children(hint.map(|h| widgets::caption(h, cx).text_xs()));
        // The label is as tall as the field beside it, so their text lines up.
        let field_h = rems(2.25);
        let label = |text: &'static str| {
            h_flex().flex_none().w(rems(5.)).h(field_h).text_sm().font_weight(FontWeight::MEDIUM).child(text)
        };
        let java_row = h_flex().flex_1().min_w_0().items_start().child(label("Java")).child(div().flex_1().min_w_0().child(java));
        let memory_row = h_flex().items_start().child(label("Memory")).child(memory);
        let top = if wide {
            h_flex()
                .w_full()
                .items_start()
                .child(java_row)
                // Over the Generator's column, edge to edge.
                .child(memory_row.flex_none().w(self.side_w(rem)).ml_6().pl_6().border_l_1().border_color(transparent_black()))
                .into_any_element()
        } else {
            v_flex().w_full().gap_3().child(java_row.w_full()).child(memory_row.w_full()).into_any_element()
        };
        v_flex()
            .w_full()
            .min_w_0()
            .gap_4()
            .child(top)
            .child(div().w_full().h_px().bg(theme.border))
            .child(args)
            .into_any_element()
    }

    /// The memory slider, the Java picker and the arguments box, for a
    /// page that lays them out itself (Settings).
    pub fn parts(&self, rem: Pixels, cx: &mut Context<Self>) -> [AnyElement; 3] {
        let theme = cx.theme();
        // Best first for this Minecraft (client side), when it's known.
        let javas = self.store.read(cx).javas().map(|j| {
            match self.game_version.as_deref() {
                Some(gv) => {
                    let req = hopper::java::requirement(gv, hopper::java::Side::Client);
                    hopper::java::rank(j, &req, hopper::java::Side::Client)
                        .into_iter()
                        .map(|r| r.install)
                        .collect()
                }
                None => j.to_vec(),
            }
        });
        let want = self.game_version.as_deref().map(recommended_major);
        // The first one that fits gets the star.
        let best = want.and_then(|w| {
            javas.iter().flatten().find(|j| j.major >= w && j.is_64bit).map(|j| j.exe.clone())
        });
        let none_fit = want.is_some() && best.is_none() && javas.is_some();
        let picked = self.picked(javas.as_deref());

        let gb = self.memory_mb as f32 / 1024.;
        let memory_note = match self.fallback_memory {
            Some(def) if self.memory_mb == 0 => {
                format!("{} ({:.1} GB)", self.fallback_label, def as f32 / 1024.)
            }
            _ if self.xms_mb > 0 => {
                format!("{:.1} to {gb:.1} GB", self.xms_mb as f32 / 1024.)
            }
            _ => format!("{gb:.1} GB"),
        };
        let memory = h_flex()
            .w_full()
            .max_w(rems(FIELD_W))
            // A floor so the slider never collapses, small enough for the
            // narrowest window with a side panel open (the field column is
            // about 16 rems there).
            .min_w(rems(12.))
            .gap_4()
            .child(div().flex_1().min_w_0().child(Slider::new(&self.memory)))
            .child(
                div()
                    .id("memory-note")
                    .flex_none()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(memory_note)
                    .tooltip(|w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("The left thumb sets -Xms, the right one -Xmx.").build(w, cx)
                    }),
            );

        let current = match &picked {
            None if self.java_path.is_empty() => "Launcher's own Java (recommended)".to_string(),
            Some(j) => j.label(),
            None => self.java_path.clone(),
        };
        let mut items = vec![(
            "Launcher's own Java (picks the right version)".to_string(),
            self.java_path.is_empty(),
        )];
        let exes: Vec<String> = javas
            .iter()
            .flatten()
            .map(|j| j.exe.to_string_lossy().into_owned())
            .collect();
        for j in javas.iter().flatten() {
            let star = if best.as_ref() == Some(&j.exe) { "  ★" } else { "" };
            items.push((
                format!("{}{star}", j.label()),
                j.exe
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&self.java_path),
            ));
        }
        let view = cx.entity();
        let pick = {
            let view = view.clone();
            Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                let path = if ix == 0 {
                    String::new()
                } else {
                    exes.get(ix - 1).cloned().unwrap_or_default()
                };
                view.update(cx, |this, cx| {
                    this.java_path = path;
                    cx.notify();
                });
            })
        };
        let java_warning: Option<AnyElement> = match (want, &picked) {
            (Some(want), Some(j)) if j.major < want => Some(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .text_color(theme.warning)
                    .child(Icon::new(IconName::TriangleAlert).small())
                    .child(format!(
                        "This Minecraft needs Java {want} or newer; this is Java {}.",
                        j.major
                    ))
                    .into_any_element(),
            ),
            (Some(want), Some(j)) if j.major > want + 4 => Some(
                widgets::caption(
                    format!("Java {want} is the usual choice; newer may not work with every mod."),
                    cx,
                )
                .into_any_element(),
            ),
            _ => None,
        };
        let detecting = javas.is_none();
        // The field column's width as of the last frame (0 before the first):
        // narrower than the full row needs (a side panel open in a small
        // window), the buttons shrink to their icons and the picker keeps
        // the room.
        let compact = self.region_w.get() > 0. && self.region_w.get() < f32::from(rems(JAVA_ROW_FULL).to_pixels(rem));
        // Fills the field column but never more, so a side panel that narrows the
        // form shrinks the picker instead of pushing Browse past the edge.
        let java = v_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .w_full().max_w(rems(FIELD_W))
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .w_0()
                            // Lets the picker shrink (its text truncates) when a side
                            // panel narrows the form, instead of pushing Browse out.
                            .overflow_hidden()
                            .child(widgets::field_picker("java", current, items, rem, pick)),
                    )
                    .when_some(want, |r, major| {
                        r.children(with_others(major, none_fit, compact, cx))
                    })
                    .child(
                        Button::new("java-browse")
                            .outline()
                            .map(|b| {
                                if compact {
                                    b.icon(IconName::FolderOpen).tooltip("Browse for a Java…")
                                } else {
                                    b.label("Browse…")
                                }
                            })
                            .on_click(cx.listener(|_, _, _, cx| {
                                let paths = cx.prompt_for_paths(PathPromptOptions {
                                    files: true,
                                    directories: false,
                                    multiple: false,
                                    prompt: Some("Use this Java".into()),
                                });
                                cx.spawn(async move |this, cx| {
                                    if let Ok(Ok(Some(p))) = paths.await
                                        && let Some(p) = p.into_iter().next()
                                    {
                                        this.update(cx, |this, cx| {
                                            this.java_path = p.to_string_lossy().into_owned();
                                            cx.notify();
                                        })
                                        .ok();
                                    }
                                })
                                .detach();
                            })),
                    ),
            )
            .when(detecting, |r| {
                r.child(widgets::caption("Looking for Java installs", cx).text_xs())
            })
            .children(java_warning);

        // The Java the arguments are for: the picked one, else the
        // launcher's own (never GraalVM).
        let target = match &picked {
            _ if self.target.is_some() => self.target.unwrap_or_default(),
            Some(j) => Target::of(j),
            None if self.java_path.is_empty() => Target {
                major: want,
                ..Target::default()
            },
            None => Target::default(),
        };
        // Flags are only left out at the start for a Java picked from the list
        // (sync_launch_args), so only then are they shown as skipped.
        let slider = if self.memory_mb > 0 {
            jvm_editor::Memory::Slider { xmx_mb: self.memory_mb }
        } else {
            jvm_editor::Memory::Free
        };
        self.args.refresh(args_editor::Context { target, memory: slider, shared: self.shared_args && picked.is_some() }, cx);
        // Everything wrong in the arguments (clashes, bad values, a flag the
        // Java lacks, a typo, a typed -Xmx the slider overrides), once each.
        let problems = jvm_editor::problems(self.args.state.read(cx).value().as_ref(), target, slider);

        let saved = self.presets(cx);
        let wide = self.is_wide(rem);
        let view = cx.entity();

        // Hopper's presets, the saved ones and what manages them in one menu,
        // so the header stays one line.
        let presets = {
            let built_in = hopper::java::presets(self.side);
            let saved: Vec<(String, String)> = saved.iter().map(|p| (p.name.clone(), p.args.clone())).collect();
            let view = view.clone();
            Button::new("java-presets")
                .small()
                .outline()
                .icon(IconName::Bookmark)
                .map(|b| if wide { b.label("Presets").dropdown_caret(true) } else { b.tooltip("Presets") })
                .dropdown_menu(move |mut menu, _, _| {
                    for (name, args) in built_in {
                        let view = view.clone();
                        menu = menu.item(PopupMenuItem::new(name).on_click(move |_, w, cx| view.update(cx, |this, cx| this.set_args(args, w, cx))));
                    }
                    if !saved.is_empty() {
                        menu = menu.separator();
                    }
                    for (name, args) in &saved {
                        let (view, args) = (view.clone(), args.clone());
                        menu = menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, w, cx| view.update(cx, |this, cx| this.set_args(&args, w, cx))));
                    }
                    menu = menu.separator();
                    if !saved.is_empty() {
                        let view = view.clone();
                        menu = menu.item(PopupMenuItem::new("Edit presets").icon(IconName::Pencil).on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.managing = !this.managing;
                                cx.notify();
                            })
                        }));
                    }
                    let view = view.clone();
                    menu.item(PopupMenuItem::new("Clear").on_click(move |_, w, cx| view.update(cx, |this, cx| this.set_args("", w, cx))))
                })
        };

        let naming = self.naming.map(|n| {
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(div().w(rems(16.)).child(Input::new(&self.name).small()))
                .child(
                    Button::new("name-save")
                        .small()
                        .outline()
                        .label(match n {
                            Naming::New => "Save",
                            Naming::Rename(_) => "Rename",
                        })
                        .on_click(cx.listener(|this, _, w, cx| this.commit_name(w, cx))),
                )
                .child(
                    Button::new("name-cancel")
                        .small()
                        .ghost()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.naming = None;
                            cx.notify();
                        })),
                )
                .when(n == Naming::New, |r| {
                    r.child(widgets::caption("A preset with the same name is replaced.", cx).text_xs())
                })
        });

        let manage = (self.managing && !saved.is_empty()).then(|| {
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .children(saved.iter().enumerate().map(|(i, p)| {
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .w(rems(9.))
                                .flex_none()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .truncate()
                                .child(p.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(widgets::caption(p.args.clone(), cx).text_xs().truncate()),
                        )
                        .child(
                            Button::new(("preset-rename", i))
                                .xsmall()
                                .ghost()
                                .label("Rename")
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.start_naming(Naming::Rename(i), w, cx)
                                })),
                        )
                        .child(
                            Button::new(("preset-update", i))
                                .xsmall()
                                .ghost()
                                .label("Use current")
                                .tooltip("Replaces this preset's arguments with the ones above")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let args = this.args_text.trim().to_string();
                                    this.edit_presets(
                                        |ps| {
                                            if let Some(p) = ps.get_mut(i) {
                                                p.args = args;
                                            }
                                        },
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new(("preset-delete", i))
                                .xsmall()
                                .ghost()
                                .icon(IconName::Trash)
                                .tooltip("Delete this preset")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.edit_presets(
                                        |ps| {
                                            if i < ps.len() {
                                                ps.remove(i);
                                            }
                                        },
                                        cx,
                                    );
                                    if this.naming == Some(Naming::Rename(i)) {
                                        this.naming = None;
                                    }
                                })),
                        )
                }))
                .child(
                    h_flex().child(
                        Button::new("preset-manage-done")
                            .xsmall()
                            .ghost()
                            .label("Done")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.managing = false;
                                cx.notify();
                            })),
                    ),
                )
        });

        // Every flag in use, each explained on hover or click.
        let tokens = jvm_args::split(&self.args_text);
        let n_flags = tokens.len();
        // The text box already shows them: one by one only on request.
        let flags = (self.show_flags && !tokens.is_empty()).then(|| {
            // Width 0 + min 100%: a long flag can't stretch the page past its column
            // (and under an open side panel).
            h_flex()
                .w_0()
                .min_w_full()
                .flex_wrap()
                .gap_1()
                .children(tokens.iter().enumerate().map(|(i, t)| {
                    let known = jvm_args::explain(t);
                    let tip = known
                        .clone()
                        .unwrap_or_else(|| "Hopper doesn't know this flag. It's kept as it is.".into());
                    let token = t.clone();
                    Button::new(("flag", i))
                        .xsmall()
                        .map(|b| if known.is_some() { b.outline() } else { b.ghost() })
                        .label(short_flag(t))
                        .tooltip(if t.chars().count() > FLAG_CHIP_MAX { format!("{t}\n{tip}") } else { tip })
                        .selected(self.explained.as_deref() == Some(t.as_str()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.explained = if this.explained.as_deref() == Some(token.as_str()) {
                                None
                            } else {
                                Some(token.clone())
                            };
                            cx.notify();
                        }))
                }))
        });
        let explained = self
            .explained
            .as_ref()
            .filter(|t| tokens.contains(t))
            .map(|t| {
                let text = jvm_args::explain(t)
                    .unwrap_or_else(|| "Hopper doesn't know this flag. It's kept as it is.".into());
                h_flex()
                    .w_0()
                    .min_w_full()
                    .gap_2()
                    .items_start()
                    .text_sm()
                    .child(Icon::new(IconName::Info).small().text_color(cx.theme().muted_foreground))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(t.clone()),
                            )
                            .child(div().text_color(cx.theme().muted_foreground).child(text)),
                    )
            });

        // Narrow, the Generator takes the editor's place (its tab picked).
        let gen_tab = !wide && self.gen_tab;

        // The box: the height dragged on its bottom edge, else fitted to the
        // flags (up to 12 rows) when narrow, or grown to end with the
        // Generator's column when wide; either way never taller than the room
        // that keeps Problems in view under it (`room`, measured last frame),
        // and never shorter than a few rows.
        let saved_rows = self.store.read(cx).settings().java_args_rows;
        let fit = self.args.height(saved_rows, cx);
        let sized = self.args.sized(saved_rows);
        let least = self.args.rows_height(EDITOR_MIN_ROWS, cx);
        let room = px(self.room.get());
        let cap = if room > px(0.) { room.max(least) } else { fit.max(least) };
        // Wide, the box also ends its column with the Generator when there
        // is room for that: the Generator less what else the column holds
        // (both as of the last frame).
        let (ed_top, ed_bottom) = self.editor_y.get();
        let others = self.left_h.get() - (ed_bottom - ed_top);
        let to_gen = px(self.gen_h.get() - others);
        let h = match () {
            _ if sized => fit,
            _ if wide && self.gen_h.get() > 0. && ed_bottom > ed_top => to_gen.min(cap).max(least),
            _ if wide => cap,
            _ => fit.min(cap),
        };
        self.editor_y.set((0., 0.));
        let editor = {
            let editor = Editor::new(&self.args.state).h_full();
            let at = self.editor_y.clone();
            let probe = canvas(move |b, _, _| at.set((f32::from(b.top()), f32::from(b.bottom()))), |_, _, _, _| {}).absolute().inset_0();
            let boxed = self.args.with_handle(editor, h, |this: &mut Self| &mut this.args, &self.store, cx).child(self.args.menu()).child(probe);
            self.args.keys(boxed.flex_none())
        };

        // One line: what it is and how many, then the tools; narrow, the
        // Editor / Generator tabs lead and the tools are icons.
        let theme = cx.theme().clone();
        let count = (n_flags > 0).then(|| {
            widgets::caption(format!("{n_flags} flag{}", if n_flags == 1 { "" } else { "s" }), cx)
                .text_xs()
                .flex_none()
        });
        let header = h_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .map(|r| {
                if wide {
                    r.when(self.titled, |r| {
                        r.child(div().flex_none().text_base().font_weight(FontWeight::SEMIBOLD).child("Java arguments"))
                    })
                } else {
                    r.child(widgets::underline_tabs(
                        "java-args-view",
                        vec![("Editor".into(), None), ("Generator".into(), None)],
                        usize::from(gen_tab),
                        cx.listener(|this, ix: &usize, _, cx| {
                            this.gen_tab = *ix == 1;
                            cx.notify();
                        }),
                        cx,
                    ))
                }
            })
            .children(count)
            .child(div().flex_1())
            .child(presets)
            .child(
                Button::new("preset-save")
                    .small()
                    .ghost()
                    .icon(IconName::Plus)
                    .map(|b| if wide { b.label("Save as preset") } else { b.tooltip("Save as preset") })
                    .on_click(cx.listener(|this, _, w, cx| this.start_naming(Naming::New, w, cx))),
            )
            .when(n_flags > 0, |r| {
                r.child(
                    Button::new("explain-flags")
                        .small()
                        .ghost()
                        .icon(IconName::BookOpen)
                        .selected(self.show_flags)
                        .map(|b| if wide { b.label("Explain each") } else { b.tooltip("Explain each") })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_flags = !this.show_flags;
                            this.explained = None;
                            cx.notify();
                        })),
                )
            });

        // Problems and Suggestions: tabs under the editor, in both widths.
        let below = self.below_tabs(&problems, target, rem, cx);
        // Everything under the box, measured as one: its height is what the
        // room for the box leaves out.
        let under = {
            let at = self.under_bottom.clone();
            let probe = canvas(move |b, _, _| at.set(f32::from(b.bottom())), |_, _, _, _| {}).absolute().inset_0();
            v_flex()
                .relative()
                .flex_none()
                .w_full()
                .min_w_0()
                .gap_3()
                .when(!gen_tab, |c| c.children(flags).children(explained))
                .children(below)
                .child(probe)
        };
        let left = v_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .child(header)
            .children(naming)
            .children(manage)
            .child(if gen_tab { self.generator_panel(target, rem, cx) } else { editor.into_any_element() })
            .child(under);
        self.shift.set(0.);
        let area = if wide {
            // The editor's column is shorter than the Generator when the box
            // stops at the room that keeps Problems in view: as the page
            // scrolls down the Generator it stays where it was in the view
            // (its end held at the view's end), until it ends with the
            // Generator.
            let shift = match &self.page_scroll {
                Some(s) => {
                    let view_end = -f32::from(s.offset().y) + self.view_h.get() - f32::from(rems(1.5).to_pixels(rem));
                    (view_end - self.col_top.get() - self.left_h.get()).clamp(0., (self.gen_h.get() - self.left_h.get()).max(0.))
                }
                // A frame behind the scroll: where the columns were last drawn.
                None => {
                    let view_end = self.view_h.get() - f32::from(rems(1.5).to_pixels(rem));
                    (view_end - self.in_view.get() - self.left_h.get()).clamp(0., (self.gen_h.get() - self.left_h.get()).max(0.))
                }
            };
            self.shift.set(shift);
            let left_h = self.left_h.clone();
            let left = left
                .relative()
                .top(px(shift))
                .child(canvas(move |b, _, _| left_h.set(f32::from(b.size.height)), |_, _, _, _| {}).absolute().inset_0());
            let gen_h = self.gen_h.clone();
            // The Generator: a column of its own the height of its rows,
            // never cut off and never scrolling inside.
            h_flex()
                .w_full()
                .items_start()
                .child(left)
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .w(self.side_w(rem))
                        .ml_6()
                        .pl_6()
                        .border_l_1()
                        .border_color(theme.border)
                        .child(self.generator_panel(target, rem, cx))
                        .child(canvas(move |b, _, _| gen_h.set(f32::from(b.size.height)), |_, _, _, _| {}).absolute().inset_0()),
                )
                .into_any_element()
        } else {
            left.into_any_element()
        };
        // Measured on every frame (its width decides the layout of the next).
        let measure = {
            let (w, entity) = (self.region_w.clone(), cx.entity_id());
            let at = f32::from(rems(side::WIDE_AT).to_pixels(rem));
            let two = f32::from(rems(side::TWO_COLS_AT).to_pixels(rem));
            let (ed, under, room, scroll) = (self.editor_y.clone(), self.under_bottom.clone(), self.room.clone(), self.page_scroll.clone());
            let (col_top, left_h, gen_h, shift, view_h) = (self.col_top.clone(), self.left_h.clone(), self.gen_h.clone(), self.shift.clone(), self.view_h.clone());
            let in_view = self.in_view.clone();
            // What this frame was laid out with: a change means the next
            // frame lays out differently (the box ends with the Generator).
            let drawn = (left_h.get(), gen_h.get());
            let least = f32::from(least);
            let pad = f32::from(rems(1.5).to_pixels(rem));
            canvas(
                move |bounds, window, cx| {
                    let was = (w.get() >= at, w.get() >= two);
                    w.set(f32::from(bounds.size.width));
                    let mut redo = was != (w.get() >= at, w.get() >= two);
                    // The room for the box: the visible part of the page (the
                    // scroll's viewport) less what sits above the box and the
                    // lists under it. Measured from the page's top when the
                    // box fits there; else from the arguments' title, as the
                    // page scrolled down to them. Never from the scroll
                    // position now, or the box would grow as the page scrolls.
                    // Where the box would be unmoved: the room never depends on the scroll.
                    let (top, bottom) = ed.get();
                    let (top, bottom) = (top - shift.get(), bottom - shift.get());
                    let view = window.content_mask().bounds;
                    if (f32::from(view.size.height) - view_h.get()).abs() >= 1. {
                        view_h.set(f32::from(view.size.height));
                        redo = true;
                    }
                    if let Some(s) = &scroll {
                        col_top.set(f32::from(bounds.top()) - f32::from(view.top()) - f32::from(s.offset().y));
                    } else {
                        let now = f32::from(bounds.top()) - f32::from(view.top());
                        let was = in_view.replace(now);
                        // Only while the editor's column is the shorter one does it move.
                        if (now - was).abs() >= 1. && gen_h.get() > left_h.get() + 1. {
                            redo = true;
                        }
                    }
                    if (left_h.get() - drawn.0).abs() >= 1. || (gen_h.get() - drawn.1).abs() >= 1. {
                        redo = true;
                    }
                    if bottom > top {
                        let tail = (under.get() - shift.get() - bottom).max(0.);
                        let from_title = f32::from(view.size.height) - (top - f32::from(bounds.top())) - tail - pad;
                        let from_page_top = scroll.as_ref().map(|s| {
                            let y = top - f32::from(view.top()) - f32::from(s.offset().y);
                            f32::from(view.size.height) - y - tail - pad
                        });
                        let next = from_page_top.filter(|r| *r >= least).unwrap_or(from_title).floor();
                        if (next - room.get()).abs() >= 1. {
                            room.set(next);
                            redo = true;
                        }
                    }
                    if redo {
                        cx.defer(move |cx| cx.notify(entity));
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
        };
        let args = div().relative().w_full().min_w_0().child(area).child(measure);

        // What came in from outside while the form was open (a group's sync):
        // the quiet "Updated by" line, or the choice when an edit is in the way.
        [
            // The memory's goes under its row ([`Self::section`]), so the
            // slider stays where it is.
            memory.into_any_element(),
            self.with_note(Part::Java, java.into_any_element(), false, cx),
            self.with_note(Part::Args, args.into_any_element(), true, cx),
        ]
    }

    /// Takes an advice row (None: all of them) out of the arguments box.
    fn fix_advice(&mut self, target: Target, id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let args = jvm_advice::fix(&self.args_text, target, self.side, id);
        self.set_args(&args, window, cx);
    }

    /// Under the arguments box: flags that can slow the game or do nothing,
    /// each with a button that edits the text. None when there's nothing to say.
    fn advice_list(&self, target: Target, cx: &mut Context<Self>) -> Option<AnyElement> {
        let side = self.side;
        let advice = jvm_advice::advice(&self.args_text, target, side);
        if advice.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let n = advice.len();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut section = None;
        for a in advice {
            if section != Some(a.slows) {
                section = Some(a.slows);
                rows.push(
                    div()
                        .pt_1()
                        .px_2()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(if a.slows { "CAN SLOW THE GAME" } else { "DOES NOTHING" })
                        .into_any_element(),
                );
            }
            let row = h_flex()
                .w_full()
                .gap_3()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_x_3()
                                .text_sm()
                                .font_family(theme.mono_font_family.clone())
                                .children(a.flags.into_iter().map(|f| div().min_w_0().child(f))),
                        )
                        .child(div().text_xs().text_color(theme.muted_foreground).child(a.why)),
                )
                .child(
                    Button::new(SharedString::from(format!("advice-{}", a.id)))
                        .xsmall()
                        .outline()
                        .flex_none()
                        .label(a.button)
                        .on_click(cx.listener(move |this, _, w, cx| this.fix_advice(target, Some(a.id), w, cx))),
                );
            rows.push(row.hover(|s| widgets::row_hover(s, cx)).into_any_element());
        }
        Some(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .px_2()
                        .gap_3()
                        .justify_between()
                        .child(widgets::caption(format!("{n} thing{} to improve", if n == 1 { "" } else { "s" }), cx).text_xs())
                        .child(
                            Button::new("advice-all")
                                .xsmall()
                                .outline()
                                .label("Fix all")
                                .on_click(cx.listener(move |this, _, w, cx| this.fix_advice(target, None, w, cx))),
                        ),
                )
                .children(rows)
                .into_any_element(),
        )
    }
}

impl Render for JavaForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.section(window.rem_size(), cx)
    }
}

/// The arguments box is never shorter than this many rows when it is
/// sized to keep Problems in view (unless the flags need fewer).
const EDITOR_MIN_ROWS: f32 = 8.;

/// The field column width, in rems, that fits the Java row whole: picker,
/// "Download Java 21" with its menu, and "Browse…". Narrower, the two
/// buttons are icons.
const JAVA_ROW_FULL: f32 = 29.;

/// The width of a settings form's field column in rems: inputs, pickers
/// and the arguments box all end at the same edge.
pub const FIELD_W: f32 = 40.;

/// A settings form's whole width (label, gap, field) in rems: pages centre
/// their forms in a column this wide. Short fields stop at [`FIELD_W`]; the
/// room is for the Java arguments, whose Generator sits beside the editor
/// when there is enough of it.
pub const FORM_W: f32 = 84.;

/// The label column and rhythm every settings form shares, so stacked
/// forms line up.
pub fn settings_form(rem: Pixels) -> Form {
    Form::horizontal()
        .large()
        .label_width(rems(9.).to_pixels(rem))
}

/// A field's help line, held to the width of the wider inputs so it wraps:
/// gpui-component's own has no limit, and a long one ran off a narrow window.
pub fn field_help(field: Field, text: impl Into<SharedString>) -> Field {
    let text = text.into();
    field.description_fn(move |_, _| div().max_w(rems(24.)).child(text.clone()))
}

/// One generator option: what it is and a sentence on the left, its
/// control on the right.
fn gen_row(label: &str, note: String, control: AnyElement, cx: &App) -> AnyElement {
    h_flex()
        .flex_wrap()
        .gap_x_4()
        .gap_y_1()
        .justify_between()
        .child(
            // Narrower than this, the control goes under the sentence.
            v_flex()
                .flex_1()
                .min_w(rems(10.))
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label.to_string()))
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(note)),
        )
        // Never wider than the row: a choice of five wraps to a second line.
        .child(div().min_w_0().max_w_full().child(control))
        .into_any_element()
}

/// Longest flag a chip spells out; a longer one ends in "…" (its tooltip and
/// the line above keep the whole flag).
const FLAG_CHIP_MAX: usize = 40;

fn short_flag(t: &str) -> String {
    if t.chars().count() <= FLAG_CHIP_MAX {
        return t.to_string();
    }
    let head: String = t.chars().take(FLAG_CHIP_MAX - 1).collect();
    format!("{head}…")
}

fn segmented(
    id: impl Into<ElementId>,
    labels: Vec<String>,
    selected: Option<usize>,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    // Wrapping: five garbage collectors are wider than the Generator beside an open side panel.
    widgets::Segmented::new(id)
        .xsmall()
        .wrap()
        .when_some(selected, |t, i| t.selected_index(i))
        .children(labels.into_iter().map(|l| widgets::SegItem::new().label(l)))
        .on_click(on_pick)
}

/// A button that downloads a Java ("java-21" Temurin, "graalvm-25"): it
/// shows the download's progress, repainting only itself while it runs.
pub struct JavaGet {
    store: Entity<Store>,
    key: String,
    major: u32,
    graal: bool,
    label: SharedString,
    tooltip: SharedString,
    primary: std::rc::Rc<std::cell::Cell<bool>>,
    // Set by the page that draws it: false beside a full-height field.
    small: std::rc::Rc<std::cell::Cell<bool>>,
    // The left half of a split button (`with_others`).
    lead: std::rc::Rc<std::cell::Cell<bool>>,
    // Only the icon, for a row too narrow for the words (its tooltip says them).
    compact: std::rc::Rc<std::cell::Cell<bool>>,
    _tick: Option<Task<()>>,
}

impl JavaGet {
    fn start(&mut self, cx: &mut Context<Self>) {
        let (major, graal) = (self.major, self.graal);
        self.store.update(cx, |s, cx| {
            if graal {
                s.download_graalvm(major)
            } else {
                s.download_java(major)
            }
            cx.notify();
        });
        self.watch(cx);
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        if self._tick.is_some() {
            return;
        }
        self._tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                let more = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        let more = this.store.read(cx).java_download(&this.key).is_some();
                        if !more {
                            this._tick = None;
                        }
                        more
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        }));
    }
}

impl Render for JavaGet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.store.read(cx).java_download(&self.key);
        if running.is_some() {
            // Opened while a download already runs (another page started it).
            self.watch(cx);
        }
        let progress = running.as_ref().and_then(|j| j.progress);
        let b = Button::new(SharedString::from(format!("get:{}", self.key)))
            .map(|b| if self.small.get() { b.small() } else { b })
            .map(|b| if self.primary.get() && running.is_none() { b.primary() } else { b.outline() })
            .icon(IconName::Download)
            .tooltip(self.tooltip.clone());
        let b = if self.lead.get() { widgets::split_lead(b) } else { b };
        let b = match (&running, progress) {
            (Some(_), Some(p)) => b.loading(true).label(format!("Downloading {}%", (p * 100.0).floor() as u32)),
            (Some(_), None) => b.loading(true).label("Downloading…"),
            (None, _) if self.compact.get() => b
                .tooltip(format!("{}: {}", self.label, self.tooltip))
                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            (None, _) => b.label(self.label.clone()).on_click(cx.listener(|this, _, _, cx| this.start(cx))),
        };
        widgets::progress_fill(b, progress, cx)
    }
}

/// Every [`JavaGet`], made at start ([`init_java_gets`]) so any page can
/// show one without making it: by (key, wording for a page that needs it).
struct JavaGets(std::collections::HashMap<(String, bool), Entity<JavaGet>>);
impl Global for JavaGets {}

/// Makes the Java download buttons: Temurin 8–25 in both wordings, GraalVM.
pub fn init_java_gets(store: &Entity<Store>, cx: &mut App) {
    let mut map = std::collections::HashMap::new();
    let mut add = |major: u32, graal: bool, need: bool, cx: &mut App| {
        let key = if graal { format!("graalvm-{major}") } else { format!("java-{major}") };
        let (label, tooltip): (SharedString, SharedString) = match (graal, need) {
            (true, _) => (format!("GraalVM {major}").into(), "Oracle GraalVM: often faster for big modpacks".into()),
            (false, true) => (format!("Download Java {major}").into(), "Eclipse Temurin, into Hopper's own folder".into()),
            (false, false) => (format!("Java {major}").into(), "Eclipse Temurin".into()),
        };
        let e = cx.new(|_| JavaGet {
            store: store.clone(),
            key: key.clone(),
            major,
            graal,
            label,
            tooltip,
            primary: std::rc::Rc::new(std::cell::Cell::new(false)),
            small: std::rc::Rc::new(std::cell::Cell::new(true)),
            lead: Default::default(),
            compact: Default::default(),
            _tick: None,
        });
        map.insert((key, need), e);
    };
    for m in [8u32, 11, 16, 17, 21, 25] {
        add(m, false, false, cx);
        add(m, false, true, cx);
    }
    for &m in hopper::javadl::GRAALVM_MAJORS {
        add(m, true, false, cx);
    }
    cx.set_global(JavaGets(map));
}

/// The download button for Temurin `major` (or GraalVM when `graal`);
/// `need`: worded for a page that needs that Java, filled in when `primary`.
pub fn java_get(major: u32, graal: bool, need: bool, primary: bool, cx: &App) -> Option<Entity<JavaGet>> {
    let key = if graal { format!("graalvm-{major}") } else { format!("java-{major}") };
    let e = cx.try_global::<JavaGets>()?.0.get(&(key, need))?.clone();
    e.read(cx).primary.set(primary);
    e.read(cx).small.set(true);
    e.read(cx).lead.set(false);
    e.read(cx).compact.set(false);
    Some(e)
}

/// The newer Javas besides the `major` a page needs: Temurin and GraalVM.
/// None below Java 17, whose Minecraft doesn't run on newer ones.
fn other_javas(major: u32) -> Vec<(u32, bool)> {
    if major < 17 {
        return Vec::new();
    }
    let temurin = [17u32, 21, 25].into_iter().filter(|m| *m > major).map(|m| (m, false));
    temurin.chain(hopper::javadl::GRAALVM_MAJORS.iter().filter(|m| **m >= major).map(|m| (*m, true))).collect()
}

/// The download button for the needed Java at a field's height, its ▾ half
/// offering the newer ones.
fn with_others(major: u32, primary: bool, compact: bool, cx: &App) -> Option<AnyElement> {
    let lead = java_get_field(major, false, true, primary, cx)?;
    lead.read(cx).compact.set(compact);
    let others = other_javas(major);
    if others.is_empty() {
        return Some(lead.into_any_element());
    }
    lead.read(cx).lead.set(true);
    Some(
        widgets::split_menu(
            lead,
            "java-others",
            gpui_kit::component::Size::Medium,
            "Download another Java",
            move |mut menu, _, _| {
                for &(m, graal) in &others {
                    let label = if graal { format!("GraalVM {m}") } else { format!("Java {m} (Temurin)") };
                    menu = menu.item(PopupMenuItem::new(label).icon(IconName::Download).on_click(move |_, _, cx| {
                        if let Some(get) = java_get(m, graal, false, false, cx) {
                            get.update(cx, |get, cx| get.start(cx));
                        }
                    }));
                }
                menu
            },
        )
        .into_any_element(),
    )
}

/// [`java_get`] at an input's height, for a row beside a [`widgets::field_picker`].
pub fn java_get_field(major: u32, graal: bool, need: bool, primary: bool, cx: &App) -> Option<Entity<JavaGet>> {
    let e = java_get(major, graal, need, primary, cx)?;
    e.read(cx).small.set(false);
    Some(e)
}

#[cfg(test)]
mod tests {
    // Named imports: `super::*` would bring in gpui_kit's own `test` macro.
    use super::{FLAG_CHIP_MAX, short_flag};

    #[test]
    fn a_long_flag_gets_a_short_chip_and_a_short_one_is_kept() {
        assert_eq!(short_flag("-XX:+UseG1GC"), "-XX:+UseG1GC");
        let long = format!("-Dvery.long={}", "x".repeat(200));
        let chip = short_flag(&long);
        assert_eq!(chip.chars().count(), FLAG_CHIP_MAX);
        let cut = chip.trim_end_matches('\u{2026}');
        assert!(long.starts_with(cut));
    }
}
