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
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use crate::widgets::DIALOG_TOP;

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
    /// 0 when it isn't installed (opened from Browse).
    installed_file: u64,
    /// A locked mod: its version can't be changed until it's unlocked.
    locked: bool,
    /// The file the caller asked for (a beta, a row of the Files tab): the
    /// dialog opens scrolled to it.
    focus: Option<cf::File>,
    /// The update on offer: the one filled button. Scrolling never changes it.
    recommended: Option<u64>,
    /// Custom install handler for uninstalled browse items (resolves deps,
    /// handles modpacks, etc.).
    on_install: Option<Arc<dyn Fn(cf::File, &mut Window, &mut App) + Send + Sync>>,
    /// Whether the versions are here, or why they aren't.
    loaded: Option<Result<(), String>>,
    /// Every version, newest first, and what each is called.
    files: Arc<Vec<cf::File>>,
    titles: Vec<SharedString>,
    /// How old the installed file is, and how many versions behind.
    have: Age,
    behind: usize,
    /// Changelogs by file id; `None` while one loads. The ones up to the
    /// update come with the list, older ones as they scroll into view.
    notes: HashMap<u64, Option<Result<Notes, String>>>,
    /// Versions whose "Earlier versions" row is open.
    earlier_open: HashSet<u64>,
    /// The changelogs, one item per version, and the list that jumps to them.
    log: ListState,
    index: ScrollHandle,
    /// The version the index last scrolled to.
    reading: Option<usize>,
    /// Versions with no changelog whose files this dialog compared, and the
    /// one that offers to.
    files_used: usize,
    files_offer: Option<u64>,
    /// Server mode: the pack's versions for a server paired with it, which
    /// updates from the pack's server packs.
    server: Option<ServerMode>,
}

/// One version's changelog.
#[derive(Default)]
struct Notes {
    md: SharedString,
    /// The newer version with the same notes, named instead of repeating them.
    same: Option<String>,
    /// The older releases its text repeats, behind a row.
    earlier: SharedString,
    earlier_count: usize,
}

/// Most changelogs to fetch at once: a drag through a long list asks only
/// for the versions it stops at.
const MAX_FETCHES: usize = 4;

/// How wide the dialog is, and a row of its list of versions how tall, in rem.
const DIALOG_W: f32 = 56.;
const ROW_H: f32 = 3.25;
/// The space between a version's notes and the next version's line, in rem.
const GAP: f32 = 1.75;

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

/// How the two panes share a dialog `width` rem wide inside: the list's
/// width beside the changelogs (`None`: above them), and whether a version's
/// line has room for its button after its name or needs a second line.
fn panes(width: f32) -> (Option<f32>, bool) {
    let list = match width {
        w if w >= 44. => Some(14.),
        w if w >= 32. => Some(11.),
        _ => None,
    };
    (list, width - list.unwrap_or(0.) < 30.)
}

/// How far the version's line at the top is pushed up by the next one, whose
/// top is `next` below the pane's: `gap` stays between the two.
fn pushed(next: Option<Pixels>, head: Pixels, gap: Pixels) -> Pixels {
    next.map_or(px(0.), |n| (n - gap - head).min(px(0.)))
}

impl VersionsView {
    #[allow(clippy::too_many_arguments)]
    fn new(store: Entity<Store>, root: Option<PathBuf>, project_id: u64, pack: bool, name: String, icon: String, from: String, installed_file: u64) -> Self {
        VersionsView {
            store,
            root,
            project_id,
            pack,
            name,
            icon,
            from,
            installed_file,
            locked: false,
            focus: None,
            recommended: None,
            on_install: None,
            loaded: None,
            files: Default::default(),
            titles: Vec::new(),
            have: Age::of_id(installed_file),
            behind: 0,
            notes: HashMap::new(),
            earlier_open: HashSet::new(),
            log: ListState::new(0, ListAlignment::Top, px(300.)),
            index: ScrollHandle::new(),
            reading: None,
            files_used: 0,
            files_offer: None,
            server: None,
        }
    }

    /// Shows `files`, at the one the caller asked for, else the update on
    /// offer, else the installed one.
    fn set_files(&mut self, files: Vec<cf::File>, cx: &App) {
        let files = hopper::version_list::with_missing(files, self.focus.clone());
        self.titles = hopper::version_list::titles(&files).into_iter().map(Into::into).collect();
        if self.installed_file != 0
            && let Some(inst) = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r))
        {
            self.have = Age::installed(inst, self.project_id, self.installed_file, &files);
            self.behind = hopper::version_list::behind(inst, self.project_id, self.installed_file, self.pack, &files);
        }
        let at = [self.focus.as_ref().map(|f| f.id), self.recommended, Some(self.installed_file)]
            .into_iter()
            .flatten()
            .find_map(|id| files.iter().position(|f| f.id == id))
            .unwrap_or(0);
        self.log.reset(files.len());
        self.log.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.) });
        self.files = Arc::new(files);
        self.loaded = Some(Ok(()));
    }

    /// The changelogs that came with the list.
    fn set_entries(&mut self, entries: Vec<ChangelogEntry>) {
        let mut newer: Vec<(String, SharedString)> = Vec::new();
        for e in entries {
            let md: SharedString = hopper::richtext::to_markdown(&e.blocks).into();
            let same = hopper::changelog_trim::same_notes(&md, newer.iter().map(|(n, m)| (n.as_str(), m.as_ref())));
            newer.push((e.name, md.clone()));
            self.notes.insert(e.file.id, Some(Ok(Notes { md, same, earlier: e.earlier.into(), earlier_count: e.earlier_count })));
        }
    }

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
                        .map(|(entries, all, offer)| (entries, all, installed, on != 0, offer))
                })
                .await;
            this.update(cx, |this, cx| {
                match r {
                    Ok((entries, mut all, installed, known, offer)) => {
                        if let Some(m) = this.server.as_mut() {
                            m.known = known;
                            this.installed_file = installed;
                            if let Some(f) = all.iter().find(|f| f.id == installed) {
                                this.from = f.display_name.clone();
                            }
                        }
                        // Server packs are separate downloads, not versions.
                        all.retain(|f| f.is_server_pack != Some(true));
                        // The filled button and the instance's other update
                        // labels all name the newest fitting file, not the
                        // one a stale check kept.
                        this.recommended = offer.as_ref().map(|f| f.id);
                        this.store.update(cx, |s, cx| {
                            let changed = if pack {
                                offer.is_some_and(|f| s.note_pack_update(&root, &f))
                            } else {
                                s.note_update(&root, &all, pid)
                            };
                            if changed {
                                cx.notify();
                            }
                        });
                        let all = hopper::version_list::with_missing(all, entries.iter().map(|e| e.file.clone()));
                        this.set_entries(entries);
                        this.set_files(all, cx);
                    }
                    Err(e) => this.loaded = Some(Err(format!("{e:#}"))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Loads the version list of a mod or pack that isn't installed in an
    /// instance, unless the caller has it (`all_files`).
    fn load_browse(&mut self, all_files: Vec<cf::File>, class: u32, cx: &mut Context<Self>) {
        let inst = self.root.as_ref().and_then(|r| self.store.read(cx).instance(r).cloned());
        let Some(inst) = inst.filter(|_| all_files.is_empty()) else {
            self.set_files(all_files, cx);
            return;
        };
        let (pid, pack) = (self.project_id, self.pack);
        cx.spawn(async move |this, cx| {
            let all = cx
                .background_spawn(async move {
                    let loader = if !pack && class == cf::CLASS_MODS {
                        hopper::install::loader_of(&inst)
                    } else {
                        cf::Loader::Any
                    };
                    let mut all = hopper::source::files_checked(pid, &inst.game_version, loader, hopper::sources::Check::Manual).unwrap_or_default();
                    hopper::modrinth::only_data_pack_files(pid, class, &mut all);
                    all
                })
                .await;
            this.update(cx, |this, cx| {
                this.set_files(all, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Fetches the changelog of version `ix`.
    fn fetch(&mut self, ix: usize, cx: &mut Context<Self>) {
        let f = self.files[ix].clone();
        let id = f.id;
        self.notes.insert(id, None);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let md = hopper::richtext::to_markdown(&hopper::source::changelog(&f)?);
                    // Only its own version's notes; the repeats go behind "Earlier versions".
                    let t = hopper::changelog_trim::trim_file(&md, &f);
                    anyhow::Ok(Notes { md: t.newer.into(), same: None, earlier: t.earlier.into(), earlier_count: t.earlier_count })
                })
                .await
                .map_err(|e| format!("{e:#}"));
            this.update(cx, |this, cx| {
                this.notes.insert(id, Some(r));
                // Measured while it was a spinner.
                if this.files.get(ix).is_some_and(|f| f.id == id) {
                    this.log.remeasure_items(ix..ix + 1);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Scrolls the changelogs to version `ix`.
    fn jump(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.log.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.) });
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
            let all = v.files.clone();
            window.close_dialog(cx);
            crate::pack_update::open(store, root, file, &all, window, cx);
            return;
        } else {
            // A mod the server's pack ships: asked first, like its row's
            // Update. One with an ordinary offer isn't the pack's.
            let older = v.have.newer_than(&file.age());
            let s = store.read(cx);
            let ships = crate::store::on_hopper_server(&root).is_some()
                && file.id != v.installed_file
                && s.instance(&root).is_some_and(|i| i.addons.iter().any(|a| a.project_id == project_id && a.from_pack))
                && !s.updates(&root).and_then(|u| u.ready()).is_some_and(|l| l.iter().any(|u| u.project_id == project_id));
            let u = Update {
                project_id,
                name,
                from,
                file,
            };
            if ships {
                let (from, to) = u.versions();
                // Over this dialog: Cancel comes back to it.
                crate::addons::ask_pack_change(u.name.clone(), from, to, older, window, cx, move |window, cx| {
                    crate::addons::run_updates_toasted(&store, &root, vec![u.clone()], window, cx);
                    // Then this one, once the question has closed itself.
                    window.defer(cx, |window, cx| window.close_dialog(cx));
                });
                return;
            }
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

    /// The collapsed "Earlier versions (N)" row of version `id`, with the
    /// cut text under it when open.
    fn earlier_row(&self, id: u64, n: &Notes, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let open = self.earlier_open.contains(&id);
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .id(ElementId::Name(format!("earlier:{id}").into()))
                    .gap_1()
                    .clickable(cx)
                    .child(
                        Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(widgets::caption(format!("Earlier versions ({})", n.earlier_count), cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.earlier_open.remove(&id) {
                            this.earlier_open.insert(id);
                        }
                        cx.notify();
                    })),
            )
            .when(open, |c| c.child(self.changelog(format!("earlier-cl:{id}"), n.earlier.clone(), cx)))
            .into_any_element()
    }

    /// What a version with no changelog needs to compare its files.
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
            all: self.files.clone(),
            root: self.root.clone(),
            installed,
        }
    }

    fn changelog(&self, id: String, md: SharedString, cx: &App) -> AnyElement {
        let (store, root) = (self.store.clone(), self.root.clone());
        changelog_view_cut(
            ElementId::Name(id.into()),
            md,
            None,
            &self.store,
            move |url, window, cx| match &root {
                Some(root) => open_link(&store, root, url, window, cx),
                None => cx.open_url(url),
            },
            cx,
        )
    }

    /// The button of a version that isn't installed: filled for the update
    /// on offer only.
    fn action(&self, f: &cf::File, cx: &Context<Self>) -> Option<AnyElement> {
        let installed_mode = self.installed_file != 0;
        if !installed_mode && self.on_install.is_none() {
            return None;
        }
        let older = installed_mode && self.have.newer_than(&f.age());
        let verb = if !installed_mode {
            "Install"
        } else if older {
            "Roll back to"
        } else {
            "Update to"
        };
        let block = self.server_block(f, cx);
        // A version the player locked out: here on purpose, so it installs,
        // but it isn't the one to press.
        let kept_out = !self.pack
            && self.root.as_ref().and_then(|r| self.store.read(cx).instance(r)).is_some_and(|i| i.addons.iter().any(|a| a.project_id == self.project_id && a.locks_out(&f.file_name)));
        let (view, file) = (cx.entity(), f.clone());
        Some(
            Button::new(SharedString::from(format!("install:{}", f.id)))
                .small()
                .flex_none()
                .map(|b| if self.recommended == Some(f.id) && !kept_out { b.primary() } else { b.outline() })
                .icon(if kept_out { IconName::Lock } else if older { IconName::Undo2 } else { IconName::Download })
                .label(format!("{verb} {}", version_label(f)))
                .when(kept_out, |b| b.tooltip("You locked this version out. Click to install it anyway."))
                .disabled(self.locked || block.is_some())
                .when_some(block, |b, t| b.tooltip(t))
                .on_click(move |_, window, cx| VersionsView::install(&view, file.clone(), window, cx))
                .into_any_element(),
        )
    }

    /// What the installed version is called: the server's own only when
    /// Hopper recorded it.
    fn installed_word(&self) -> &'static str {
        match &self.server {
            None => "Installed",
            Some(m) if m.known => "On the server",
            Some(_) => "Your instance",
        }
    }

    /// A version's line, which stays at the top while its notes are on
    /// screen: name, chip, date and its own button. A band with a fill and a
    /// strong top edge, so a heading in the notes never passes for one; a
    /// beta's or alpha's is tinted and barred in its colour, the installed
    /// release's in green.
    fn section_head(&self, ix: usize, h: Pixels, two_lines: bool, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let f = &self.files[ix];
        let full: SharedString = f.display_name.clone().into();
        let name = h_flex()
            .min_w_0()
            .gap_2()
            .child(
                div()
                    .id(ElementId::Name(format!("ver:{}", f.id).into()))
                    .min_w_0()
                    .truncate()
                    .text_lg()
                    .font_semibold()
                    .child(self.titles[ix].clone())
                    .when(full != self.titles[ix] && !full.is_empty(), |d| {
                        d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(w, cx))
                    }),
            )
            .child(release_chip(f, true, cx));
        // Muted grey is faint on the band.
        let quiet = theme.foreground.opacity(0.8);
        let date = version_date(&f.file_date, cx).text_color(quiet);
        let installed = f.id == self.installed_file;
        let action = if installed {
            Some(installed_chip(self.installed_word(), true, cx).into_any_element())
        } else {
            self.action(f, cx)
        };
        let band = crate::theme::over(theme.background, theme.foreground.opacity(0.1));
        // A beta or alpha keeps its own colour when it is the installed one.
        let tint = test_color(f, cx).or(installed.then_some(theme.success)).map(|c| crate::theme::solid(c).0);
        let base = v_flex()
            .relative()
            .h(h)
            .flex_none()
            .w_full()
            .px_5()
            .gap_1()
            .justify_center()
            .border_t_2()
            .border_color(crate::theme::over(theme.background, theme.foreground.opacity(0.4)))
            .bg(tint.map_or(band, |c| crate::theme::over(band, c.opacity(0.18))))
            .when_some(tint, |d, c| d.child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(c)));
        if two_lines {
            base.child(name).child(h_flex().gap_2().child(date).child(div().flex_1()).children(action))
        } else {
            base.child(h_flex().gap_2().child(name).child(date).child(div().flex_1()).children(action))
        }
    }

    /// Version `ix` in the scroll of changelogs: its line (left empty for the
    /// one being read, whose line is drawn over the top) and its notes. The
    /// list calls this while it lays out, when its own state can't be read.
    fn section(&mut self, ix: usize, reading: usize, head: Pixels, two_lines: bool, room: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let Some(f) = self.files.get(ix).cloned() else {
            return div().into_any_element();
        };
        if !self.notes.contains_key(&f.id) && self.notes.values().filter(|n| n.is_none()).count() < MAX_FETCHES {
            self.fetch(ix, cx);
        }
        // A version with no changelog: its files compared when the setting is
        // on (a few per dialog), else one version offers to.
        let blank = !self.pack && matches!(self.notes.get(&f.id), Some(Some(Ok(n))) if !hopper::changelog_trim::has_visible_text(&n.md));
        let files = blank.then(|| {
            let ctx = self.files_ctx(&f, cx);
            let shown = if self.store.read(cx).settings().files_changes {
                files_changes::ensure(&ctx, &mut self.files_used, cx)
            } else {
                *self.files_offer.get_or_insert(f.id) == f.id
            };
            files_changes::card(&ctx, shown, ElementId::Name(format!("cl:{}", f.id).into()), cx)
        });
        let theme = cx.theme().clone();
        let body: AnyElement = match self.notes.get(&f.id) {
            _ if files.is_some() => files.unwrap(),
            None | Some(None) => h_flex()
                .gap_2()
                .child(Spinner::new().xsmall())
                .child(widgets::caption("Loading the changelog", cx))
                .into_any_element(),
            Some(Some(Ok(n))) => match &n.same {
                Some(newer) => widgets::caption(format!("Same notes as {newer}"), cx).italic().into_any_element(),
                None => self.changelog(format!("cl:{}", f.id), n.md.clone(), cx),
            },
            Some(Some(Err(e))) => {
                let id = f.id;
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().text_sm().text_color(theme.danger).child(e.clone()))
                    .child(
                        Button::new(SharedString::from(format!("retry:{id}")))
                            .xsmall()
                            .outline()
                            .flex_none()
                            .label("Try again")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.notes.remove(&id);
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
        };
        let earlier = match self.notes.get(&f.id) {
            Some(Some(Ok(n))) if n.earlier_count > 0 && n.same.is_none() => Some(self.earlier_row(f.id, n, cx)),
            _ => None,
        };
        let last = ix + 1 == self.files.len();
        v_flex()
            .w_full()
            // So the last version can scroll up to the top too.
            .when(last, |c| c.min_h(room))
            .child(if ix == reading { div().h(head).flex_none() } else { self.section_head(ix, head, two_lines, cx) })
            .child(
                v_flex()
                    .px_5()
                    .pt_3()
                    .pb(rems(GAP))
                    .gap_2()
                    .children(self.facts(&f, cx))
                    // One file listed for many Minecraft versions says so.
                    .when_some(f.many_versions_text(), |c, text| c.child(widgets::many_versions_line(text, cx)))
                    .child(body)
                    .children(earlier),
            )
            .into_any_element()
    }

    /// The row between a version's line and its notes: which server files it
    /// has, and for the installed one what else can be done with it.
    fn facts(&self, f: &cf::File, cx: &Context<Self>) -> Option<Div> {
        let mut out: Vec<AnyElement> = Vec::new();
        let muted = cx.theme().muted_foreground;
        if self.pack && f.has_server_files() {
            out.push(widgets::server_files_chip(format!("srv:{}", f.id), cx));
        } else if self.server.is_some() {
            out.push(no_server_chip(format!("nosrv:{}", f.id), cx));
        } else if self.pack && self.recommended == Some(f.id) && self.files.iter().any(|f| f.has_server_files()) {
            // Other versions of this pack have a server pack: someone hosting
            // from it should know before updating.
            out.push(widgets::caption("No server files yet", cx).text_xs().into_any_element());
        }
        let on_inst = self.server.as_ref().map(|m| inst_file(&m.inst));
        let installed = f.id == self.installed_file;
        if on_inst == Some(f.id) && !(installed && self.installed_word() == "Your instance") {
            out.push(widgets::chip(muted).child("Your instance").into_any_element());
        }
        if installed {
            out.extend(self.installed_actions(f, cx));
        }
        (!out.is_empty()).then(|| h_flex().flex_wrap().gap_2().children(out))
    }

    /// The installed version's own buttons: the same file again, to get back
    /// what it ships (a pack's configs, a mod's jar), and the mod's config.
    fn installed_actions(&self, f: &cf::File, cx: &Context<Self>) -> Vec<AnyElement> {
        let block = self.server_block(f, cx);
        let (view, file) = (cx.entity(), f.clone());
        let mut out = vec![
            Button::new("reinstall")
                .small()
                .outline()
                .icon(IconName::RotateCcw)
                .label("Reinstall")
                .tooltip(if self.server.is_some() {
                    "Install this server pack again: shows every file on the server that differs from it"
                } else if self.pack {
                    "Install this version again: lists every config that differs from the pack's so you can reset it, and puts back missing files"
                } else {
                    "Download this version again in place of the installed file"
                })
                .disabled(self.locked || block.is_some())
                .when_some(block, |b, t| b.tooltip(t))
                .on_click(move |_, window, cx| VersionsView::install(&view, file.clone(), window, cx))
                .into_any_element(),
        ];
        if let Some(root) = self.root.clone().filter(|_| !self.pack) {
            let (store, pid, from) = (self.store.clone(), self.project_id, self.from.clone());
            let (s2, r2, f2) = (store.clone(), root.clone(), from.clone());
            out.push(
                Button::new("edit-config")
                    .small()
                    .ghost()
                    .icon(IconName::Pencil)
                    .label("Edit config")
                    .tooltip("Edit this mod's config: its settings, or the file as text")
                    .on_click(move |_, window, cx| crate::config_editor::open_for_mod(s2.clone(), r2.clone(), pid, f2.clone(), window, cx))
                    .into_any_element(),
            );
            out.push(
                Button::new("reset-config")
                    .small()
                    .ghost()
                    .icon(IconName::Settings2)
                    .label("Reset config")
                    .tooltip("Reset config: remove this mod's config files so it writes fresh defaults (undo from History)")
                    .on_click(move |_, window, cx| open_reset_config(store.clone(), root.clone(), pid, from.clone(), window, cx))
                    .into_any_element(),
            );
        }
        out
    }

    /// Version `ix` in the list on the left: a click scrolls to its notes.
    fn index_row(&self, ix: usize, reading: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let f = &self.files[ix];
        let full: SharedString = f.display_name.clone().into();
        let mut line = hopper::time::relative(&f.file_date);
        let on_inst = self.server.as_ref().is_some_and(|m| inst_file(&m.inst) == f.id);
        let installed = f.id == self.installed_file;
        if on_inst && !installed {
            line = if line.is_empty() { "your instance".into() } else { format!("{line} · your instance") };
        }
        let green = crate::theme::solid(theme.success).0;
        v_flex()
            .id(ElementId::Name(format!("jump:{}", f.id).into()))
            .h(rems(ROW_H))
            .w_full()
            .flex_none()
            .justify_center()
            .px_4()
            .border_b_1()
            .border_color(theme.border)
            .clickable(cx)
            .map(|r| {
                if ix == reading {
                    return widgets::row_selected(r, cx);
                }
                // The installed one stands out wherever the list is scrolled.
                let r = if installed { widgets::row_selected_in(r, green) } else { r };
                r.hover(|s| widgets::row_hover(s, cx))
            })
            .child(
                h_flex()
                    .w_full()
                    .gap_1p5()
                    .child(div().min_w_0().truncate().text_sm().font_medium().child(self.titles[ix].clone()))
                    .child(release_chip(f, false, cx))
                    .when(self.pack && f.has_server_files(), |r| {
                        r.child(div().flex_1()).child(Icon::new(IconName::Server).xsmall().flex_none().text_color(theme.muted_foreground))
                    }),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_1p5()
                    .child(widgets::caption(line, cx).min_w_0().text_xs().truncate())
                    .when(installed, |r| r.child(installed_chip(self.installed_word(), false, cx))),
            )
            .when(full != self.titles[ix] && !full.is_empty(), |d| {
                d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(w, cx))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.jump(ix, cx)))
            .into_any_element()
    }

    /// The small line under the name.
    fn status_line(&self) -> String {
        let label = hopper::instance_ops::pack_version_label(&self.from);
        let from = if label.is_empty() { self.from.clone() } else { label };
        let ready = matches!(self.loaded, Some(Ok(())));
        let behind = if ready { format!(" · {}", hopper::version_list::behind_text(self.behind)) } else { String::new() };
        match &self.server {
            Some(_) if self.loaded.is_none() => "Reading the server's version".to_string(),
            Some(m) if !m.known => format!("Your instance: {from} · the server's version isn't recorded"),
            Some(_) => format!("On the server: {from}{behind}"),
            None if self.installed_file != 0 => format!("Installed {from}{behind}"),
            None if ready => hopper::words::count(self.files.len(), "version"),
            None => String::new(),
        }
    }

    fn lock_note(&self, cx: &Context<Self>) -> Option<Div> {
        let root = self.root.clone().filter(|_| self.locked)?;
        let (store, file) = (self.store.clone(), self.from.clone());
        let theme = cx.theme();
        Some(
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
                        .min_w_0()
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
                ),
        )
    }

    /// The two panes: the versions, and every changelog in one scroll.
    fn panes(&mut self, total_h: Pixels, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let rem = window.rem_size();
        let (beside, two_lines) = panes(widgets::dialog_width(window, cx, DIALOG_W) / rem);
        let n = self.files.len();
        let reading = self.log.logical_scroll_top().item_ix.min(n.saturating_sub(1));
        // The version being read stays in sight in the list too.
        if self.reading != Some(reading) {
            let (row, top) = (rem * ROW_H, -self.index.offset().y);
            let (at, view) = (row * reading as f32, self.index.bounds().size.height);
            if view == px(0.) || at < top {
                self.index.set_offset(point(px(0.), -(at - row).max(px(0.))));
            } else if at + row * 2. > top + view {
                self.index.set_offset(point(px(0.), view - at - row * 2.));
            }
            self.reading = Some(reading);
        }
        let border = cx.theme().border;
        let rows = crate::lazy_rows::lazy_rows(
            std::rc::Rc::new(vec![0; n]),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| range.map(|ix| this.index_row(ix, reading, cx)).collect()),
        );
        let index = div()
            .relative()
            .flex_none()
            .border_color(border)
            .map(|d| match beside {
                Some(w) => d.w(rems(w)).h_full().border_r_1(),
                None => d.w_full().h((total_h * 0.28).max(rem * (ROW_H + 0.5))).border_b_1(),
            })
            .child(
                div()
                    .id("versions-index")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.index)
                    // The rows run to the edges: no room at the top for rounded focus rings.
                    .child(div().mt(px(-crate::lazy_rows::END_PAD)).child(rows)),
            )
            .vertical_scrollbar(&self.index);

        let head = rem * if two_lines { 4.5 } else { 3.25 };
        let seen = self.log.viewport_bounds();
        let room = if seen.size.height > px(0.) { seen.size.height } else { total_h };
        let next = self.log.bounds_for_item(reading + 1).map(|b| b.top() - seen.top());
        let log = div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(list(self.log.clone(), cx.processor(move |this, ix: usize, _, cx| this.section(ix, reading, head, two_lines, room, cx))).size_full())
            .when(n > 0, |d| {
                d.child(
                    self.section_head(reading, head, two_lines, cx)
                        .id("versions-head")
                        .absolute()
                        .left_0()
                        .top(pushed(next, head, rem * GAP))
                        // Clicks stay on it, the wheel goes to the notes under it.
                        .block_mouse_except_scroll(),
                )
            })
            .vertical_scrollbar(&self.log);
        div()
            .flex()
            .when(beside.is_none(), |d| d.flex_col())
            .flex_1()
            .min_h_0()
            .w_full()
            .border_t_1()
            .border_color(border)
            .child(index)
            .child(log)
            .into_any_element()
    }
}

/// The colour of a test version (a beta or an alpha).
fn test_color(f: &cf::File, cx: &App) -> Option<Hsla> {
    match f.release_type {
        2 => Some(cx.theme().magenta),
        3 => Some(cx.theme().warning),
        _ => None,
    }
}

/// A version's Release / Beta / Alpha chip: a release stays quiet, a test
/// version is a solid block in capitals, larger in a version's own line.
fn release_chip(f: &cf::File, large: bool, cx: &App) -> gpui_kit::component::tag::Tag {
    let Some(color) = test_color(f, cx) else {
        return widgets::chip(if f.release_type == 1 { cx.theme().success } else { cx.theme().muted_foreground }).child(f.release_name());
    };
    solid_chip(color, large).child(f.release_name().to_uppercase())
}

/// The green chip on the installed version, the same block as a beta's.
fn installed_chip(word: &str, large: bool, cx: &App) -> gpui_kit::component::tag::Tag {
    solid_chip(cx.theme().success, large).gap_1().child(Icon::new(IconName::Check).xsmall().flex_none()).child(word.to_uppercase())
}

fn solid_chip(color: Hsla, large: bool) -> gpui_kit::component::tag::Tag {
    let (fill, ink) = crate::theme::solid(color);
    gpui_kit::component::tag::Tag::custom(fill, ink, gpui_kit::transparent_black())
        .xsmall()
        .when(large, |t| t.text_sm().px_2())
        .flex_none()
        .whitespace_nowrap()
        .rounded(crate::theme::radius_sm())
        .map(widgets::chip_pad)
        .font_bold()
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
/// `cut` limits it to the first `cut` lines (a preview), cut from the text
/// as shown so a translation previews too. `on_link` handles a clicked link.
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
        .on_link_click(widgets::link_handler(Arc::new(on_link), true))
        .into_any_element()
}

impl Render for VersionsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rem = window.rem_size();
        // What the window leaves under the dialog's top, its own padding and
        // a margin; past that, no taller than reads well.
        let total_h = (window.viewport_size().height - rem * (DIALOG_TOP + 1.5) - px(16.)).min(rem * 48.).max(rem * 12.);
        let icon = self.store.read(cx).image(&self.icon).map(Path::to_path_buf);
        // Clear of the dialog's close button.
        let header = mod_header(icon.as_deref(), self.name.clone(), self.status_line(), cx).pl_5().pr_12().pb_4();
        // The translate bar covers every changelog read so far.
        let texts: Vec<SharedString> = self.notes.values().filter_map(|n| n.as_ref()?.as_ref().ok().map(|n| n.md.clone())).collect();
        let bar = widgets::translate_bar("versions-tr", "This changelog", texts, &self.store, cx);
        let notices: Vec<AnyElement> = self.lock_note(cx).map(IntoElement::into_any_element).into_iter().chain(bar).collect();
        let ready = matches!(self.loaded, Some(Ok(())));
        let body: AnyElement = match &self.loaded {
            None => h_flex()
                .px_5()
                .pb_5()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Fetching versions", cx))
                .into_any_element(),
            Some(Err(e)) => div().px_5().pb_5().text_sm().text_color(cx.theme().danger).child(e.clone()).into_any_element(),
            Some(Ok(())) if self.files.is_empty() => widgets::caption("No versions to show.", cx).px_5().pb_5().into_any_element(),
            Some(Ok(())) => self.panes(total_h, window, cx),
        };
        v_flex()
            .when(ready && !self.files.is_empty(), |c| c.h(total_h))
            .child(header)
            .when(!notices.is_empty(), |c| c.child(v_flex().gap_2().px_5().pb_4().children(notices)))
            .child(body)
    }
}

/// The dialog around a [`VersionsView`]: its header names the mod, so there
/// is no title, and the panes run to the edges.
fn open_view(view: Entity<VersionsView>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .pl_0()
            .pr_0()
            .pb_0()
            .w(rems(DIALOG_W).to_pixels(window.rem_size()))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
    });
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
    let v = hopper::version_list::label(f);
    // A long title would push the other buttons off the line.
    match v.char_indices().nth(24) {
        Some((i, _)) => format!("{}…", &v[..i]),
        None => v,
    }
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

/// Opens versions and changelogs for an installed project, scrolled to
/// `focus`.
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
/// instance (from Browse or Mod Peek), scrolled to `file`. `recommended` is
/// the file its Install button takes.
#[allow(clippy::too_many_arguments)]
pub fn open_browse(
    store: Entity<Store>,
    root: Option<PathBuf>,
    m: &cf::Mod,
    file: cf::File,
    recommended: Option<u64>,
    all_files: Vec<cf::File>,
    class: u32,
    pack: bool,
    on_install: Option<Arc<dyn Fn(cf::File, &mut Window, &mut App) + Send + Sync>>,
    window: &mut Window,
    cx: &mut App,
) {
    let icon = m.icon().unwrap_or_default().to_string();
    store.update(cx, |s, _| s.want_image(&icon));
    let tick = store.read(cx).tr_tick().clone();
    let view = cx.new(|cx| {
        cx.observe(&tick, |_, _, cx| cx.notify()).detach();
        let mut v = VersionsView::new(store, root, m.id, pack, m.name.clone(), icon, file.file_name.clone(), 0);
        v.recommended = recommended;
        v.on_install = on_install;
        v.focus = Some(file);
        v.load_browse(all_files, class, cx);
        v
    });
    open_view(view, window, cx);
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
    let tick = store.read(cx).tr_tick().clone();
    let view = cx.new(|cx| {
        cx.observe(&tick, |_, _, cx| cx.notify()).detach();
        // A server's buttons follow whether it runs.
        if server.is_some() {
            cx.observe(&store, |_, _, cx| cx.notify()).detach();
        }
        let mut v = VersionsView::new(store, Some(root), project_id, pack, name, icon, from, installed_file);
        v.locked = locked;
        v.focus = focus;
        v.server = server;
        v.load(update, cx);
        v
    });
    open_view(view, window, cx);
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
/// files (with short ones). Nothing is downloaded.
pub fn open_sample(store: Entity<Store>, versions: usize, lines: usize, others: usize, window: &mut Window, cx: &mut App) {
    let Some(root) = store.read(cx).instances().first().map(|i| i.root.clone()) else {
        return;
    };
    let mk = |k: usize| cf::File {
        id: 5_000_000 + k as u64,
        mod_id: 238222,
        display_name: format!("example-1.21.1-neoforge-19.21.{k}.{}", 100 + k),
        file_name: format!("example-1.21.1-neoforge-19.21.{k}.{}.jar", 100 + k),
        release_type: if k % 5 == 3 { 2 } else { 1 },
        file_date: format!("2026-{:02}-{:02}T10:00:00Z", 1 + k / 3, 1 + (k * 7) % 27),
        download_url: Some("https://example.invalid/x.jar".into()),
        game_versions: vec!["1.21.1".into(), "NeoForge".into()],
        ..Default::default()
    };
    // Newest first; the installed one is the oldest.
    let mut files: Vec<cf::File> = (0..=versions).rev().map(mk).collect();
    // Older files, with short changelogs.
    let shown = files.len();
    files.extend((0..others).map(|j| cf::File {
        id: 4_000_000 - j as u64,
        display_name: format!("example-1.20.1-forge-15.20.{}.{}", 99 - j % 90, j),
        file_name: format!("example-1.20.1-forge-15.20.{}.{}.jar", 99 - j % 90, j),
        file_date: format!("2025-{:02}-{:02}T10:00:00Z", 12 - (j / 28) % 12, 28 - j % 28),
        ..mk(0)
    }));
    let view = cx.new(|cx| {
        let tick = store.read(cx).tr_tick().clone();
        cx.observe(&tick, |_, _, cx| cx.notify()).detach();
        let installed = &files[versions];
        let mut v = VersionsView::new(store.clone(), Some(root), 238222, false, "Example Mod".into(), String::new(), installed.file_name.clone(), installed.id);
        v.recommended = files.first().filter(|_| versions > 0).map(|f| f.id);
        for (i, f) in files.iter().enumerate() {
            let md = sample_changelog(i, if i < shown { lines } else { 6 }).into();
            v.notes.insert(f.id, Some(Ok(Notes { md, ..Default::default() })));
        }
        v.set_files(files, cx);
        v
    });
    open_view(view, window, cx);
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
    use super::{Shown, panes, pushed, sample_changelog};
    use gpui_kit::px;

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
    fn the_list_narrows_then_goes_above_the_changelogs() {
        assert_eq!(panes(56.), (Some(14.), false));
        assert_eq!(panes(44.), (Some(14.), false));
        // Too narrow for the button after the name.
        assert_eq!(panes(40.), (Some(11.), true));
        assert_eq!(panes(31.), (None, false));
        assert_eq!(panes(25.), (None, true));
    }

    #[test]
    fn the_next_versions_line_pushes_this_one_up() {
        let head = px(50.);
        let gap = px(10.);
        assert_eq!(pushed(None, head, gap), px(0.));
        assert_eq!(pushed(Some(px(300.)), head, gap), px(0.));
        assert_eq!(pushed(Some(px(60.)), head, gap), px(0.));
        // The gap stays between the two.
        assert_eq!(pushed(Some(px(20.)), head, gap), px(-40.));
    }
}
