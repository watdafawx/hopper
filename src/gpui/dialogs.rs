//! Instance dialogs: New instance, Export, Delete, and importing a pack file.

use crate::java_form::settings_form;
use crate::store::{Msg, Store};
use crate::widgets::{self, Clickable as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::form::Field;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf::{self, LoaderVersion};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

/// (loader id prefix, label); "" is plain Minecraft, with no mods.
const KINDS: [(&str, &str); 5] = [
    ("", "None"),
    ("neoforge", "NeoForge"),
    ("forge", "Forge"),
    ("fabric", "Fabric"),
    ("quilt", "Quilt"),
];
/// A new server can also be a plugin server (same order as Hopper Server's
/// New server: Vanilla, plugins, mods).
const SERVER_KINDS: [(&str, &str); 7] = [
    ("", "Vanilla"),
    ("paper", "Paper"),
    ("purpur", "Purpur"),
    ("neoforge", "NeoForge"),
    ("forge", "Forge"),
    ("fabric", "Fabric"),
    ("quilt", "Quilt"),
];
const PLUGIN_KINDS: [&str; 2] = ["paper", "purpur"];

pub(crate) fn footer(action: &'static str, ready: bool) -> DialogFooter {
    DialogFooter::new()
        .child(DialogClose::new().child(Button::new("dialog-cancel").outline().label("Cancel")))
        .child(
            DialogAction::new().child(
                Button::new("dialog-ok")
                    .primary()
                    .label(action)
                    .disabled(!ready),
            ),
        )
}

// ---- New instance --------------------------------------------------------

pub struct CreateForm {
    name: Entity<InputState>,
    versions: Vec<String>,
    game_version: String,
    /// A KINDS id ("" vanilla, "neoforge"…).
    kind: &'static str,
    loaders: HashMap<String, Vec<LoaderVersion>>,
    /// Minecraft versions whose loader list has arrived.
    loaded: std::collections::HashSet<String>,
    loader: String,
    /// Making a server: Paper and Purpur too, and Forge's own recommended
    /// version.
    server: bool,
    /// Runs with the new instance's folder once it exists (the Library's
    /// "Make my own" goes on to Browse from here).
    on_created: Option<Rc<dyn Fn(PathBuf, &mut Window, &mut App)>>,
    /// Hopper's pick (see `hopper::autopick`), once it has been worked out.
    pick: Option<hopper::autopick::AutoPick>,
    /// Still Hopper's pick that decides: the player hasn't chosen a version
    /// or mod system by hand. Shown as one sentence with a Change link.
    auto: bool,
    /// Change was pressed: today's pickers are shown.
    changing: bool,
    /// More was pressed: the exact loader version is shown.
    more: bool,
}

impl CreateForm {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::named("New instance", window, cx)
    }

    /// The form for a new server: plugin servers (Paper, Purpur) too.
    pub(crate) fn for_server(default_name: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut f = Self::named(default_name, window, cx);
        f.server = true;
        f
    }

    fn kinds(&self) -> &'static [(&'static str, &'static str)] {
        if self.server { &SERVER_KINDS } else { &KINDS }
    }

    fn kind_label(&self) -> &'static str {
        self.kinds().iter().find(|(k, _)| *k == self.kind).map_or("", |(_, l)| *l)
    }

    /// The form with `default_name` in its name field (the server dialog
    /// uses it too).
    pub(crate) fn named(default_name: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let default_name = default_name.to_string();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(default_name));
        cx.spawn(async move |this, cx| {
            let v = cx.background_spawn(async { cf::minecraft_versions() }).await;
            this.update(cx, |this, cx| {
                this.versions = v.unwrap_or_default();
                // Hopper's pick sets the version while the player hasn't.
                if this.game_version.is_empty() && !this.auto {
                    this.game_version = this.versions.first().cloned().unwrap_or_default();
                }
                this.want_loaders(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        // Off the UI thread: a cached pick is instant, a fetch is capped.
        cx.spawn(async move |this, cx| {
            let p = cx.background_spawn(async { hopper::autopick::auto_pick() }).await;
            this.update(cx, |this, cx| {
                this.pick = Some(p);
                this.apply_pick(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            name,
            versions: Vec::new(),
            game_version: String::new(),
            kind: "neoforge",
            loaders: HashMap::new(),
            loaded: Default::default(),
            loader: String::new(),
            server: false,
            on_created: None,
            pick: None,
            auto: true,
            changing: false,
            more: false,
        }
    }

    /// Start from Hopper's pick, unless the player has chosen by hand.
    fn apply_pick(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.pick.as_ref().filter(|_| self.auto) else { return };
        let Some(kind) = self.kinds().iter().map(|(k, _)| *k).find(|k| *k == p.loader) else { return };
        self.game_version = p.mc.clone();
        self.kind = kind;
        self.loader.clear();
        self.want_loaders(cx);
    }

    fn want_loaders(&mut self, cx: &mut Context<Self>) {
        let gv = self.game_version.clone();
        if gv.is_empty() || self.loaders.contains_key(&gv) {
            self.pick_loader();
            return;
        }
        self.loaders.insert(gv.clone(), Vec::new());
        let server = self.server;
        cx.spawn(async move |this, cx| {
            let key = gv.clone();
            let r = cx
                .background_spawn(async move {
                    let list = cf::loader_versions(&gv);
                    if server { server_loader_versions(&gv, list.unwrap_or_default()) } else { list }
                })
                .await;
            this.update(cx, |this, cx| {
                this.loaded.insert(key.clone());
                this.loaders.insert(key, r.unwrap_or_default());
                this.pick_loader();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The loader list for the picked Minecraft has arrived.
    fn loaded(&self) -> bool {
        self.loaded.contains(&self.game_version)
    }

    fn options(&self) -> Vec<LoaderVersion> {
        let prefix = format!("{}-", self.kind);
        self.loaders
            .get(&self.game_version)
            .into_iter()
            .flatten()
            .filter(|v| v.name.starts_with(&prefix))
            .cloned()
            .collect()
    }

    /// The recommended build, unless one that fits is already picked.
    fn pick_loader(&mut self) {
        let options = self.options();
        if options.iter().any(|v| v.name == self.loader) {
            return;
        }
        self.loader = options
            .iter()
            .find(|v| v.recommended)
            .or(options.first())
            .map(|v| v.name.clone())
            .unwrap_or_default();
    }

    /// (name, Minecraft version, loader id like "neoforge-21.1.256" or ""
    /// for vanilla) once the form is complete.
    pub(crate) fn choice(&self, cx: &App) -> Option<(String, String, String)> {
        if !self.ready(cx) {
            return None;
        }
        let loader = if self.kind.is_empty() { String::new() } else { self.loader.clone() };
        Some((
            self.name.read(cx).value().trim().to_string(),
            self.game_version.clone(),
            loader,
        ))
    }

    /// The picked Minecraft version, even before the form is complete.
    pub(crate) fn game_version(&self) -> &str {
        &self.game_version
    }

    pub(crate) fn ready(&self, cx: &App) -> bool {
        !self.name.read(cx).value().trim().is_empty()
            && !self.game_version.is_empty()
            && (self.kind.is_empty() || !self.loader.is_empty())
    }

    fn create(form: &Entity<Self>, store: &Entity<Store>, window: &mut Window, cx: &mut App) -> bool {
        let this = form.read(cx);
        if !this.ready(cx) {
            return false;
        }
        let loader = if this.kind.is_empty() {
            String::new()
        } else {
            this.loader.clone()
        };
        let game_version = this.game_version.clone();
        let name = this.name.read(cx).value().trim().to_string();
        let root = PathBuf::from(&store.read(cx).settings().instances_root);
        let then = this.on_created.clone();
        match hopper::modpack::create(&root, &name, &game_version, &loader) {
            Ok(inst) => {
                if let Some(then) = then {
                    // Read it in now, so what runs next finds it in the store.
                    store.update(cx, |s, cx| s.reload_instance(&inst.root, cx));
                    then(inst.root, window, cx);
                } else {
                    store.read(cx).spawn(move || Msg::InstanceChanged(inst.root));
                }
                true
            }
            Err(e) => {
                window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
                false
            }
        }
    }
}

impl Render for CreateForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rem = window.rem_size();
        let view = cx.entity();
        let versions = self.versions.clone();
        let pick_version = {
            let view = view.clone();
            Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                if let Some(v) = versions.get(ix).cloned() {
                    view.update(cx, |this, cx| {
                        this.game_version = v;
                        this.auto = false;
                        this.want_loaders(cx);
                        cx.notify();
                    });
                }
            })
        };
        let options = self.options();
        let names: Vec<String> = options.iter().map(|v| v.name.clone()).collect();
        let pick_loader = {
            let view = view.clone();
            Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                if let Some(n) = names.get(ix).cloned() {
                    view.update(cx, |this, cx| {
                        this.loader = n;
                        this.auto = false;
                        cx.notify();
                    });
                }
            })
        };
        let kinds = self.kinds();
        let kind_ix = kinds.iter().position(|(k, _)| *k == self.kind).unwrap_or(0);
        let plugins = PLUGIN_KINDS.contains(&self.kind);
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        // Hopper's pick decides until the player chooses: then one sentence.
        let simple = self.auto && !self.changing;
        // The exact loader version stays out of the way unless there is
        // none to pick (then the row says so).
        let show_ver = self.more || (self.loaded() && !self.kind.is_empty() && options.is_empty());
        let few = self
            .pick
            .as_ref()
            .is_some_and(|p| p.checked && p.loader == self.kind && p.few.contains(&self.game_version));
        let hopper_mc = self.pick.as_ref().map(|p| p.mc.clone());
        let mc_field = Field::new().label("Minecraft").child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1p5()
                .child(h_flex().child(widgets::field_picker(
                    "new-mc",
                    if self.game_version.is_empty() {
                        "Loading versions".into()
                    } else {
                        self.game_version.clone()
                    },
                    self.versions
                        .iter()
                        .map(|v| {
                            let tag = if hopper_mc.as_deref() == Some(v.as_str()) { " · Hopper's pick" } else { "" };
                            (format!("{v}{tag}"), *v == self.game_version)
                        })
                        .collect(),
                    rem,
                    pick_version,
                )))
                .when(few, |c| {
                    c.child(div().w_full().min_w_0().text_sm().text_color(warning).child(format!(
                        "If you pick Minecraft {}, fewer mods work with it so far.",
                        self.game_version
                    )))
                }),
        );
        let kind_field = Field::new().label(if self.server { "Type" } else { "Mod system" }).child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1p5()
                .child(h_flex().child(
                    widgets::Segmented::new("new-kind")
                        .selected_index(kind_ix)
                        .children(kinds.iter().map(|(_, l)| widgets::SegItem::new().label(*l)))
                        .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                            this.kind = kinds[*ix].0;
                            this.auto = false;
                            this.loader.clear();
                            this.pick_loader();
                            cx.notify();
                        })),
                ))
                .when(!self.server, |c| {
                    c.child(div().w_full().min_w_0().text_sm().text_color(muted).child(
                        "None means plain Minecraft, with no mods. Most mods are made for one mod system, so pick the one your mods use.",
                    ))
                }),
        );
        let step_label = if self.server { "Game and mods" } else { "Minecraft and mods" };
        let pick_head = (!simple && self.pick.is_some()).then(|| {
            Field::new().label(step_label).child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(div().font_semibold().child("Choose yourself"))
                    .child(
                        text_link("use-pick", "Use Hopper's pick", cx).on_click(cx.listener(|this, _, _, cx| {
                            this.auto = true;
                            this.changing = false;
                            this.apply_pick(cx);
                            cx.notify();
                        })),
                    ),
            )
        });
        let more_link = (!simple && !show_ver).then(|| {
            Field::new().child(h_flex().child(text_link("new-more", "More (exact version)", cx).on_click(
                cx.listener(|this, _, _, cx| {
                    this.more = true;
                    cx.notify();
                }),
            )))
        });
        let pick_card = simple.then(|| self.pick_card(step_label, cx));
        settings_form(rem)
            .child(Field::new().label("Name").child(Input::new(&self.name)))
            .children(pick_card)
            .children(pick_head)
            .when(!simple, |f| f.child(mc_field).child(kind_field))
            .when(!simple && show_ver && !self.kind.is_empty(), |f| {
                f.child(
                    Field::new()
                        .label(if plugins {
                            format!("{} build", self.kind_label())
                        } else {
                            format!("{} version", self.kind_label())
                        })
                        .child(widgets::field_picker(
                        "new-loader",
                        match (self.loader.is_empty(), self.loaded()) {
                            (false, _) => self.loader.clone(),
                            (true, false) => "Loading builds".into(),
                            (true, true) => format!(
                                "No {} builds for {}",
                                self.kind_label(),
                                self.game_version
                            ),
                        },
                        options
                            .iter()
                            .map(|v| {
                                let tag = if v.recommended {
                                    "  ★ recommended"
                                } else if v.latest {
                                    "  latest"
                                } else {
                                    ""
                                };
                                (format!("{}{tag}", v.name), v.name == self.loader)
                            })
                            .collect(),
                        rem,
                        pick_loader,
                    )),
                )
            })
            // Plain Minecraft keeps its row once More is open, so switching
            // type doesn't move the fields below (and the buttons) under the pointer.
            .when(!simple && show_ver && self.kind.is_empty(), |f| {
                f.child(
                    Field::new()
                        .label("Version")
                        .child(div().h_8().flex().items_center().text_sm().text_color(muted).child("None: plain Minecraft.")),
                )
            })
            .children(more_link)
            .when(plugins && !simple, |f| {
                f.child(Field::new().child(div().text_sm().text_color(muted).child(format!(
                    "Plugins (.jar files from Hangar, Modrinth or SpigotMC) go in the plugins folder. {} doesn't run Forge or Fabric mods.",
                    self.kind_label()
                ))))
            })
    }
}

impl CreateForm {
    /// Hopper's pick as one sentence, why, and a Change link; two grey
    /// lines while it is still being worked out.
    fn pick_card(&self, label: &'static str, cx: &mut Context<Self>) -> Field {
        let theme = cx.theme();
        let (border, bg, skeleton, muted, radius, warning) =
            (theme.border, theme.background, theme.skeleton, theme.muted_foreground, theme.radius_lg, crate::theme::ink(theme.warning));
        let card = v_flex().w_full().min_w_0().overflow_hidden().gap_1().px_4().py_3().rounded(radius).border_1().border_color(border).bg(bg);
        let card = match &self.pick {
            Some(p) => {
                let why = if self.server {
                    format!("{} Players need the same mods on their side.", p.why())
                } else {
                    p.why()
                };
                card.child(div().text_base().font_semibold().child(p.line()))
                    .child(div().w_full().min_w_0().text_sm().text_color(muted).child(why))
                    // Offline the mod system's versions never arrive, and Create stays
                    // off with nothing saying why.
                    .when(!self.kind.is_empty() && self.loaded() && self.options().is_empty(), |c| {
                        c.child(div().w_full().min_w_0().text_sm().text_color(warning).child("Couldn't get the mod system's versions. Check your internet connection, then open this again."))
                    })
                    .child(h_flex().child(text_link("new-change", "Change", cx).on_click(cx.listener(|this, _, _, cx| {
                        this.changing = true;
                        cx.notify();
                    }))))
            }
            None => card
                .gap_2()
                .child(div().h(rems(0.75)).w(relative(0.7)).rounded_full().bg(skeleton))
                .child(div().h(rems(0.75)).w(relative(0.45)).rounded_full().bg(skeleton)),
        };
        Field::new().label(label).child(div().w_full().min_w_0().child(card))
    }
}

/// A quiet text link in the primary colour (a keyboard focus ring too).
fn text_link(id: &'static str, label: &'static str, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .text_sm()
        .text_color(crate::theme::ink(cx.theme().primary))
        .clickable(cx)
        .hover(|s| s.underline())
        .child(label)
}

/// A new server's version lists: the mod loaders' (Forge's own recommended
/// version marked) plus Paper's and Purpur's builds, newest first.
fn server_loader_versions(mc: &str, mut list: Vec<LoaderVersion>) -> anyhow::Result<Vec<LoaderVersion>> {
    use hopper::hosting::create;
    let (paper, purpur, forge) = std::thread::scope(|s| {
        let p = s.spawn(|| create::paper_builds(mc).unwrap_or_default());
        let u = s.spawn(|| create::purpur_builds(mc).unwrap_or_default());
        let f = s.spawn(|| create::forge_promoted(mc));
        (
            p.join().unwrap_or_default(),
            u.join().unwrap_or_default(),
            f.join().ok().flatten(),
        )
    });
    if let Some(pick) = forge.map(|v| format!("forge-{v}"))
        && list.iter().any(|v| v.name == pick)
    {
        for v in list.iter_mut().filter(|v| v.name.starts_with("forge-")) {
            v.recommended = v.name == pick;
        }
    }
    for (kind, builds) in [("paper", paper), ("purpur", purpur)] {
        list.extend(builds.into_iter().enumerate().map(|(i, b)| LoaderVersion {
            name: format!("{kind}-{b}"),
            game_version: mc.to_string(),
            latest: i == 0,
            recommended: i == 0,
        }));
    }
    anyhow::ensure!(!list.is_empty(), "Couldn't list server types for Minecraft {mc}");
    Ok(list)
}

pub fn open_create(store: Entity<Store>, window: &mut Window, cx: &mut App) {
    open_create_then(store, None, window, cx)
}

/// `open_create`, running `then` with the new instance's folder once made.
pub fn open_create_then(
    store: Entity<Store>,
    then: Option<Rc<dyn Fn(PathBuf, &mut Window, &mut App)>>,
    window: &mut Window,
    cx: &mut App,
) {
    let form = cx.new(|cx| {
        let mut f = CreateForm::new(window, cx);
        f.on_created = then;
        f
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        let (store, f2) = (store.clone(), form.clone());
        let ready = form.read(cx).ready(cx);
        dialog
            .title("New instance")
            .w(rems(36.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(form.clone())
            .footer(footer("Create", ready))
            .on_ok(move |_, window, cx| CreateForm::create(&f2, &store, window, cx))
    });
}

// ---- Import --------------------------------------------------------------

/// Asks for a CurseForge zip or Modrinth .mrpack and installs it.
pub fn import_pack(store: Entity<Store>, window: &mut Window, cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Import modpack".into()),
    });
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        // Mods from GitHub and other links in it: ask before importing.
        let pins = hopper::modpack::source_pins(&path);
        handle
            .update(cx, |_, window, cx| {
                crate::incoming_sources::gate(store.clone(), pins, window, cx, move |skip, _, cx| {
                    let path = path.clone();
                    store.update(cx, |s, _| {
                        let root = PathBuf::from(&s.settings().instances_root);
                        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        s.spawn_job(format!("Importing {name}"), move |job| {
                            let inst = hopper::modpack::import_file(&root, &path, &skip, job)?;
                            job.detail(format!("Imported {} as a new instance", inst.name));
                            Ok(Msg::installed(inst.root, &[], None))
                        });
                    });
                })
            })
            .ok();
    })
    .detach();
}

// ---- Delete --------------------------------------------------------------

pub fn confirm_delete(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    let Some(inst) = store.read(cx).instance(&root).cloned() else {
        return;
    };
    // Another launcher's instance is deleted there, or it would break in it.
    if let Some(k) = hopper::launchers::Kind::from_key(&inst.source) {
        window.push_notification(
            gpui_kit::component::notification::Notification::info(format!(
                "{} is a {} instance. Delete it in {}.",
                inst.name,
                k.name(),
                k.name()
            )),
            cx,
        );
        return;
    }
    // Other tasks on an instance wait their turn, but a delete would pull
    // the folder out from under the one running.
    if store.read(cx).is_busy(&root) {
        window.push_notification(
            gpui_kit::component::notification::Notification::error(
                "Can't delete it now: a task is changing this instance. Wait for it to finish, or cancel it in Tasks.",
            ),
            cx,
        );
        return;
    }
    let title = format!("Delete {}?", inst.name);
    let what = format!("{}, worlds and all.", inst.root.display());
    crate::delete_ask::open(title, what, false, "Delete instance", window, cx, move |for_good, _, cx| {
        // Big folders take a while (counting, or deleting for good): off
        // the UI thread.
        let inst = inst.clone();
        // Its group and paired servers wait with it, to come back on restore.
        let kept = store.read(cx).settings().instance_settings(&inst.root);
        let kept = if for_good || kept.is_empty() { None } else { serde_json::to_value(&kept).ok() };
        // The open instance's watched folders would block the move.
        let disk = store.read(cx).unwatch(&inst.root);
        store.read(cx).spawn_instance_job(&inst.root.clone(), format!("Deleting {}", inst.name), move |job| {
            let done = hopper::instance_ops::delete_instance(&inst, for_good, kept);
            if done.is_err() {
                // Still there: watch it again, or changes made outside
                // Hopper go unseen until it's selected again.
                disk.reclaim(&inst.root);
            }
            match done? {
                hopper::instance_ops::DeleteOutcome::Deleted => job.detail("Deleted for good"),
                hopper::instance_ops::DeleteOutcome::RecentlyDeleted(_) => job.detail(format!(
                    "In Recently deleted for {} days (Settings › Library & folders)",
                    hopper::recently_deleted::KEEP_DAYS
                )),
            }
            Ok(Msg::Forget(inst.root.clone()))
        });
    });
}

// ---- Export --------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum ExportFormat {
    Modrinth,
    Curse,
}

impl ExportFormat {
    fn ext(self) -> &'static str {
        match self {
            ExportFormat::Modrinth => "mrpack",
            ExportFormat::Curse => "zip",
        }
    }
}

/// The Modrinth lookup behind the summary.
enum MrCheck {
    Idle,
    Checking,
    Ready(std::sync::Arc<hopper::modpack::MrPlan>),
    Failed(String),
}

/// Where the export itself is.
enum ExportRun {
    Idle,
    Running { detail: String, progress: Option<f32> },
    Done { out: PathBuf, report: Option<hopper::modpack::MrReport> },
    Failed(String),
}

pub struct ExportForm {
    root: PathBuf,
    store: Entity<Store>,
    version: Entity<InputState>,
    author: Entity<InputState>,
    out: Entity<InputState>,
    folders: Vec<(&'static str, bool)>,
    format: ExportFormat,
    check: MrCheck,
    run: ExportRun,
    show_left_out: bool,
    copied: bool,
    _check_task: Option<Task<()>>,
    _run_task: Option<Task<()>>,
}

/// "38 MB", "1.2 GB".
fn size_label(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.;
    if mb >= 1024. {
        format!("{:.1} GB", mb / 1024.)
    } else if mb >= 10. {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

impl ExportForm {
    fn new(
        inst: &hopper::instances::Instance,
        store: Entity<Store>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let version = inst
            .pack
            .as_ref()
            .map(|p| p.version.clone())
            .unwrap_or("1.0.0".into());
        // A CurseForge pack goes back out as one; anything else as .mrpack.
        let format = match &inst.pack {
            Some(p) if p.project_id != 0 && !hopper::modrinth::is_mr(p.project_id) => ExportFormat::Curse,
            _ => ExportFormat::Modrinth,
        };
        let downloads = directories::UserDirs::new()
            .and_then(|u| u.download_dir().map(|d| d.to_path_buf()))
            .unwrap_or_default();
        let out = downloads
            .join(format!(
                "{}-{version}.{}",
                hopper::instances::Instance::folder_name(&inst.name),
                format.ext()
            ))
            .to_string_lossy()
            .into_owned();
        let mut this = Self {
            root: inst.root.clone(),
            store,
            version: cx.new(|cx| InputState::new(window, cx).default_value(version)),
            author: cx.new(|cx| InputState::new(window, cx).placeholder("Your name")),
            out: cx.new(|cx| InputState::new(window, cx).default_value(out)),
            folders: hopper::modpack::EXPORT_FOLDERS
                .iter()
                .map(|f| (*f, inst.root.join(f).exists()))
                .collect(),
            format,
            check: MrCheck::Idle,
            run: ExportRun::Idle,
            show_left_out: false,
            copied: false,
            _check_task: None,
            _run_task: None,
        };
        if format == ExportFormat::Modrinth {
            this.start_check(cx);
        }
        this
    }

    fn folders(&self) -> Vec<&'static str> {
        self.folders.iter().filter(|(_, on)| *on).map(|(f, _)| *f).collect()
    }

    /// Looks every mod up on Modrinth, off the UI thread.
    fn start_check(&mut self, cx: &mut Context<Self>) {
        let Some(inst) = self.store.read(cx).instance(&self.root).cloned() else {
            return;
        };
        self.check = MrCheck::Checking;
        self._check_task = Some(cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    // A private job: the check isn't worth a line in Tasks.
                    let job = hopper::jobs::Jobs::default().start("mrpack check");
                    hopper::modpack::plan_mrpack(&inst, &job).map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                this.check = match r {
                    Ok(plan) => MrCheck::Ready(std::sync::Arc::new(plan)),
                    Err(e) => MrCheck::Failed(e),
                };
                cx.notify();
            })
            .ok();
        }));
    }

    fn set_format(&mut self, format: ExportFormat, window: &mut Window, cx: &mut Context<Self>) {
        if self.format == format {
            return;
        }
        self.format = format;
        // The file name follows the format.
        let out = self.out.read(cx).value().to_string();
        let p = PathBuf::from(&out);
        let known = p
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("zip") || x.eq_ignore_ascii_case("mrpack"));
        if known {
            let p = p.with_extension(format.ext()).to_string_lossy().into_owned();
            self.out.update(cx, |s, cx| s.set_value(p, window, cx));
        }
        if format == ExportFormat::Modrinth && matches!(self.check, MrCheck::Idle | MrCheck::Failed(_)) {
            self.start_check(cx);
        }
        cx.notify();
    }

    fn ready(&self, cx: &App) -> bool {
        let has_out = !self.out.read(cx).value().trim().is_empty();
        has_out && (self.format == ExportFormat::Curse || matches!(self.check, MrCheck::Ready(_)))
    }

    /// The dialog's OK: starts the export (kept open to show it), or closes
    /// once it's done.
    fn ok(form: &Entity<Self>, cx: &mut App) -> bool {
        if matches!(form.read(cx).run, ExportRun::Done { .. }) {
            return true;
        }
        form.update(cx, |this, cx| this.export(cx));
        false
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        if !self.ready(cx) || matches!(self.run, ExportRun::Running { .. }) {
            return;
        }
        let Some(inst) = self.store.read(cx).instance(&self.root).cloned() else {
            return;
        };
        let folders = self.folders();
        let version = self.version.read(cx).value().trim().to_string();
        let author = self.author.read(cx).value().trim().to_string();
        let out = PathBuf::from(self.out.read(cx).value().trim());
        let report = std::sync::Arc::new(std::sync::Mutex::new(None));
        let title = format!("Exporting {}", inst.name);
        let id = match (&self.check, self.format) {
            (MrCheck::Ready(plan), ExportFormat::Modrinth) => {
                let (plan, out, report) = (plan.clone(), out.clone(), report.clone());
                let summary = if author.is_empty() { String::new() } else { format!("By {author}") };
                self.store.read(cx).spawn_job_id(title, move |job| {
                    let r = hopper::modpack::write_mrpack(&inst, &plan, &version, &summary, &folders, &out, job)?;
                    job.detail(format!("Saved {}", out.display()));
                    *report.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                    Ok(Msg::Nothing)
                })
            }
            (_, ExportFormat::Curse) => {
                let out = out.clone();
                self.store.read(cx).spawn_job_id(title, move |job| {
                    hopper::modpack::export(&inst, &version, &author, &folders, &out)?;
                    job.detail(format!("Saved {}", out.display()));
                    Ok(Msg::Nothing)
                })
            }
            _ => return,
        };
        self.run = ExportRun::Running { detail: "Starting".into(), progress: None };
        self.copied = false;
        // Follows the job until it ends.
        self._run_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
                let ended = this.update(cx, |this, cx| {
                    let state = this.store.read(cx).job_state(id);
                    match state {
                        Some(s) if !s.done => {
                            this.run = ExportRun::Running { detail: s.detail, progress: s.progress };
                        }
                        Some(s) if s.error.is_some() => {
                            this.run = ExportRun::Failed(s.error.unwrap_or_default());
                        }
                        _ => {
                            let report = report.lock().unwrap_or_else(|e| e.into_inner()).take();
                            this.run = ExportRun::Done { out: out.clone(), report };
                        }
                    }
                    cx.notify();
                    !matches!(this.run, ExportRun::Running { .. })
                });
                if ended.unwrap_or(true) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn title(&self, cx: &App) -> String {
        let name = self.store.read(cx).instance(&self.root).map(|i| i.name.clone()).unwrap_or_default();
        match self.run {
            ExportRun::Done { .. } => format!("Exported {name}"),
            _ => format!("Export {name}"),
        }
    }

    fn footer(&self, cx: &App) -> DialogFooter {
        match &self.run {
            ExportRun::Done { .. } => DialogFooter::new().child(
                DialogAction::new().child(Button::new("dialog-ok").primary().label("Done")),
            ),
            ExportRun::Running { .. } => footer("Exporting…", false),
            ExportRun::Failed(_) => footer("Try again", self.ready(cx)),
            ExportRun::Idle => footer(
                match self.format {
                    ExportFormat::Modrinth => "Export .mrpack",
                    ExportFormat::Curse => "Export .zip",
                },
                self.ready(cx),
            ),
        }
    }

    /// Linked / embedded / left out, for the Modrinth format.
    fn summary(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let plan = match &self.check {
            MrCheck::Idle | MrCheck::Checking => {
                return h_flex()
                    .gap_2()
                    .child(gpui_kit::component::spinner::Spinner::new().small())
                    .child(widgets::caption("Checking every mod against Modrinth", cx))
                    .into_any_element();
            }
            MrCheck::Failed(e) => {
                return h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(format!("Couldn't reach Modrinth: {}", hopper::plain_error::plain(format!("{e}")))),
                    )
                    .child(
                        Button::new("export-recheck")
                            .outline()
                            .small()
                            .label("Try again")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_check(cx);
                                cx.notify();
                            })),
                    )
                    .into_any_element();
            }
            MrCheck::Ready(plan) => plan.clone(),
        };
        let folders = self.folders();
        let c = plan.counts(&folders);
        let left_out = plan.left_out(&folders);
        let line = |chip: gpui_kit::component::tag::Tag, n: usize, what: String| {
            h_flex()
                .gap_2()
                .child(div().w(rems(5.5)).flex_none().child(chip))
                .child(div().w(rems(3.5)).flex_none().font_semibold().child(n.to_string()))
                .child(div().flex_1().min_w_0().child(widgets::caption(what, cx)))
        };
        let embedded = if c.embedded_bytes > 0 {
            format!("added by you or allowed to redistribute: in overrides, +{}", size_label(c.embedded_bytes))
        } else {
            "added by you or allowed to redistribute: in overrides".into()
        };
        v_flex()
            .gap_1p5()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(widgets::caption("What goes in the pack (checked against Modrinth)", cx).pb_1())
            .child(line(
                widgets::chip(theme.success).child("Linked"),
                c.linked,
                "found on Modrinth by file hash, downloaded on import".into(),
            ))
            .child(line(widgets::chip(theme.primary).child("Embedded"), c.embedded, embedded))
            .child(
                line(
                    widgets::chip(theme.danger).child("Left out"),
                    c.left_out,
                    if c.left_out == 0 {
                        "nothing".into()
                    } else {
                        "not allowed to ship; listed in MISSING-MODS.txt".into()
                    },
                )
                .when(c.left_out > 0, |l| {
                    l.child(
                        Button::new("export-show-left")
                            .ghost()
                            .xsmall()
                            .label(if self.show_left_out { "Hide" } else { "Show" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_left_out = !this.show_left_out;
                                cx.notify();
                            })),
                    )
                }),
            )
            .when(self.show_left_out && !left_out.is_empty(), |d| {
                d.child(left_out_list(
                    "export-left",
                    left_out
                        .iter()
                        .map(|e| {
                            let why = match &e.fate {
                                hopper::modpack::MrFate::LeftOut(w) => w.clone(),
                                _ => String::new(),
                            };
                            (e.name.clone(), e.path.clone(), why, e.page.clone())
                        })
                        .collect(),
                    cx,
                ))
            })
            .into_any_element()
    }

    /// The export's progress, error or result.
    fn status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        Some(match &self.run {
            ExportRun::Idle => return None,
            ExportRun::Running { detail, progress } => v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(gpui_kit::component::spinner::Spinner::new().small())
                        .child(div().text_sm().min_w_0().truncate().child(detail.clone())),
                )
                .child(
                    gpui_kit::component::progress::Progress::new("export-bar")
                        .loading(progress.is_none())
                        .value(progress.unwrap_or(0.) * 100.),
                )
                .child(widgets::caption(
                    "You can close this: the export keeps going in Tasks.",
                    cx,
                ))
                .into_any_element(),
            ExportRun::Failed(e) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(format!("The export failed: {e}"))
                .into_any_element(),
            ExportRun::Done { out, report } => {
                let file = out
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let size = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
                let what = match report {
                    Some(r) => format!(
                        "{} linked, {} embedded, {} left out. Opens in Modrinth App, Prism and Hopper.",
                        r.counts.linked, r.counts.embedded, r.counts.left_out
                    ),
                    None => "Opens in the CurseForge app, Prism and Hopper.".into(),
                };
                let (o1, o2) = (out.clone(), out.display().to_string());
                let (store, root) = (self.store.clone(), self.root.clone());
                v_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(Icon::new(IconName::CircleCheck).small().text_color(theme.success))
                                    .child(div().font_semibold().min_w_0().truncate().child(file))
                                    .child(widgets::caption(size_label(size), cx)),
                            )
                            .child(note(what, cx)),
                    )
                    .when_some(report.as_ref().filter(|r| !r.left_out.is_empty()), |d, r| {
                        d.child(note(
                            "Left out (the pack includes MISSING-MODS.txt saying where to get them):",
                            cx,
                        ))
                        .child(left_out_list(
                            "export-done-left",
                            r.left_out
                                .iter()
                                .map(|(n, why, page)| (n.clone(), String::new(), why.clone(), page.clone()))
                                .collect(),
                            cx,
                        ))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("export-reveal")
                                    .outline()
                                    .small()
                                    .icon(IconName::FolderOpen)
                                    .label("Show in folder")
                                    .on_click(move |_, _, _| {
                                        crate::store::reveal_path(&o1);
                                    }),
                            )
                            .child(
                                Button::new("export-copy")
                                    .outline()
                                    .small()
                                    .icon(IconName::Copy)
                                    .label(if self.copied { "Copied" } else { "Copy file path" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(o2.clone()));
                                        this.copied = true;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("export-share")
                                    .outline()
                                    .small()
                                    .icon(IconName::Share2)
                                    .label("Share code…")
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        open_share(store.clone(), root.clone(), window, cx);
                                    }),
                            ),
                    )
                    .child(note(
                        "Friends who run Hopper can use a share code instead: no file to send.",
                        cx,
                    ))
                    .into_any_element()
            }
        })
    }
}

/// Left-out files: name, path, why, and a link to the page when known.
fn left_out_list(id: &'static str, items: Vec<(String, String, String, String)>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .id(id)
        .max_h(rems(12.))
        .overflow_y_scroll()
        .rounded(theme.radius)
        .bg(theme.muted)
        .children(items.into_iter().enumerate().map(|(i, (name, path, why, page))| {
            h_flex()
                .id(ElementId::Name(format!("{id}-{i}").into()))
                .gap_2()
                .px_2()
                .py_1()
                .hover(|s| widgets::row_hover(s, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().text_sm().min_w_0().truncate().child(name))
                                .when(!path.is_empty(), |r| r.child(widgets::caption(path, cx))),
                        )
                        .child(widgets::caption(why, cx)),
                )
                .when(!page.is_empty(), |r| {
                    r.child(
                        Button::new(ElementId::Name(format!("{id}-page-{i}").into()))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .label("Open page")
                            .on_click(move |_, _, cx| cx.open_url(&page)),
                    )
                })
        }))
        .into_any_element()
}

impl Render for ExportForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rem = window.rem_size();
        // Once started, the dialog shows the export instead of the form.
        if let Some(status) = self.status(cx)
            && !matches!(self.run, ExportRun::Failed(_))
        {
            return v_flex()
                .id("export-body")
                .max_h(widgets::dialog_room(window) - rem * 3.)
                .overflow_y_scroll()
                .child(status)
                .into_any_element();
        }
        let format_ix = if self.format == ExportFormat::Modrinth { 0 } else { 1 };
        v_flex()
            .id("export-body")
            .gap_4()
            .max_h(widgets::dialog_room(window) - rem * 3.)
            .overflow_y_scroll()
            .child(
                widgets::Segmented::new("export-format")
                    .selected_index(format_ix)
                    .child(widgets::SegItem::new().label("Modrinth .mrpack"))
                    .child(widgets::SegItem::new().label("CurseForge .zip"))
                    .on_click(cx.listener(|this, ix: &usize, window, cx| {
                        let f = if *ix == 0 { ExportFormat::Modrinth } else { ExportFormat::Curse };
                        this.set_format(f, window, cx);
                    })),
            )
            .child(
                settings_form(rem)
                    .child(Field::new().label("Version").child(Input::new(&self.version)))
                    .child(Field::new().label("Author").child(Input::new(&self.author)))
                    .child(
                        Field::new().label("Include").items_start().child(
                            v_flex()
                                .gap_2()
                                .children(self.folders.iter().enumerate().map(|(i, (f, on))| {
                                    Checkbox::new(SharedString::from(format!("inc:{f}")))
                                        .label(*f)
                                        .checked(*on)
                                        .on_change(cx.listener(move |this, v: &bool, _, cx| {
                                            this.folders[i].1 = *v;
                                            cx.notify();
                                        }))
                                }))
                                .child(widgets::caption("Worlds are never exported.", cx)),
                        ),
                    )
                    .child(
                        Field::new().label("Save to").child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(Input::new(&self.out)))
                                .child(
                                    Button::new("export-browse")
                                        .outline()
                                        .label("Browse…")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let current = PathBuf::from(this.out.read(cx).value().as_ref());
                                            let dir = current
                                                .parent()
                                                .map(|d| d.to_path_buf())
                                                .unwrap_or_default();
                                            let name = current
                                                .file_name()
                                                .map(|n| n.to_string_lossy().into_owned());
                                            let rx = cx.prompt_for_new_path(&dir, name.as_deref());
                                            let out = this.out.clone();
                                            cx.spawn_in(window, async move |_, cx| {
                                                if let Ok(Ok(Some(p))) = rx.await {
                                                    let p = p.to_string_lossy().into_owned();
                                                    cx.update(|window, cx| {
                                                        out.update(cx, |s, cx| s.set_value(p, window, cx))
                                                    })
                                                    .ok();
                                                }
                                            })
                                            .detach();
                                        })),
                                ),
                        ),
                    ),
            )
            .map(|d| match self.format {
                ExportFormat::Modrinth => d.child(self.summary(cx)),
                ExportFormat::Curse => d.child(widgets::caption(
                    "CurseForge mods go in manifest.json; other jars and the folders above go in overrides.",
                    cx,
                )),
            })
            .when_some(self.status(cx), |d, s| d.child(s))
            .into_any_element()
    }
}

pub fn open_export(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    let Some(inst) = store.read(cx).instance(&root).cloned() else {
        return;
    };
    let form = cx.new(|cx| ExportForm::new(&inst, store.clone(), window, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let f2 = form.clone();
        let (title, footer) = {
            let f = form.read(cx);
            (f.title(cx), f.footer(cx))
        };
        dialog
            .title(title)
            .w(rems(40.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(form.clone())
            .footer(footer)
            .on_ok(move |_, _, cx| ExportForm::ok(&f2, cx))
    });
}

// ---- Server pack ---------------------------------------------------------

/// Asks where to save a pack's server zip, then downloads it.
pub fn save_server_pack(store: Entity<Store>, project: u64, file: u64, name: String, cx: &mut App) {
    let dir = directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    let suggested = format!(
        "{} server.zip",
        hopper::instances::Instance::folder_name(&name)
    );
    let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(dest))) = rx.await else { return };
        store.update(cx, |s, _| {
            s.spawn_job(format!("Downloading the {name} server pack"), move |job| {
                hopper::instance_ops::download_server_pack(project, file, &dest, job)?;
                job.detail(format!("Saved {}", dest.display()));
                Ok(Msg::Nothing)
            });
        });
    })
    .detach();
}

/// [`save_server_pack`] for server files found in Browse (either site).
pub fn save_server_files(
    store: Entity<Store>,
    files: hopper::browse::ServerFiles,
    name: String,
    cx: &mut App,
) {
    let dir = directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    // Modrinth's zip comes with its own name.
    let suggested = files.file.as_ref().map_or_else(
        || format!("{} server.zip", hopper::instances::Instance::folder_name(&name)),
        |f| f.file_name.clone(),
    );
    let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(dest))) = rx.await else { return };
        store.update(cx, |s, _| {
            s.spawn_job(format!("Downloading the {name} server files"), move |job| {
                hopper::browse::download_server_files(&files, &dest, job)?;
                job.detail(format!("Saved {}", dest.display()));
                Ok(Msg::Nothing)
            });
        });
    })
    .detach();
}

// ---- Microsoft sign-in -----------------------------------------------------

/// The device-code sign-in: show a code, the user enters it in the browser.
pub struct SignIn {
    store: Entity<Store>,
    code: Option<hopper::msauth::DeviceCode>,
    error: Option<String>,
    done: Option<String>,
    _task: Option<Task<()>>,
}

impl SignIn {
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.code = None;
        self.error = None;
        let store = self.store.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let dc = cx
                .background_spawn(async { hopper::msauth::start_device_code() })
                .await;
            let dc = match dc {
                Ok(dc) => dc,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(format!("{e:#}"));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                // The code goes on the clipboard: paste it on the page.
                cx.write_to_clipboard(ClipboardItem::new_string(dc.user_code.clone()));
                cx.open_url(&dc.verification_uri);
                this.code = Some(dc.clone());
                cx.notify();
            })
            .ok();
            let r = cx
                .background_spawn(async move {
                    let (refresh, access) = hopper::msauth::poll_device_code(&dc)?;
                    let session = hopper::msauth::minecraft_session(&access)?;
                    hopper::accounts::add(&refresh, &session)?;
                    // Read the profile now so the skin shows without opening
                    // the account page first. A miss here isn't fatal.
                    if let Ok(p) = hopper::mcprofile::Api::new(session.access_token.clone()).profile() {
                        let skin = p.active_skin().map(|s| s.url.as_str());
                        hopper::accounts::note_profile(&p.id, &p.name, skin).ok();
                    }
                    anyhow::Ok(session.profile.name)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                match r {
                    Ok(name) => {
                        let n = name.clone();
                        store.update(cx, |s, cx| {
                            s.reload_accounts();
                            s.update_settings(
                                |st| {
                                    st.signed_in_as = Some(n);
                                    // Signed in: Play starts the game directly.
                                    if !st.launch_picked {
                                        st.launch_native = true;
                                    }
                                },
                                cx,
                            )
                        });
                        window.close_dialog(cx);
                        window.push_notification(Notification::success(format!("Signed in as {name}.")), cx);
                        this.done = Some(name);
                    }
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Render for SignIn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        if hopper::msauth::client_id().is_none() {
            return v_flex()
                .gap_2()
                .child(div().font_semibold().child("This copy of Hopper can't sign in to Microsoft."))
                .child(widgets::caption("Hopper's releases can, so the downloaded app signs in as it is. Until this copy can, keep Launch with on Mojang's launcher.", cx))
                .into_any_element();
        }
        if let Some(name) = &self.done {
            return h_flex()
                .gap_2()
                .text_color(theme.success)
                .child(gpui_kit::component::Icon::new(gpui_kit::assets::IconName::CircleCheck))
                .child(format!("Signed in as {name}."))
                .into_any_element();
        }
        if let Some(e) = &self.error {
            return v_flex()
                .gap_3()
                .child(div().text_sm().text_color(theme.danger).child(e.clone()))
                .child(
                    Button::new("sign-in-again")
                        .outline()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                )
                .into_any_element();
        }
        match &self.code {
            None => h_flex()
                .gap_2()
                .child(gpui_kit::component::spinner::Spinner::new().small())
                .child(widgets::caption("Asking Microsoft for a code", cx))
                .into_any_element(),
            Some(dc) => {
                let (code, uri) = (dc.user_code.clone(), dc.verification_uri.clone());
                let (c2, c3) = (code.clone(), code.clone());
                v_flex()
                    .gap_3()
                    .child(widgets::caption(
                        "The code is copied: paste it on the page that opened (Ctrl+V).",
                        cx,
                    ))
                    .child(
                        Button::new("sign-in-page")
                            .link()
                            .label(uri.clone())
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(c3.clone()));
                                cx.open_url(&uri)
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                div()
                                    .text_3xl()
                                    .font_semibold()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(code),
                            )
                            .child(
                                Button::new("copy-code")
                                    .outline()
                                    .small()
                                    .label("Copy")
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(c2.clone()))
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(gpui_kit::component::spinner::Spinner::new().small())
                            .child(widgets::caption("Waiting for you to finish in the browser", cx)),
                    )
                    .into_any_element()
            }
        }
    }
}

pub fn open_sign_in(store: Entity<Store>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| {
        let mut s = SignIn {
            store,
            code: None,
            error: None,
            done: None,
            _task: None,
        };
        if hopper::msauth::client_id().is_some() {
            s.start(window, cx);
        }
        s
    });
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title("Sign in with Microsoft")
            .w(rems(30.).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

// ---- Share codes ---------------------------------------------------------

/// Shows an instance's share code, worked out in the background.
pub struct ShareView {
    store: Entity<Store>,
    root: PathBuf,
    inst_id: String,
    pack: String,
    made: Option<Result<hopper::sharecode::Made, String>>,
    copied: bool,
    /// "Let them follow updates from this PC" is ticked: the code carries
    /// a one-time invite for this pack.
    follow: bool,
    /// Ticked, and the relay hasn't answered with the invite yet.
    asking: bool,
    /// Why the follow part went while the box was ticked: it ran out, or
    /// someone used it.
    gone: Option<&'static str>,
    /// When the follow part runs out, while ticked.
    until: Option<std::time::Instant>,
    ticking: bool,
    _task: Task<()>,
    _subs: Vec<Subscription>,
}

impl ShareView {
    fn new(store: Entity<Store>, inst: hopper::instances::Instance, cx: &mut Context<Self>) -> Self {
        let (root, inst_id) = (inst.root.clone(), inst.id.clone());
        let subs = vec![
            cx.observe(&store, |this, _, cx| {
                if this.asking && this.invite(cx).is_some() {
                    this.asking = false;
                    this.copied = true;
                }
                cx.notify();
            }),
            // The relay said no (down, friend list full): untick.
            cx.subscribe(&store, |this, _, e: &crate::store::StoreEvent, cx| {
                if this.asking && matches!(e, crate::store::StoreEvent::Notice(_, true)) {
                    this.asking = false;
                    this.follow = false;
                    cx.notify();
                }
            }),
        ];
        let pack = match &inst.pack {
            Some(p) if p.project_id != 0 => format!("{} {}", p.name, p.version).trim().to_string(),
            _ => format!("Minecraft {} with {}", inst.game_version, nice_loader(&inst.loader)),
        };
        let task = cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    // A private job: fetching the pack's file list isn't
                    // worth a line in the task list.
                    let job = hopper::jobs::Jobs::default().start("share code");
                    hopper::sharecode::make(&inst, &job).map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                if let Ok(m) = &r {
                    cx.write_to_clipboard(ClipboardItem::new_string(m.code.clone()));
                    this.copied = true;
                }
                this.made = Some(r);
                cx.notify();
            })
            .ok();
        });
        Self {
            store,
            root,
            inst_id,
            pack,
            made: None,
            copied: false,
            follow: false,
            asking: false,
            gone: None,
            until: None,
            ticking: false,
            _task: task,
            _subs: subs,
        }
    }

    /// The live invite that follows this pack, if one was made for it.
    fn invite(&self, cx: &App) -> Option<crate::store::Invite> {
        self.store.read(cx).mailbox_invite(&self.inst_id)
    }

    /// The code as shown and copied: with the follow part while ticked.
    fn text(&self, code: &str, cx: &App) -> String {
        match self.invite(cx) {
            Some(i) if self.follow => hopper::sharecode::with_follow(code, &i.code),
            _ => code.to_string(),
        }
    }

    fn set_follow(&mut self, on: bool, cx: &mut Context<Self>) {
        self.follow = on;
        self.gone = None;
        if on && self.invite(cx).is_none() {
            // The store makes the invite and copies the code with it.
            self.asking = true;
            let root = self.root.clone();
            self.store.update(cx, |s, cx| s.copy_follow_code(&root, cx));
        } else if let Some(Ok(m)) = &self.made {
            let text = self.text(&m.code, cx);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.copied = true;
        }
        cx.notify();
    }

    /// Redraws once a second while the follow part counts down.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let more = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        let inv = this.invite(cx).filter(|_| this.follow);
                        let live = inv.is_some();
                        if this.follow && !live {
                            // Codes work once: gone early means it was used.
                            let used = this.until.is_some_and(|u| std::time::Instant::now() < u);
                            this.follow = false;
                            // The copied code carries the dead part: copy again.
                            this.copied = false;
                            this.gone = Some(if used {
                                "A friend joined with this code and now gets your changes. Tick the box again to make a code for someone else."
                            } else {
                                "The code ran out for getting your changes. Tick the box again for a new one."
                            });
                        }
                        this.until = inv.map(|i| i.until);
                        this.ticking = live;
                        live
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }

    /// The tick box card under the code, or why it can't be ticked.
    fn follow_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use crate::store::SyncStatus;
        let theme = cx.theme().clone();
        let s = self.store.read(cx);
        let why_not = match s.sync_status() {
            SyncStatus::Off => Some("Turn on friends to let them get your changes."),
            SyncStatus::Down(_) => Some("Can't connect right now. Try again in a moment."),
            _ if s.friends_full() && !self.follow => Some("Your friend list is full. Remove a friend to add someone new."),
            _ => None,
        };
        let invite = self.invite(cx).filter(|_| self.follow);
        let sub = match (invite, self.asking) {
            (_, true) => "Making the code…".to_string(),
            (Some(i), _) => {
                let left = i.until.saturating_duration_since(std::time::Instant::now()).as_secs();
                format!("Getting your changes: works for {:02}:{:02} more. Installing the pack: works any time.", left / 60, left % 60)
            }
            _ => String::new(),
        };
        if self.follow && !self.asking {
            self.tick(cx);
        }
        let on = self.follow;
        v_flex()
            .gap_1()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(if on { theme.primary.opacity(0.5) } else { theme.border })
            .when(on, |d| d.bg(theme.primary.opacity(0.06)))
            .child(
                // The kit's checkbox centres its box on the first line of
                // its children, and a click on the text ticks it too.
                Checkbox::new("share-follow")
                    .checked(on)
                    .disabled(why_not.is_some() || self.asking)
                    .on_click(cx.listener(|this, v: &bool, _, cx| this.set_follow(*v, cx)))
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(div().text_sm().font_medium().child("Let them get my changes to this pack"))
                            .child(card_note(
                                why_not.unwrap_or(
                                    "When you change the pack, their copy changes too. This also makes them your friend. It works for one person, for 15 minutes.",
                                ),
                                cx,
                            ))
                            .when(!sub.is_empty(), |d| d.child(div().text_sm().font_medium().child(sub)))
                            .when_some(self.gone, |d, g| d.child(card_note(g, cx))),
                    ),
            )
            .into_any_element()
    }
}

/// A muted line that wraps (`widgets::caption` cuts off).
fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
}

/// `note` inside a checkbox's text: the checkbox sets a tight line height
/// for its first line, which is too tight for a paragraph.
fn card_note(text: impl Into<SharedString>, cx: &App) -> Div {
    note(text, cx).line_height(relative(1.5))
}

/// "neoforge-21.1.256" as "NeoForge 21.1.256".
fn nice_loader(loader: &str) -> String {
    if loader.is_empty() {
        return "no loader".into();
    }
    let (kind, ver) = loader.split_once('-').unwrap_or((loader, ""));
    let kind = match kind {
        "neoforge" => "NeoForge",
        "forge" => "Forge",
        "fabric" => "Fabric",
        "quilt" => "Quilt",
        k => k,
    };
    format!("{kind} {ver}").trim().to_string()
}

impl Render for ShareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = matches!(self.made, Some(Ok(_))).then(|| self.follow_card(cx));
        let theme = cx.theme();
        let made = match &self.made {
            None => {
                return h_flex()
                    .gap_2()
                    .child(gpui_kit::component::spinner::Spinner::new().small())
                    .child(widgets::caption("Comparing the instance with its pack", cx))
                    .into_any_element();
            }
            Some(Err(e)) => {
                return div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element();
            }
            Some(Ok(m)) => m,
        };
        let code = self.text(&made.code, cx);
        // Codes have no spaces to wrap at, so they're cut into lines.
        let chars: Vec<char> = code.chars().collect();
        let lines: Vec<String> = chars.chunks(56).map(|c| c.iter().collect()).collect();
        let long = lines.len() > 8;
        v_flex()
            .gap_3()
            .child(note(
                "Send this code to a friend. In Hopper, they click the link button above the instance list (or press Ctrl+K) and pick Install from a share code. They get this exact pack.",
                cx,
            ))
            .child(
                v_flex()
                    .id("share-code")
                    .p_3()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .text_sm()
                    .when(long, |d| d.max_h(rems(12.)).overflow_y_scroll())
                    .children(lines.into_iter().map(|l| div().child(l))),
            )
            .child(note(
                format!("{} · {} · {} characters", self.pack, made.share.summary(), code.len()),
                cx,
            ))
            .children(card)
            .child(
                h_flex().child(
                    Button::new("share-copy")
                        .primary()
                        .icon(IconName::Copy)
                        .label(if self.copied { "Copied" } else { "Copy" })
                        .tooltip("Copy the code to send it in a chat or message")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                            this.copied = true;
                            cx.notify();
                        })),
                ),
            )
            .when(self.follow, |d| {
                d.child(note(
                    "Already friends in Hopper? Share it from the Friends panel instead. That never runs out.",
                    cx,
                ))
            })
            .when(!made.left_out.is_empty(), |d| {
                d.child(div().text_sm().text_color(theme.warning).child(format!(
                    "Your friend adds these by hand, because they aren't on CurseForge or Modrinth: {}",
                    made.left_out.join(", ")
                )))
            })
            .child(note(
                "Configs come from the pack. Settings and worlds you changed are not in the code.",
                cx,
            ))
            .into_any_element()
    }
}

pub fn open_share(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    let Some(inst) = store.read(cx).instance(&root).cloned() else {
        return;
    };
    let title = format!("Share {}", inst.name);
    let view = cx.new(|cx| ShareView::new(store, inst, cx));
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title(title.clone())
            .w(rems(38.).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

/// The box a share code is pasted into.
pub struct RedeemForm {
    input: Entity<InputState>,
    parsed: Option<Result<hopper::sharecode::Share, String>>,
    /// The pack's name and version, by the code's pack.
    pack: Option<(hopper::sharecode::Base, String)>,
    /// "Follow their updates", for a code with a follow part.
    follow: bool,
    store: Entity<Store>,
    _sub: Subscription,
    _lookup: Option<Task<()>>,
}

impl RedeemForm {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // A code on the clipboard goes straight in.
        let clip = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .map(|t| t.trim().to_string())
            .filter(|t| t.starts_with(hopper::sharecode::PREFIX) && hopper::sharecode::decode(t).is_ok())
            .unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("HOP-…").default_value(clip));
        let sub = cx.subscribe_in(&input, window, |this: &mut Self, _, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::Change) {
                this.parse(cx);
                cx.notify();
            }
        });
        let mut f = Self { input, parsed: None, pack: None, follow: true, store, _sub: sub, _lookup: None };
        f.parse(cx);
        f
    }

    fn parse(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        self.parsed =
            (!text.is_empty()).then(|| hopper::sharecode::decode(&text).map_err(|e| format!("{e:#}")));
        self.look_up_pack(cx);
    }

    /// Names the code's pack, so it's clear what installs.
    fn look_up_pack(&mut self, cx: &mut Context<Self>) {
        use hopper::sharecode::Base;
        let Some(Ok(share)) = &self.parsed else { return };
        let base = share.base.clone();
        if matches!(base, Base::Plain { .. }) || self.pack.as_ref().is_some_and(|(b, _)| *b == base) {
            return;
        }
        let b2 = base.clone();
        self._lookup = Some(cx.spawn(async move |this, cx| {
            let name = cx
                .background_spawn(async move {
                    let (m, f) = match &b2 {
                        Base::Curse { project, file } => {
                            (hopper::cf::get_mod(*project)?, hopper::cf::file(*project, *file)?)
                        }
                        Base::Modrinth { project, version } => {
                            let (p, v) = (hopper::modrinth::num_id(project), hopper::modrinth::num_id(version));
                            (hopper::source::get_mod(p)?, hopper::source::file(p, v)?)
                        }
                        Base::Plain { .. } => anyhow::bail!("no pack"),
                    };
                    anyhow::Ok(format!("{} ({})", m.name, f.display_name))
                })
                .await;
            this.update(cx, |this, cx| {
                if let Ok(n) = name {
                    this.pack = Some((base, n));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn ready(&self) -> bool {
        matches!(self.parsed, Some(Ok(_)))
    }

    /// The pasted code has a follow part (`sharecode::with_follow`).
    fn has_follow(&self, cx: &App) -> bool {
        self.ready() && hopper::sharecode::follow_part(&self.input.read(cx).value()).1.is_some()
    }

    /// Installing also follows: ticked, and Friends is on to do it.
    fn follows(&self, cx: &App) -> bool {
        self.follow && self.has_follow(cx) && !matches!(self.store.read(cx).sync_status(), crate::store::SyncStatus::Off)
    }

    fn install(form: &Entity<Self>, store: &Entity<Store>, window: &mut Window, cx: &mut App) -> bool {
        let this = form.read(cx);
        if !this.ready() {
            return false;
        }
        // The store asks about mods from GitHub and other links (once this
        // dialog closes) before anything installs, and follows the pack
        // when the code carries a follow part.
        let mut text = this.input.read(cx).value().trim().to_string();
        if !this.follows(cx) {
            // Without its follow part the code only installs.
            text = hopper::sharecode::follow_part(&text).0;
        }
        crate::store::redeem(store, &text, window, cx)
    }
}

impl Render for RedeemForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rem = window.rem_size();
        let theme = cx.theme();
        let status = match &self.parsed {
            None => note(
                "Paste the code a friend sent you. Hopper installs the pack and the same mods as a new instance.",
                cx,
            )
            .into_any_element(),
            Some(Err(e)) => div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element(),
            Some(Ok(s)) => {
                use hopper::sharecode::Base;
                let what = match &s.base {
                    Base::Plain { game_version, loader } => {
                        format!("Minecraft {game_version} with {}", nice_loader(loader))
                    }
                    b => match self.pack.as_ref().filter(|(pb, _)| pb == b) {
                        Some((_, n)) => n.clone(),
                        None if matches!(b, Base::Curse { .. }) => "A CurseForge modpack".into(),
                        None => "A Modrinth modpack".into(),
                    },
                };
                let name = s
                    .name
                    .as_ref()
                    .map(|n| format!(" as \u{201c}{n}\u{201d}"))
                    .unwrap_or_default();
                // Mods from GitHub and other links: who publishes them, and
                // that their updates wait for a yes on this PC.
                let srcs = hopper::sharecode::sources_of(s);
                v_flex()
                    .gap_1()
                    .child(div().text_sm().text_color(theme.success).child(format!("{what}{name}: {}.", s.summary())))
                    .when(!srcs.is_empty(), |d| {
                        d.child(div().text_sm().child(format!(
                            "Includes mods from {}. Hopper downloads the exact files and checks nobody changed them. Updates for these mods stay off until you turn them on.",
                            srcs.iter().map(|(k, p)| format!("{k}: {p}")).collect::<Vec<_>>().join(", ")
                        )))
                    })
                    .into_any_element()
            }
        };
        let card = self.has_follow(cx).then(|| self.follow_card(cx));
        v_flex()
            .gap_3()
            .child(settings_form(rem).child(Field::new().label("Share code").child(Input::new(&self.input))))
            .child(status)
            .children(card)
    }
}

impl RedeemForm {
    /// "Follow their updates", for a code with a follow part. The code
    /// doesn't say who sent it or whether its follow part is still good;
    /// a follow part that ran out is told after installing.
    fn follow_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let off = matches!(self.store.read(cx).sync_status(), crate::store::SyncStatus::Off);
        let on = self.follows(cx);
        v_flex()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(if on { theme.primary.opacity(0.5) } else { theme.border })
            .when(on, |d| d.bg(theme.primary.opacity(0.06)))
            .child(
                Checkbox::new("redeem-follow")
                    .checked(on)
                    .disabled(off)
                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                        this.follow = *v;
                        cx.notify();
                    }))
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(div().text_sm().font_medium().child("Get their changes to this pack"))
                            .child(card_note(
                                if off {
                                    "Turn on friends to get their changes. The pack installs either way."
                                } else {
                                    "This also makes whoever sent the code your friend. When they change the pack, your copy changes too. You can stop any time in the Friends panel."
                                },
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }
}

pub fn open_redeem(store: Entity<Store>, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| RedeemForm::new(store.clone(), window, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let (store, f2) = (store.clone(), form.clone());
        let ready = form.read(cx).ready();
        let action = if form.read(cx).follows(cx) { "Install and follow" } else { "Install" };
        dialog
            .title("Install from a share code")
            .w(rems(36.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(form.clone())
            .footer(footer(action, ready))
            .on_ok(move |_, window, cx| RedeemForm::install(&f2, &store, window, cx))
    });
}
