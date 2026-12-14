//! Versions and changelogs of a modpack or one of its mods: what changed up
//! to the newest version, the installed one, and every other version to
//! switch to.

use crate::files_changes;
use crate::store::Store;
use crate::widgets::{self, Clickable as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::cf;
use hopper::file_age::Age;
use hopper::install::{ChangelogEntry, Update};
use hopper::instances::Instance;
use hopper::server::ServerInfo;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use crate::widgets::{DIALOG_TOP, dialog_room};

pub struct VersionsView {
    store: Entity<Store>,
    /// The instance this mod or pack belongs to, or the target instance when
    /// opened from Browse / Mod Peek.
    root: Option<PathBuf>,
    project_id: u64,
    pack: bool,
    name: String,
    icon: String,
    from: String,
    installed_file: u64,
    /// A locked mod: its version can't be changed until it's unlocked.
    locked: bool,
    /// The pending update's file name.
    to: Option<String>,
    /// A specific file the user clicked Changelog on (e.g. in Mod Peek's Files
    /// tab): expanded automatically if it's in "Other versions".
    focus: Option<cf::File>,
    /// Custom install handler for uninstalled browse items (resolves deps,
    /// handles modpacks, etc.).
    on_install: Option<std::sync::Arc<dyn Fn(cf::File, &mut Window, &mut App) + Send + Sync>>,
    entries: Option<Result<Vec<(ChangelogEntry, SharedString)>, String>>,
    all: Vec<cf::File>,
    /// Changelogs of other versions, opened on demand.
    others: HashMap<u64, Option<Result<hopper::changelog_trim::Trimmed, String>>>,
    /// Cards whose "Earlier versions" row is open, by file name.
    earlier_open: std::collections::HashSet<String>,
    /// Cards whose long changelog is open, by file name. Only the newest
    /// card's is open at first: a long changelog is built, laid out and
    /// painted on every frame of a scroll, so a dozen of them lagged.
    cl_open: std::collections::HashSet<String>,
    /// What each card's text works out to (visible, same as a newer card, how
    /// it shows). Reading a changelog this way costs a pass over its text per
    /// card, so it's done once per set of entries, not on every frame.
    card_info: Vec<CardInfo>,
    /// Server mode: the pack's versions for a server paired with it, which
    /// updates from the pack's server packs.
    server: Option<ServerMode>,
}

/// The facts about one card's changelog that need a pass over its text.
#[derive(Clone)]
struct CardInfo {
    /// Which entry this was read from (name and text length), to see when
    /// the entries changed under it.
    name: String,
    md_len: usize,
    /// The text has something to read.
    visible: bool,
    /// The name of a newer card with the same notes.
    same: Option<String>,
    mode: Shown,
    lines: usize,
}

impl CardInfo {
    fn read(entries: &[(ChangelogEntry, SharedString)]) -> Vec<CardInfo> {
        use hopper::changelog_trim as t;
        entries
            .iter()
            .enumerate()
            .map(|(i, (e, md))| {
                let same = t::same_notes(md, entries[..i].iter().map(|(n, m)| (n.name.as_str(), m.as_ref())));
                CardInfo {
                    name: e.name.clone(),
                    md_len: md.len(),
                    visible: t::has_visible_text(md),
                    mode: if same.is_some() { Shown::Whole } else { Shown::of(i == 0, md) },
                    same,
                    lines: t::text_lines(md),
                }
            })
            .collect()
    }

    fn matches(info: &[CardInfo], entries: &[(ChangelogEntry, SharedString)]) -> bool {
        info.len() == entries.len() && info.iter().zip(entries).all(|(i, (e, md))| i.name == e.name && i.md_len == md.len())
    }
}

/// A server whose pack's versions are shown. `installed_file` is then the
/// pack version the server is on.
#[derive(Clone)]
struct ServerMode {
    info: ServerInfo,
    inst: Instance,
    /// Hopper recorded the server's pack version (it built or updated the
    /// server from a server pack). Without, the list starts at the
    /// instance's version.
    known: bool,
}

impl VersionsView {
    fn load(&mut self, update: Option<cf::File>, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let Some(inst) = self.store.read(cx).instance(&root).cloned() else {
            return;
        };
        let (pid, installed, pack) = (self.project_id, self.installed_file, self.pack);
        let server = self.server.as_ref().map(|m| m.info.clone());
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    // A server: start from the version it's on (read from
                    // its folder or its Hopper Server), up to the newest of
                    // the pack's update and the instance's own version.
                    let marker = server.as_ref().and_then(hopper::server_pack_update::recorded_on);
                    let on = marker.as_ref().map_or(0, |m| m.pack_file_id);
                    let installed = if on != 0 { on } else { installed };
                    // File ids only order CurseForge files (`file_age`); for the
                    // other sources the offer is the source's own newer release.
                    let have = Age::installed(&inst, pid, installed, &[]);
                    let on_inst = Age::of_id(inst_file(&inst));
                    let mut update = update;
                    if server.is_some() && installed != inst_file(&inst) && on_inst.newer_than(&Age::of_id(installed)) {
                        if update.as_ref().is_none_or(|u| on_inst.newer_than(&u.age())) {
                            update = hopper::source::file(pid, inst_file(&inst)).ok().or(update);
                        }
                    }
                    let update = update.filter(|u| !have.id_orders() || u.age().newer_than(&have));
                    hopper::install::changelogs_for_offer(&inst, pid, installed, update.as_ref(), pack)
                        .map(|(entries, all, offer)| ((entries, all), installed, on != 0, offer))
                })
                .await;
            this.update(cx, |this, cx| {
                let r = r.map(|(r, installed, known, offer)| {
                    if let Some(m) = this.server.as_mut() {
                        m.known = known;
                        this.installed_file = installed;
                        if let Some(f) = r.1.iter().find(|f| f.id == installed) {
                            this.from = f.display_name.clone();
                        }
                    }
                    // The header button, the target card and the instance's
                    // other update labels all name the newest fitting file,
                    // not the one a stale check kept.
                    this.to = offer.as_ref().map(|f| f.file_name.clone());
                    if let (Some(f), Some(root)) = (offer, this.root.clone())
                        && pack
                    {
                        this.store.update(cx, |s, cx| {
                            if s.note_pack_update(&root, &f) {
                                cx.notify();
                            }
                        });
                    }
                    r
                });
                let mut open_focus: Option<cf::File> = None;
                this.entries = Some(match r {
                    Ok((entries, mut all)) => {
                        // Server packs are separate downloads, not versions.
                        all.retain(|f| f.is_server_pack != Some(true));
                        if !pack
                            && let Some(root) = this.root.clone()
                        {
                            let files = all.clone();
                            this.store.update(cx, |s, cx| {
                                if s.note_update(&root, &files, pid) {
                                    cx.notify();
                                }
                            });
                        }
                        if let Some(focus) = this.focus.take() {
                            let in_entries = entries.iter().any(|e| e.name == focus.display_name);
                            if in_entries {
                                // The one they asked for opens, long or not.
                                this.cl_open.insert(focus.display_name.clone());
                            } else {
                                let target = match all.iter().find(|f| f.id == focus.id) {
                                    Some(f) => f.clone(),
                                    None => {
                                        all.push(focus.clone());
                                        focus
                                    }
                                };
                                open_focus = Some(target);
                            }
                        }
                        this.all = all;
                        Ok(entries
                            .into_iter()
                            .map(|e| {
                                let md = hopper::richtext::to_markdown(&e.blocks).into();
                                (e, md)
                            })
                            .collect())
                    }
                    Err(e) => Err(format!("{e:#}")),
                });
                if let Some(f) = open_focus {
                    this.open_other(f, cx);
                } else {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Loads one focused file's changelog and the project's version list for a
    /// mod or pack that isn't installed in an instance.
    fn load_browse(&mut self, file: cf::File, all_files: Vec<cf::File>, class: u32, cx: &mut Context<Self>) {
        let inst = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r).cloned());
        let (pid, pack) = (self.project_id, self.pack);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let blocks = hopper::source::changelog(&file)?;
                    let mut all = if !all_files.is_empty() {
                        all_files
                    } else if let Some(inst) = &inst {
                        let loader = if !pack && class == cf::CLASS_MODS {
                            hopper::install::loader_of(inst)
                        } else {
                            cf::Loader::Any
                        };
                        hopper::source::files_checked(pid, &inst.game_version, loader, hopper::sources::Check::Manual)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    all.retain(|f| f.is_server_pack != Some(true));
                    if !all.iter().any(|f| f.id == file.id) {
                        all.insert(0, file.clone());
                    }
                    let entry = ChangelogEntry {
                        name: file.display_name.clone(),
                        date: file.file_date.clone(),
                        release: file.release_name(),
                        blocks,
                        earlier: String::new(),
                        earlier_count: 0,
                        installed: false,
                    };
                    anyhow::Ok((vec![entry], all))
                })
                .await;
            this.update(cx, |this, cx| {
                this.entries = Some(match r {
                    Ok((entries, all)) => {
                        this.all = all;
                        Ok(entries
                            .into_iter()
                            .map(|e| {
                                let md = hopper::richtext::to_markdown(&e.blocks).into();
                                (e, md)
                            })
                            .collect())
                    }
                    Err(e) => Err(format!("{e:#}")),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_other(&mut self, f: cf::File, cx: &mut Context<Self>) {
        if self.others.contains_key(&f.id) {
            self.others.remove(&f.id);
            cx.notify();
            return;
        }
        self.others.insert(f.id, None);
        cx.spawn(async move |this, cx| {
            let id = f.id;
            let r = cx
                .background_spawn(async move {
                    let md = hopper::richtext::to_markdown(&hopper::source::changelog(&f)?);
                    // Only its own version's notes; the repeats go behind "Earlier versions".
                    anyhow::Ok(hopper::changelog_trim::trim_file(&md, &f))
                })
                .await
                .map_err(|e| format!("{e:#}"));
            this.update(cx, |this, cx| {
                this.others.insert(id, Some(r));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn install(view: &Entity<Self>, file: cf::File, window: &mut Window, cx: &mut App) {
        let v = view.read(cx);
        if let Some(cb) = v.on_install.clone() {
            window.close_dialog(cx);
            cb(file, window, cx);
            return;
        }
        let Some(root) = v.root.clone() else { return };
        let (store, pack) = (v.store.clone(), v.pack);
        let (project_id, name, from) = (v.project_id, v.name.clone(), v.from.clone());
        if let Some(m) = v.server.clone() {
            // The server pack dialog shows what changes, then updates.
            window.close_dialog(cx);
            crate::pack_update::open_server_to(store, m.info, m.inst, Some(file), window, cx);
            return;
        }
        if pack {
            window.close_dialog(cx);
            crate::pack_update::switch(store, root, file, window, cx);
            return;
        } else {
            let u = Update {
                project_id,
                name,
                from,
                file,
            };
            crate::addons::run_updates_toasted(&store, &root, vec![u], window, cx);
        }
        window.close_dialog(cx);
    }

    /// Why `f` can't be installed on the server right now, if it can't.
    fn server_block(&self, f: &cf::File, cx: &App) -> Option<&'static str> {
        let m = self.server.as_ref()?;
        if crate::rigsync::server_online(self.store.read(cx), None, &m.info.root) {
            Some("Stop the server first")
        } else if !f.has_server_files() {
            Some("No server pack for this version, so the server can't change to it")
        } else {
            None
        }
    }

    /// The settings key for Clean update or Keep my changes: the server's
    /// own choice in server mode.
    fn mode_root(&self) -> Option<&Path> {
        self.server
            .as_ref()
            .map(|m| m.info.root.as_path())
            .or(self.root.as_deref())
    }

    /// The collapsed "Earlier versions (N)" row of a card, with the cut text
    /// under it when open. `key` names the card.
    fn earlier_row(&self, key: String, t: &hopper::changelog_trim::Trimmed, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let open = self.earlier_open.contains(&key);
        let k2 = key.clone();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .id(ElementId::Name(format!("earlier:{key}").into()))
                    .gap_1()
                    .clickable(cx)
                    .child(
                        Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(widgets::caption(format!("Earlier versions ({})", t.earlier_count), cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.earlier_open.remove(&k2) {
                            this.earlier_open.insert(k2.clone());
                        }
                        cx.notify();
                    })),
            )
            .when(open, |c| {
                c.child(self.changelog(
                    ElementId::Name(format!("earlier-cl:{key}").into()),
                    t.earlier.clone().into(),
                    None,
                    cx,
                ))
            })
            .into_any_element()
    }

    /// What a card with no changelog needs to compare its version's files.
    fn files_ctx(&self, f: &cf::File, cx: &App) -> files_changes::Ctx {
        let installed = self.root.as_ref().and_then(|root| {
            let inst = self.store.read(cx).instance(root)?;
            inst.addons
                .iter()
                .find(|a| a.project_id == self.project_id)
                .map(|a| (a.file_id, inst.addon_path(a)))
        });
        files_changes::Ctx {
            store: self.store.clone(),
            project_id: self.project_id,
            file: f.clone(),
            all: self.all.clone(),
            root: self.root.clone(),
            installed,
        }
    }

    /// A version's changelog; with none (a mod's version), the notice or the
    /// files' changes in its place.
    fn changelog_for(&self, id: ElementId, md: SharedString, file: Option<&cf::File>, shown: &HashMap<u64, bool>, cut: Option<usize>, cx: &App) -> AnyElement {
        if let Some(f) = file.filter(|_| !self.pack && !hopper::changelog_trim::has_visible_text(&md)) {
            let ctx = self.files_ctx(f, cx);
            return files_changes::card(&ctx, shown.get(&f.id).copied().unwrap_or(false), id, cx);
        }
        self.changelog(id, md, cut, cx)
    }

    fn changelog(&self, id: ElementId, md: SharedString, cut: Option<usize>, cx: &App) -> AnyElement {
        let (store, root) = (self.store.clone(), self.root.clone());
        changelog_view_cut(
            id,
            md,
            cut,
            &self.store,
            move |url, window, cx| match &root {
                Some(root) => open_link(&store, root, url, window, cx),
                None => cx.open_url(url),
            },
            cx,
        )
    }
}

/// How a card in a list of versions shows its changelog. Every line of every
/// changelog on the page is built, laid out and painted on every frame of a
/// scroll, off screen too, so a dozen long ones made the dialog crawl. A
/// card's cost is therefore bounded: short text is shown whole; a long one
/// folds behind a "Show changelog" row (every card but the newest), or
/// shows its first lines over a "Show all" row (the newest).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Shown {
    Whole,
    /// Nothing but a row, until opened.
    Folded,
    /// The first lines and a row to show the rest.
    Preview,
}

impl Shown {
    /// How a changelog shows by default: `first` is the newest card.
    pub(crate) fn of(first: bool, md: &str) -> Shown {
        use hopper::changelog_trim as t;
        if !t::has_visible_text(md) {
            Shown::Whole
        } else if first {
            if t::text_lines(md) > t::CLIP_OVER { Shown::Preview } else { Shown::Whole }
        } else if t::is_short(md) {
            Shown::Whole
        } else {
            Shown::Folded
        }
    }

    /// Whether the changelog text is built at all, `open` being the card's
    /// toggle.
    pub(crate) fn builds(self, open: bool) -> bool {
        self != Shown::Folded || open
    }

    /// How many lines of it to build: the preview's while it is shut.
    pub(crate) fn cut(self, open: bool) -> Option<usize> {
        (self == Shown::Preview && !open).then_some(hopper::changelog_trim::PREVIEW_LINES)
    }
}

/// The row that opens and closes a long changelog: "Show changelog · 60
/// lines" / "Hide changelog" on a folded one, "Show all 60 lines" / "Show
/// fewer lines" under a preview. `id` names the card.
pub(crate) fn fold_row(
    id: String,
    shown: Shown,
    open: bool,
    lines: usize,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let lines = hopper::words::count(lines, "line");
    let label = match (shown, open) {
        (Shown::Preview, false) => format!("Show all {lines}"),
        (Shown::Preview, true) => "Show fewer lines".to_string(),
        (_, false) => format!("Show changelog · {lines}"),
        (_, true) => "Hide changelog".to_string(),
    };
    h_flex()
        .id(ElementId::Name(format!("fold:{id}").into()))
        .gap_1()
        .clickable(cx)
        .child(
            Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                .small()
                .text_color(cx.theme().muted_foreground),
        )
        .child(widgets::caption(label, cx))
        .on_click(on_click)
}

/// The top of a versions / changelog dialog: the mod's icon and name over a
/// small line. Shared by the all-versions dialog and the one-version one.
pub(crate) fn mod_header(icon: Option<&Path>, name: String, line: String, cx: &App) -> Div {
    // The name wraps rather than cut off; the line may truncate.
    h_flex()
        .gap_3()
        .child(widgets::thumb(icon, rems(2.5), cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().font_semibold().child(name))
                .child(widgets::caption(line, cx).text_xs()),
        )
}

/// A version's card: the box every changelog dialog puts a version in.
pub(crate) fn version_card(target: bool, installed: bool, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if target { theme.primary } else { theme.border })
        .when(installed, |c| c.bg(theme.list_active))
}

/// A card's first line: the version's name and its Release / Beta chip
/// (more chips go after it, wrapping rather than cut off).
pub(crate) fn version_title(name: String, release: &'static str, cx: &App) -> Div {
    h_flex()
        .flex_wrap()
        .gap_x_2()
        .gap_y_1()
        .child(div().min_w_0().font_semibold().child(name))
        .child(widgets::chip(cx.theme().muted_foreground).child(release))
}

/// A card's date.
pub(crate) fn version_date(date: &str, cx: &App) -> Div {
    widgets::caption(hopper::time::relative(date), cx).text_xs().flex_none()
}

/// One version's changelog (markdown), in English when it was translated;
/// `on_link` handles a clicked link. Shared by every changelog list.
pub(crate) fn changelog_view(
    id: ElementId,
    md: SharedString,
    store: &Entity<Store>,
    on_link: impl Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    cx: &App,
) -> AnyElement {
    changelog_view_cut(id, md, None, store, on_link, cx)
}

/// [`changelog_view`] of only the first `cut` lines (a preview), cut from
/// the text as shown, so a translation previews too.
pub(crate) fn changelog_view_cut(
    id: ElementId,
    md: SharedString,
    cut: Option<usize>,
    store: &Entity<Store>,
    on_link: impl Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    cx: &App,
) -> AnyElement {
    if !hopper::changelog_trim::has_visible_text(&md) {
        return widgets::caption(hopper::changelog_trim::NO_CHANGELOG, cx)
            .italic()
            .into_any_element();
    }
    let (id, md) = match store.read(cx).translations().shown(&md) {
        Some(en) => (ElementId::Name(format!("{id}:en").into()), en),
        None => (id, md),
    };
    let (id, md) = match cut {
        Some(n) => (ElementId::Name(format!("{id}:cut").into()), SharedString::from(hopper::changelog_trim::preview(&md, n))),
        None => (id, md),
    };
    // The list around it scrolls; the text must not catch the wheel.
    widgets::changelog_text(id, &md, cx)
        .on_link_click(widgets::link_handler(std::sync::Arc::new(on_link), true))
        .into_any_element()
}

impl Render for VersionsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Versions with no changelog: compare their files when the setting is
        // on (a few per open dialog), else the card offers to.
        let mut files_shown: HashMap<u64, bool> = HashMap::new();
        if let Some(Ok(entries)) = &self.entries
            && !CardInfo::matches(&self.card_info, entries)
        {
            self.card_info = CardInfo::read(entries);
        }
        if !self.pack {
            let mut used = 0;
            let mut want: Vec<cf::File> = Vec::new();
            if let Some(Ok(entries)) = &self.entries {
                for (i, (e, _)) in entries.iter().enumerate() {
                    if !self.card_info[i].visible
                        && let Some(f) = self.all.iter().find(|f| f.display_name == e.name)
                    {
                        want.push(f.clone());
                    }
                }
            }
            for f in self.all.iter() {
                if let Some(Some(Ok(t))) = self.others.get(&f.id)
                    && !hopper::changelog_trim::has_visible_text(&t.newer)
                {
                    want.push(f.clone());
                }
            }
            for f in want {
                let ctx = self.files_ctx(&f, cx);
                files_shown.insert(f.id, files_changes::ensure(&ctx, &mut used, cx));
            }
        }
        // The list scrolls inside what's left of the window under the
        // dialog's title and this header, so every version can be reached.
        let total_h = dialog_room(window).max(window.rem_size() * 16.);
        let store = self.store.read(cx);
        let theme = &cx.theme().clone();
        let icon = store.image(&self.icon).map(Path::to_path_buf);
        let installed_mode = self.installed_file != 0;
        let line = match (&self.server, &self.to) {
            (Some(_), _) if self.entries.is_none() => "Reading the server's version".to_string(),
            (Some(m), _) if !m.known => format!("Your instance: {} · the server's version isn't recorded", self.from),
            (Some(_), Some(to)) => format!("On the server: {}  →  {to}", self.from),
            (Some(_), None) => format!("On the server: {}", self.from),
            (None, _) if !installed_mode => self.from.clone(),
            (None, Some(to)) => format!("{}  →  {to}", self.from),
            (None, None) => format!("Installed: {}", self.from),
        };
        // The name wraps rather than cut off; the file line may truncate.
        let header = mod_header(icon.as_deref(), self.name.clone(), line, cx);
        let lock_note = (self.locked && self.root.is_some()).then(|| {
            let (store, root, file) = (self.store.clone(), self.root.clone().unwrap(), self.from.clone());
            h_flex()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius_lg)
                .bg(theme.muted)
                .child(Icon::new(IconName::Lock).small().text_color(theme.muted_foreground))
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .child("Locked: Hopper and CurseForge keep this version. Unlock it to update or switch."),
                )
                .child(
                    Button::new("unlock")
                        .small()
                        .outline()
                        .icon(IconName::LockOpen)
                        .label("Unlock")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            crate::addons::set_locks(&store, root.clone(), vec![file.clone()], false, window, cx);
                            this.locked = false;
                            cx.notify();
                        })),
                )
        });
        let locked = self.locked;
        let server_mode = self.server.is_some();
        // The server's own version, when Hopper recorded it.
        let server_known = self.server.as_ref().is_some_and(|m| m.known);
        let inst_on = self.server.as_ref().map_or(0, |m| inst_file(&m.inst));
        let body: AnyElement = match &self.entries {
            None => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Fetching versions", cx))
                .into_any_element(),
            Some(Err(e)) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(e.clone())
                .into_any_element(),
            Some(Ok(entries)) => {
                let shown: std::collections::HashSet<&str> =
                    entries.iter().map(|(e, _)| e.name.as_str()).collect();
                // Without an update offer (a locked mod has none) newer files
                // are only in "Other versions"; count them too.
                // Which files are newer: not by file id, which only orders
                // CurseForge files (a GitHub file's id is a hash).
                let have = if installed_mode {
                    match self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)) {
                        Some(inst) => Age::installed(inst, self.project_id, self.installed_file, &self.all),
                        None => Age::of_id_in(self.installed_file, &self.all),
                    }
                } else {
                    Age::of_id(0)
                };
                let newer_others: Vec<&cf::File> = if installed_mode {
                    self.all
                        .iter()
                        .filter(|f| f.age().newer_than(&have) && !shown.contains(f.display_name.as_str()))
                        .collect()
                } else {
                    Vec::new()
                };
                let behind = if installed_mode {
                    entries.iter().filter(|(e, _)| !e.installed).count() + newer_others.len()
                } else {
                    0
                };
                let status = if !installed_mode {
                    match self.all.len() {
                        1 => "1 version".to_string(),
                        n => format!("{n} versions"),
                    }
                } else {
                    match behind {
                        0 => "Up to date".to_string(),
                        1 => "1 version behind".to_string(),
                        n => format!("{n} versions behind · newest first"),
                    }
                };
                let can_install = installed_mode || self.on_install.is_some();
                let latest = if installed_mode {
                    self.all
                        .iter()
                        .find(|f| Some(&f.file_name) == self.to.as_ref())
                        .or_else(|| hopper::file_age::newest(newer_others.iter().copied()))
                        .cloned()
                } else if self.on_install.is_some() {
                    entries
                        .first()
                        .and_then(|(e, _)| self.all.iter().find(|f| f.display_name == e.name))
                        .cloned()
                } else {
                    None
                };
                let others: Vec<cf::File> = self
                    .all
                    .iter()
                    .filter(|f| !shown.contains(f.display_name.as_str()))
                    .cloned()
                    .collect();
                let cards = entries.iter().enumerate().map(|(i, (e, md))| {
                    let target = i == 0 && !e.installed;
                    // The same text as a newer card: say so, don't repeat it.
                    // A long changelog folds, or previews if it is the newest,
                    // until opened (or it is the one asked for).
                    let CardInfo { same, mode, lines, .. } = self.card_info[i].clone();
                    let is_same = same.is_some();
                    let open = self.cl_open.contains(&e.name);
                    let toggle = |cx: &Context<Self>| {
                        let key = e.name.clone();
                        fold_row(
                            e.name.clone(),
                            mode,
                            open,
                            lines,
                            cx.listener(move |this, _, _, cx| {
                                if !this.cl_open.remove(&key) {
                                    this.cl_open.insert(key.clone());
                                }
                                cx.notify();
                            }),
                            cx,
                        )
                    };
                    let file =self.all.iter().find(|f| f.display_name == e.name).cloned();
                    let view = cx.entity();
                    // The installed one: the same file again, to get back
                    // what it ships (a pack's configs, a mod's jar).
                    let pack = self.pack;
                    let block = file.as_ref().and_then(|f| self.server_block(f, cx));
                    let reinstall = file.clone().filter(|_| e.installed).map(|f| {
                        let view = view.clone();
                        Button::new(SharedString::from(format!("reinstall:{}", f.id)))
                            .small()
                            .outline()
                            .icon(IconName::RotateCcw)
                            .label("Reinstall")
                            .tooltip(if server_mode {
                                "Install this server pack again: shows every file on the server that differs from it"
                            } else if pack {
                                "Install this version again: lists every config that differs from the pack's so you can reset it, and puts back missing files"
                            } else {
                                "Download this version again in place of the installed file"
                            })
                            .disabled(locked || block.is_some())
                            .when_some(block, |b, t| b.tooltip(t))
                            .on_click(move |_, window, cx| VersionsView::install(&view, f.clone(), window, cx))
                    });
                    // Named by what it does: newer than installed updates;
                    // uninstalled browse installs.
                    let action = file.clone().filter(|_| !e.installed && can_install).map(|f| {
                        let b = Button::new(SharedString::from(format!("install:{}", f.id)))
                            .small()
                            .icon(IconName::Download)
                            .label(if installed_mode {
                                format!("Update to {}", version_label(&f))
                            } else {
                                format!("Install {}", version_label(&f))
                            });
                        // The one filled button is the header's "Update to" / "Install".
                        b.outline()
                            .disabled(locked || block.is_some())
                            .when_some(block, |b, t| b.tooltip(t))
                            .on_click(move |_, window, cx| VersionsView::install(&view, f.clone(), window, cx))
                    });
                    // Two lines: the version's name and tags (wrapping, never
                    // cut off), then its date and buttons.
                    version_card(target, e.installed, cx)
                        .child(
                            version_title(e.name.clone(), e.release, cx)
                                .when(e.installed && (!server_mode || server_known), |r| {
                                    r.child(widgets::chip(theme.success).child(if server_mode { "On the server" } else { "Installed" }))
                                })
                                .when(server_mode && file.as_ref().is_some_and(|f| f.id == inst_on), |r| {
                                    r.child(widgets::chip(theme.muted_foreground).child("Your instance"))
                                })
                                .when(pack && file.as_ref().is_some_and(|f| f.has_server_files()), |r| {
                                    r.child(widgets::server_files_chip(format!("srv-card-{i}"), cx))
                                })
                                .when(server_mode && file.as_ref().is_some_and(|f| !f.has_server_files()), |r| {
                                    r.child(no_server_chip(format!("nosrv-card-{i}"), cx))
                                }),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_2()
                                .child(version_date(&e.date, cx))
                                .child(div().flex_1())
                                .children(action)
                                .children(reinstall)
                                .when(e.installed && !pack && self.root.is_some(), |r| {
                                    let (store, root, pid, from) = (
                                        self.store.clone(),
                                        self.root.clone().unwrap(),
                                        self.project_id,
                                        self.from.clone(),
                                    );
                                    let (s2, r2, f2) = (store.clone(), root.clone(), from.clone());
                                    r.child(
                                        Button::new("edit-config")
                                            .small()
                                            .ghost()
                                            .icon(IconName::Pencil)
                                            .label("Edit config")
                                            .tooltip("Edit this mod's config: its settings, or the file as text")
                                            .on_click(move |_, window, cx| {
                                                crate::config_editor::open_for_mod(s2.clone(), r2.clone(), pid, f2.clone(), window, cx)
                                            }),
                                    )
                                    .child(
                                        Button::new("reset-config")
                                            .small()
                                            .ghost()
                                            .icon(IconName::Settings2)
                                            .label("Reset config")
                                            .tooltip("Reset config: remove this mod's config files so it writes fresh defaults (undo from History)")
                                            .on_click(move |_, window, cx| {
                                                open_reset_config(store.clone(), root.clone(), pid, from.clone(), window, cx)
                                            }),
                                    )
                                }),
                        )
                        .when(mode == Shown::Folded, |c| c.child(toggle(cx)))
                        .when(mode.builds(open), |c| {
                            c.child(match same {
                                Some(n) => widgets::caption(format!("Same notes as {n}"), cx)
                                    .italic()
                                    .into_any_element(),
                                None => self.changelog_for(
                                    ElementId::Name(format!("cl:{}", e.name).into()),
                                    md.clone(),
                                    file.as_ref(),
                                    &files_shown,
                                    mode.cut(open),
                                    cx,
                                ),
                            })
                        })
                        .when(mode == Shown::Preview, |c| c.child(toggle(cx)))
                        // What the installed version already had, cut from
                        // this card; still there behind a click.
                        .when(e.earlier_count > 0 && !is_same && mode.builds(open), |c| {
                            let t = hopper::changelog_trim::Trimmed {
                                earlier: e.earlier.clone(),
                                earlier_count: e.earlier_count,
                                ..Default::default()
                            };
                            c.child(self.earlier_row(e.name.clone(), &t, cx))
                        })
                }).collect::<Vec<_>>();
                let clean = self
                    .mode_root()
                    .is_some_and(|r| self.store.read(cx).settings().clean_update(r));
                // Long lists build only the cards in view; an open card
                // (its changelog wraps) is built whole and splits the list.
                let k = OtherCtx { installed_mode, have: have.clone(), server_mode, inst_on, clean, locked, can_install, files_shown: files_shown.clone() };
                let other_cards = self.other_cards(others, k, cx);
                let view = cx.entity();
                // The target has no server pack yet while other versions of
                // this pack do: someone hosting from it should know before
                // updating.
                let no_server = self.pack
                    && behind > 0
                    && latest.as_ref().is_some_and(|f| !f.has_server_files())
                    && self.all.iter().any(|f| f.has_server_files());
                let latest_has_server = latest.as_ref().is_some_and(|f| f.has_server_files());
                // Packs: how Update and Roll back treat your changes,
                // remembered for this instance.
                let mode = (self.pack && installed_mode)
                    .then(|| self.mode_root().map(|r| r.to_string_lossy().to_string()))
                    .flatten()
                    .map(|key| {
                        crate::pack_update::mode_tabs("pack-mode", clean)
                            .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                                let key = key.clone();
                                this.store.update(cx, |s, cx| {
                                    s.update_settings(
                                        |st| {
                                            st.pack_update_clean.insert(key, *ix == 0);
                                        },
                                        cx,
                                    )
                                });
                                cx.notify();
                            }))
                    });
                let mode_note = (self.pack && installed_mode)
                    .then(|| widgets::fine_print(crate::pack_update::mode_note_for(clean, server_mode), cx));
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_x_3()
                            .gap_y_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(if !installed_mode {
                                        theme.muted_foreground
                                    } else if behind == 0 {
                                        theme.success
                                    } else {
                                        crate::theme::ink(theme.primary)
                                    })
                                    .child(status),
                            )
                            .when(self.pack && behind > 0 && latest_has_server, |r| {
                                r.child(widgets::server_files_chip("srv-target", cx))
                            })
                            .when(no_server, |r| {
                                r.child(widgets::caption("No server files yet", cx).text_xs())
                            })
                            .when_some(mode, |r, m| r.child(div().flex_1()).child(m))
                            .when_some(latest, |r, f| {
                                let block = self.server_block(&f, cx);
                                r.child(
                                    Button::new("update-latest")
                                        .small()
                                        .primary()
                                        .icon(IconName::Download)
                                        .label(if installed_mode {
                                            format!("Update to {}", version_label(&f))
                                        } else {
                                            format!("Install {}", version_label(&f))
                                        })
                                        .disabled(locked || block.is_some())
                                        .when_some(block, |b, t| b.tooltip(t))
                                        .on_click(move |_, window, cx| {
                                            VersionsView::install(&view, f.clone(), window, cx)
                                        }),
                                )
                            }),
                    )
                    .children(mode_note)
                    .children(cards)
                    .when(self.all.len() > shown_len(entries), |r| {
                        r.child(widgets::caption("Other versions", cx).text_xs().pt_2())
                    })
                    .children(other_cards)
                    .into_any_element()
            }
        };
        // Once loaded, a column the window's height whose list takes the
        // rest and scrolls (a max height on the scroll area doesn't scroll).
        let loaded = matches!(self.entries, Some(Ok(_)));
        let mut texts: Vec<SharedString> = match &self.entries {
            Some(Ok(entries)) => entries.iter().map(|(_, md)| md.clone()).collect(),
            _ => Vec::new(),
        };
        texts.extend(self.others.values().filter_map(|o| o.as_ref()?.as_ref().ok().map(|t| SharedString::from(t.newer.clone()))));
        let bar = widgets::translate_bar("versions-tr", "This changelog", texts, &self.store, cx);
        v_flex()
            .when(loaded, |c| c.h(total_h))
            .gap_4()
            .child(header)
            .children(lock_note)
            .children(bar)
            .child(
                // Until then the column has no height, and a flex_1 body
                // would shrink to nothing and hide the spinner or error.
                div()
                    .id("versions-body")
                    .when(loaded, |d| d.flex_1().min_h_0())
                    .overflow_y_scrollbar()
                    .child(body),
            )
    }
}

/// A link in a changelog: a CurseForge or Modrinth project opens its page
/// beside the instance; anything else (or one that can't be found) opens in
/// the browser.
fn open_link(store: &Entity<Store>, root: &Path, url: &str, window: &mut Window, cx: &mut App) {
    let Some(link) = hopper::source::project_link(url) else {
        cx.open_url(url);
        return;
    };
    let (store, root, url) = (store.clone(), root.to_path_buf(), url.to_string());
    window
        .spawn(cx, async move |cx| {
            let r = cx
                .background_spawn(async move { hopper::source::project_from_link(&link) })
                .await;
            cx.update(|window, cx| match r {
                Ok(project) => {
                    window.close_dialog(cx);
                    store.update(cx, |_, cx| cx.emit(crate::store::StoreEvent::Peek { root, project }));
                }
                Err(e) => {
                    log::warn!("changelog link {url}: {e:#}");
                    cx.open_url(&url);
                }
            })
            .ok();
        })
        .detach();
}

/// A file's version for a button: from its file name, else its title.
pub(crate) fn version_label(f: &cf::File) -> String {
    // A pack's file is a .zip: "8.7", not "8.7.zip".
    let v = hopper::scan::short_version(f.file_name.strip_suffix(".zip").unwrap_or(&f.file_name));
    let v = if v.is_empty() { f.display_name.clone() } else { v };
    // A long title would push the other buttons off the line.
    match v.char_indices().nth(24) {
        Some((i, _)) => format!("{}…", &v[..i]),
        None => v,
    }
}

/// What the "Other versions" cards share with the list around them.
#[derive(Clone)]
struct OtherCtx {
    installed_mode: bool,
    have: Age,
    server_mode: bool,
    inst_on: u64,
    clean: bool,
    locked: bool,
    can_install: bool,
    files_shown: HashMap<u64, bool>,
}

impl VersionsView {
    /// The "Other versions" cards, as children of the list's column. A
    /// run of closed cards is built lazily when long (a pack has hundreds);
    /// an open one has a changelog that wraps, so it is built whole and
    /// splits the runs around it.
    fn other_cards(&self, others: Vec<cf::File>, k: OtherCtx, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut run: Vec<cf::File> = Vec::new();
        for f in others {
            if self.others.contains_key(&f.id) {
                if !run.is_empty() {
                    out.push(self.other_run(std::mem::take(&mut run), &k, cx));
                }
                out.push(self.other_card(f, &k, cx).into_any_element());
            } else {
                run.push(f);
            }
        }
        if !run.is_empty() {
            out.push(self.other_run(run, &k, cx));
        }
        out
    }

    /// Closed cards one under another, with the list's gap between them.
    fn other_run(&self, run: Vec<cf::File>, k: &OtherCtx, cx: &mut Context<Self>) -> AnyElement {
        if !crate::lazy_rows::is_long(run.len()) {
            return v_flex().gap_3().children(run.into_iter().map(|f| self.other_card(f, k, cx))).into_any_element();
        }
        // Cards differ in height by the chips on their title line.
        let pack = self.pack;
        let kinds = crate::lazy_rows::gap_kinds(run.len(), |i| {
            let f = &run[i];
            crate::lazy_rows::Kind::from(pack && f.has_server_files())
                | crate::lazy_rows::Kind::from(k.server_mode && f.id == k.inst_on) << 1
                | crate::lazy_rows::Kind::from(k.server_mode && !f.has_server_files()) << 2
        });
        let last = run.len() - 1;
        let (run, k) = (std::rc::Rc::new(run), k.clone());
        crate::lazy_rows::lazy_rows(
            std::rc::Rc::new(kinds),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        // The column's gap, as room under each card (outside its background).
                        let card = this.other_card(run[i].clone(), &k, cx);
                        if i < last { div().pb_3().child(card) } else { div().child(card) }.into_any_element()
                    })
                    .collect()
            }),
        )
        .into_any_element()
    }

    /// One of the "Other versions": its title line with the buttons, and
    /// its changelog when open.
    fn other_card(&self, f: cf::File, k: &OtherCtx, cx: &mut Context<Self>) -> Div {
        let OtherCtx { installed_mode, server_mode, inst_on, clean, locked, can_install, .. } = *k;
        let (have, files_shown) = (&k.have, &k.files_shown);
        let theme = cx.theme().clone();
        let older = installed_mode && have.newer_than(&f.age());
        let open = self.others.get(&f.id);
        let view = cx.entity();
        let block = self.server_block(&f, cx);
        let (f1, f2) = (f.clone(), f.clone());
        let body: Option<AnyElement> = open.map(|r| match r {
            None => h_flex()
                .gap_2()
                .child(Spinner::new().xsmall())
                .child(widgets::caption("Loading the changelog", cx))
                .into_any_element(),
            Some(Ok(t)) => v_flex()
                .gap_2()
                .child(self.changelog_for(
                    ElementId::Name(format!("other-cl:{}", f.id).into()),
                    t.newer.clone().into(),
                    Some(&f),
                    &files_shown,
                    None,
                    cx,
                ))
                .when(t.earlier_count > 0, |c| c.child(self.earlier_row(format!("other:{}", f.id), t, cx)))
                .into_any_element(),
            Some(Err(e)) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(e.clone())
                .into_any_element(),
        });
        v_flex()
            .gap_2()
            .px_4()
            .py_3()
            .rounded(theme.radius_lg)
            .bg(theme.muted)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .id(ElementId::Name(format!("other:{}", f.id).into()))
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .clickable(cx)
                            .child(
                                Icon::new(if open.is_some() {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .small()
                                .text_color(theme.muted_foreground),
                            )
                            .child(div().text_sm().font_medium().truncate().child(f.display_name.clone()))
                            .child(widgets::chip(theme.muted_foreground).child(f.release_name()))
                            .when(self.pack && f.has_server_files(), |r| {
                                r.child(widgets::server_files_chip(format!("srv-other-{}", f.id), cx))
                            })
                            .when(server_mode && f.id == inst_on, |r| {
                                r.child(widgets::chip(theme.muted_foreground).child("Your instance"))
                            })
                            .when(server_mode && !f.has_server_files(), |r| {
                                r.child(no_server_chip(format!("nosrv-other-{}", f.id), cx))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_other(f1.clone(), cx)
                            })),
                    )
                    .child(widgets::caption(hopper::time::relative(&f.file_date), cx).text_xs().flex_none())
                    // A server always shows the preview first.
                    .when(self.pack && installed_mode && clean && !server_mode && self.root.is_some(), |r| {
                        // A clean update skips the preview; this
                        // is the way to it for one switch.
                        let (store, root, f3) = (self.store.clone(), self.root.clone().unwrap(), f.clone());
                        r.child(
                            Button::new(SharedString::from(format!("other-compare:{}", f.id)))
                                .xsmall()
                                .ghost()
                                .flex_none()
                                .icon(IconName::GitCompare)
                                .label("Compare first")
                                .tooltip("See what changes before switching, and which of your edits stay")
                                .disabled(locked)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    crate::pack_update::open(store.clone(), root.clone(), f3.clone(), window, cx)
                                }),
                        )
                    })
                    .when(can_install, |r| {
                        r.child(
                            Button::new(SharedString::from(format!("other-install:{}", f.id)))
                                .xsmall()
                                .outline()
                                .flex_none()
                                .label(if !installed_mode {
                                    format!("Install {}", version_label(&f))
                                } else if older {
                                    format!("Roll back to {}", version_label(&f))
                                } else {
                                    format!("Update to {}", version_label(&f))
                                })
                                .disabled(locked || block.is_some())
                                .when_some(block, |b, t| b.tooltip(t))
                                .on_click(move |_, window, cx| {
                                    VersionsView::install(&view, f2.clone(), window, cx)
                                }),
                        )
                    }),
            )
            // One file listed for many Minecraft versions says so.
            .when_some(f.many_versions_text(), |c, text| c.child(widgets::many_versions_line(text, cx)))
            .children(body)
    }
}

fn shown_len(entries: &[(ChangelogEntry, SharedString)]) -> usize {
    entries.len()
}

/// Opens versions and changelogs for a project in an instance (its modpack
/// when `pack`), with the pending update if any.
pub fn open(
    store: Entity<Store>,
    root: PathBuf,
    project_id: u64,
    pack: bool,
    update: Option<cf::File>,
    window: &mut Window,
    cx: &mut App,
) {
    show(store, root, project_id, pack, update, None, None, window, cx)
}

/// Opens versions and changelogs for an installed project, auto-expanding
/// `focus` if it's an older version in "Other versions".
#[allow(clippy::too_many_arguments)]
pub fn open_for_file(
    store: Entity<Store>,
    root: PathBuf,
    project_id: u64,
    pack: bool,
    update: Option<cf::File>,
    focus: cf::File,
    window: &mut Window,
    cx: &mut App,
) {
    show(store, root, project_id, pack, update, Some(focus), None, window, cx)
}

/// Opens versions and changelogs for a mod or pack that isn't installed in an
/// instance (from Browse or Mod Peek), showing `file` expanded at the top and
/// the rest of the project's versions under "Other versions".
#[allow(clippy::too_many_arguments)]
pub fn open_browse(
    store: Entity<Store>,
    root: Option<PathBuf>,
    m: &cf::Mod,
    file: cf::File,
    all_files: Vec<cf::File>,
    class: u32,
    pack: bool,
    on_install: Option<std::sync::Arc<dyn Fn(cf::File, &mut Window, &mut App) + Send + Sync>>,
    window: &mut Window,
    cx: &mut App,
) {
    let icon = m.icon().unwrap_or_default().to_string();
    store.update(cx, |s, _| s.want_image(&icon));
    let name = m.name.clone();
    let project_id = m.id;
    let from = file.file_name.clone();
    let tick = store.read(cx).tr_tick().clone();
    let view = cx.new(|cx| {
        cx.observe(&tick, |_, _, cx| cx.notify()).detach();
        let mut v = VersionsView {
            store,
            root,
            project_id,
            pack,
            name,
            icon,
            from,
            installed_file: 0,
            locked: false,
            to: None,
            focus: None,
            on_install,
            entries: None,
            all: Vec::new(),
            others: HashMap::new(),
            earlier_open: Default::default(),
            cl_open: Default::default(),
            card_info: Vec::new(),
            server: None,
        };
        v.load_browse(file, all_files, class, cx);
        v
    });
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title("Versions and changelogs")
            .w(rems(46.).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

/// Opens the versions and changelogs of the modpack `server` is paired
/// with. Update and Roll back there update the server from the version's
/// server pack.
pub fn open_server(store: Entity<Store>, server: ServerInfo, window: &mut Window, cx: &mut App) {
    let Some(inst) = store.read(cx).paired(&server).cloned() else {
        return;
    };
    let Some(pid) = inst.pack.as_ref().map(|p| p.project_id).filter(|id| *id != 0) else {
        return;
    };
    let update = store.read(cx).pack_update(&inst).cloned();
    let mode = ServerMode {
        info: server,
        inst: inst.clone(),
        known: false,
    };
    show(store, inst.root, pid, true, update, None, Some(mode), window, cx)
}

#[allow(clippy::too_many_arguments)]
fn show(
    store: Entity<Store>,
    root: PathBuf,
    project_id: u64,
    pack: bool,
    update: Option<cf::File>,
    focus: Option<cf::File>,
    server: Option<ServerMode>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(inst) = store.read(cx).instance(&root).cloned() else {
        return;
    };
    let (name, icon, from, installed_file, locked) = if pack {
        let Some(p) = inst.pack.clone() else { return };
        let from = if p.file_name.is_empty() {
            p.version.clone()
        } else {
            p.file_name.clone()
        };
        (p.name, inst.icon.clone().unwrap_or_default(), from, p.file_id, false)
    } else {
        let Some(a) = inst.addons.iter().find(|a| a.project_id == project_id) else {
            return;
        };
        (a.name.clone(), a.icon.clone(), a.file_name.clone(), a.file_id, a.locked)
    };
    store.update(cx, |s, _| s.want_image(&icon));
    let to = update.as_ref().map(|f| f.file_name.clone());
    let title = "Versions and changelogs";
    let tick = store.read(cx).tr_tick().clone();
    let view = cx.new(|cx| {
        cx.observe(&tick, |_, _, cx| cx.notify()).detach();
        // A server's buttons follow whether it runs.
        if server.is_some() {
            cx.observe(&store, |_, _, cx| cx.notify()).detach();
        }
        let mut v = VersionsView {
            store,
            root: Some(root),
            project_id,
            pack,
            name,
            icon,
            from,
            installed_file,
            locked,
            to,
            focus,
            on_install: None,
            entries: None,
            all: Vec::new(),
            others: HashMap::new(),
            earlier_open: Default::default(),
            cl_open: Default::default(),
            card_info: Vec::new(),
            server,
        };
        v.load(update, cx);
        v
    });
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title(title)
            .w(rems(46.).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

/// A made-up changelog of about `lines` source lines, in the shape of a big
/// mod's release notes (Just Enough Items): bullets with issue links, long
/// bullets that wrap, and nested "cherry picked" lines. Version `v` makes
/// its own text, so no two cards are the same notes.
pub fn sample_changelog(v: usize, lines: usize) -> String {
    const VERBS: [&str; 8] = ["Fix", "Add", "Speed up", "Rename", "Remove", "Rework", "Show", "Keep"];
    const THINGS: [&str; 10] = [
        "the recipe book overlay", "the ingredient list", "the bookmark panel", "the search box", "the cheat mode button",
        "the fluid tooltips", "the tag lookup", "the config screen", "the creative tab sorting", "the gui scale handling",
    ];
    const WHEN: [&str; 8] = [
        "while another mod's overlay is up", "after a resource reload", "when the world is still loading",
        "on a server with a long mod list", "in a very small window", "with the narrator on", "when a recipe has no output",
        "after switching dimensions",
    ];
    // A small mixer so every version and line picks different words.
    let pick = |seed: usize, n: usize| (seed.wrapping_mul(2654435761).rotate_left(7) ^ (seed >> 3)) % n;
    let mut out = String::from("## Changes\n\n");
    let (mut n, mut i) = (0, 0);
    while n < lines {
        i += 1;
        let s = v * 1000 + i;
        let issue = 1000 + v * 97 + i;
        let (verb, thing, when) = (VERBS[pick(s, 8)], THINGS[pick(s + 1, 10)], WHEN[pick(s + 2, 8)]);
        let sha = format!("{:07x}{:07x}", s.wrapping_mul(7919) & 0xfff_ffff, (s * 31) & 0xfff_ffff);
        match i % 4 {
            0 => {
                out.push_str(&format!("- {verb} {thing} {when} (see [#{issue}](https://github.com/example/mod/issues/{issue}) for the log), and keep the search box focused afterwards.\n"));
                n += 1;
            }
            1 => {
                out.push_str(&format!("- {verb} {thing}: hide recipes from [Example Mod](https://www.curseforge.com/minecraft/mc-mods/example-mod) (#{issue})\n  - (cherry picked from commit {sha})\n"));
                n += 2;
            }
            2 => {
                out.push_str(&format!("- {verb} `{}` {when} and migrate old files\n  - (cherry picked from commit {sha})\n  - Also covers the **{}** list, which kept the old name\n", thing.replace(' ', "_"), THINGS[pick(s + 5, 10)]));
                n += 3;
            }
            _ => {
                out.push_str(&format!("- {verb} {thing} {when} by building the lookup in the background, so a big pack no longer stalls for a second ([#{issue}](https://github.com/example/mod/issues/{issue}))\n"));
                n += 1;
            }
        }
    }
    out
}

/// A made-up Versions and changelogs dialog for `versions` newer files with
/// `lines`-line changelogs on the first instance, to check how it scrolls:
/// `--dialog versions-sample --state 12:60`; a third number adds that many older
/// files with no card (the "Other versions" list). Nothing is downloaded.
pub fn open_sample(store: Entity<Store>, versions: usize, lines: usize, others: usize, window: &mut Window, cx: &mut App) {
    let Some(root) = store.read(cx).instances().first().map(|i| i.root.clone()) else {
        return;
    };
    let mk = |k: usize| cf::File {
        id: 5_000_000 + k as u64,
        mod_id: 238222,
        display_name: format!("jei-1.21.1-neoforge-19.21.{k}.{}", 100 + k),
        file_name: format!("jei-1.21.1-neoforge-19.21.{k}.{}.jar", 100 + k),
        release_type: if k % 5 == 3 { 2 } else { 1 },
        file_date: format!("2026-{:02}-{:02}T10:00:00Z", 1 + k / 3, 1 + (k * 7) % 27),
        download_url: Some("https://example.invalid/x.jar".into()),
        game_versions: vec!["1.21.1".into(), "NeoForge".into()],
        ..Default::default()
    };
    // Newest first; the installed one is the oldest.
    let mut files: Vec<cf::File> = (0..=versions).rev().map(mk).collect();
    // Older files with no changelog card: they fill "Other versions".
    let shown = files.len();
    files.extend((0..others).map(|j| cf::File {
        id: 4_000_000 - j as u64,
        display_name: format!("jei-1.20.1-forge-15.20.{}.{}", 99 - j % 90, j),
        file_name: format!("jei-1.20.1-forge-15.20.{}.{}.jar", 99 - j % 90, j),
        file_date: format!("2025-{:02}-{:02}T10:00:00Z", 1 + (j / 28) % 12, 1 + j % 28),
        ..mk(0)
    }));
    let entries: Vec<(ChangelogEntry, SharedString)> = files[..shown]
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let e = ChangelogEntry {
                name: f.display_name.clone(),
                date: f.file_date.clone(),
                release: f.release_name(),
                blocks: Vec::new(),
                earlier: String::new(),
                earlier_count: 0,
                installed: i == versions,
            };
            (e, sample_changelog(i, lines).into())
        })
        .collect();
    let view = cx.new(|cx| {
        let tick = store.read(cx).tr_tick().clone();
        cx.observe(&tick, |_, _, cx| cx.notify()).detach();
        VersionsView {
            store: store.clone(),
            root: Some(root),
            project_id: 238222,
            pack: false,
            name: "Just Enough Items (JEI)".into(),
            icon: String::new(),
            from: files[versions].display_name.clone(),
            installed_file: files[versions].id,
            locked: false,
            to: files.first().map(|f| f.file_name.clone()),
            focus: None,
            on_install: None,
            entries: Some(Ok(entries)),
            all: files,
            others: HashMap::new(),
            earlier_open: Default::default(),
            cl_open: Default::default(),
            card_info: Vec::new(),
            server: None,
        }
    });
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title("Versions and changelogs")
            .w(rems(46.).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

/// One version's changelog, from a project's Files list.
struct FileLog {
    store: Entity<Store>,
    /// The instance its links open beside; none opens them in the browser.
    root: Option<PathBuf>,
    file: cf::File,
    /// The mod's name and icon (url) for the header, when the caller knows them.
    project: Option<(String, String)>,
    md: Option<Result<SharedString, String>>,
}

impl Render for FileLog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let h = dialog_room(window).clamp(window.rem_size() * 10., window.rem_size() * 32.);
        // A mod file with no changelog: its changes in the files, or the offer.
        let files = matches!(&self.md, Some(Ok(md)) if !hopper::changelog_trim::has_visible_text(md))
            && self.file.file_name.to_ascii_lowercase().ends_with(".jar");
        let files_ctx = files.then(|| {
            let installed = self.root.as_ref().and_then(|root| {
                let inst = self.store.read(cx).instance(root)?;
                let a = inst.addons.iter().find(|a| a.project_id == self.file.mod_id)?;
                Some((a.file_id, inst.addon_path(a)))
            });
            files_changes::Ctx {
                store: self.store.clone(),
                project_id: self.file.mod_id,
                file: self.file.clone(),
                all: Vec::new(),
                root: self.root.clone(),
                installed,
            }
        });
        let files_shown = files_ctx.as_ref().is_some_and(|c| files_changes::ensure(c, &mut 0, cx));
        let body: AnyElement = match &self.md {
            None => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Loading the changelog", cx))
                .into_any_element(),
            Some(Err(e)) => div().text_sm().text_color(cx.theme().danger).child(e.clone()).into_any_element(),
            // The renderer, empty text and links of every changelog list.
            Some(Ok(_)) if files_ctx.is_some() => {
                files_changes::card(files_ctx.as_ref().unwrap(), files_shown, ElementId::Name("file-log-files".into()), cx)
            }
            Some(Ok(md)) => {
                let (store, root) = (self.store.clone(), self.root.clone());
                changelog_view(
                    ElementId::Name("file-log".into()),
                    md.clone(),
                    &self.store,
                    move |url, window, cx| match &root {
                        Some(root) => open_link(&store, root, url, window, cx),
                        None => cx.open_url(url),
                    },
                    cx,
                )
            }
        };
        let texts = match &self.md {
            Some(Ok(md)) => vec![md.clone()],
            _ => Vec::new(),
        };
        let bar = widgets::translate_bar("file-log-tr", "This changelog", texts, &self.store, cx);
        // The same header and card as "Versions and changelogs", with the one
        // version.
        let (name, icon) = self.project.clone().unwrap_or_default();
        let icon = self.store.read(cx).image(&icon).map(Path::to_path_buf);
        let name = if name.is_empty() { self.file.display_name.clone() } else { name };
        let header = mod_header(icon.as_deref(), name, self.file.file_name.clone(), cx);
        let card = version_card(false, false, cx)
            .child(version_title(self.file.display_name.clone(), self.file.release_name(), cx))
            .child(h_flex().child(version_date(&self.file.file_date, cx)))
            .child(body);
        v_flex()
            .h(h)
            .gap_4()
            .child(header)
            .children(bar)
            .child(div().id("file-log-scroll").flex_1().min_h_0().overflow_y_scrollbar().child(card))
    }
}

/// Opens the changelog of a project's file known only by id (a pack in a
/// global or Paxi folder, which the instance's versions don't cover): the
/// dialog opens at once and shows the spinner while the file is looked up.
pub fn open_file_id(
    store: Entity<Store>,
    root: Option<PathBuf>,
    project_id: u64,
    file_id: u64,
    name: String,
    icon: String,
    window: &mut Window,
    cx: &mut App,
) {
    let placeholder = cf::File {
        id: file_id,
        mod_id: project_id,
        display_name: name.clone(),
        ..Default::default()
    };
    store.update(cx, |s, _| s.want_image(&icon));
    let tick = store.read(cx).tr_tick().clone();
    let view = cx.new(|cx| {
        cx.observe(&tick, |_, _, cx| cx.notify()).detach();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let f = hopper::source::file(project_id, file_id)?;
                    let md = hopper::richtext::to_markdown(&hopper::source::changelog(&f)?);
                    anyhow::Ok((f, SharedString::from(md)))
                })
                .await;
            this.update(cx, |this: &mut FileLog, cx| {
                match r {
                    Ok((f, md)) => {
                        this.file = f;
                        this.md = Some(Ok(md));
                    }
                    Err(e) => this.md = Some(Err(format!("{e:#}"))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        FileLog {
            store,
            root,
            file: placeholder,
            project: Some((name, icon)),
            md: None,
        }
    });
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title("Changelog")
            .w(rems(46.).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

/// Opens one version's changelog.
pub fn open_file(
    store: Entity<Store>,
    root: Option<PathBuf>,
    file: cf::File,
    project: Option<(String, String)>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some((_, icon)) = &project {
        store.update(cx, |s, _| s.want_image(icon));
    }
    let tick = store.read(cx).tr_tick().clone();
    let view = cx.new(|cx| {
        cx.observe(&tick, |_, _, cx| cx.notify()).detach();
        let f = file.clone();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::source::changelog(&f) })
                .await
                .map(|b| SharedString::from(hopper::richtext::to_markdown(&b)))
                .map_err(|e| format!("{e:#}"));
            this.update(cx, |this: &mut FileLog, cx| {
                this.md = Some(r);
                cx.notify();
            })
            .ok();
        })
        .detach();
        FileLog {
            store,
            root,
            file,
            project,
            md: None,
        }
    });
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title("Changelog")
            .w(rems(46.).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
    });
}

/// Confirms resetting a mod's config: lists the files that go to backups.
struct ResetConfig {
    name: String,
    /// The files, once looked up.
    files: Option<Vec<String>>,
}

impl Render for ResetConfig {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let body: AnyElement = match &self.files {
            None => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Looking for its config files", cx))
                .into_any_element(),
            Some(f) if f.is_empty() => widgets::caption(
                format!("No config files named after {} in config/.", self.name),
                cx,
            )
            .into_any_element(),
            Some(f) => {
                // A list as tall as it needs, up to half the window; then it scrolls.
                let row_h = window.rem_size() * 1.5;
                let h = (row_h * f.len() as f32 + window.rem_size())
                    .min(window.viewport_size().height * 0.5);
                v_flex()
                    .gap_2()
                    .child(div().text_sm().child(format!(
                        "{} removed. You can put {} back from History. {} writes fresh defaults the next time the game starts.",
                        if f.len() == 1 { "This file is".to_string() } else { format!("These {} files are", f.len()) },
                        if f.len() == 1 { "it" } else { "them" },
                        self.name
                    )))
                    .child(
                        div()
                            .id("reset-files")
                            .h(h)
                            .p_2()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .overflow_y_scrollbar()
                            .child(v_flex().children(f.iter().map(|r| {
                                div().h(row_h).flex().items_center().text_sm().font_family("monospace").truncate().child(r.clone())
                            }))),
                    )
                    .child(widgets::caption("Close the game first: it writes its configs again when it quits.", cx).text_xs())
                    .into_any_element()
            }
        };
        v_flex().gap_3().child(body)
    }
}

/// Resets a mod's config after a confirm that lists its files: they move
/// to the instance's backups and the mod writes fresh defaults.
pub fn open_reset_config(store: Entity<Store>, root: PathBuf, project_id: u64, file_name: String, window: &mut Window, cx: &mut App) {
    let Some(inst) = store.read(cx).instance(&root).cloned() else { return };
    let Some(addon) = inst
        .addons
        .iter()
        .find(|a| (project_id != 0 && a.project_id == project_id) || a.file_name == file_name)
        .cloned()
    else {
        return;
    };
    let name = addon.name.clone();
    // On a Hopper Server the panel finds and moves the files.
    let remote = crate::store::on_hopper_server(&root).is_some();
    let jar = addon.file_name.clone();
    let view = cx.new(|cx| {
        cx.spawn(async move |this, cx| {
            let files = cx
                .background_spawn(async move {
                    if remote {
                        crate::store::remote_config_files(&inst.root, &addon.file_name).unwrap_or_default()
                    } else {
                        hopper::modconfig::files(&inst, &addon)
                    }
                })
                .await;
            this.update(cx, |this: &mut ResetConfig, cx| {
                this.files = Some(files);
                cx.notify();
            })
            .ok();
        })
        .detach();
        ResetConfig { name: name.clone(), files: None }
    });
    let title = format!("Reset {name}'s config");
    window.open_dialog(cx, move |dialog, window, cx| {
        let files = view.read(cx).files.clone().unwrap_or_default();
        let (root, store, name, jar) = (root.clone(), store.clone(), view.read(cx).name.clone(), jar.clone());
        dialog
            .title(title.clone())
            .w(rems(40.).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
            .footer(
                gpui_kit::component::dialog::DialogFooter::new()
                    .child(gpui_kit::component::dialog::DialogClose::new().child(
                        Button::new("reset-cancel").ghost().label("Cancel"),
                    ))
                    .child(
                        Button::new("reset-go")
                            .outline()
                            .danger()
                            .icon(IconName::RotateCcw)
                            .label("Remove")
                            .disabled(files.is_empty())
                            .on_click(move |_, window, cx| {
                                let (root, files, name, jar) = (root.clone(), files.clone(), name.clone(), jar.clone());
                                let store = store.clone();
                                window.close_dialog(cx);
                                window
                                    .spawn(cx, async move |cx| {
                                        let r2 = root.clone();
                                        let r = cx
                                            .background_spawn(async move {
                                                // The files go to .hopper-backups; no snapshot
                                                // (backups are the player's to make).
                                                if remote {
                                                    crate::store::remote_config_reset(&r2, &jar)
                                                } else {
                                                    hopper::modconfig::reset(&r2, &files)
                                                }
                                            })
                                            .await;
                                        cx.update(|window, cx| {
                                            use gpui_kit::component::notification::Notification;
                                            match r {
                                                Ok(n) => {
                                                    window.push_notification(
                                                        Notification::success(format!(
                                                            "{name}: {n} config file{} removed. Undo from History. Fresh defaults next launch.",
                                                            if n == 1 { "" } else { "s" }
                                                        )),
                                                        cx,
                                                    );
                                                    store.update(cx, |_, cx| cx.notify());
                                                }
                                                Err(e) => window.push_notification(
                                                    Notification::error(format!("{name}'s config: {e:#}")),
                                                    cx,
                                                ),
                                            }
                                        })
                                        .ok();
                                    })
                                    .detach();
                            }),
                    ),
            )
    });
}

/// The pack file an instance is on (0: none).
fn inst_file(inst: &Instance) -> u64 {
    inst.pack.as_ref().map_or(0, |p| p.file_id)
}

/// A muted chip on a version the author published no server pack for: a
/// server can't change to it.
fn no_server_chip(id: String, cx: &App) -> AnyElement {
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .child(widgets::chip(cx.theme().muted_foreground).child("No server files"))
        .tooltip(|w, cx| {
            gpui_kit::component::tooltip::Tooltip::new("The author didn't publish a server pack for this version").build(w, cx)
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{CardInfo, Shown, sample_changelog};

    #[test]
    fn the_newest_card_never_folds_and_older_long_ones_do() {
        let long = sample_changelog(1, 60);
        // The newest shows a preview of a long changelog, the others fold.
        assert_eq!(Shown::of(true, &long), Shown::Preview);
        assert_eq!(Shown::of(false, &long), Shown::Folded);
        // A medium changelog is whole on the newest card, folded on the rest.
        let medium = sample_changelog(1, 25);
        assert_eq!(Shown::of(true, &medium), Shown::Whole);
        assert_eq!(Shown::of(false, &medium), Shown::Folded);
        // Short text is cheap: whole everywhere.
        assert_eq!(Shown::of(false, "- Fix a crash\n- Add an option"), Shown::Whole);
        // Nothing to read: the card shows its notice or the files' changes.
        assert_eq!(Shown::of(false, ""), Shown::Whole);
        assert_eq!(Shown::of(true, "<p>&nbsp;</p>"), Shown::Whole);
    }

    #[test]
    fn a_folded_card_builds_nothing_until_opened_and_a_preview_is_cut() {
        assert!(!Shown::Folded.builds(false));
        assert!(Shown::Folded.builds(true));
        assert!(Shown::Preview.builds(false) && Shown::Whole.builds(false));
        assert_eq!(Shown::Preview.cut(false), Some(hopper::changelog_trim::PREVIEW_LINES));
        assert_eq!(Shown::Preview.cut(true), None);
        assert_eq!(Shown::Folded.cut(true), None);
        assert_eq!(Shown::Whole.cut(false), None);
    }

    #[test]
    fn the_sample_changelog_has_about_the_lines_asked_for() {
        for n in [20, 60, 200] {
            let md = sample_changelog(3, n);
            let lines = md.lines().filter(|l| l.starts_with(['-', ' '])).count();
            assert!((n..n + 3).contains(&lines), "{n}: {lines}");
        }
        assert!(sample_changelog(1, 30).contains("](https://github.com/"));
        assert!(sample_changelog(1, 30).contains("cherry picked from commit"));
    }

    #[test]
    fn every_version_of_the_sample_reads_differently() {
        // Shared sentences would let the text shaper's cache hide the cost
        // of long changelogs in a measurement.
        let a: Vec<String> = sample_changelog(1, 60).lines().map(String::from).collect();
        let b: std::collections::HashSet<String> = sample_changelog(2, 60).lines().map(String::from).collect();
        let shared = a.iter().filter(|l| b.contains(*l)).count();
        assert!(shared * 4 < a.len(), "{shared} of {} lines shared", a.len());
    }

    #[test]
    fn card_info_is_read_once_and_notices_changed_entries() {
        let entry = |name: &str| hopper::install::ChangelogEntry {
            name: name.into(),
            date: String::new(),
            release: "Release",
            blocks: Vec::new(),
            earlier: String::new(),
            earlier_count: 0,
            installed: false,
        };
        let long = sample_changelog(1, 60);
        let entries = vec![
            (entry("new"), long.clone().into()),
            (entry("old"), long.clone().into()),
            (entry("older"), sample_changelog(2, 60).into()),
            (entry("blank"), "".into()),
        ];
        let info = CardInfo::read(&entries);
        assert_eq!(info[0].mode, Shown::Preview);
        // The same text as the newer card: noted, and shown whole (as a line).
        assert_eq!(info[1].same.as_deref(), Some("new"));
        assert_eq!(info[1].mode, Shown::Whole);
        assert_eq!(info[2].mode, Shown::Folded);
        assert!(info[2].lines > 50);
        assert!(!info[3].visible);
        assert!(CardInfo::matches(&info, &entries));
        // A different set of entries is read again.
        assert!(!CardInfo::matches(&info, &entries[..3]));
        let mut changed = entries.clone();
        changed[2].1 = sample_changelog(3, 20).into();
        assert!(!CardInfo::matches(&info, &changed));
    }
}
