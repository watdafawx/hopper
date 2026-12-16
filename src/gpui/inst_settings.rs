//! An instance's Settings tab: name, Minecraft and loader, memory and Java,
//! how the game's window opens and which updates to offer.

use crate::java_form::{FIELD_W, FORM_W, JavaForm, Part, settings_form};
use crate::window_form::WindowForm;
use crate::store::{Msg, Store, loader_label, open_path};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::form::Field;
use crate::switch::Switch;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf::{self, LoaderVersion};
use hopper::hosting::version_change::{Counts, ModFit};
use hopper::mc_change::{self, Pick};
use hopper::synccore::Key;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CHANNELS: [(u32, &str); 3] = [
    (1, "Release only"),
    (2, "Beta and release"),
    (3, "Alpha, beta and release"),
];

/// The mod check of a Minecraft version change.
#[derive(Default)]
enum Look {
    /// Nothing to check yet (no version picked, or its loader isn't settled).
    #[default]
    Idle,
    Checking,
    Done(Vec<ModFit>),
}

/// A Minecraft version change under way in the form: what the check found
/// for the version picked, the options, and what the last change did.
struct McChange {
    /// The (Minecraft, loader) the check is for.
    key: Option<(String, String)>,
    look: Look,
    /// Mods looked up and to look up, written by the check's threads.
    progress: Arc<(AtomicUsize, AtomicUsize)>,
    /// Told when the check lands, so a newer pick drops an older check.
    seq: u64,
    update: bool,
    off_none: bool,
    off_unknown: bool,
    /// "Take a snapshot first": off unless ticked (no automatic backups).
    snapshot: bool,
    /// "I understand": a downloaded pack's Minecraft changes only after it.
    ack: bool,
    /// The change or Undo running as this job.
    working: Option<u64>,
    /// Why the last try failed.
    error: Option<String>,
    /// What each instance's last change did, for the result line and Undo.
    done: HashMap<PathBuf, mc_change::Outcome>,
}

impl McChange {
    fn new() -> Self {
        McChange {
            key: None,
            look: Look::Idle,
            progress: Arc::default(),
            seq: 0,
            update: true,
            off_none: true,
            off_unknown: false,
            snapshot: false,
            ack: false,
            working: None,
            error: None,
            done: HashMap::new(),
        }
    }

    /// Forgets the pick's check and ticks (another instance, or the pick is gone).
    fn reset(&mut self) {
        self.seq += 1;
        self.key = None;
        self.look = Look::Idle;
        self.error = None;
        self.ack = false;
        self.snapshot = false;
        self.update = true;
        self.off_none = true;
        self.off_unknown = false;
    }
}

/// The settings besides memory, Java and arguments that a change from outside
/// can reach, as the saved instance has them (see `InstanceSettings::seen`).
#[derive(Clone, Default, PartialEq)]
struct Seen {
    name: String,
    /// Minecraft version and loader build: picked together.
    minecraft: (String, String),
    /// The instance's own window (None: it follows the default).
    window: Option<hopper::instances::WindowSetting>,
    channel: u32,
    options: bool,
    /// The pack's version: not a setting of the form, but a pack update
    /// renames the instance and moves its Minecraft and loader, and its
    /// author is who changed them.
    pack: String,
}

impl Seen {
    fn of(inst: &hopper::instances::Instance) -> Seen {
        Seen {
            name: inst.name.clone(),
            minecraft: (inst.game_version.clone(), inst.loader.clone()),
            window: inst.settings.own_window(),
            channel: inst.settings.release_channel,
            options: inst.settings.use_my_options,
            pack: inst.pack.as_ref().map(|p| format!("{}|{}", p.project_id, p.file_id)).unwrap_or_default(),
        }
    }
}

/// A field the form follows that took a change from outside, with the quiet
/// line under it ("Updated by Mia") while it still shows that value.
#[derive(Clone, Copy, PartialEq)]
enum Took {
    Name,
    Minecraft,
    Loader,
}

/// One of the settings [`Seen`] covers.
#[derive(Clone, Copy, PartialEq)]
enum Other {
    Name,
    Minecraft,
    Window,
    Channel,
    Options,
}

impl Other {
    const ALL: [Other; 5] = [Other::Name, Other::Minecraft, Other::Window, Other::Channel, Other::Options];

    /// Reads after "The".
    fn what(self) -> &'static str {
        match self {
            Other::Name => "name",
            Other::Minecraft => "Minecraft version",
            Other::Window => "window",
            Other::Channel => "update channel",
            Other::Options => "Minecraft settings switch",
        }
    }

    /// The setting's value in `s`, as text to compare.
    fn of(self, s: &Seen) -> String {
        match self {
            Other::Name => s.name.clone(),
            Other::Minecraft => format!("{}|{}", s.minecraft.0, s.minecraft.1),
            Other::Window => format!("{:?}", s.window),
            Other::Channel => s.channel.to_string(),
            Other::Options => s.options.to_string(),
        }
    }

    fn step(self, base: &Seen, saved: &Seen, form: &Seen) -> hopper::form_follow::Step {
        hopper::form_follow::step(&self.of(base), &self.of(saved), &self.of(form))
    }
}

pub struct InstanceSettings {
    store: Entity<Store>,
    root: Option<PathBuf>,
    /// An instance to load on the next frame (loading needs the window).
    pending: Option<PathBuf>,
    name: Entity<InputState>,
    window_form: Entity<WindowForm>,
    /// The window setting is this instance's own (not the default from Settings).
    window_own: bool,
    /// Whether it was its own when loaded, and what the form showed then.
    window_own_loaded: bool,
    window_base: hopper::instances::WindowSetting,
    java: Entity<JavaForm>,
    /// What the form last took from the saved instance (besides the memory,
    /// Java and arguments, which the Java form keeps), so a change that lands
    /// from outside while the page is open (a group's sync, a Minecraft
    /// change) is told from the player's own edit.
    seen: Seen,
    /// Settings changed from outside that the player had edited: their edit
    /// stays until they pick ("Use theirs" / "Keep mine").
    late: Vec<Other>,
    /// Fields that took a change from outside: what they show, and the
    /// "Updated by" line under them (the Java form keeps its own).
    took: Vec<(Took, String, String)>,
    /// General, Java: a change from outside landed there while another
    /// section was shown; a dot on its tab until it is opened.
    news: [bool; 2],
    game_version: String,
    loader: String,
    channel: u32,
    /// Settings > Minecraft applies here.
    use_my_options: bool,
    has_pack: bool,
    versions: Vec<String>,
    loaders: HashMap<String, Vec<LoaderVersion>>,
    /// Minecraft versions whose loader builds couldn't be listed (and why).
    loaders_failed: HashMap<String, String>,
    mc: McChange,
    /// What changes between the installed loader and the one picked:
    /// (picked, the builds in between or why not).
    loader_changes: Option<(String, Result<Vec<hopper::loader_changes::Change>, String>)>,
    /// How CurseForge's own file differs (loader or pack version), when it does.
    cf_loader: Option<String>,
    /// Writing the loader and pack into CurseForge's file.
    cf_writing: bool,
    /// The section shown (General, Java, Group sync); edits in the others stay.
    section: Section,
    /// The form's scroll, back to the top on a section change.
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Java,
    Group,
}

impl InstanceSettings {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let window_form = cx.new(|cx| WindowForm::new(window, cx));
        let default_mem = store.read(cx).settings().default_memory_mb;
        let scroll = ScrollHandle::new();
        let java = cx.new(|cx| {
            let mut f = JavaForm::new(store.clone(), Some(default_mem), window, cx);
            f.set_titled(true);
            f.set_page_scroll(scroll.clone());
            f
        });
        let mut subs = Vec::new();
        for input in [&name] {
            subs.push(cx.subscribe(input, |_, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        subs.push(cx.observe(&java, |_, _, cx| cx.notify()));
        // Changing the window makes it this instance's own.
        subs.push(cx.observe(&window_form, |this, form, cx| {
            let v = form.read(cx).value(cx);
            this.window_own = this.window_own_loaded || v != this.window_base;
            cx.notify();
        }));
        let view = Self {
            store,
            root: None,
            pending: None,
            name,
            window_form,
            window_own: false,
            window_own_loaded: false,
            window_base: Default::default(),
            java,
            seen: Seen::default(),
            late: Vec::new(),
            took: Vec::new(),
            news: [false; 2],
            game_version: String::new(),
            loader: String::new(),
            channel: 1,
            use_my_options: true,
            has_pack: false,
            versions: Vec::new(),
            loaders: HashMap::new(),
            loaders_failed: HashMap::new(),
            mc: McChange::new(),
            loader_changes: None,
            cf_loader: None,
            cf_writing: false,
            section: Section::General,
            scroll,
            _subscriptions: subs,
        };
        cx.spawn(async move |this, cx| {
            let v = cx
                .background_spawn(async { cf::minecraft_versions() })
                .await;
            this.update(cx, |this, cx| {
                this.versions = v.unwrap_or_default();
                cx.notify();
            })
            .ok();
        })
        .detach();
        view
    }

    /// Opens the Java section, Memory on top (the header's memory fact).
    pub fn jump_to_memory(&mut self, cx: &mut Context<Self>) {
        self.show_section(Section::Java, cx);
    }

    /// Opens General, the Minecraft version on top (the header's Minecraft fact).
    pub fn jump_to_minecraft(&mut self, cx: &mut Context<Self>) {
        self.show_section(Section::General, cx);
    }

    fn show_section(&mut self, s: Section, cx: &mut Context<Self>) {
        self.section = s;
        if let Some(seen) = self.news.get_mut(s as usize) {
            *seen = false;
        }
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Shows an instance's settings (dropping unsaved edits).
    pub fn show_for(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.pending = Some(root);
        cx.notify();
    }

    fn load(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inst) = self.store.read(cx).instance(&root).cloned() else {
            return;
        };
        self.root = Some(root);
        let s = &inst.settings;
        let name = inst.name.clone();
        self.name.update(cx, |i, cx| i.set_value(name, window, cx));
        let shown = s.effective_window(self.store.read(cx).settings().default_window);
        self.window_own = s.own_window().is_some();
        self.window_own_loaded = self.window_own;
        self.window_base = shown;
        self.window_form.update(cx, |f, cx| f.set(shown, window, cx));
        let (mem, path, args, gv) = (
            s.memory_mb,
            s.java_path.clone(),
            s.java_args.clone(),
            inst.game_version.clone(),
        );
        let (label, fallback, hint) = self.memory_fallback(&inst, cx);
        self.seen = Seen::of(&inst);
        self.late.clear();
        self.took.clear();
        self.news = [false; 2];
        self.java.update(cx, |j, cx| {
            j.set_fallback(label, fallback, hint, cx);
            j.set(mem, &path, &args, Some(gv), window, cx)
        });
        self.game_version = inst.game_version.clone();
        self.loader = inst.loader.clone();
        self.channel = s.release_channel;
        self.use_my_options = s.use_my_options;
        self.has_pack = inst.pack.is_some();
        self.mc.reset();
        self.want_loaders(cx);
        self.check_cf(inst, cx);
        cx.notify();
    }

    /// Reads CurseForge's file off the UI thread: does it name another loader?
    fn check_cf(&mut self, inst: hopper::instances::Instance, cx: &mut Context<Self>) {
        self.cf_loader = None;
        cx.spawn(async move |this, cx| {
            let root = inst.root.clone();
            let other = cx
                .background_spawn(async move {
                    let loader = hopper::cf_instance::differs(&inst)
                        .map(|(name, _)| name)
                        .filter(|n| !n.is_empty())
                        .map(|n| format!("CurseForge still starts {}.", loader_label(&n)));
                    loader
                        .or_else(|| {
                            hopper::cf_instance::pack_differs(&inst).map(|f| match f.as_str() {
                                "" => "CurseForge still lists another pack version.".to_string(),
                                f => format!("CurseForge still lists {f}."),
                            })
                        })
                        .or_else(|| match hopper::cf_instance::locks_differ(&inst) {
                            0 => None,
                            1 => Some("CurseForge disagrees about 1 locked mod.".to_string()),
                            n => Some(format!("CurseForge disagrees about {n} locked mods.")),
                        })
                })
                .await;
            this.update(cx, |this, cx| {
                if this.root.as_ref() == Some(&root) {
                    this.cf_loader = other;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Writes the saved loader into CurseForge's file.
    fn update_cf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut inst) = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r).cloned()) else {
            return;
        };
        self.cf_writing = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    use hopper::cf_instance::Synced;
                    let pack = hopper::cf_instance::write_pack(&mut inst)?;
                    let loader = if pack == Synced::CurseForgeOpen {
                        pack
                    } else {
                        hopper::cf_instance::write_loader(&mut inst)?
                    };
                    let locks = if loader == Synced::CurseForgeOpen {
                        loader
                    } else {
                        hopper::cf_instance::write_locks(&mut inst)?
                    };
                    let all = [pack, loader, locks];
                    let r = if all.contains(&Synced::CurseForgeOpen) {
                        Synced::CurseForgeOpen
                    } else if all.contains(&Synced::Written) {
                        inst.save()?;
                        Synced::Written
                    } else {
                        Synced::Nothing
                    };
                    anyhow::Ok((r, inst))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.cf_writing = false;
                use hopper::cf_instance::Synced;
                match r {
                    Ok((Synced::CurseForgeOpen, _)) => window.push_notification(
                        Notification::warning("Close CurseForge first: it writes its own copy back when it exits."),
                        cx,
                    ),
                    Ok((_, inst)) => {
                        let root = inst.root.clone();
                        this.store.read(cx).spawn(move || Msg::InstanceChanged(root));
                        this.check_cf(inst, cx);
                        window.push_notification(Notification::success("CurseForge now matches this instance."), cx);
                    }
                    Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// "What changes" between the installed loader and the picked one.
    fn loader_changes_view(&self, cx: &App) -> Option<AnyElement> {
        let (picked, r) = self.loader_changes.as_ref()?;
        let installed = self.installed_loader(cx)?;
        // Once it is the installed one (saved, or a group's sync brought it),
        // there is nothing between the two.
        if *picked != self.loader || *picked == installed {
            return None;
        }
        let theme = gpui_kit::component::ActiveTheme::theme(cx);
        let ver = |l: &str| l.split_once('-').map_or(String::new(), |(_, v)| v.to_string());
        let back = hopper::scan::compare_versions(&ver(picked), &ver(&installed)) == std::cmp::Ordering::Less;
        let title = if back {
            format!("Going back from {} undoes:", loader_label(&installed))
        } else {
            format!("New since {}:", loader_label(&installed))
        };
        let body: AnyElement = match r {
            Ok(v) if v.is_empty() => widgets::caption("Reading the changelog…", cx).text_xs().into_any_element(),
            Ok(v) => v_flex()
                .gap_1p5()
                .children(v.iter().take(60).map(|c| {
                    h_flex()
                        .gap_2()
                        .items_start()
                        .text_xs()
                        .child(
                            div()
                                .flex_none()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(c.version.clone()),
                        )
                        .child(div().flex_1().min_w_0().child(c.text.clone()))
                }))
                .into_any_element(),
            Err(e) => widgets::caption(e.clone(), cx).text_xs().into_any_element(),
        };
        Some(
            v_flex()
                .mt_1()
                .gap_2()
                .p_3()
                .max_w(rems(40.))
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(div().text_sm().font_semibold().child(title))
                .child(
                    div()
                        .id("loader-changes")
                        // A set height to scroll in, when the list is long.
                        .when(r.as_ref().is_ok_and(|v| v.len() > 6), |d| d.h(rems(16.)))
                        .overflow_y_scrollbar()
                        .child(body),
                )
                .into_any_element(),
        )
    }

    /// The installed loader of the shown instance.
    fn installed_loader(&self, cx: &App) -> Option<String> {
        let root = self.root.as_ref()?;
        Some(self.store.read(cx).instance(root)?.loader.clone())
    }

    /// Fetches what changed between the installed loader and the one picked.
    fn want_loader_changes(&mut self, cx: &mut Context<Self>) {
        let Some(installed) = self.installed_loader(cx) else { return };
        let picked = self.loader.clone();
        if picked == installed || picked.ends_with('-') {
            self.loader_changes = None;
            return;
        }
        let (Some((kind, from)), Some((kind2, to))) = (installed.split_once('-'), picked.split_once('-')) else {
            self.loader_changes = None;
            return;
        };
        if kind != kind2 {
            self.loader_changes = None;
            return;
        }
        let (kind, from, to, mc) = (kind.to_string(), from.to_string(), to.to_string(), self.game_version.clone());
        self.loader_changes = Some((picked.clone(), Ok(Vec::new())));
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    hopper::loader_changes::between(&kind, &mc, &from, &to).map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                // Only if that's still the pick.
                if this.loader == picked {
                    this.loader_changes = Some((picked, r));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn want_loaders(&mut self, cx: &mut Context<Self>) {
        let gv = self.game_version.clone();
        if gv.is_empty() || self.loaders.contains_key(&gv) {
            return;
        }
        self.loaders_failed.remove(&gv);
        self.loaders.insert(gv.clone(), Vec::new());
        cx.spawn(async move |this, cx| {
            let key = gv.clone();
            let r = cx
                .background_spawn(async move { cf::loader_versions(&gv) })
                .await;
            this.update(cx, |this, cx| {
                let kind = this.loader.split('-').next().unwrap_or("").to_string();
                match r {
                    // This loader's list didn't answer: that is "couldn't check",
                    // not "no build", and the next look tries again.
                    Ok(_) if !kind.is_empty() && cf::loader_unreached(&key, &kind) => {
                        this.loaders.remove(&key);
                        this.loaders_failed.insert(key, format!("{kind} list didn't answer"));
                    }
                    Ok(v) => {
                        this.loaders.insert(key, v);
                    }
                    // Not cached: the next look tries again.
                    Err(e) => {
                        log::warn!("loader versions: {e:#}");
                        this.loaders.remove(&key);
                        this.loaders_failed.insert(key, format!("{e:#}"));
                    }
                }
                this.pick_recommended();
                this.want_check(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// After a Minecraft change the loader is just "kind-"; take the
    /// recommended build for the new version.
    fn pick_recommended(&mut self) {
        if !self.loader.ends_with('-') {
            return;
        }
        let builds = self.loaders.get(&self.game_version).map_or(&[][..], |v| v.as_slice());
        if let Pick::Build(b) = mc_change::pick_loader(&self.loader, builds) {
            self.loader = b;
        }
    }

    /// The Minecraft version of the instance as saved.
    fn saved_minecraft(&self, cx: &App) -> Option<String> {
        Some(self.store.read(cx).instance(self.root.as_ref()?)?.game_version.clone())
    }

    /// A Minecraft version other than the saved one is picked.
    fn mc_pending(&self, cx: &App) -> bool {
        self.saved_minecraft(cx).is_some_and(|v| v != self.game_version)
    }

    /// A loader build other than the saved one is picked.
    fn loader_pending(&self, cx: &App) -> bool {
        self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)).is_some_and(|i| i.loader != self.loader)
    }

    /// Picks a Minecraft version: the loader follows it (the recommended
    /// build, once its builds are listed); the saved version brings the
    /// saved loader back.
    fn pick_minecraft(&mut self, v: String, cx: &mut Context<Self>) {
        if self.game_version == v {
            // Picking it again asks again for builds that couldn't be listed.
            if self.loaders_failed.contains_key(&v) {
                self.want_loaders(cx);
                cx.notify();
            }
            return;
        }
        let saved = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)).map(|i| (i.game_version.clone(), i.loader.clone()));
        self.game_version = v;
        match saved {
            Some((gv, loader)) if gv == self.game_version => self.loader = loader,
            _ => {
                if let Some(kind) = self.loader.split('-').next().filter(|k| !k.is_empty()) {
                    self.loader = format!("{kind}-");
                }
            }
        }
        self.mc.error = None;
        self.want_loaders(cx);
        self.pick_recommended();
        self.want_check(cx);
        cx.notify();
    }

    /// Checks the mods for the version picked, off the UI thread (one
    /// lookup per mod, 8 at a time), once its loader build is settled.
    fn want_check(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if !self.mc_pending(cx) {
            self.mc.reset();
            return;
        }
        // Wait for a loader build; "no build" blocks the change instead.
        if self.loader.ends_with('-') {
            self.mc.seq += 1;
            self.mc.key = None;
            self.mc.look = Look::Idle;
            return;
        }
        let key = (self.game_version.clone(), self.loader.clone());
        if self.mc.key.as_ref() == Some(&key) {
            return;
        }
        let Some(inst) = self.store.read(cx).instance(&root).cloned() else { return };
        self.mc.key = Some(key.clone());
        self.mc.seq += 1;
        self.mc.look = Look::Checking;
        let (seq, progress) = (self.mc.seq, self.mc.progress.clone());
        progress.0.store(0, Ordering::Relaxed);
        progress.1.store(0, Ordering::Relaxed);
        let finished = Arc::new(AtomicBool::new(false));
        // The count in the line moves while the lookups run.
        let (tick, fin) = (cx.weak_entity(), finished.clone());
        cx.spawn(async move |_, cx| {
            while !fin.load(Ordering::Relaxed) {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                if tick.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let (mc, loader) = key;
            let (mc2, loader2) = (mc.clone(), loader.clone());
            let fits = cx
                .background_spawn(async move {
                    hopper::hosting::version_change::mod_check_with(&inst, &mc2, &loader2, &|done, total| {
                        progress.0.store(done, Ordering::Relaxed);
                        progress.1.store(total, Ordering::Relaxed);
                    })
                })
                .await;
            finished.store(true, Ordering::Relaxed);
            this.update(cx, |this, cx| {
                if this.mc.seq == seq {
                    this.mc.look = Look::Done(fits);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Runs `work` as a job on the shown instance and, once it ends, hands
    /// `after` what it returned (or why it failed). The change and Undo
    /// both go through here.
    fn run_job<T: Send + 'static>(
        &mut self,
        title: String,
        work: impl FnOnce(&hopper::jobs::Job) -> anyhow::Result<T> + Send + 'static,
        after: impl FnOnce(&mut Self, Result<T, String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else { return };
        let slot: Arc<Mutex<Option<Result<T, String>>>> = Arc::default();
        let (out, r2) = (slot.clone(), root.clone());
        let id = self.store.read(cx).spawn_instance_job_id(&root, title, move |job| match work(job) {
            Ok(v) => {
                *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(v));
                Ok(Msg::InstanceChanged(r2))
            }
            Err(e) => {
                *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(format!("{e:#}")));
                Err(e)
            }
        });
        self.mc.working = Some(id);
        self.mc.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let Ok(ended) = this.update(cx, |this, cx| {
                    cx.notify();
                    this.store.read(cx).job_state(id).is_none_or(|j| j.done)
                }) else {
                    return;
                };
                if ended {
                    break;
                }
            }
            let r = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            this.update(cx, |this, cx| {
                this.mc.working = None;
                // The job's own message may not have landed yet.
                this.store.update(cx, |s, cx| s.reload_instance(&root, cx));
                after(this, r.unwrap_or_else(|| Err("Cancelled".to_string())), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reads the instance again and installs its loader, after a change or Undo.
    fn settled(&mut self, root: &std::path::Path, cx: &mut Context<Self>) {
        if let Some(inst) = self.store.read(cx).instance(root).cloned() {
            self.store.read(cx).install_loader(inst);
        }
        // The pack's update offer is for the Minecraft version it was looked
        // up for: look again, so an "Update to" that no longer fits goes.
        self.store.update(cx, |s, _| s.recheck_pack(root));
        self.show_for(root.to_path_buf(), cx);
    }

    /// "Change to 1.21.4": updates and turns off mods as ticked, in the background.
    fn start_change(&mut self, cx: &mut Context<Self>) {
        let (Some(root), Look::Done(fits)) = (self.root.clone(), &self.mc.look) else { return };
        let plan = mc_change::Plan {
            minecraft: self.game_version.clone(),
            loader: self.loader.clone(),
            fits: fits.clone(),
            update: self.mc.update,
            off_none: self.mc.off_none,
            off_unknown: self.mc.off_unknown,
            snapshot: self.mc.snapshot,
            pack_ack: self.mc.ack,
            who: hopper::actor::Who::you(),
        };
        let name = self.store.read(cx).instance(&root).map(|i| i.name.clone()).unwrap_or_default();
        let (title, r2) = (format!("Changing {name} to Minecraft {}", plan.minecraft), root.clone());
        let work_root = root.clone();
        self.run_job(
            title,
            move |job| mc_change::change(&work_root, &plan, job),
            move |this, r, cx| match r {
                Ok(out) => {
                    this.mc.done.insert(r2.clone(), out);
                    this.settled(&r2, cx);
                }
                Err(e) => this.mc.error = Some(e),
            },
            cx,
        );
    }

    /// Undo of the last change: the snapshot taken before it comes back.
    fn undo_change(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let Some(out) = self.mc.done.get(&root).cloned() else { return };
        let (title, r2, work_root) = (format!("Undoing the change to Minecraft {}", out.to_minecraft), root.clone(), root.clone());
        self.run_job(
            title,
            move |_| mc_change::undo(&work_root, &out),
            move |this, r, cx| match r {
                Ok(()) => {
                    this.mc.done.remove(&r2);
                    this.settled(&r2, cx);
                }
                Err(e) => this.mc.error = Some(e),
            },
            cx,
        );
    }

    /// The instance as the form would save it.
    fn edited(&self, cx: &App) -> Option<hopper::instances::Instance> {
        let mut inst = self.store.read(cx).instance(self.root.as_ref()?)?.clone();
        let name = self.name.read(cx).value().trim().to_string();
        if !name.is_empty() {
            inst.name = name;
        }
        let (mem, path, args) = self.java.read(cx).values();
        inst.settings.memory_mb = mem;
        inst.settings.java_path = path;
        inst.settings.java_args = args;
        inst.settings.release_channel = self.channel;
        inst.settings.use_my_options = self.use_my_options;
        // Only an instance with its own window setting keeps the form's
        // values; one that follows the default keeps what it had.
        if self.window_own {
            let w = self.window_form.read(cx).value(cx);
            inst.settings.window = w.mode;
            inst.settings.width = w.width;
            inst.settings.height = w.height;
            inst.settings.window_own = Some(true);
        } else if inst.settings.own_window().is_some() {
            inst.settings.window_own = Some(false);
        }
        // A new Minecraft version is never saved here: "Change to ..." below
        // checks the mods first, and the loader goes with it.
        if inst.game_version == self.game_version && !self.loader.ends_with('-') {
            inst.loader = self.loader.clone();
        }
        Some(inst)
    }

    /// The Save bar's line when Save also changes a setting this group copy
    /// shares ([`hopper::java_sync::save_line`]).
    fn share_line(&self, cx: &App) -> Option<String> {
        let root = self.root.as_ref()?;
        let store = self.store.read(cx);
        let sj = store.sync_java(root)?;
        let saved = store.instance(root)?;
        let edited = self.edited(cx)?;
        hopper::java_sync::save_line(&sj.group, &|k| sj.on.contains(k), &saved.settings, &edited.settings)
    }

    /// What the memory slider's left end stands for: Hopper picks this
    /// instance's memory while it's at 0, and says how much and why.
    fn memory_fallback(&self, inst: &hopper::instances::Instance, cx: &App) -> (&'static str, u32, Option<String>) {
        if inst.settings.memory_auto {
            let p = hopper::memory::pick_for(inst, hopper::memory::pc_mb());
            ("Auto", p.given_mb, Some(p.note().unwrap_or_else(|| p.source())))
        } else {
            ("Default", self.store.read(cx).settings().default_memory_mb, None)
        }
    }

    /// Takes in what the saved instance says now, while the form is open (a
    /// group's sync, a Minecraft change from elsewhere, a Java download that
    /// finished). What the player hasn't touched shows the new value at once;
    /// what they edited keeps their text and offers the new one. The Java form
    /// does the same for the memory, Java and arguments.
    fn follow_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let (java, gv, seen, fallback) = {
            let Some(inst) = self.store.read(cx).instance(&root) else { return };
            let s = &inst.settings;
            ((s.memory_mb, s.java_path.clone(), s.java_args.trim().to_string()), inst.game_version.clone(), Seen::of(inst), self.memory_fallback(inst, cx))
        };
        // Auto's "about right for N mods" counts the mods there are now.
        self.java.update(cx, |j, cx| j.set_fallback(fallback.0, fallback.1, fallback.2, cx));
        let store = self.store.clone();
        let who = move |p: Part, cx: &App| {
            let key = match p {
                Part::Memory => Key::Memory,
                Part::Java => Key::Java,
                Part::Args => Key::JvmArgs,
            };
            store.read(cx).sync_java(&root)?.theirs(&key)?.by
        };
        let java_took = self.java.update(cx, |j, cx| j.follow(java, &who, Some(gv), window, cx));
        self.news[1] |= java_took && self.section != Section::Java;
        if seen == self.seen && self.late.is_empty() {
            return;
        }
        let form = self.form_seen(cx);
        let base = std::mem::replace(&mut self.seen, seen.clone());
        let mut take: Vec<Other> = Vec::new();
        for o in Other::ALL {
            match o.step(&base, &seen, &form) {
                hopper::form_follow::Step::Take => take.push(o),
                hopper::form_follow::Step::Clash => {
                    if !self.late.contains(&o) {
                        self.late.push(o);
                    }
                }
                // Already the same, or the player edited it back to theirs.
                hopper::form_follow::Step::Same if o.of(&form) == o.of(&seen) => self.late.retain(|l| *l != o),
                hopper::form_follow::Step::Same => {}
            }
        }
        // Who it was, for the quiet line under each field that takes it: the
        // friend whose change it is, as the Java form says it.
        let by = |key: Key, cx: &App| {
            let key = if base.pack != seen.pack { Key::Pack } else { key };
            hopper::form_follow::updated_note(self.root.as_ref().and_then(|r| self.store.read(cx).sync_by(r, &key)).as_deref())
        };
        let notes: Vec<(Took, String, String)> = take
            .iter()
            .flat_map(|o| match o {
                Other::Name => vec![(Took::Name, by(Key::Pack, cx), seen.name.clone())],
                Other::Minecraft => [(Took::Minecraft, Key::Game, &base.minecraft.0, &seen.minecraft.0), (Took::Loader, Key::Loader, &base.minecraft.1, &seen.minecraft.1)]
                    .into_iter()
                    .filter(|(.., was, now)| was != now)
                    .map(|(t, key, _, now)| (t, by(key, cx), now.clone()))
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        // A clash shows in the Save bar, which every section has.
        self.news[0] |= !take.is_empty() && self.section != Section::General;
        for (t, note, shown) in notes {
            self.took.retain(|(x, ..)| *x != t);
            self.took.push((t, shown, note));
        }
        for o in take {
            self.late.retain(|l| *l != o);
            self.take(o, window, cx);
        }
        cx.notify();
    }

    /// The quiet "Updated by Mia" under a field that took a change from
    /// outside, while it still shows that value (`now`).
    fn took_note(&self, t: Took, now: &str, cx: &App) -> Option<AnyElement> {
        let (_, _, note) = self.took.iter().find(|(x, shown, _)| *x == t && shown == now)?;
        Some(widgets::fine_print(note.clone(), cx).into_any_element())
    }

    /// What the form shows of the settings [`Seen`] covers.
    fn form_seen(&self, cx: &App) -> Seen {
        Seen {
            name: self.name.read(cx).value().trim().to_string(),
            minecraft: (self.game_version.clone(), self.loader.clone()),
            window: self.window_own.then(|| self.window_form.read(cx).value(cx)),
            channel: self.channel,
            options: self.use_my_options,
            pack: self.seen.pack.clone(),
        }
    }

    /// Shows the saved instance's value of one setting in the form.
    fn take(&mut self, o: Other, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inst) = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)).cloned() else { return };
        match o {
            Other::Name => {
                let name = inst.name.clone();
                self.name.update(cx, |i, cx| i.set_value(name, window, cx));
            }
            Other::Minecraft => {
                self.game_version = inst.game_version.clone();
                self.loader = inst.loader.clone();
                // The check of a version picked is for the old one.
                self.mc.reset();
                self.loader_changes = None;
                self.want_loaders(cx);
                self.check_cf(inst, cx);
            }
            Other::Window => {
                let own = inst.settings.own_window().is_some();
                let shown = inst.settings.effective_window(self.store.read(cx).settings().default_window);
                self.window_own = own;
                self.window_own_loaded = own;
                self.window_base = shown;
                self.window_form.update(cx, |f, cx| f.set(shown, window, cx));
            }
            Other::Channel => self.channel = inst.settings.release_channel,
            Other::Options => self.use_my_options = inst.settings.use_my_options,
        }
        cx.notify();
    }

    /// The line by Save when settings changed from outside under the player's
    /// edits: what, and the choice.
    fn late_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.late.is_empty() {
            return None;
        }
        let what: Vec<&str> = self.late.iter().map(|o| o.what()).collect();
        let text = format!("The {} changed elsewhere since you began editing.", match what.as_slice() {
            [one] => one.to_string(),
            [init @ .., last] => format!("{} and {last}", init.join(", ")),
            [] => String::new(),
        });
        let theirs = Button::new("late-theirs-all").small().outline().label("Use theirs").on_click(cx.listener(|this, _, w, cx| {
            for o in std::mem::take(&mut this.late) {
                this.take(o, w, cx);
            }
            cx.notify();
        }));
        let mine = Button::new("late-mine-all").small().ghost().label("Keep mine").on_click(cx.listener(|this, _, _, cx| {
            this.late.clear();
            cx.notify();
        }));
        Some(h_flex().flex_1().min_w_0().flex_wrap().items_center().gap_2().child(div().text_sm().font_medium().child(text)).child(h_flex().gap_1().child(theirs).child(mine)).into_any_element())
    }

    /// The form differs from what is saved.
    fn dirty(&self, cx: &App) -> bool {
        let (Some(root), Some(edited)) = (self.root.as_ref(), self.edited(cx)) else {
            return false;
        };
        let Some(saved) = self.store.read(cx).instance(root) else {
            return false;
        };
        let (a, b) = (&edited.settings, &saved.settings);
        edited.name != saved.name
            || edited.game_version != saved.game_version
            || edited.loader != saved.loader
            || (a.memory_mb, a.release_channel, a.use_my_options) != (b.memory_mb, b.release_channel, b.use_my_options)
            || a.own_window() != b.own_window()
            || a.java_path != b.java_path
            || a.java_args.trim() != b.java_args.trim()
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(inst)) = (self.root.clone(), self.edited(cx)) else {
            return;
        };
        let before = self.store.read(cx).instance(&root).map(|i| (i.loader.clone(), i.game_version.clone()));
        let new_loader = before != Some((inst.loader.clone(), inst.game_version.clone()));
        let saved = inst.clone();
        let shared = self.share_line(cx).is_some();
        let group = self.store.read(cx).sync_java(&root).map(|j| j.group).unwrap_or_default();
        match inst.save() {
            Ok(()) => {
                // What the form shows is the saved copy now: a change landing
                // next is told from an edit by this, not by the older load.
                self.seen = Seen::of(&saved);
                self.late.clear();
                self.took.clear();
                self.news = [false; 2];
                self.java.update(cx, |j, cx| j.saved(cx));
                // The store reads it back now, not on a later message: until it
                // does, it still holds the old copy, and the form would take
                // that for a change from outside and show the old text again.
                self.store.update(cx, |s, cx| s.reload_instance(&root, cx));
                let store = self.store.read(cx);
                if new_loader {
                    store.install_loader(saved);
                    // Its changes are now the installed version's.
                    self.loader_changes = None;
                }
                let text = if shared && !group.is_empty() { format!("Settings saved. Shared with {group}.") } else { "Settings saved.".to_string() };
                window.push_notification(Notification::success(text), cx);
            }
            Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
        }
        cx.notify();
    }
}

impl InstanceSettings {
    /// Why there is no loader to pick for the Minecraft version picked.
    fn no_builds_note(&self, kind: &str, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let gv = &self.game_version;
        let name = hopper::hosting::version_change::kind_name(kind);
        let name = if name.is_empty() { kind } else { name };
        let (text, warn) = match (self.loaders.get(gv), self.loaders_failed.contains_key(gv)) {
            (_, true) => (format!("Couldn't list {name} builds for Minecraft {gv}. Check your connection, then pick the version again."), true),
            (Some(v), false) if !v.is_empty() => (format!("{name} has no build for Minecraft {gv}. Pick another version."), true),
            _ => (format!("Looking up {name} builds…"), false),
        };
        Self::note(text, cx)
            .when(warn, |d| d.text_color(theme.warning))
            .into_any_element()
    }

    /// Muted small text that wraps (`widgets::caption` truncates, which would
    /// widen the column around a long line).
    fn note(text: impl Into<SharedString>, cx: &App) -> Div {
        div().text_xs().text_color(cx.theme().muted_foreground).child(text.into())
    }

    fn tick(
        &self,
        id: &'static str,
        label: impl Into<String>,
        on: bool,
        set: fn(&mut McChange, bool),
        cx: &mut Context<Self>,
    ) -> gpui_kit::component::checkbox::Checkbox {
        gpui_kit::component::checkbox::Checkbox::new(id)
            .label(label.into())
            .checked(on)
            .on_change(cx.listener(move |this, v: &bool, _, cx| {
                set(&mut this.mc, *v);
                cx.notify();
            }))
    }

    /// What the last change did, with Undo when a snapshot was taken first.
    fn mc_result(&self, root: &std::path::Path, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.mc_pending(cx) {
            return None;
        }
        // Not once History put the old version back: "Now on" would be untrue.
        let out = self.mc.done.get(root).filter(|o| self.saved_minecraft(cx).as_ref() == Some(&o.to_minecraft))?;
        let success = cx.theme().success;
        let hold = self.store.read(cx).hold_reason(root);
        let busy = self.mc.working.is_some();
        let row = h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(Icon::new(IconName::Check).small().flex_none().text_color(success))
            .child(div().text_sm().child(mc_change::result_line(out)))
            .when(out.can_undo(), |r| {
                r.child(
                    Button::new("mc-undo")
                        .xsmall()
                        .outline()
                        .label("Undo")
                        .tooltip(hold.unwrap_or("Puts back the snapshot taken first: the mods, the settings and this version"))
                        .disabled(busy || hold.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.undo_change(cx))),
                )
            });
        Some(
            v_flex()
                .gap_1()
                .w_full()
                .min_w_0()
                .max_w(rems(40.))
                .child(row)
                .when(!out.can_undo(), |c| {
                    // History keeps the mods it changed, and the version with them.
                    let back = if out.mods.switched + out.mods.off > 0 {
                        format!("History can still put Minecraft {} and the mods back.", out.from_minecraft)
                    } else {
                        format!("To go back, pick Minecraft {} again.", out.from_minecraft)
                    };
                    c.child(Self::note(format!("No snapshot was taken, so there's no Undo here. {back}"), cx))
                })
                .when_some(self.mc.error.clone().filter(|_| busy || out.can_undo()), |c, e| {
                    c.child(div().text_xs().text_color(cx.theme().danger).child(e))
                })
                .into_any_element(),
        )
    }

    /// Under the picker while another Minecraft version is picked: the loader
    /// that goes with it, the mod check and its options, the pack warning,
    /// and the button that does it.
    fn mc_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.mc_pending(cx) {
            return None;
        }
        let root = self.root.clone()?;
        let from = self.saved_minecraft(cx)?;
        let theme = cx.theme().clone();
        let gv = self.game_version.clone();
        let kind = self.loader.split('-').next().unwrap_or("").to_string();
        let blocked = !kind.is_empty() && self.loader.ends_with('-');
        let hold = self.store.read(cx).hold_reason(&root);
        let job = self.mc.working.and_then(|id| self.store.read(cx).job_state(id));

        // The mods for this version.
        let (checked, counts): (AnyElement, Option<Counts>) = match &self.mc.look {
            // The note above says why; nothing to check.
            Look::Idle if blocked => (div().into_any_element(), None),
            Look::Idle => (Self::note("Waiting for the loader…", cx).text_sm().into_any_element(), None),
            Look::Checking => {
                let (done, total) = (self.mc.progress.0.load(Ordering::Relaxed), self.mc.progress.1.load(Ordering::Relaxed));
                let text = if total == 0 {
                    format!("Checking the mods for Minecraft {gv}…")
                } else {
                    format!("Checking the mods for Minecraft {gv}… {done} of {total}")
                };
                (Self::note(text, cx).text_sm().into_any_element(), None)
            }
            Look::Done(fits) => {
                let c = Counts::of(fits);
                let mut parts = Vec::new();
                if c.update > 0 {
                    parts.push(format!("{} {} another file", c.update, if c.update == 1 { "needs" } else { "need" }));
                }
                if c.none > 0 {
                    parts.push(format!("{} {} none", c.none, if c.none == 1 { "has" } else { "have" }));
                }
                if c.unknown > 0 {
                    parts.push(format!("{} unknown (not on CurseForge or Modrinth, or not looked up yet)", c.unknown));
                }
                let line = if c.total() == 0 { "No mods to check.".to_string() } else { mc_change::check_line(fits, &gv) };
                (
                    v_flex()
                        .gap_0p5()
                        .child(div().text_sm().child(line))
                        .when(!parts.is_empty(), |d| d.child(Self::note(parts.join(" · "), cx)))
                        .into_any_element(),
                    Some(c),
                )
            }
        };
        let ready = counts.is_some();
        let c = counts.unwrap_or_default();
        let pack = self.has_pack;
        let busy = self.mc.working.is_some();

        let options = v_flex()
            .gap_1()
            .when(c.update > 0, |v| {
                let label = if c.update == 1 { format!("Update the mod that has a file for {gv}") } else { format!("Update the {} mods that have a file for {gv}", c.update) };
                v.child(self.tick("mc-update", label, self.mc.update, |m, on| m.update = on, cx))
            })
            .when(c.none > 0, |v| {
                let label = if c.none == 1 { "Turn off the mod with none".into() } else { format!("Turn off the {} with none", c.none) };
                v.child(self.tick("mc-off-none", label, self.mc.off_none, |m, on| m.off_none = on, cx))
            })
            .when(c.unknown > 0, |v| {
                let label = if c.unknown == 1 { "Turn off the unknown mod".into() } else { format!("Turn off the {} unknown", c.unknown) };
                v.child(self.tick("mc-off-unknown", label, self.mc.off_unknown, |m, on| m.off_unknown = on, cx))
            });

        // A modpack made for its own version: warn, and make the person say so.
        let warning = pack.then(|| {
            crate::crash_help::callout(theme.warning, cx)
                .gap_2()
                .p_3()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Icon::new(IconName::TriangleAlert).small().flex_none().text_color(theme.warning))
                        .child(div().text_sm().font_semibold().child(mc_change::RISK_TITLE)),
                )
                .children(mc_change::RISKS.iter().map(|r| div().text_sm().child(*r)))
                .child(self.tick("mc-ack", mc_change::RISK_ACK, self.mc.ack, |m, on| m.ack = on, cx))
        });

        let ack_ok = !pack || self.mc.ack;
        let label = if pack && self.mc.ack { mc_change::RISK_BUTTON.to_string() } else { format!("Change to {gv}") };
        let go = Button::new("mc-change").primary().label(label);
        let go = match &job {
            Some(j) => widgets::busy_button(go.label(widgets::job_label(&j.detail, j.progress)), j.progress, cx),
            None => go
                .disabled(!ready || blocked || !ack_ok || hold.is_some())
                .on_click(cx.listener(|this, _, _, cx| this.start_change(cx))),
        };
        let from2 = from.clone();
        let buttons = h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(go)
            .child(
                Button::new("mc-cancel")
                    .ghost()
                    .label("Cancel")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_minecraft(from2.clone(), cx))),
            )
            .when_some(hold, |r, why| r.child(Self::note(why, cx)));

        Some(
            v_flex()
                .gap_3()
                .p_3()
                .w_full()
                .min_w_0()
                .max_w(rems(40.))
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .child(div().text_sm().font_semibold().child(format!("Change Minecraft {from} to {gv}")))
                .when(blocked, |v| v.child(self.no_builds_note(&kind, cx)))
                .child(checked)
                .when(ready && (c.update > 0 || c.none > 0 || c.unknown > 0), |v| v.child(options))
                .children(warning)
                .child(
                    self.tick("mc-snapshot", "Take a snapshot first", self.mc.snapshot, |m, on| m.snapshot = on, cx),
                )
                .child(Self::note("Saves the mods, configs and settings, not the worlds, so Undo can put them all back.", cx))
                .child(buttons)
                .when_some(self.mc.error.clone().filter(|_| !busy), |v, e| v.child(div().text_sm().text_color(theme.danger).child(e)))
                .into_any_element(),
        )
    }
}

impl Render for InstanceSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _t = crate::frame_log::span("inst_settings.render");
        if let Some(r) = self.pending.take() {
            cx.defer_in(window, move |this, window, cx| this.load(r, window, cx));
        }
        let Some(root) = self.root.clone() else {
            return div().into_any_element();
        };
        self.follow_saved(window, cx);
        let rem = window.rem_size();
        let view = cx.entity();
        let dirty = self.dirty(cx);

        let minecraft: AnyElement = {
            let items = self
                .versions
                .iter()
                .map(|v| (v.clone(), *v == self.game_version))
                .collect();
            let versions = self.versions.clone();
            let view = view.clone();
            let pick = Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                if let Some(v) = versions.get(ix).cloned() {
                    view.update(cx, |this, cx| this.pick_minecraft(v, cx));
                }
            });
            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .children(self.mc_result(&root, cx))
                .child(
                    div()
                        .w_full().max_w(rems(FIELD_W))
                        .child(widgets::field_picker("mc", self.game_version.clone(), items, rem, pick)),
                )
                .children(self.mc_panel(cx))
                .children(self.took_note(Took::Minecraft, &self.game_version, cx))
                .into_any_element()
        };

        let kind = self.loader.split('-').next().unwrap_or("").to_string();
        let loader: AnyElement = if kind.is_empty() {
            widgets::caption("Vanilla", cx).into_any_element()
        } else {
            let prefix = format!("{kind}-");
            let options: Vec<LoaderVersion> = self
                .loaders
                .get(&self.game_version)
                .into_iter()
                .flatten()
                .filter(|v| v.name.starts_with(&prefix))
                .cloned()
                .collect();
            let items = options
                .iter()
                .map(|v| {
                    let tag = if v.recommended {
                        "  (recommended)"
                    } else if v.latest {
                        "  (latest)"
                    } else {
                        ""
                    };
                    (
                        format!("{}{tag}", loader_label(&v.name)),
                        v.name == self.loader,
                    )
                })
                .collect();
            let names: Vec<String> = options.iter().map(|v| v.name.clone()).collect();
            let loader_note = options.is_empty().then(|| self.no_builds_note(&kind, cx));
            let view = view.clone();
            let pick = Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                if let Some(n) = names.get(ix).cloned() {
                    view.update(cx, |this, cx| {
                        this.loader = n;
                        this.want_loader_changes(cx);
                        cx.notify();
                    });
                }
            });
            v_flex()
                .gap_1p5()
                .child(match loader_note {
                    Some(note) => note,
                    None => h_flex()
                        .w_full().max_w(rems(FIELD_W))
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(widgets::field_picker(
                            "loader",
                            loader_label(&self.loader),
                            items,
                            rem,
                            pick,
                        )))
                        .child({
                            let form = cx.entity();
                            Button::new("loader-changelog")
                                .ghost()
                                .icon(IconName::ScrollText)
                                .tooltip("Loader versions and changelog")
                                .on_click(move |_, window, cx| open_loader_log(form.clone(), window, cx))
                        })
                        .into_any_element(),
                })
                .when(self.has_pack, |r| {
                    r.child(
                        widgets::caption(
                            "The modpack chose this; its next update sets it back.",
                            cx,
                        )
                        .text_xs(),
                    )
                })
                .when(!self.mc_pending(cx) && self.loader_pending(cx), |r| r.child(widgets::caption("Saving installs the new version.", cx).text_xs()))
                .children(self.cf_loader.clone().map(|other| {
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            widgets::caption(other, cx)
                            .text_xs()
                            .text_color(gpui_kit::component::ActiveTheme::theme(&**cx).warning),
                        )
                        .child(
                            Button::new("update-cf")
                                .xsmall()
                                .outline()
                                .label("Update CurseForge")
                                .loading(self.cf_writing)
                                .disabled(self.cf_writing || dirty)
                                .tooltip("Save this instance's loader, pack version and mod locks into CurseForge's own record of it")
                                .on_click(cx.listener(|this, _, w, cx| this.update_cf(w, cx))),
                        )
                }))
                .children(self.loader_changes_view(cx))
                .children(self.took_note(Took::Loader, &self.loader, cx))
                .into_any_element()
        };

        // Instances only follow Settings > Minecraft while its master switch is on.
        let mc_master = self.store.read(cx).settings().mc_options.enabled;
        let channel_items = CHANNELS
            .iter()
            .map(|(c, l)| (l.to_string(), *c == self.channel))
            .collect();
        let channel_label = CHANNELS
            .iter()
            .find(|(c, _)| *c == self.channel)
            .map_or("Release only", |(_, l)| l)
            .to_string();
        let pick_channel = {
            let view = view.clone();
            Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.channel = CHANNELS[ix].0;
                    cx.notify();
                });
            })
        };

        let group_sync = crate::java_sync::block(&self.store, &root, cx);
        let shares_args = crate::java_sync::shares_args(&self.store, &root, cx);
        self.java.update(cx, |j, cx| j.set_shared_args(shares_args, cx));
        let name_now = self.name.read(cx).value().trim().to_string();
        let name_note = self.took_note(Took::Name, &name_now, cx);
        // No Group sync section for an instance outside a group (as the
        // field it was before).
        let section = if self.section == Section::Group && group_sync.is_none() { Section::General } else { self.section };
        let top = settings_form(rem)
            .child(
                Field::new().label("Name").when(name_note.is_some(), |f| f.items_start()).child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .child(div().w_full().max_w(rems(FIELD_W)).child(Input::new(&self.name)))
                        .children(name_note),
                ),
            )
            .child(Field::new().label("Minecraft").items_start().child(minecraft))
            .child(Field::new().label("Loader").items_start().child(loader));
        let bottom = settings_form(rem)
            .child(
                Field::new().label("Window").items_start().child(
                    v_flex()
                        .gap_1p5()
                        .child(self.window_form.clone())
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    widgets::caption(
                                        if self.window_own {
                                            "This instance's own setting."
                                        } else {
                                            "Using the default from Settings."
                                        },
                                        cx,
                                    )
                                    .text_xs(),
                                )
                                .when(self.window_own, |r| {
                                    r.child(
                                        Button::new("window-use-default")
                                            .ghost()
                                            .xsmall()
                                            .label("Use default")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let d = this.store.read(cx).settings().default_window.unwrap_or_default();
                                                this.window_own = false;
                                                this.window_own_loaded = false;
                                                this.window_base = d;
                                                this.window_form.update(cx, |f, cx| f.set(d, window, cx));
                                                cx.notify();
                                            })),
                                    )
                                }),
                        ),
                ),
            )
            .child(
                Field::new()
                    .label("Updates")
                    .items_start()
                    .description("Least stable files offered as updates. A mod already on a beta still gets newer betas.")
                    .child(div().w_full().max_w(rems(FIELD_W)).child(widgets::field_picker(
                        "channel",
                        channel_label,
                        channel_items,
                        rem,
                        pick_channel,
                    ))),
            )
            .child(
                Field::new()
                    .label("Minecraft settings")
                    .items_start()
                    .description(if mc_master {
                        "Your sound, mouse, view and keys from Settings > Minecraft, set before the game starts. Off leaves this instance's options as they are."
                    } else {
                        "Off for every instance until you turn on \"Use my Minecraft settings\" in Settings > Minecraft."
                    })
                    .child(
                        Switch::new("use-my-options")
                            .checked(self.use_my_options && mc_master)
                            .disabled(!mc_master)
                            .label("Use my Minecraft settings")
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.use_my_options = *on;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                Field::new().label("Folder").child(
                    h_flex()
                        .gap_2()
                        .child(widgets::caption(root.display().to_string(), cx))
                        .child(
                            Button::new("settings-folder")
                                .ghost()
                                .xsmall()
                                .icon(IconName::FolderOpen)
                                .tooltip("Open")
                                .on_click(move |_, _, _| open_path(&root)),
                        ),
                ),
            );
        // The Save bar stays in view under the scrolling form.
        let theme = cx.theme();
        // Its buttons line up with the centred form above.
        let save_bar = h_flex()
            .flex_none()
            .justify_center()
            .px_6()
            .py_2p5()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                h_flex()
                    .w_full()
                    .max_w(rems(FORM_W))
                    .gap_3()
                    .child(
                        Button::new("save-settings")
                            .primary()
                            .label("Save")
                            .disabled(!dirty)
                            .on_click(cx.listener(|this, _, w, cx| this.save(w, cx))),
                    )
                    .child(if let Some(late) = self.late_view(cx) {
                        // Changed from outside while edited: the choice comes first.
                        late
                    } else if let Some(line) = dirty.then(|| self.share_line(cx)).flatten() {
                        // What else Save does in a group copy: wraps to a second line
                        // when narrow, never cut off.
                        div().flex_1().min_w_0().text_sm().text_color(cx.theme().muted_foreground).font_medium().child(line).into_any_element()
                    } else if dirty {
                        widgets::caption("Unsaved changes", cx).font_medium().into_any_element()
                    } else {
                        widgets::caption("All saved", cx).into_any_element()
                    }),
            );
        // The sections as the app's other in-page tabs (Logs & performance):
        // the same tabs, with the same room above and below.
        let mut order = vec![(Section::General, "General"), (Section::Java, "Java")];
        if group_sync.is_some() {
            order.push((Section::Group, "Group sync"));
        }
        // Something to see on a section that isn't shown: what landed there,
        // or a Java choice still waiting (its buttons are under the fields).
        let waiting = self.java.read(cx).has_late();
        let news = [self.news[0], self.news[1] || waiting, false];
        let tabs = h_flex().gap_1().children(order.into_iter().map(|(s, label)| {
            // The dot sits in the tab's own padding, so the tabs don't move.
            let dot = (news[s as usize] && s != section).then(|| widgets::status_dot(cx.theme().primary).absolute().top_1().right_0());
            widgets::underline_tab(ElementId::Name(format!("inst-settings-sections:{label}").into()), s == section, cx)
                .relative()
                .child(label)
                .children(dot)
                .on_click(cx.listener(move |this, _, _, cx| this.show_section(s, cx)))
        }));
        let parts: Vec<AnyElement> = match section {
            Section::General => vec![top.into_any_element(), bottom.into_any_element()],
            Section::Java => vec![self.java.clone().into_any_element()],
            Section::Group => vec![
                settings_form(rem)
                    // As wide as the other sections' fields.
                    .when_some(group_sync, |f, block| f.child(Field::new().label("Group sync").items_start().child(div().w_full().min_w_0().max_w(rems(FIELD_W)).child(block))))
                    .into_any_element(),
            ],
        };
        v_flex()
            .size_full()
            .child(h_flex().flex_none().justify_center().px_6().pt_3().child(div().w_full().max_w(rems(FORM_W)).child(tabs)))
            .child(
                // Centred in a column like the Settings page, rather than
                // left-aligned with the room to its right empty.
                div().relative().flex_1().min_h_0().child(
                v_flex()
                    .id("instance-settings")
                    .size_full()
                    .px_6()
                    .pt_3()
                    .pb_6()
                    .items_center()
                    .gap_3()
                    .children(parts.into_iter().map(|part| div().w_full().max_w(rems(FORM_W)).child(part)))
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll(),
                )
                .vertical_scrollbar(&self.scroll),
            )
            .child(save_bar)
            .into_any_element()
    }
}

/// A loader's builds and what each changed, as a dialog like the pack and
/// mod changelogs. "Use this version" picks it in the Loader dropdown
/// (Save applies it).
struct LoaderLog {
    store: Entity<Store>,
    root: PathBuf,
    kind: String,
    installed: String,
    /// Builds offered for this Minecraft version, newest first.
    offered: Vec<String>,
    log: Option<Result<Vec<hopper::loader_changes::Change>, String>>,
    /// Told the build picked, after it's saved (the settings form follows).
    on_used: Option<Rc<dyn Fn(&str, &mut App)>>,
}

impl Render for LoaderLog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = gpui_kit::component::ActiveTheme::theme(&**cx).clone();
        // Window-tall less the dialog's top offset, title and padding.
        let total_h = (window.viewport_size().height - window.rem_size() * 9.).max(window.rem_size() * 12.);
        let loaded = matches!(self.log, Some(Ok(_)));
        let name = loader_label(&format!("{}-0", self.kind))
            .rsplit_once(' ')
            .map_or(self.kind.clone(), |(n, _)| n.to_string());
        let body: AnyElement = match &self.log {
            None => h_flex()
                .gap_2()
                .child(gpui_kit::component::spinner::Spinner::new().small())
                .child(widgets::caption("Reading the changelog", cx))
                .into_any_element(),
            Some(Err(e)) => div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element(),
            Some(Ok(log)) => {
                let installed_ver = self.installed.split_once('-').map_or("", |(_, v)| v).to_string();
                let newer = |v: &str| {
                    hopper::scan::compare_versions(v, &installed_ver) == std::cmp::Ordering::Greater
                };
                let behind = log.iter().filter(|c| newer(&c.version)).count();
                let cards: Vec<AnyElement> = log
                    .iter()
                    .take(80)
                    .enumerate()
                    .map(|(i, c)| {
                        let installed = c.version == installed_ver;
                        let target = i == 0 && !installed;
                        let full = format!("{}-{}", self.kind, c.version);
                        let usable = self.offered.contains(&full);
                        let (store, root, on_used) = (self.store.clone(), self.root.clone(), self.on_used.clone());
                        v_flex()
                            .gap_1p5()
                            .p_3()
                            .rounded(theme.radius_lg)
                            .border_1()
                            .border_color(if target { theme.primary } else { theme.border })
                            .when(installed, |c| c.bg(theme.list_active))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().font_semibold().child(format!("{name} {}", c.version)))
                                    .when(installed, |r| {
                                        r.child(widgets::chip(cx.theme().success).xsmall().child("Installed"))
                                    })
                                    .child(div().flex_1())
                                    .when(!installed && usable, |r| {
                                        let b = Button::new(SharedString::from(format!("use:{}", c.version)))
                                            .small()
                                            .label("Use this version");
                                        let b = if target { b.primary() } else { b.outline() };
                                        r.child(b.on_click(move |_, window, cx| {
                                            window.close_dialog(cx);
                                            if switch_loader(&store, &root, full.clone(), window, cx)
                                                && let Some(f) = &on_used
                                            {
                                                f(&full, cx);
                                            }
                                        }))
                                    }),
                            )
                            .child(div().text_sm().child(if c.text.is_empty() {
                                "No notes for this build.".to_string()
                            } else {
                                c.text.clone()
                            }))
                            .into_any_element()
                    })
                    .collect();
                v_flex()
                    .gap_3()
                    .child(widgets::caption(
                        match behind {
                            0 => "Up to date".to_string(),
                            1 => "1 build newer than yours".to_string(),
                            n => format!("{n} builds newer than yours, newest first"),
                        },
                        cx,
                    ))
                    .children(cards)
                    .into_any_element()
            }
        };
        v_flex()
            .when(loaded, |c| c.h(total_h))
            .gap_3()
            .child(widgets::caption(format!("Installed: {}", loader_label(&self.installed)), cx).text_xs())
            // Until loaded the column has no height; a flex_1 body would
            // shrink to nothing and hide the spinner or error.
            .child(
                div()
                    .id("loader-log")
                    .when(loaded, |d| d.flex_1().min_h_0())
                    .overflow_y_scrollbar()
                    .child(body),
            )
    }
}

/// Moves an instance to `loader` ("neoforge-21.1.265"): saves it and
/// installs it, as saving a new loader in Settings does. Shared by the
/// loader's versions window and the problem card's "Update NeoForge".
pub(crate) fn switch_loader(store: &Entity<Store>, root: &std::path::Path, loader: String, window: &mut Window, cx: &mut App) -> bool {
    let Some(mut inst) = store.read(cx).instance(root).cloned() else { return false };
    if inst.loader == loader {
        return false;
    }
    inst.loader = loader;
    match inst.save() {
        Ok(()) => {
            let s = store.read(cx);
            let r = inst.root.clone();
            s.spawn(move || Msg::InstanceChanged(r));
            let label = loader_label(&inst.loader);
            s.install_loader(inst);
            window.push_notification(Notification::success(format!("Installing {label}.")), cx);
            true
        }
        Err(e) => {
            window.push_notification(Notification::error(format!("{e:#}")), cx);
            false
        }
    }
}

/// Opens an instance's loader builds and changelog over whatever is shown;
/// "Use this version" installs that build right away. `on_used` hears
/// which one (the settings form, to follow).
pub(crate) fn open_loader_versions(
    store: Entity<Store>,
    root: PathBuf,
    on_used: Option<Rc<dyn Fn(&str, &mut App)>>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(inst) = store.read(cx).instance(&root).cloned() else { return };
    let kind = inst.loader.split('-').next().unwrap_or("").to_string();
    if kind.is_empty() {
        return;
    }
    let (installed, mc) = (inst.loader.clone(), inst.game_version.clone());
    let view = cx.new(|_| LoaderLog { store, root, kind: kind.clone(), installed: installed.clone(), offered: Vec::new(), log: None, on_used });
    let v2 = view.clone();
    cx.spawn(async move |cx| {
        let prefix = format!("{kind}-");
        let (offered, log) = cx
            .background_spawn(async move {
                let offered: Vec<String> = cf::loader_versions(&mc)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|v| v.name.starts_with(&prefix))
                    .map(|v| v.name)
                    .collect();
                let newest = offered
                    .first()
                    .and_then(|n| n.split_once('-'))
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_else(|| installed.split_once('-').map_or(String::new(), |(_, v)| v.to_string()));
                let log = hopper::loader_changes::history(&kind, &mc, &newest).map_err(|e| format!("{e:#}"));
                (offered, log)
            })
            .await;
        v2.update(cx, |v, cx| {
            v.offered = offered;
            v.log = Some(log);
            cx.notify();
        });
    })
    .detach();
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title("Loader versions and changelog")
            .w(rems(42.).to_pixels(window.rem_size()))
            .margin_top(rems(3.5).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

/// The versions window from the settings form: the form follows the
/// build picked.
fn open_loader_log(form: Entity<InstanceSettings>, window: &mut Window, cx: &mut App) {
    let f = form.read(cx);
    let Some(root) = f.root.clone() else { return };
    let store = f.store.clone();
    let on_used: Rc<dyn Fn(&str, &mut App)> = Rc::new(move |loader: &str, cx: &mut App| {
        let loader = loader.to_string();
        form.update(cx, |f, cx| {
            f.loader = loader;
            // Its changes are now the installed version's.
            f.loader_changes = None;
            cx.notify();
        });
    });
    open_loader_versions(store, root, Some(on_used), window, cx);
}

#[cfg(test)]
mod tests {
    // Named imports: `super::*` would bring in gpui_kit's own `test` macro.
    use super::{Other, Seen};
    use hopper::form_follow::Step;
    use hopper::instances::WindowSetting;

    fn seen() -> Seen {
        Seen {
            name: "ATM".into(),
            minecraft: ("1.21.1".into(), "neoforge-21.1.100".into()),
            window: None,
            channel: 1,
            options: false,
            pack: String::new(),
        }
    }

    /// Gives `o` the `n`th value that isn't the base's (n = 1, 2).
    fn set(o: Other, s: &mut Seen, n: u32) {
        match o {
            Other::Name => s.name = format!("ATM {n}"),
            Other::Minecraft => s.minecraft = (format!("1.21.{}", n + 1), format!("neoforge-21.1.{}", 100 + n)),
            Other::Window => s.window = Some(WindowSetting { width: 1280 + n, ..Default::default() }),
            Other::Channel => s.channel = 1 + n,
            Other::Options => s.options = n == 1,
        }
    }

    fn with(o: Other, n: u32) -> Seen {
        let mut s = seen();
        if n > 0 {
            set(o, &mut s, n);
        }
        s
    }

    /// Each setting follows the three-way rule: what the player left alone
    /// takes the new value, what they edited stays, the same needs nothing.
    #[test]
    fn each_setting_takes_what_was_left_alone_and_keeps_what_was_edited() {
        for o in Other::ALL {
            let (base, theirs, mine) = (with(o, 0), with(o, 1), with(o, 2));
            assert_eq!(o.step(&base, &theirs, &base), Step::Take, "{} left alone", o.what());
            assert_eq!(o.step(&base, &base, &mine), Step::Same, "{} nothing came in", o.what());
            assert_eq!(o.step(&base, &theirs, &theirs), Step::Same, "{} already the same", o.what());
            // A save moved the baseline to the player's value: a later change is taken, not a clash.
            assert_eq!(o.step(&mine, &theirs, &mine), Step::Take, "{} after a save", o.what());
            // The switch has only two values, so an edit can't differ from both.
            if o != Other::Options {
                assert_eq!(o.step(&base, &theirs, &mine), Step::Clash, "{} edited", o.what());
            }
        }
    }

    /// The other settings never sway one: a Minecraft change doesn't
    /// count as a name edit.
    #[test]
    fn a_change_to_one_setting_leaves_the_others_alone() {
        let (base, mut saved) = (seen(), seen());
        saved.minecraft = ("1.21.4".into(), "neoforge-21.4.1".into());
        let form = seen();
        for o in Other::ALL {
            let want = if o == Other::Minecraft { Step::Take } else { Step::Same };
            assert_eq!(o.step(&base, &saved, &form), want, "{}", o.what());
        }
    }

    /// The version and the loader build are one pick: a new loader build
    /// alone is a change of it, and an edit of either counts as an edit.
    #[test]
    fn the_version_and_loader_are_judged_together() {
        let base = seen();
        let mut build = seen();
        build.minecraft.1 = "neoforge-21.1.200".into();
        assert_eq!(Other::Minecraft.step(&base, &build, &base), Step::Take);
        let mut mine = seen();
        mine.minecraft.0 = "1.20.1".into();
        assert_eq!(Other::Minecraft.step(&base, &build, &mine), Step::Clash);
        // A window of their own versus the default is a change too.
        let mut own = seen();
        own.window = Some(WindowSetting::default());
        assert_eq!(Other::Window.step(&base, &own, &base), Step::Take);
    }
}
