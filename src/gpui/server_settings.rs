//! A server's Settings tab: server.properties as a form, and how its JVM
//! starts (memory, the Java arguments with their generator, and for servers
//! Hopper hosts, which Java). Memory and arguments use the instance form.

use crate::store::Store;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::form::Field;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use crate::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::hosting::properties::{COMMON, PropKind};
use crate::java_form::{JavaForm, field_help};
use crate::panel_tabs::motd_editor::{MotdChanged, MotdEditor};
use hopper::hosting::{JvmArgs, Properties};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

pub struct ServerSettings {
    store: Entity<Store>,
    root: Option<PathBuf>,
    /// The page was left since the form read the files: they may have
    /// changed, so it reads them again once nothing here is unsaved.
    stale: bool,
    /// As read from disk.
    props: Properties,
    jvm: JvmArgs,
    /// The form's values, by key.
    values: HashMap<&'static str, String>,
    /// Text and number fields, by key.
    inputs: HashMap<&'static str, Entity<InputState>>,
    /// The server list message: its editor, and the template it loaded
    /// with (`{pack_version}`…; see `hopper::hosting::motd`).
    motd: Option<Entity<MotdEditor>>,
    motd_orig: String,
    motd_sub: Option<Subscription>,
    /// Memory (-Xms/-Xmx) and the Java arguments, as an instance has them.
    java_form: Entity<JavaForm>,
    /// The arguments line the form loaded with (memory first).
    args_orig: String,
    /// A java.exe picked for a hosted server.
    java: Option<PathBuf>,
    /// The hosted server's schedule, as read, and as edited.
    schedule: hopper::hosting::Schedule,
    sched: hopper::hosting::Schedule,
    restart_at: Entity<InputState>,
    warn_at: Entity<InputState>,
    max_crashes: Entity<InputState>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl ServerSettings {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let java_form = cx.new(|cx| {
            let mut f = JavaForm::new(store.clone(), None, window, cx);
            let max = hopper::jvm_args::memory_max_mb(hopper::hosting::local_panel::total_memory() / (1024 * 1024));
            f.set_server(max as f32 / 1024.0, window, cx);
            f
        });
        let mut inputs = HashMap::new();
        let mut subs = vec![cx.observe(&java_form, |_, _, cx| cx.notify())];
        for spec in COMMON {
            if spec.key != "motd" && matches!(spec.kind, PropKind::String | PropKind::Int { .. }) {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(spec.default));
                let key = spec.key;
                subs.push(cx.subscribe(&input, move |this, state, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Change) {
                        this.values.insert(key, state.read(cx).value().to_string());
                        cx.notify();
                    }
                }));
                inputs.insert(spec.key, input);
            }
        }
        let restart_at = cx.new(|cx| InputState::new(window, cx).placeholder("Off (e.g. 04:00)"));
        let warn_at = cx.new(|cx| InputState::new(window, cx).placeholder("10, 5, 1"));
        let max_crashes = cx.new(|cx| InputState::new(window, cx).placeholder("3"));
        for i in [&restart_at, &warn_at, &max_crashes] {
            subs.push(cx.subscribe(i, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.read_schedule_inputs(cx);
                    cx.notify();
                }
            }));
        }
        Self {
            schedule: Default::default(),
            sched: Default::default(),
            restart_at,
            warn_at,
            max_crashes,
            store,
            root: None,
            stale: false,
            props: Properties::default(),
            jvm: JvmArgs::default(),
            values: HashMap::new(),
            inputs,
            motd: None,
            motd_orig: String::new(),
            motd_sub: None,
            java_form,
            args_orig: String::new(),
            java: None,
            error: None,
            _subscriptions: subs,
        }
    }

    /// The page is opened again (or left): the next [`Self::show`] reads the
    /// files again, unless there are edits not saved yet.
    pub fn mark_stale(&mut self) {
        self.stale = true;
    }

    /// Shows (and reads) the server in `root`.
    pub fn show(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.root.as_ref() == Some(&root) && (!self.stale || self.changed(cx)) {
            return;
        }
        self.root = Some(root);
        self.reload(window, cx);
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.error = None;
        self.stale = false;
        self.props = Properties::load(&root.join("server.properties")).unwrap_or_default();
        self.jvm = JvmArgs::load(&root).unwrap_or_default();
        self.java = None;
        self.values.clear();
        for spec in COMMON {
            let v = self.props.get(spec.key).unwrap_or(spec.default).to_string();
            if let Some(input) = self.inputs.get(spec.key) {
                let v = v.clone();
                input.update(cx, |s, cx| s.set_value(v, window, cx));
            }
            self.values.insert(spec.key, v);
        }
        // The message as a template, with its variables' values for the preview.
        let template = hopper::hosting::motd::template(&root);
        let vars = hopper::hosting::motd::vars(&root, &Default::default());
        let name = hopper::server::load(&root).name;
        let players = format!("0/{}", self.props.get("max-players").unwrap_or("20").trim());
        self.values.insert("motd", template.clone());
        self.motd_orig = template.clone();
        let editor = cx.new(|cx| MotdEditor::new(&template, vars, name, players, window, cx));
        self.motd_sub = Some(cx.subscribe(&editor, |this, _, e: &MotdChanged, cx| {
            this.values.insert("motd", e.0.clone());
            cx.notify();
        }));
        self.motd = Some(editor);
        self.schedule = hopper::hosting::Schedule::load(&root);
        self.sched = self.schedule.clone();
        let (r, w, m) = (
            self.sched.daily_restart.clone().unwrap_or_default(),
            self.sched.warn_minutes.iter().map(|m| m.to_string()).collect::<Vec<_>>().join(", "),
            self.sched.max_crash_restarts.to_string(),
        );
        self.restart_at.update(cx, |s, cx| s.set_value(r, window, cx));
        self.warn_at.update(cx, |s, cx| s.set_value(w, window, cx));
        self.max_crashes.update(cx, |s, cx| s.set_value(m, window, cx));
        let xmx = self.jvm.xmx_mb.unwrap_or(4096);
        let line = self.jvm.flags.iter().map(|f| hopper::hosting::jvm::quote(f)).collect::<Vec<_>>().join(" ");
        self.args_orig = hopper::jvm_args::set_memory(&line, self.jvm.xms_mb, Some(xmx));
        let (args, target) = (self.args_orig.clone(), self.target());
        self.java_form.update(cx, |f, cx| {
            f.set_target(Some(target), cx);
            f.set(xmx, "", &args, None, window, cx);
        });
        cx.notify();
    }

    /// The schedule fields into `sched` (validated on save).
    fn read_schedule_inputs(&mut self, cx: &App) {
        let r = self.restart_at.read(cx).value().trim().to_string();
        self.sched.daily_restart = (!r.is_empty()).then_some(r);
        self.sched.warn_minutes = self
            .warn_at
            .read(cx)
            .value()
            .split([',', ' '])
            .filter_map(|p| p.trim().parse().ok())
            .collect();
        if let Ok(n) = self.max_crashes.read(cx).value().trim().parse() {
            self.sched.max_crash_restarts = n;
        }
    }

    /// Memory MB and the arguments line (memory first) the form has now.
    fn form_args(&self, cx: &App) -> (u32, String) {
        let (mb, _, args) = self.java_form.read(cx).values();
        (mb, args)
    }

    fn changed(&self, cx: &App) -> bool {
        let props = COMMON.iter().any(|s| {
            let was = if s.key == "motd" { self.motd_orig.as_str() } else { self.props.get(s.key).unwrap_or(s.default) };
            self.values.get(s.key).map(String::as_str) != Some(was)
        });
        props
            || self.sched != self.schedule
            || {
                let (mb, args) = self.form_args(cx);
                Some(mb) != self.jvm.xmx_mb.or(Some(4096)) || args != self.args_orig
            }
            || self.java.is_some()
    }

    /// The Java the generator writes for: the one picked, else the one the
    /// start script runs, else Java 21 (what Hopper gives a new server).
    fn target(&self) -> hopper::jvm_args::Target {
        let java = self.java.clone().or_else(|| {
            let root = self.root.as_ref()?;
            hopper::hosting::script::launch_command(root).ok().map(|l| l.java)
        });
        java.and_then(|j| hopper::java::inspect(&j))
            .map(|j| hopper::jvm_args::Target::of(&j))
            .unwrap_or(hopper::jvm_args::Target { major: Some(21), ..Default::default() })
    }

    /// Ctrl+S: what the Save button does, when there is something to save.
    pub fn save_if_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changed(cx) {
            self.save(window, cx);
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        // Check every value first; save nothing if one is wrong.
        for spec in COMMON {
            if let Some(v) = self.values.get(spec.key)
                && let Err(e) = spec.validate(v)
            {
                self.error = Some(e);
                cx.notify();
                return;
            }
        }
        let (mb, args) = self.form_args(cx);
        let java = self.java.clone();
        let hosted = self.store.read(cx).is_hosted(&root);
        if hosted && let Err(e) = self.sched.validate() {
            self.error = Some(e);
            cx.notify();
            return;
        }
        let sched_changed = hosted && self.sched != self.schedule;
        let motd = self.values.get("motd").filter(|v| **v != self.motd_orig).cloned();
        let r = (|| -> anyhow::Result<()> {
            // The files as they are now, with only what changed here on top:
            // the Schedule tab, Files or the server may have saved them since
            // the form read them. One that can't be read stops the save.
            let path = root.join("server.properties");
            let mut props = Properties::load(&path)?;
            let props_changed = merge_props(&mut props, &self.props, &self.values);
            let mut jvm = JvmArgs::load(&root)?;
            let was = (self.jvm.xmx_mb.unwrap_or(4096), self.args_orig.as_str());
            let jvm_changed = merge_jvm(&mut jvm, was, (mb, &args));
            if sched_changed {
                let mut s = hopper::hosting::Schedule::read(&root)?;
                merge_schedule(&mut s, &self.schedule, &self.sched);
                s.save(&root)?;
            }
            if props_changed {
                props.save(&path)?;
            }
            // After the rest: {difficulty} and the like fill in from the new values.
            if let Some(t) = &motd {
                hopper::hosting::motd::save(&root, t)?;
            }
            if jvm_changed {
                jvm.save(&root)?;
            }
            if let Some(j) = java {
                let bat = root.join("run.bat");
                let text = std::fs::read_to_string(&bat)?;
                let java = hopper::hosting::script::console_java(&j);
                let new = hopper::hosting::script::rewrite_java(&text, &java)
                    .ok_or_else(|| anyhow::anyhow!("run.bat has no java line to change"))?;
                std::fs::write(&bat, new)?;
            }
            Ok(())
        })();
        match r {
            Ok(()) => {
                let running = self
                    .store
                    .read(cx)
                    .panel_stats(&root)
                    .is_some_and(|p| p.running);
                window.push_notification(
                    Notification::success(if running {
                        "Saved. Restart the server to use the new settings."
                    } else {
                        "Saved."
                    }),
                    cx,
                );
                self.reload(window, cx);
            }
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                cx.notify();
            }
        }
    }

    /// For a hosted server's changed port: another server here already on
    /// it (or something listening), with a free one to use instead. As the
    /// New server dialog says it.
    fn port_warning(&self, value: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let root = self.root.as_ref()?;
        let port: u16 = value.trim().parse().ok().filter(|p| *p > 0)?;
        let store = self.store.read(cx);
        if !store.is_hosted(root) || self.props.get("server-port").is_some_and(|p| p.trim() == value.trim()) {
            return None;
        }
        let used: Vec<(String, u16)> = store
            .servers()
            .iter()
            .filter(|s| &s.root != root && store.is_hosted(&s.root))
            .map(|s| (s.name.clone(), s.port()))
            .collect();
        let c = hopper::hosting::ports::check_here(port, &used);
        let msg = c.message(port, "this PC")?;
        let theme = cx.theme();
        Some(
            h_flex()
                .max_w(rems(28.))
                .gap_2()
                .p_2()
                .rounded(px(crate::theme::RADIUS))
                .bg(theme.warning.opacity(0.08))
                .text_sm()
                .flex_wrap()
                .child(widgets::notice_words(msg))
                .when_some(c.suggest, |r, s| {
                    r.child(
                        Button::new("settings-port-free")
                            .outline()
                            .small()
                            .label(format!("Use {s}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(i) = this.inputs.get("server-port") {
                                    i.update(cx, |i, cx| i.set_value(s.to_string(), window, cx));
                                }
                                this.values.insert("server-port", s.to_string());
                                cx.notify();
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    fn field(&self, spec: &'static hopper::hosting::PropSpec, rem: Pixels, cx: &mut Context<Self>) -> Field {
        let value = self.values.get(spec.key).cloned().unwrap_or_default();
        if spec.key == "motd"
            && let Some(ed) = &self.motd
        {
            let field = Field::new()
                .label(spec.label)
                .items_start()
                // Width 0 + min 100%: the editor's one-line rows don't set the
                // column's width, which pushed it off a narrow window.
                .child(div().w_0().min_w_full().child(ed.clone()));
            return field_help(field, format!("{} Use variables like {{pack_version}} to keep it up to date.", spec.description));
        }
        let control: AnyElement = match spec.kind {
            PropKind::Bool => Switch::new(spec.key)
                .checked(value.trim() == "true")
                .on_change(cx.listener(move |this, v: &bool, _, cx| {
                    this.values.insert(spec.key, v.to_string());
                    cx.notify();
                }))
                .into_any_element(),
            PropKind::Enum(options) => {
                let items = options.iter().map(|o| (o.to_string(), *o == value)).collect();
                let view = cx.entity();
                div()
                    .w_48()
                    .child(widgets::picker(
                        spec.key,
                        value.clone(),
                        items,
                        rem,
                        Rc::new(move |ix, _, cx| {
                            if let Some(o) = options.get(ix) {
                                view.update(cx, |this, cx| {
                                    this.values.insert(spec.key, o.to_string());
                                    cx.notify();
                                });
                            }
                        }),
                    ))
                    .into_any_element()
            }
            PropKind::Int { .. } => match self.inputs.get(spec.key) {
                Some(i) => v_flex()
                    .gap_1p5()
                    .child(div().w_32().child(Input::new(i).small()))
                    .children((spec.key == "server-port").then(|| self.port_warning(&value, cx)).flatten())
                    .into_any_element(),
                None => div().into_any_element(),
            },
            PropKind::String => match self.inputs.get(spec.key) {
                Some(i) => div().w_96().child(Input::new(i).small()).into_any_element(),
                None => div().into_any_element(),
            },
        };
        field_help(Field::new().label(spec.label).child(control), spec.description)
    }
}

/// Puts the keys whose form value isn't what the form `read` into `now`.
/// The message has its own save. True when there were any.
fn merge_props(now: &mut Properties, read: &Properties, values: &HashMap<&'static str, String>) -> bool {
    let mut any = false;
    for spec in COMMON.iter().filter(|s| s.key != "motd") {
        // A key the file didn't have shows its default: not a change.
        if let Some(v) = values.get(spec.key)
            && v != read.get(spec.key).unwrap_or(spec.default)
        {
            now.set(spec.key, v.trim());
            any = true;
        }
    }
    any
}

/// Puts the memory and the other arguments into `now`, each only when the
/// form's (`-Xmx` MB, arguments line) isn't what it `was`. True when either did.
fn merge_jvm(now: &mut JvmArgs, was: (u32, &str), form: (u32, &str)) -> bool {
    use hopper::jvm_args::{memory, without_memory};
    let mem = form.0 != was.0 || memory(form.1).0 != memory(was.1).0;
    let flags = without_memory(form.1) != without_memory(was.1);
    if flags {
        now.flags = JvmArgs::parse(&without_memory(form.1)).flags;
    }
    if mem {
        now.set_memory_range(memory(form.1).0, form.0);
    }
    mem || flags
}

/// Puts this form's schedule fields that aren't what it `read` into `now`.
/// The backup fields are the Schedule tab's.
fn merge_schedule(now: &mut hopper::hosting::Schedule, read: &hopper::hosting::Schedule, form: &hopper::hosting::Schedule) {
    if form.daily_restart != read.daily_restart {
        now.daily_restart = form.daily_restart.clone();
    }
    if form.warn_minutes != read.warn_minutes {
        now.warn_minutes = form.warn_minutes.clone();
    }
    if form.auto_restart_on_crash != read.auto_restart_on_crash {
        now.auto_restart_on_crash = form.auto_restart_on_crash;
    }
    if form.max_crash_restarts != read.max_crash_restarts {
        now.max_crash_restarts = form.max_crash_restarts;
    }
    if form.start_with_hopper != read.start_with_hopper {
        now.start_with_hopper = form.start_with_hopper;
    }
}

impl Render for ServerSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rem = window.rem_size();
        let Some(root) = self.root.clone() else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let hosted = self.store.read(cx).is_hosted(&root);
        let changed = self.changed(cx);

        let props = crate::java_form::settings_form(rem)
            .children(COMMON.iter().map(|spec| self.field(spec, rem, cx)));

        let [memory, _, args] = self.java_form.update(cx, |f, cx| f.parts(rem, cx));
        let mut jvm = crate::java_form::settings_form(rem).child(field_help(
            Field::new().label("Memory").child(memory),
            "The left end sets -Xms, the right end -Xmx. Modded servers want 6 to 10 GB.",
        ));
        if hosted {
            // The Java run.bat starts, unless another was just picked.
            let current = self.java.clone().or_else(|| {
                hopper::hosting::script::launch_command(&root).ok().map(|l| PathBuf::from(l.java))
            });
            let store = self.store.read(cx);
            let game = hopper::hosting::HostedMeta::load(&root)
                .map(|m| m.minecraft)
                .or_else(|| store.server(&root).and_then(|s| store.paired(s)).map(|i| i.game_version.clone()));
            jvm = jvm.child(crate::host_dialog::java_field(
                &self.store,
                current,
                game,
                rem,
                {
                    let view = cx.entity();
                    Rc::new(move |java: PathBuf, _: &mut Window, cx: &mut App| {
                        view.update(cx, |this, cx| {
                            this.java = Some(java);
                            let target = this.target();
                            this.java_form.update(cx, |f, cx| f.set_target(Some(target), cx));
                            cx.notify();
                        })
                    })
                },
                cx,
            ));
        }

        let schedule = hosted.then(|| {
            let next = hopper::hosting::schedule::describe_next_restart(
                &self.sched,
                hopper::hosting::schedule::LocalTime::now(),
            );
            crate::java_form::settings_form(rem)
                .child(field_help(
                    Field::new()
                        .label("Daily restart")
                        .child(div().w_32().child(Input::new(&self.restart_at).small())),
                    match next {
                        Some(n) => format!("Next: {n}. Players get warnings in chat first."),
                        None => "A time (HH:MM) to restart every day, or empty for none.".to_string(),
                    },
                ))
                .child(field_help(
                    Field::new()
                        .label("Warn before")
                        .child(div().w_48().child(Input::new(&self.warn_at).small())),
                    "Minutes before the restart to warn players.",
                ))
                .child(
                    Field::new().label("After a crash").child(
                        h_flex()
                            .gap_3()
                            .child(
                                Switch::new("crash-restart")
                                    .label("Start it again, up to")
                                    .checked(self.sched.auto_restart_on_crash)
                                    .on_change(cx.listener(|this, v: &bool, _, cx| {
                                        this.sched.auto_restart_on_crash = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(crate::widgets::wheel_number(&self.max_crashes, Some(0.), Some(20.), 1., true, Input::new(&self.max_crashes).small()).w_16())
                            .child(div().text_sm().child("times an hour")),
                    ),
                )
                .child(
                    Field::new()
                        .label("With Hopper")
                        .child(
                            Switch::new("start-with-hopper")
                                .label("Start this server when Hopper starts")
                                .checked(self.sched.start_with_hopper)
                                .on_change(cx.listener(|this, v: &bool, _, cx| {
                                    this.sched.start_with_hopper = *v;
                                    cx.notify();
                                })),
                        ),
                )
        });

        v_flex()
            .gap_6()
            .pb_6()
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("server.properties"))
                    .child(props),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Java"))
                    .child(jvm)
                    // Not a Field: its content box is the row's full width
                    // beside the label, so the Generator ran off the page.
                    .child(
                        h_flex()
                            .w_full()
                            .items_start()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .w(rems(9.))
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Java arguments"),
                            )
                            .child(div().flex_1().min_w_0().child(args)),
                    ),
            )
            .when_some(schedule, |c, form| {
                c.child(
                    v_flex()
                        .gap_3()
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Schedule"))
                        .child(form),
                )
            })
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("server-settings-save")
                            .primary()
                            .label("Save")
                            .disabled(!changed)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    )
                    .child(
                        Button::new("server-settings-reload")
                            .ghost()
                            .icon(IconName::RotateCcw)
                            .label("Discard")
                            .disabled(!changed)
                            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                    )
                    .when_some(self.error.clone(), |r, e| {
                        r.child(div().text_sm().text_color(theme.danger).child(e))
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{merge_jvm, merge_props, merge_schedule};
    use hopper::hosting::properties::COMMON;
    use hopper::hosting::{JvmArgs, Properties, Schedule};
    use std::collections::HashMap;

    #[test]
    fn a_save_keeps_properties_changed_since_the_form_read_them() {
        let read = Properties::parse("max-players=20\npvp=true\n");
        let mut values: HashMap<&'static str, String> =
            COMMON.iter().map(|s| (s.key, read.get(s.key).unwrap_or(s.default).to_string())).collect();
        // Nothing edited: nothing to write, not even the defaults shown.
        let mut now = Properties::parse("max-players=50\npvp=true\n#new\n");
        let before = now.clone();
        assert!(!merge_props(&mut now, &read, &values));
        assert_eq!(now, before);
        values.insert("pvp", "false".into());
        assert!(merge_props(&mut now, &read, &values));
        assert_eq!(now.to_text(), "max-players=50\npvp=false\n#new\n");
    }

    #[test]
    fn a_save_keeps_java_arguments_changed_since_the_form_read_them() {
        let was = (4096, "-Xmx4G -Da=1");
        let mut now = JvmArgs::parse("-Xmx4G\n-Da=2\n");
        assert!(!merge_jvm(&mut now, was, was));
        // Only the memory: the newer flag stays.
        assert!(merge_jvm(&mut now, was, (8192, "-Xmx8G -Da=1")));
        assert_eq!((now.xmx_mb, now.flags.clone()), (Some(8192), vec!["-Da=2".to_string()]));
        // Only the flags: the newer memory stays.
        let mut now = JvmArgs::parse("-Xms2G\n-Xmx6G\n-Da=1\n");
        assert!(merge_jvm(&mut now, was, (4096, "-Xmx4G -Da=3")));
        assert_eq!((now.xms_mb, now.xmx_mb, now.flags), (Some(2048), Some(6144), vec!["-Da=3".to_string()]));
    }

    #[test]
    fn a_save_keeps_the_schedule_tabs_backups() {
        let read = Schedule::default();
        let mut now = Schedule { backup_keep: 30, daily_restart: Some("05:00".into()), ..Schedule::default() };
        now.set_backup_interval_minutes(120);
        let form = Schedule { start_with_hopper: true, ..read.clone() };
        merge_schedule(&mut now, &read, &form);
        assert!(now.start_with_hopper);
        assert_eq!((now.backup_interval_minutes(), now.backup_keep, now.daily_restart.as_deref()), (120, 30, Some("05:00")));
    }
}
