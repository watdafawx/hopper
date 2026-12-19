//! Mods from GitHub and other links: Add content › "From GitHub or a
//! link…", and a mod's "Follow a source…". One dialog: paste a link,
//! Hopper finds the file for the instance (or lists the files when it
//! can't tell), says who publishes it the first time, then adds it.
//! The work is in `hopper::sources`.
//!
//! The Resource packs and Shaders tabs open it for a pack ([`open_add_pack`]):
//! a GitHub folder on a branch, a release's zip or a link, put into the
//! location picked (This instance, Paxi, Global Packs).
//!
//! On a server on a Hopper Server the panel does the work through its
//! `/mods/source/*` routes (the store's `remote_source_*`): its jars are
//! there, it downloads, and it keeps its own trusted publishers.

use crate::dialogs::footer;
use crate::store::{Msg, Store};
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::sources::{self, Fit, Resolved};
use std::path::{Path, PathBuf};

/// What the dialog is doing.
enum Stage {
    Idle,
    Looking,
    Found(Box<Resolved>),
    /// Following a source with the jar already there: how it matches.
    Adopt(Box<sources::Adoption>),
    Failed(String),
}

/// Adding a pack: its kind and where it can go.
struct PackTarget {
    class: u32,
    /// (label, folder) of each location, from the Packs tab's list.
    places: Vec<(String, PathBuf)>,
    picked: usize,
}

/// Downloads bigger than this get a word before they start.
const BIG: u64 = 50 << 20;

pub struct SourceForm {
    store: Entity<Store>,
    root: PathBuf,
    pack: Option<PackTarget>,
    /// Following a source for this installed mod (file name, mod name).
    follow: Option<(String, String)>,
    link: Entity<InputState>,
    pre: bool,
    /// "Add for me only": kept out of what friends get.
    only_here: bool,
    stage: Stage,
    /// The file picked (index into the candidates).
    chosen: Option<usize>,
    /// The file list is open (ambiguous, nothing fits, or "Other file").
    picking: bool,
    /// The mods are on a Hopper Server: the panel looks up and adds.
    remote: bool,
    /// Whether the panel trusts the publisher looked up (its own list).
    panel_trusted: Option<bool>,
    /// The link the shown lookup is for.
    looked: String,
    _subs: Vec<Subscription>,
}

impl SourceForm {
    fn new(
        store: Entity<Store>,
        root: PathBuf,
        follow: Option<(String, String)>,
        pack: Option<PackTarget>,
        link: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hint = if pack.is_some() { "https://github.com/owner/repo/tree/branch" } else { "https://github.com/owner/repo" };
        let link_in = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        if !link.is_empty() {
            link_in.update(cx, |s, cx| s.set_value(link.to_string(), window, cx));
        }
        let subs = vec![cx.subscribe_in(&link_in, window, |this: &mut Self, _, e: &InputEvent, _, cx| match e {
            InputEvent::PressEnter { .. } => this.look_up(cx),
            InputEvent::Change => {
                // A changed link starts over.
                if !matches!(this.stage, Stage::Idle | Stage::Looking) {
                    this.stage = Stage::Idle;
                    this.chosen = None;
                    this.picking = false;
                    cx.notify();
                }
            }
            _ => {}
        })];
        link_in.update(cx, |s, cx| s.focus(window, cx));
        let remote = crate::store::on_hopper_server(&root).is_some();
        // The jar is on the panel's machine: ask it what the jar links to.
        if let Some((file, _)) = follow.clone().filter(|_| remote && link.is_empty()) {
            let r2 = root.clone();
            cx.spawn_in(window, async move |this, cx| {
                let found = cx.background_spawn(async move { Store::remote_source_suggest(&r2, &file).ok().flatten() }).await;
                let Some(found) = found else { return };
                this.update_in(cx, |this, window, cx| {
                    if this.link.read(cx).value().trim().is_empty() {
                        this.link.update(cx, |s, cx| s.set_value(found, window, cx));
                        this.look_up(cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        let mut this = SourceForm {
            store,
            root,
            pack,
            follow,
            link: link_in,
            pre: false,
            only_here: false,
            stage: Stage::Idle,
            chosen: None,
            picking: false,
            remote,
            panel_trusted: None,
            looked: String::new(),
            _subs: subs,
        };
        if !link.is_empty() {
            this.look_up(cx);
        }
        this
    }

    /// Whether the publisher is trusted: by the panel on a Hopper Server
    /// (it said so with the lookup), else on this PC.
    fn trusted(&self, src: &sources::ModSource) -> bool {
        self.panel_trusted.unwrap_or_else(|| sources::trusted(src))
    }

    fn found(&mut self, r: Resolved) {
        self.chosen = r.pick;
        self.picking = r.ambiguous || r.pick.is_none();
        self.stage = Stage::Found(Box::new(r));
    }

    fn look_up(&mut self, cx: &mut Context<Self>) {
        let link = self.link.read(cx).value().trim().to_string();
        if link.is_empty() || matches!(self.stage, Stage::Looking) {
            return;
        }
        let Some(inst) = self.store.read(cx).instance(&self.root).cloned() else { return };
        let (mc, loader, pre) = (inst.game_version.clone(), hopper::install::loader_of(&inst), self.pre);
        self.stage = Stage::Looking;
        self.chosen = None;
        self.picking = false;
        self.panel_trusted = None;
        self.looked = link.clone();
        cx.notify();
        if self.remote {
            let (root, follow) = (self.root.clone(), self.follow.clone().map(|f| f.0));
            cx.spawn(async move |this, cx| {
                let r = cx
                    .background_spawn(async move {
                        match follow {
                            Some(file) => Store::remote_source_plan(&root, &file, &link, pre).map(|(a, t)| (Stage::Adopt(Box::new(a)), t)),
                            None => Store::remote_source_resolve(&root, &link, pre).map(|(r, t)| (Stage::Found(Box::new(r)), t)),
                        }
                        .map_err(|e| format!("{e:#}"))
                    })
                    .await;
                this.update(cx, |this, cx| {
                    match r {
                        Ok((Stage::Found(r), t)) => {
                            this.panel_trusted = Some(t);
                            this.found(*r);
                        }
                        Ok((stage, t)) => {
                            this.panel_trusted = Some(t);
                            this.stage = stage;
                        }
                        Err(e) => this.stage = Stage::Failed(e),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }
        // An installed jar: matched where it is, nothing downloads.
        if let Some((file, _)) = self.follow.clone() {
            cx.spawn(async move |this, cx| {
                let r = cx
                    .background_spawn(async move { sources::plan_adopt(&inst, &file, &link, pre).map_err(|e| format!("{e:#}")) })
                    .await;
                this.update(cx, |this, cx| {
                    this.stage = match r {
                        Ok(a) => Stage::Adopt(Box::new(a)),
                        Err(e) => Stage::Failed(e),
                    };
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }
        let class = self.pack.as_ref().map(|p| p.class);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    match class {
                        Some(class) => sources::packs::resolve(&link, &mc, class, pre),
                        None => sources::resolve(&link, &mc, loader, pre),
                    }
                    .map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                match r {
                    Ok(r) => this.found(r),
                    Err(e) => this.stage = Stage::Failed(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether "for me only" is offered, and who the pack is shared with:
    /// adding a mod, or making one follow a source (not a pack file, not on
    /// a Hopper Server), in an instance kept the same as friends. Same test
    /// as Install's right-click in the browser ([`Store::changes_reach`]).
    /// A pack or shader from a link is left out on purpose: it isn't in
    /// the mod list friends sync reads, so it never reaches them anyway.
    /// A mod already kept only here has nothing left to choose.
    /// Who it is shared with, for the checkbox's words.
    fn offers_for_me(&self, cx: &App) -> Option<String> {
        if self.pack.is_some() || self.remote {
            return None;
        }
        let store = self.store.read(cx);
        if let Some((file, _)) = &self.follow {
            let inst = store.instance(&self.root)?;
            let a = inst.addons.iter().find(|a| a.file_name.eq_ignore_ascii_case(file))?;
            if hopper::onlyhere::is_kept(inst, a) {
                return None;
            }
        }
        store.changes_reach(&self.root).map(|w| w.for_whom())
    }

    /// The "for me only" checkbox, when offered: one place for adding and
    /// following.
    fn only_here_box(&self, cx: &mut Context<Self>) -> Option<Checkbox> {
        let with = self.offers_for_me(cx)?;
        Some(
            Checkbox::new("src-only-here")
                .small()
                .label(format!("{} for me only: not shared with {with}", if self.follow.is_some() { "Follow" } else { "Add" }))
                .checked(self.only_here)
                .on_click(cx.listener(|this, v: &bool, _, cx| {
                    this.only_here = *v;
                    cx.notify();
                })),
        )
    }

    fn resolved(&self) -> Option<&Resolved> {
        match &self.stage {
            Stage::Found(r) => Some(r),
            _ => None,
        }
    }

    fn ready(&self) -> bool {
        if matches!(self.stage, Stage::Adopt(_)) {
            return true;
        }
        self.resolved().zip(self.chosen).is_some_and(|(r, i)| i < r.candidates.len())
    }

    fn title(&self) -> String {
        if let Some(p) = &self.pack {
            return format!("Add a {} from GitHub or a link", what(p.class));
        }
        match &self.follow {
            Some((_, name)) => format!("Follow a source for {name}"),
            None => "Add from GitHub or a link".into(),
        }
    }

    fn footer(&self, cx: &App) -> DialogFooter {
        let trusted = match &self.stage {
            Stage::Adopt(a) => self.trusted(&a.source),
            _ => self.resolved().is_none_or(|r| self.trusted(&r.source)),
        };
        // The button says what the ticked box makes it.
        let for_me = self.only_here && self.offers_for_me(cx).is_some();
        let action = match (&self.follow, trusted, for_me) {
            (Some(_), true, false) => "Follow",
            (Some(_), false, false) => "Trust and follow",
            (Some(_), true, true) => "Follow for me only",
            (Some(_), false, true) => "Trust and follow for me only",
            (None, true, false) => "Add",
            (None, false, false) => "Trust and add",
            (None, true, true) => "Add for me only",
            (None, false, true) => "Trust and add for me only",
        };
        if matches!(self.stage, Stage::Idle | Stage::Failed(_)) {
            return DialogFooter::new()
                .child(DialogClose::new().child(Button::new("dialog-cancel").outline().label("Cancel")))
                .child(DialogAction::new().child(Button::new("dialog-ok").primary().label("Look up")));
        }
        footer(action, self.ready())
    }

    /// The dialog's OK: looks the link up, or adds the chosen file.
    fn ok(form: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        if matches!(form.read(cx).stage, Stage::Idle | Stage::Failed(_)) {
            form.update(cx, |this, cx| this.look_up(cx));
            return false;
        }
        let this = form.read(cx);
        // On a Hopper Server the panel looks the link up again, trusts the
        // publisher and adds or follows; nothing comes to this PC.
        if this.remote {
            let (store, root, link, pre) = (this.store.read(cx), &this.root, &this.looked, this.pre);
            match (&this.stage, this.follow.clone()) {
                (Stage::Adopt(a), Some((file, name))) => {
                    let title = format!("{name} follows {}", a.source.publisher);
                    store.remote_source_adopt(root, title, name, &file, link, pre);
                }
                (Stage::Found(r), follow) => {
                    let Some(c) = this.chosen.and_then(|i| r.candidates.get(i)) else { return false };
                    let title = match &follow {
                        Some((_, name)) => format!("Following {} for {name}", r.source.publisher),
                        None => format!("Adding {}", c.file_name),
                    };
                    store.remote_source_add(root, title, link, pre, &c.file_name, follow.map(|f| f.0));
                }
                _ => return false,
            }
            return true;
        }
        if let (Stage::Adopt(a), Some((file, name))) = (&this.stage, this.follow.clone()) {
            let (a, store, root) = ((**a).clone(), this.store.clone(), this.root.clone());
            let only_here = this.only_here && this.offers_for_me(cx).is_some();
            if let Err(e) = sources::trust(&a.source) {
                window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
            }
            store.update(cx, |s, _| {
                s.spawn_instance_job(&root.clone(), format!("{name} follows {}", a.source.publisher), move |job| {
                    let mut inst = hopper::instances::load(&root).ok_or_else(|| anyhow::anyhow!("the instance is gone"))?;
                    sources::adopt_with(&mut inst, &file, &a, only_here)?;
                    job.detail(match &a.newest {
                        Some(c) => format!("{name} follows {}. {} is out: it's in Updates.", a.source.publisher, c.version),
                        None => format!("{name} follows {}. It's up to date.", a.source.publisher),
                    });
                    Ok(Msg::InstanceChanged(root))
                });
            });
            return true;
        }
        let (Some(r), Some(i)) = (this.resolved().cloned(), this.chosen) else { return false };
        if let Some(p) = &this.pack {
            let Some((place, dir)) = p.places.get(p.picked).cloned() else { return false };
            let (store, root) = (this.store.clone(), this.root.clone());
            if let Err(e) = sources::trust(&r.source) {
                window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
            }
            let name = r.candidates.get(i).map(|c| c.file_name.clone()).unwrap_or_default();
            store.update(cx, |s, _| {
                s.spawn_instance_job(&root.clone(), format!("Adding {name}"), move |job| {
                    let new = sources::packs::install(&root, &dir, &r, i, job)?;
                    let file = new.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    job.detail(format!("{file} is in {place}. Updates come from {}.", r.source.publisher));
                    Ok(Msg::InstanceChanged(root))
                });
            });
            return true;
        }
        let Some(inst) = this.store.read(cx).instance(&this.root).cloned() else { return true };
        let follow = this.follow.clone();
        let store = this.store.clone();
        let only_here = this.only_here && this.offers_for_me(cx).is_some();
        if let Err(e) = sources::trust(&r.source) {
            window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
        }
        let file = r.candidates[i].file_name.clone();
        let what = match &follow {
            Some((_, name)) if only_here => format!("Following {} for {name}, only on this PC", r.source.publisher),
            Some((_, name)) => format!("Following {} for {name}", r.source.publisher),
            None if only_here => format!("Adding {file}, only on this PC"),
            None => format!("Adding {file}"),
        };
        store.update(cx, |s, _| {
            let root = inst.root.clone();
            s.spawn_instance_job(&root, what, move |job| {
                let mut inst = inst;
                crate::store::fresh(&mut inst);
                let before = crate::store::Before::at(&inst.root);
                let done = match &follow {
                    Some((f, _)) => sources::follow_with(&mut inst, f, &r, i, only_here, job)?,
                    None => sources::install_with(&mut inst, &r, i, only_here, job)?,
                };
                job.detail(format!("{done} is in. Updates come from {}.", r.source.publisher));
                Ok(Msg::added(inst.root.clone(), &before, None))
            });
        });
        true
    }

    fn picker(&self, r: &Resolved, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        // A branch folder's choices are the folders in it.
        let folders = sources::tree::of_url(&r.source.url).is_some();
        v_flex()
            .gap_0p5()
            .children(r.candidates.iter().enumerate().map(|(i, c)| {
                let chosen = self.chosen == Some(i);
                let tag_color = match c.fit {
                    Fit::Good => theme.success,
                    Fit::Unknown => theme.info,
                    Fit::Extra(_) => theme.muted_foreground,
                    _ => theme.danger,
                };
                let row = h_flex()
                    .id(("src-file", i))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(px(crate::theme::RADIUS))
                    .clickable(cx)
                    .child(Icon::new(if chosen { IconName::CircleCheck } else { IconName::Circle }).small())
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(if folders { c.title.clone() } else { c.file_name.clone() }))
                    .when(!folders, |d| d.child(widgets::chip(tag_color).xsmall().child(c.fit.tag())))
                    .child(
                        div()
                            .w(rems(4.5))
                            .text_xs()
                            .text_right()
                            .text_color(theme.muted_foreground)
                            .child(size(c.size)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.chosen = Some(i);
                        cx.notify();
                    }));
                if chosen { widgets::row_selected(row, cx) } else { widgets::row_hover(row, cx) }.into_any_element()
            }))
            .into_any_element()
    }
}

/// The once-per-source note on who publishes a file.
fn trust_note(publisher: &str, kind: &str, author: Option<String>, theme: &gpui_kit::component::theme::Theme) -> AnyElement {
    let who = match author {
        Some(a) => format!("Published by {publisher}, release by {a}."),
        None => format!("Published by {publisher}."),
    };
    v_flex()
        .gap_1()
        .p_3()
        .rounded(px(crate::theme::RADIUS_LG))
        .bg(theme.warning.opacity(widgets::alpha::TINT))
        .child(div().text_sm().font_semibold().child(format!("First file from {publisher}")))
        .child(div().text_sm().child(format!(
            "{who} Files from {kind} aren't checked by CurseForge or Modrinth. Add them only from people you trust. Hopper never runs anything from the download."
        )))
        .into_any_element()
}

fn size(n: u64) -> String {
    match n {
        0 => String::new(),
        n if n < 1 << 20 => format!("{} KB", n.div_ceil(1024)),
        n => format!("{:.1} MB", n as f64 / (1 << 20) as f64),
    }
}

impl Render for SourceForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut body = v_flex().gap_3();
        // A CurseForge or Modrinth mod switched to a source: say what changes.
        let site = self.follow.as_ref().and_then(|(file, _)| {
            let store = self.store.read(cx);
            let a = store.instance(&self.root)?.addon_by_file(file)?;
            (a.project_id != 0 && a.source.is_none()).then(|| if a.mr_project.is_empty() { "CurseForge" } else { "Modrinth" })
        });
        if let Some(site) = site {
            body = body.child(
                widgets::notice_bar(theme.info, IconName::Info, cx).child(div().flex_1().min_w_0().text_sm().child(format!(
                    "This mod comes from {site} now. Once it follows a source, its updates come from there instead of {site}. Stop following puts it back."
                ))),
            );
        }
        body = body.child(
            v_flex()
                .gap_1()
                .child(widgets::caption(
                    if self.pack.is_some() {
                        "A folder on a GitHub branch, a GitHub repo or release with .zip files, or a link to a .zip"
                    } else {
                        "A GitHub repo or release, a Maven repo, a Jenkins job, or a link to a .jar"
                    },
                    cx,
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.link).small()))
                        .child(
                            Button::new("src-look")
                                .small()
                                .outline()
                                .label("Look up")
                                .loading(matches!(self.stage, Stage::Looking))
                                .on_click(cx.listener(|this, _, _, cx| this.look_up(cx))),
                        ),
                ),
        );
        if let Some(p) = self.pack.as_ref().filter(|p| p.places.len() > 1) {
            body = body.child(
                v_flex().gap_1().child(widgets::caption("Goes to", cx)).child(h_flex().gap_1().flex_wrap().children(
                    p.places.iter().enumerate().map(|(i, (label, _))| {
                        Button::new(("src-place", i))
                            .small()
                            .outline()
                            .selected(i == p.picked)
                            .label(label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(p) = this.pack.as_mut() {
                                    p.picked = i;
                                }
                                cx.notify();
                            }))
                    }),
                )),
            );
        }
        body = body.child(
            Checkbox::new("src-pre")
                .small()
                .label("Include pre-releases")
                .checked(self.pre)
                .on_click(cx.listener(|this, v: &bool, _, cx| {
                    this.pre = *v;
                    if matches!(this.stage, Stage::Found(_)) {
                        this.stage = Stage::Idle;
                        this.look_up(cx);
                    }
                    cx.notify();
                })),
        );
        match &self.stage {
            Stage::Idle => {}
            Stage::Looking => body = body.child(widgets::skeleton_rows(2, rems(2.5), cx)),
            Stage::Failed(e) => {
                body = body.child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(Icon::new(IconName::CircleX).small())
                        .child(div().flex_1().child(e.clone())),
                )
            }
            Stage::Adopt(a) => {
                let what = match &a.matched {
                    sources::Matched::Exact { tag } => format!("Your jar is the file from release {tag}, byte for byte."),
                    sources::Matched::Baseline { version, tag } if tag.is_empty() => {
                        format!("Your jar says it's version {version}. {} has no release that old, so every release there counts as newer.", a.source.publisher)
                    }
                    sources::Matched::Baseline { version, tag } => {
                        format!("Your jar says it's version {version}; the nearest release is {tag}. Only later releases count as updates.")
                    }
                    sources::Matched::Unknown => "Your jar doesn't say its version, so the newest release counts as an update.".into(),
                };
                let next = match &a.newest {
                    Some(c) => format!("{} is out ({}). It shows in Updates; nothing changes until you update.", c.version, c.file_name),
                    None => "It's up to date. Later releases will show in Updates.".into(),
                };
                body = body.child(
                    v_flex()
                        .gap_1()
                        .p_3()
                        .rounded(px(crate::theme::RADIUS_LG))
                        .bg(theme.muted)
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().text_sm().font_semibold().child(a.name.clone()))
                                .child(widgets::chip(theme.info).xsmall().child(a.source.kind.label())),
                        )
                        .child(div().text_sm().child(what))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(next)),
                );
                if !self.trusted(&a.source) {
                    body = body.child(trust_note(&a.source.publisher, a.source.kind.label(), None, &theme));
                }
                if let Some(b) = self.only_here_box(cx) {
                    body = body.child(b);
                }
                body = body.child(widgets::caption(
                    "Your jar stays as it is. Stop following puts the mod back to where it came from.",
                    cx,
                ));
            }
            Stage::Found(r) => {
                let r = (**r).clone();
                let chosen = self.chosen.and_then(|i| r.candidates.get(i)).cloned();
                let folders = sources::tree::of_url(&r.source.url).is_some();
                if r.candidates.is_empty() {
                    let none = if self.pack.is_some() { "This source has no .zip files for Hopper to add." } else { "This source has no jar files for Hopper to add." };
                    body = body.child(widgets::caption(none, cx));
                } else if self.picking {
                    let why = if folders {
                        "This folder isn't a pack itself. Pick the folder that is; Hopper checks it has a pack.mcmeta after download."
                    } else if r.pick.is_none() {
                        "None of these say they fit this instance. Pick one only if you know it does; Hopper reads the jar after download and stops if it doesn't."
                    } else {
                        "Several files fit. Pick the one you want; updates keep to the same kind of file."
                    };
                    body = body.child(widgets::caption(why, cx)).child(self.picker(&r, cx));
                } else if let Some(c) = &chosen {
                    body = body.child(
                        h_flex()
                            .gap_3()
                            .p_3()
                            .rounded(px(crate::theme::RADIUS_LG))
                            .bg(theme.muted)
                            .child(Icon::new(IconName::Package))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(div().text_sm().font_semibold().truncate().child(c.file_name.clone()))
                                            .child(widgets::chip(theme.info).xsmall().child(r.source.kind.label())),
                                    )
                                    .child(widgets::caption(
                                        [
                                            c.title.clone(),
                                            if folders && c.size > 0 { format!("download up to {}", size(c.size)) } else { size(c.size) },
                                            match (&self.pack, &c.fit) {
                                                (_, Fit::Good) => "fits this instance".into(),
                                                (Some(_), _) if folders => format!("updates come from new commits on {}", branch_of(&r.source.url)),
                                                (Some(_), _) => "Hopper checks it's a pack after download".into(),
                                                _ => "Hopper checks the jar after download".into(),
                                            },
                                        ]
                                        .into_iter()
                                        .filter(|s| !s.is_empty())
                                        .collect::<Vec<_>>()
                                        .join(" · "),
                                        cx,
                                    )),
                            )
                            .when(r.candidates.len() > 1, |d| {
                                d.child(
                                    Button::new("src-other")
                                        .ghost()
                                        .small()
                                        .label("Other file…")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.picking = true;
                                            cx.notify();
                                        })),
                                )
                            }),
                    );
                }
                // A branch is downloaded whole to build the pack.
                if let Some(c) = chosen.as_ref().filter(|c| folders && c.size > BIG) {
                    body = body.child(
                        widgets::notice_bar(theme.warning, IconName::TriangleAlert, cx).child(div().flex_1().min_w_0().text_sm().child(format!(
                            "This repo is big (up to {}). Hopper downloads it once to build the pack, and again for each update.",
                            size(c.size)
                        ))),
                    );
                }
                if !self.trusted(&r.source) && chosen.is_some() {
                    let by = chosen.as_ref().map(|c| c.author.clone()).filter(|a| !a.is_empty());
                    body = body.child(trust_note(&r.source.publisher, r.source.kind.label(), by, &theme));
                }
                // The same choice as Install's "for me only" in the browser.
                if let Some(b) = self.only_here_box(cx).filter(|_| chosen.is_some()) {
                    body = body.child(b);
                }

            }
        }
        body
    }
}

fn open(store: Entity<Store>, root: PathBuf, follow: Option<(String, String)>, link: String, window: &mut Window, cx: &mut App) {
    open_with(store, root, follow, None, link, window, cx)
}

fn open_with(
    store: Entity<Store>,
    root: PathBuf,
    follow: Option<(String, String)>,
    pack: Option<PackTarget>,
    link: String,
    window: &mut Window,
    cx: &mut App,
) {
    let form = cx.new(|cx| SourceForm::new(store, root, follow, pack, &link, window, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let f2 = form.clone();
        let (title, foot) = {
            let f = form.read(cx);
            (f.title(), f.footer(cx))
        };
        dialog
            .title(title)
            .w(rems(38.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(form.clone())
            .footer(foot)
            .on_ok(move |_, window, cx| SourceForm::ok(&f2, window, cx))
    });
}

/// Add content › "From GitHub or a link…". Asks to turn the setting on
/// first when it's off.
pub fn open_add(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    with_opt_in(store, &root.clone(), window, cx, move |store, window, cx| open(store, root.clone(), None, String::new(), window, cx));
}

/// Where the mods are: `Ok(true)` on a Hopper Server (the panel does the
/// work), `Ok(false)` on this PC. A server whose panel isn't paired any
/// more is neither, so nothing runs here for it by mistake.
fn on_panel(root: &Path) -> Result<bool, String> {
    if crate::store::on_hopper_server(root).is_some() {
        Ok(true)
    } else if hopper::hopperd::is_remote_root(root) {
        Err("That server's Hopper Server isn't paired with Hopper any more.".into())
    } else {
        Ok(false)
    }
}

/// Whether a mod's source is trusted, for the row's "Turn on updates":
/// on a Hopper Server the panel's word (no prompt when it didn't say),
/// else this PC's list.
pub fn trusted(root: &Path, file: &str, src: &sources::ModSource) -> bool {
    if crate::store::on_hopper_server(root).is_some() {
        return !Store::remote_source_untrusted(root, file).unwrap_or(false);
    }
    sources::trusted(src)
}

/// The Resource packs or Shaders tab's "From GitHub or a link…": a pack
/// of `class` into one of the instance's pack locations, `dest` (a folder
/// inside the instance, such as Paxi's) picked first when given.
pub fn open_add_pack(store: Entity<Store>, root: PathBuf, class: u32, dest: Option<String>, window: &mut Window, cx: &mut App) {
    // Packs go into folders on this PC; a Hopper Server adds them in its
    // own web UI.
    if hopper::hopperd::is_remote_root(&root) {
        return;
    }
    let Some(inst) = store.read(cx).instance(&root).cloned() else { return };
    let places: Vec<(String, PathBuf)> =
        hopper::packs::locations(&inst, class).into_iter().filter(|l| l.world.is_none()).map(|l| (l.label, l.dir)).collect();
    let picked = dest
        .map(|d| root.join(d))
        .and_then(|d| places.iter().position(|(_, p)| *p == d))
        .unwrap_or(0);
    with_opt_in(store, &root.clone(), window, cx, move |store, window, cx| {
        let pack = PackTarget { class, places: places.clone(), picked };
        open_with(store, root.clone(), None, Some(pack), String::new(), window, cx)
    });
}

fn what(class: u32) -> &'static str {
    match class {
        hopper::cf::CLASS_SHADERS => "shader pack",
        hopper::cf::CLASS_DATAPACKS => "data pack",
        _ => "resource pack",
    }
}

/// "1.20.x" of "owner/repo/tree/1.20.x/folder".
fn branch_of(url: &str) -> String {
    sources::tree::of_url(url).map(|t| t.branch).unwrap_or_default()
}

/// A mod's "Follow a source…" (also "Change source…").
pub fn open_follow(store: Entity<Store>, root: PathBuf, file: String, name: String, link: String, window: &mut Window, cx: &mut App) {
    // The jar's own links (its sources or issues page) suggest the repo.
    // On a Hopper Server the dialog asks the panel, which has the jar.
    let link = if link.is_empty() && !hopper::hopperd::is_remote_root(&root) {
        store
            .read(cx)
            .instance(&root)
            .and_then(|i| sources::suggest(i, &file))
            .unwrap_or_default()
    } else {
        link
    };
    with_opt_in(store, &root.clone(), window, cx, move |store, window, cx| {
        open(store, root.clone(), Some((file.clone(), name.clone())), link.clone(), window, cx)
    });
}

/// "Stop following": the mod goes back to where it came from.
pub fn unfollow(store: Entity<Store>, root: PathBuf, file: String, cx: &mut App) {
    match on_panel(&root) {
        Ok(true) => return store.read(cx).remote_source_unfollow(&root, &file),
        Ok(false) => {}
        Err(e) => return store.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::Notice(e, true))),
    }
    store.update(cx, |s, _| {
        s.spawn_instance_job(&root.clone(), format!("Stop following a source for {file}"), move |job| {
            let mut inst = hopper::instances::load(&root).ok_or_else(|| anyhow::anyhow!("the instance is gone"))?;
            hopper::sources::unfollow(&mut inst, &file)?;
            job.detail(format!("{file} no longer follows its source."));
            Ok(Msg::InstanceChanged(root))
        });
    });
}

/// Runs `then` when mods from links are allowed; otherwise explains and
/// offers to turn it on (Settings › Mod sources). On a Hopper Server it's
/// the panel's setting that counts, and only its owner changes that.
fn with_opt_in(
    store: Entity<Store>,
    root: &Path,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(Entity<Store>, &mut Window, &mut App) + 'static,
) {
    match on_panel(root) {
        Err(e) => return window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx),
        Ok(true) => {
            let r2 = root.to_path_buf();
            let ask = cx.background_spawn(async move { Store::remote_sources_allowed(&r2) });
            window
                .spawn(cx, async move |cx| {
                    let allowed = ask.await;
                    cx.update(|window, cx| match allowed {
                        Ok(true) => then(store, window, cx),
                        Ok(false) => window.push_notification(
                            Notification::error(
                                "Mods from GitHub and other links are off on this Hopper Server. Its owner can turn them on in its Settings › Mod sources.",
                            ),
                            cx,
                        ),
                        Err(e) => window.push_notification(Notification::error(format!("Couldn't reach the Hopper Server: {}", hopper::plain_error::plain(format!("{e:#}")))), cx),
                    })
                    .ok();
                })
                .detach();
            return;
        }
        Ok(false) => {}
    }
    if store.read(cx).settings().allow_sources {
        then(store, window, cx);
        return;
    }
    let then = std::rc::Rc::new(then);
    window.open_dialog(cx, move |dialog, window, _| {
        let (s, t) = (store.clone(), then.clone());
        dialog
            .title("Allow mods from GitHub and other links?")
            .w(rems(30.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(
                v_flex()
                    .gap_2()
                    .text_sm()
                    .child("Hopper can add mods from a GitHub release, a Maven repo, a Jenkins job or a download link, and keep them updated from there.")
                    .child("These files skip CurseForge's and Modrinth's checks. Hopper shows who publishes each one before it adds it, and never runs anything from a download.")
                    .child("You can turn this off again in Settings › Mod sources."),
            )
            .footer(footer("Turn on", true))
            .on_ok(move |_, window, cx| {
                s.update(cx, |st, cx| st.update_settings(|x| x.allow_sources = true, cx));
                let (s, t) = (s.clone(), t.clone());
                // The next dialog opens once this one has closed.
                window.defer(cx, move |window, cx| t(s, window, cx));
                true
            })
    });
}

/// "Turn on updates" for a mod whose source came with a pack, a share code
/// or a sync: the same once-per-source confirm as adding one. `file` is the
/// mod's jar: a Hopper Server trusts the source it keeps for it.
pub fn confirm_trust(store: Entity<Store>, root: PathBuf, file: String, src: sources::ModSource, window: &mut Window, cx: &mut App) {
    with_opt_in(store, &root.clone(), window, cx, move |store, window, cx| {
        let (src, root, file) = (src.clone(), root.clone(), file.clone());
        window.open_dialog(cx, move |dialog, window, cx| {
            let (s2, st, r2, f2) = (src.clone(), store.clone(), root.clone(), file.clone());
            let theme = cx.theme().clone();
            dialog
                .title(format!("Get updates from {}?", src.publisher))
                .w(rems(32.).to_pixels(window.rem_size()))
                .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child(format!(
                            "This mod came with a pack or a sync, pinned to the file its sender had. Hopper checks {} for updates once you say so.",
                            src.page()
                        )))
                        .child(trust_note(&src.publisher, src.kind.label(), None, &theme)),
                )
                .footer(footer("Trust and check for updates", true))
                .on_ok(move |_, window, cx| {
                    if crate::store::on_hopper_server(&r2).is_some() {
                        st.update(cx, |s, cx| {
                            s.remote_source_trust(&r2, &f2);
                            cx.notify();
                        });
                        return true;
                    }
                    if let Err(e) = sources::trust(&s2) {
                        window.push_notification(Notification::error(hopper::plain_error::plain(format!("{e:#}"))), cx);
                    }
                    st.update(cx, |s, cx| {
                        s.check_updates(&r2, true);
                        cx.notify();
                    });
                    true
                })
        });
    });
}

/// "Find sources for N unknown mods": each unknown jar with the repo its
/// own metadata links to, ticked when there is one, followed in one go.
pub struct FindForm {
    store: Entity<Store>,
    root: PathBuf,
    rows: Option<Vec<(sources::Unknown, bool)>>,
    /// The mods are on a Hopper Server: it reads the jars and follows.
    remote: bool,
    /// The panel couldn't list them: why.
    failed: Option<String>,
    /// "Follow for me only": kept out of what friends get.
    only_here: bool,
}

impl FindForm {
    /// Who the pack is shared with, when "for me only" is offered: the
    /// mods are on this PC and the pack is kept the same as friends
    /// ([`Store::changes_reach`]), as for one mod's Follow.
    fn offers_for_me(&self, cx: &App) -> Option<String> {
        if self.remote {
            return None;
        }
        self.store.read(cx).changes_reach(&self.root).map(|w| w.for_whom())
    }

    /// Whether the ticked box makes the batch "for me only".
    fn for_me(&self, cx: &App) -> bool {
        self.only_here && self.offers_for_me(cx).is_some()
    }

    fn new(store: Entity<Store>, root: PathBuf, cx: &mut Context<Self>) -> Self {
        let remote = crate::store::on_hopper_server(&root).is_some();
        if remote {
            let r2 = root.clone();
            cx.spawn(async move |this, cx| {
                let found = cx.background_spawn(async move { Store::remote_source_unknown(&r2) }).await;
                this.update(cx, |this, cx| {
                    match found {
                        Ok(found) => this.rows = Some(found.into_iter().map(|u| {
                            let on = u.link.is_some();
                            (u, on)
                        }).collect()),
                        Err(e) => this.failed = Some(format!("{e:#}")),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        } else if let Some(inst) = store.read(cx).instance(&root).cloned() {
            cx.spawn(async move |this, cx| {
                let found = cx.background_spawn(async move { sources::unknown_mods(&inst) }).await;
                this.update(cx, |this, cx| {
                    this.rows = Some(found.into_iter().map(|u| {
                        let on = u.link.is_some();
                        (u, on)
                    }).collect());
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        FindForm { store, root, rows: None, remote, failed: None, only_here: false }
    }

    fn picked(&self) -> Vec<(String, String)> {
        self.rows
            .iter()
            .flatten()
            .filter(|(u, on)| *on && u.link.is_some())
            .map(|(u, _)| (u.file_name.clone(), u.link.clone().unwrap_or_default()))
            .collect()
    }

    fn ok(form: &Entity<Self>, cx: &mut App) -> bool {
        let this = form.read(cx);
        let picked = this.picked();
        if picked.is_empty() {
            return false;
        }
        let (store, root) = (this.store.clone(), this.root.clone());
        if this.remote {
            store.read(cx).remote_source_adopt_many(&root, picked);
            return true;
        }
        let n = picked.len();
        let only_here = this.for_me(cx);
        store.update(cx, |s, _| {
            let title = format!("Finding sources for {}{}", hopper::words::count(n, "mod"), if only_here { ", only on this PC" } else { "" });
            s.spawn_instance_job(&root.clone(), title, move |job| {
                let mut inst = hopper::instances::load(&root).ok_or_else(|| anyhow::anyhow!("the instance is gone"))?;
                let mut done = 0;
                for (i, (file, link)) in picked.iter().enumerate() {
                    job.check_cancelled()?;
                    job.counted(i, n, hopper::jobs::Unit::Mods);
                    job.detail(format!("{file}: {link}"));
                    // Each source is asked once; answers are cached, so a
                    // batch stays inside GitHub's limits.
                    match sources::plan_adopt(&inst, file, link, false) {
                        Ok(a) => {
                            sources::trust(&a.source)?;
                            sources::adopt_with(&mut inst, file, &a, only_here)?;
                            done += 1;
                        }
                        Err(e) => job.note(format!("{file}: {e:#}")),
                    }
                }
                job.detail(if n == 1 { format!("{done} of 1 mod follows a source now.") } else { format!("{done} of {n} mods follow a source now.") });
                Ok(Msg::InstanceChanged(root))
            });
        });
        true
    }
}

impl Render for FindForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if let Some(e) = &self.failed {
            return v_flex().child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(Icon::new(IconName::CircleX).small())
                    .child(div().flex_1().child(e.clone())),
            );
        }
        let Some(rows) = &self.rows else {
            return v_flex().gap_2().child(widgets::skeleton_rows(3, rems(2.5), cx));
        };
        if rows.is_empty() {
            return v_flex().child(widgets::caption("Every mod here is from CurseForge, Modrinth or a source already.", cx));
        }
        let with = rows.iter().filter(|(u, _)| u.link.is_some()).count();
        // The same choice as one mod's Follow: the pack is kept the same as friends.
        let for_me = self.offers_for_me(cx).map(|who| {
            Checkbox::new("find-only-here")
                .small()
                .label(format!("Follow for me only: not shared with {who}"))
                .checked(self.only_here)
                .on_click(cx.listener(|this, v: &bool, _, cx| {
                    this.only_here = *v;
                    cx.notify();
                }))
        });
        v_flex()
            .gap_2()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                format!(
                    "{with} of {} mods link to their GitHub page in their own files. Tick the ones to follow; each mod stays as it is, and later releases show in Updates.",
                    rows.len()
                ),
            ))
            .child(v_flex().gap_0p5().children(rows.iter().enumerate().map(|(i, (u, on))| {
                let has = u.link.is_some();
                let row = h_flex()
                    .id(("find-src", i))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(px(crate::theme::RADIUS))
                    .child(
                        Checkbox::new(("find-ck", i))
                            .small()
                            .checked(*on && has)
                            .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                // A jar with no link has nothing to follow.
                                if let Some(r) = this.rows.as_mut().and_then(|r| r.get_mut(i))
                                    && r.0.link.is_some()
                                {
                                    r.1 = *v;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(u.name.clone()))
                            .child(div().text_xs().truncate().text_color(theme.muted_foreground).child(u.file_name.clone())),
                    )
                    .child(match &u.link {
                        Some(l) => div()
                            .text_xs()
                            .truncate()
                            .max_w(rems(16.))
                            .child(l.trim_start_matches("https://github.com/").to_string())
                            .into_any_element(),
                        None => div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("No link in the jar")
                            .into_any_element(),
                    });
                widgets::row_hover(row, cx).into_any_element()
            })))
            .children(for_me)
    }
}

/// Opens "Find sources for N unknown mods".
pub fn open_find(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    with_opt_in(store, &root.clone(), window, cx, move |store, window, cx| {
        let form = cx.new(|cx| FindForm::new(store.clone(), root.clone(), cx));
        window.open_dialog(cx, move |dialog, window, cx| {
            let f2 = form.clone();
            let (n, for_me) = (form.read(cx).picked().len(), form.read(cx).for_me(cx));
            dialog
                .title("Find sources for unknown mods")
                .w(rems(38.).to_pixels(window.rem_size()))
                .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
                .child(form.clone())
                .footer(footer(
                    match (n == 1, for_me) {
                        (true, false) => "Follow 1 source",
                        (false, false) => "Follow sources",
                        (true, true) => "Follow 1 source for me only",
                        (false, true) => "Follow for me only",
                    },
                    n > 0,
                ))
                .on_ok(move |_, _, cx| FindForm::ok(&f2, cx))
        });
    });
}
