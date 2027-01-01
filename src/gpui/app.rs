//! The window's root view: title bar with navigation, the current page and
//! the background-jobs strip.

use crate::browse::{BrowseEvent, BrowseView};
use crate::library::{LibraryEvent, LibraryView};
use crate::servers::{ServersEvent, ServersView};
use crate::settings_page::SettingsPage;
use crate::store::{Store, StoreEvent};
use crate::widgets;
use crate::widgets::Clickable as _;
use crate::widgets::ToastAction as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, TitleBar, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

gpui_kit::actions!(
    hopper,
    [
        Find,
        SaveSettings,
        Refresh,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        GoLibrary,
        GoBrowse,
        GoServers,
        GoSync,
        PrevInstance,
        NextInstance,
        CommandPalette,
        OpenSettings,
        ToggleAppearance,
        OpenCfKey,
        OpenPushSetting,
        GoBack,
        GoForward,
        ClosePanel
    ]
);

/// The next zoom step above `z` (the last one when there is none).
pub(crate) fn zoom_next(z: u16) -> u16 {
    AppView::ZOOMS.iter().copied().find(|s| *s > z).unwrap_or(*AppView::ZOOMS.last().unwrap_or(&200))
}

/// The next zoom step below `z` (the first one when there is none).
pub(crate) fn zoom_prev(z: u16) -> u16 {
    AppView::ZOOMS.iter().rev().copied().find(|s| *s < z).unwrap_or(AppView::ZOOMS[0])
}

/// Where the window opens, and on which display: where it was last, on the
/// display it was on. Centered on the main one when that display is gone.
/// The display has to be named: without one the system places the window on
/// the main display, and centers it there when its place is elsewhere.
pub fn start_bounds(saved: Option<hopper::settings::SavedWindow>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let centered = |on, s| Bounds::centered(on, s, cx);
    let Some(w) = saved else { return (WindowBounds::Windowed(centered(None, size(px(1440.), px(900.)))), None) };
    let displays = cx.displays();
    let screens: Vec<(String, Bounds<Pixels>)> = displays.iter().map(|d| (display_name(d.as_ref()), d.bounds())).collect();
    let b = saved_bounds(&w);
    let (b, on) = match saved_display(&w, &screens) {
        Some((i, true)) => (b, Some(displays[i].id())),
        Some((i, false)) => {
            let room = screens[i].1.size;
            let on = Some(displays[i].id());
            (centered(on, size(b.size.width.min(room.width), b.size.height.min(room.height))), on)
        }
        None => return (WindowBounds::Windowed(centered(None, size(px(1440.), px(900.)))), None),
    };
    (if w.maximized { WindowBounds::Maximized(b) } else { WindowBounds::Windowed(b) }, on)
}

fn saved_bounds(w: &hopper::settings::SavedWindow) -> Bounds<Pixels> {
    Bounds::new(point(px(w.x), px(w.y)), size(px(w.width.max(960.)), px(w.height.max(600.))))
}

/// A display's id as [`hopper::settings::SavedWindow::display`] keeps it.
fn display_name(d: &dyn PlatformDisplay) -> String {
    d.uuid().map(|u| u.to_string()).unwrap_or_default()
}

/// Which of `screens` (id, bounds) the window goes back to, and whether its
/// place there still holds (else it is centered on it). The one it was on;
/// when no screen has that id (monitors can get new ones, and an older Hopper
/// saved none), the one its middle is on. `None`: that monitor is gone.
fn saved_display(w: &hopper::settings::SavedWindow, screens: &[(String, Bounds<Pixels>)]) -> Option<(usize, bool)> {
    let b = saved_bounds(w);
    let same = (!w.display.is_empty()).then(|| screens.iter().position(|(id, _)| *id == w.display)).flatten();
    let i = same.or_else(|| screens.iter().position(|(_, s)| s.contains(&b.center())))?;
    let s = &screens[i].1;
    // Some of its title bar must be on it, or it can't be moved back; and its
    // middle, or the system centers it by itself.
    let grab = Bounds::new(b.origin + point(px(40.), px(8.)), size(px(120.), px(20.)));
    let title = screens.iter().any(|(_, s)| s.intersects(&grab));
    Some((i, title && s.contains(&b.center())))
}

/// App-wide keys.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        // Not inside a code editor (Java arguments, configs): it has its own
        // find panel, and a context-less binding would outrank it.
        KeyBinding::new("ctrl-f", Find, Some("!(Input && mode == editor)")),
        KeyBinding::new("ctrl-s", SaveSettings, None),
        KeyBinding::new("f5", Refresh, None),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl-+", ZoomIn, None),
        KeyBinding::new("ctrl-shift-=", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
        KeyBinding::new("ctrl-1", GoLibrary, None),
        KeyBinding::new("ctrl-2", GoBrowse, None),
        KeyBinding::new("ctrl-3", GoServers, None),
        KeyBinding::new("ctrl-4", GoSync, None),
        KeyBinding::new("ctrl-up", PrevInstance, None),
        KeyBinding::new("ctrl-down", NextInstance, None),
        KeyBinding::new("ctrl-k", CommandPalette, None),
        KeyBinding::new("ctrl-p", CommandPalette, None),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-shift-a", ToggleAppearance, None),
        KeyBinding::new("alt-left", GoBack, None),
        KeyBinding::new("alt-right", GoForward, None),
        // Inputs, dialogs and the palette take Esc first.
        KeyBinding::new("escape", ClosePanel, None),
    ]);
    // A dialog sits outside the app's own tree, so Alt+Left / Alt+Right
    // there end up here: they close it, as the mouse buttons do.
    cx.on_action(|_: &GoBack, cx| close_dialog_now(cx));
    cx.on_action(|_: &GoForward, cx| close_dialog_now(cx));
}

fn close_dialog_now(cx: &mut App) {
    if let Some(w) = cx.active_window() {
        w.update(cx, |_, window, cx| {
            if window.has_active_dialog(cx) {
                window.close_dialog(cx);
            }
        })
        .ok();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Library,
    Browse,
    /// Servers, each with its Sync tab (once a page of its own).
    Servers,
    Settings,
}

impl Page {
    pub(crate) const ALL: [Page; 3] = [Page::Library, Page::Browse, Page::Servers];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Page::Library => "Library",
            Page::Browse => "Browse",
            Page::Servers => "Servers",
            Page::Settings => "Settings",
        }
    }

    /// Its key in settings.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Page::Library => "library",
            Page::Browse => "browse",
            Page::Servers => "servers",
            Page::Settings => "settings",
        }
    }

    /// A start page from settings (Settings itself isn't one).
    pub(crate) fn from_key(key: &str) -> Option<Page> {
        // Server sync is a server's Sync tab now.
        if key == "sync" {
            return Some(Page::Servers);
        }
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    fn icon(self) -> IconName {
        match self {
            Page::Library => IconName::LibraryBig,
            Page::Browse => IconName::Compass,
            Page::Servers => IconName::Server,
            Page::Settings => IconName::Settings,
        }
    }
}

pub struct AppView {
    pub(crate) store: Entity<Store>,
    pub(crate) page: Page,
    pub(crate) library: Entity<LibraryView>,
    pub(crate) browse: Entity<BrowseView>,
    pub(crate) servers: Entity<ServersView>,
    settings: Entity<SettingsPage>,
    focus: FocusHandle,
    /// The tasks button and its popover.
    tasks: Entity<crate::tasks::TasksButton>,
    appearance: Entity<crate::appearance::AppearanceButton>,
    perf: Entity<crate::perf::Perf>,
    /// Saves the window's place once it settles.
    _save_bounds: Option<Task<()>>,
    /// The MCP request loop, while MCP is on (see `mcp::start`), and what
    /// the server was last set to.
    pub(crate) _mcp: Option<Task<()>>,
    pub(crate) mcp_applied: Option<crate::mcp::Wanted>,
    /// Restarts into a downloaded update once nothing is going on.
    _auto_restart: Option<Task<()>>,
    /// Jobs already reported, and servers already reported as crashed.
    told_jobs: std::collections::HashSet<u64>,
    told_crashes: std::collections::HashSet<std::path::PathBuf>,
    /// File pages already said to wait for the player (see `job_toast::waiting`).
    told_waits: std::collections::HashSet<String>,
    /// The Ctrl+K command palette, while open.
    pub(crate) palette: Option<crate::palette::Open>,
    /// Back and forward.
    history: crate::nav::History,
    /// What Discord shows (see `discord.rs`).
    _discord: Option<crate::discord::Hook>,
    _subscriptions: Vec<Subscription>,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.new(Store::new);
        crate::memlog::start(store.clone(), cx);
        // The start-up scans are done by now: give their free heap pages back.
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(25)).await;
            hopper::heap::trim_soon();
        })
        .detach();
        let library = cx.new(|cx| LibraryView::new(store.clone(), window, cx));
        let browse = cx.new(|cx| BrowseView::new(store.clone(), window, cx));
        crate::rest::start(window, cx);
        let servers = cx.new(|cx| ServersView::new(store.clone(), None, window, cx));
        let settings = cx.new(|cx| SettingsPage::new(store.clone(), window, cx));
        let tasks = cx.new(|cx| crate::tasks::TasksButton::new(store.clone(), cx));
        let me = cx.entity().downgrade();
        let perf = {
            let store = store.clone();
            cx.new(|cx| crate::perf::Perf::new(store, window, cx))
        };
        let appearance = cx.new(|cx| crate::appearance::AppearanceButton::new(store.clone(), me, cx));
        let peek = library.read(cx).peek_view(cx);
        let friends = library.read(cx).friends().clone();
        let subs = vec![
            // The Friends panel's share popover is drawn over the window.
            cx.subscribe(&friends, |_, _, _: &crate::friends::FriendsEvent, cx| cx.notify()),
            // Each page notifies when it moves: back and forward note it.
            cx.observe(&library, |this, _, cx| this.track(cx)),
            crate::browse::observe_peek(&peek, cx, |this, cx| this.track(cx)),
            cx.observe(&browse, |this, _, cx| this.track(cx)),
            cx.observe(&servers, |this, _, cx| this.track(cx)),
            cx.observe(&settings, |this, _, cx| this.track(cx)),
            cx.observe(&store, |this, store, cx| {
                // A dialog, Tasks or Browse opened a pack update.
                if let Some((root, to)) = store.update(cx, |s, _| s.take_pack_ask()) {
                    this.go(Page::Library, cx);
                    this.library.update(cx, |l, cx| match to {
                        Some((file, back)) => l.open_pack(root, file, back, cx),
                        None => l.show_pack(&root, cx),
                    });
                }
                cx.notify()
            }),
            // The hero drift stops while unfocused; a redraw starts it again.
            // Coming back also reads the friend list if it is getting old.
            {
                let store = store.clone();
                cx.observe_window_activation(window, move |_, window, cx| {
                    if window.is_window_active() {
                        store.update(cx, |s, _| s.window_focused());
                    }
                    cx.notify()
                })
            },
            cx.observe(&tasks, |_, _, cx| cx.notify()),
            cx.subscribe_in(&store, window, |this, _, event, window, cx| match event {
                StoreEvent::BrowsePacksFor(place) => {
                    let place = place.clone();
                    this.browse.update(cx, |b, cx| b.browse_packs_for_server(place, cx));
                    this.go(Page::Browse, cx);
                }
                StoreEvent::GameStarted => {
                    if this.store.read(cx).settings().minimize_while_playing {
                        window.minimize_window();
                    }
                }
                StoreEvent::SettingsArrived { root, wrote, group } => {
                    let what = if wrote.n == 1 { "1".to_string() } else { wrote.n.to_string() };
                    let who = widgets::short_label(&wrote.who, 32);
                    let title = format!("{who} changed {what} {} setting{}", wrote.mod_name, if wrote.n == 1 { "" } else { "s" });
                    let inst = this.store.read(cx).instance(root).map(|i| i.name.clone()).unwrap_or_else(|| group.clone());
                    // "They're in…" read as the friend, not the settings.
                    let change = if wrote.n == 1 { "Their change is" } else { "Their changes are" };
                    let body = format!("{change} in {} now. Your other settings stayed the same.", widgets::short_label(&inst, 40));
                    let tip = format!("Puts your {} settings back as they were", wrote.mod_name);
                    let (store, root, wrote) = (this.store.clone(), root.clone(), wrote.clone());
                    let done = std::rc::Rc::new(std::cell::Cell::new(false));
                    let n = gpui_kit::component::notification::Notification::info(body).title(title).action_below(move |_, _, cx| {
                        let (store, root, wrote, done) = (store.clone(), root.clone(), wrote.clone(), done.clone());
                        Button::new("settings-undo").label("Undo").tooltip(tip.clone()).small().outline().disabled(done.get()).on_click(cx.listener(
                            move |note, _, window, cx| {
                                if !done.replace(true) {
                                    store.update(cx, |s, cx| s.undo_settings(&root, &wrote, cx));
                                }
                                note.dismiss(window, cx);
                            },
                        ))
                    });
                    window.push_notification(n, cx);
                }
                // The open settings views read their files again themselves.
                StoreEvent::SettingsWritten(_) => {}
                StoreEvent::SettingsShared { root, m, mod_name, who } => {
                    // Players asked whether closing this stops the sharing:
                    // say it doesn't, and that the button is the way out.
                    let title = format!("{} shares their {mod_name} settings with your group", widgets::short_label(who, 32));
                    let body = "You'll get their changes to these settings. Closing this keeps it that way.".to_string();
                    let tip = format!("Your {mod_name} settings stay yours; friends' changes wait until you sync again. You can change this later on the Configs tab, on {mod_name}'s page.");
                    let (store, root, m) = (this.store.clone(), root.clone(), m.clone());
                    let n = gpui_kit::component::notification::Notification::info(body).title(title).action_below(move |_, _, cx| {
                        let (store, root, m) = (store.clone(), root.clone(), m.clone());
                        Button::new("settings-keep").label("Keep my own settings").tooltip(tip.clone()).small().outline().on_click(cx.listener(
                            move |note, _, window, cx| {
                                store.update(cx, |s, cx| s.keep_settings(&root, &m, true, cx));
                                note.dismiss(window, cx);
                            },
                        ))
                    });
                    window.push_notification(n, cx);
                }
                StoreEvent::GroupNeeds(ask) => crate::group_needs::open(this.store.clone(), (**ask).clone(), window, cx),
                StoreEvent::PackOffer { e, group, text } => {
                    // One toast per pack, up until answered: Get opens the
                    // usual Follow dialog, Not now never asks again.
                    struct PackOffer;
                    let icon = crate::friends::pack_look(this.store.read(cx), &e.code).0;
                    let (store, e, group, text) = (this.store.clone(), e.clone(), group.clone(), text.clone());
                    let key = SharedString::from(format!("pack-offer:{}/{}", e.from, e.inst));
                    let n = gpui_kit::component::notification::Notification::new().id1::<PackOffer>(key).autohide(false).content(move |_, _, cx| {
                        let (s1, s2, e1, e2, group) = (store.clone(), store.clone(), e.clone(), e.clone(), group.clone());
                        v_flex()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .when_some(icon.clone(), |r, p| r.child(widgets::thumb(Some(&p), rems(1.75), cx)))
                                    .child(div().flex_1().min_w_0().text_sm().child(text.clone())),
                            )
                            .child(
                                h_flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(Button::new("pack-offer-no").label("Not now").small().outline().on_click(cx.listener(
                                        move |note, _, window, cx| {
                                            s1.update(cx, |s, cx| s.not_now_pack(&e1.from, &e1.inst, &group, cx));
                                            note.dismiss(window, cx);
                                        },
                                    )))
                                    .child(Button::new("pack-offer-get").label("Get").small().primary().on_click(cx.listener(
                                        move |note, _, window, cx| {
                                            crate::friends::open_follow(s2.clone(), &e2, window, cx);
                                            note.dismiss(window, cx);
                                        },
                                    ))),
                            )
                            .into_any_element()
                    });
                    window.push_notification(n, cx);
                }
                StoreEvent::ServerJarsAsk { root, jars, added } => {
                    let conflicts = jars
                        .iter()
                        .map(|(path, c)| crate::drop_conflicts::Conflict {
                            path: path.clone(),
                            mod_name: c.mod_name.clone(),
                            old_file: c.old_file.clone(),
                            old_version: c.old_version.clone(),
                            // The panel replaces every copy by itself.
                            more_old: Vec::new(),
                            new_version: c.new_version.clone(),
                            same_name: c.same_name,
                            server: true,
                        })
                        .collect();
                    let (store, root, added) = (this.store.clone(), root.clone(), *added);
                    let paths: Vec<_> = jars.iter().map(|(p, _)| p.clone()).collect();
                    crate::drop_conflicts::ask(
                        conflicts,
                        Default::default(),
                        window,
                        cx,
                        std::rc::Rc::new(move |plan, _, cx| {
                            let answered: Vec<_> = paths.iter().filter(|p| !plan.skip.contains(p)).cloned().collect();
                            // All skipped: the jars added before the question still want identifying.
                            if !answered.is_empty() || added {
                                store.read(cx).answer_server_jars(&root, answered, &plan.both, added);
                            }
                        }),
                    );
                }
                StoreEvent::Schedule(msg, bad) | StoreEvent::Notice(msg, bad) => {
                    let n = if *bad {
                        gpui_kit::component::notification::Notification::warning(msg.clone())
                    } else {
                        gpui_kit::component::notification::Notification::info(msg.clone())
                    };
                    window.push_notification(n, cx);
                    if *bad && !window.is_window_active() {
                        crate::tray::notify("Hopper", msg, true);
                    }
                }
                StoreEvent::GitHubLimited(msg) => {
                    // One notice whatever holds it up: a second one replaces
                    // the first rather than stacking.
                    struct GitHubLimit;
                    let token = hopper::sources::http::has_github_token();
                    let text = if token { msg.clone() } else { format!("{msg} A free GitHub token lifts the limit; it needs no permissions.") };
                    let mut n = gpui_kit::component::notification::Notification::warning(text).id::<GitHubLimit>();
                    if !token {
                        let app = cx.entity().downgrade();
                        n = n.action_below(move |_, _, cx| {
                            let app = app.clone();
                            gpui_kit::component::button::Button::new("gh-limit-token")
                                .label("Add a GitHub token")
                                .on_click(cx.listener(move |note, _, window, cx| {
                                    app.update(cx, |a, cx| a.open_settings_at("github-token", cx)).ok();
                                    note.dismiss(window, cx);
                                }))
                        });
                    }
                    window.push_notification(n, cx);
                    if !window.is_window_active() {
                        crate::tray::notify("Hopper", msg, true);
                    }
                }
                StoreEvent::GameCrashed(name, top, open, loading) => {
                    let mut body = match top {
                        Some(m) => format!("Hopper thinks {m} caused it. Open Hopper → Logs & crashes for more."),
                        None => "Open Hopper → Logs & crashes to see why.".to_string(),
                    };
                    if *open {
                        body.push_str(if *loading { " You can close the game." } else { " You can close the game's error screen." });
                    }
                    let what = if *loading { "couldn't load" } else { "crashed" };
                    crate::tray::notify(&format!("{name} {what}"), &body, true);
                }
                StoreEvent::JoinFailed(name, title, why) => {
                    crate::tray::notify(&format!("{name}: {title}"), &format!("{why} Open Hopper → Logs & crashes for what to do."), true);
                }
                StoreEvent::GamesEnded => {
                    if this.store.read(cx).settings().minimize_while_playing {
                        crate::activate(window);
                    }
                }
                StoreEvent::PairRequest(req) => {
                    let Some(hub) = this.store.read(cx).peer_hub() else { return };
                    let req = req.clone();
                    // Don't jump in front of whatever the user is doing:
                    // the dialog waits in Hopper, and Windows says it's there.
                    if !window.is_window_active() {
                        crate::tray::notify(
                            "Pairing request",
                            &format!("{} wants to pair with this PC. Open Hopper to answer.", req.name),
                            false,
                        );
                    }
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let (h1, h2) = (hub.clone(), hub.clone());
                        alert
                            .title(format!("Pair with {}?", req.name))
                            .description(format!(
                                "From {}. Accept only if this code matches the one on their screen: {}. Once paired, they can read and write this PC's instance folders (mods, config…); replaced files are backed up.",
                                req.addr, req.code
                            ))
                            .confirm()
                            .ok_text("Accept")
                            .cancel_text("Decline")
                            .on_ok(move |_, _, _| {
                                h1.answer(true);
                                true
                            })
                            .on_cancel(move |_, _, _| {
                                h2.answer(false);
                                true
                            })
                    });
                }
                // The Performance tab listens for its own instance.
                StoreEvent::SessionSaved(_) => {}
                // The Library reads the changed folder again itself.
                StoreEvent::DiskContent(..) => {}
                // The Servers page reloads its open tab itself.
                StoreEvent::PanelChanged(..) => {}
                // The crash strips and the Library read it again themselves.
                StoreEvent::CrashesChanged(..) | StoreEvent::ServerIcon { .. } => {}
                StoreEvent::ShowServer { root, compare } => {
                    let root = root.clone();
                    if *compare {
                        this.open_sync(Some(root), cx);
                    } else {
                        this.servers.update(cx, |s, cx| s.pick(root, cx));
                        this.go(Page::Servers, cx);
                    }
                }
                StoreEvent::ShowInstance(root) => {
                    let root = root.clone();
                    this.library.update(cx, |l, cx| l.open(root, cx));
                    this.go(Page::Library, cx);
                }
                StoreEvent::ShowSettings(root) => {
                    let root = root.clone();
                    this.library.update(cx, |l, cx| l.open_settings(root, cx));
                    this.go(Page::Library, cx);
                }
                StoreEvent::ShowMemory(root) => {
                    let root = root.clone();
                    if this.store.read(cx).server(&root).is_some() {
                        this.servers.update(cx, |s, cx| {
                            s.pick(root, cx);
                            s.open_settings_page("java", window, cx);
                        });
                        this.go(Page::Servers, cx);
                    } else {
                        this.library.update(cx, |l, cx| l.open_memory(root, cx));
                        this.go(Page::Library, cx);
                    }
                }
                StoreEvent::Peek { root, project } => {
                    let (root, project) = (root.clone(), *project);
                    let here = this.page == Page::Servers && this.servers.update(cx, |s, cx| s.take_peek(&root, project, cx));
                    if here {
                        return;
                    }
                    if this.library.update(cx, |l, cx| l.peek(root.clone(), project, cx)) {
                        this.go(Page::Library, cx);
                    } else {
                        this.open_server(root.clone(), cx);
                        this.servers.update(cx, |s, cx| s.take_peek(&root, project, cx));
                    }
                }
                StoreEvent::Find { root, text } => {
                    let (root, text) = (root.clone(), text.clone());
                    this.browse.update(cx, |b, cx| {
                        b.browse_for(root, hopper::cf::CLASS_MODS, None, cx);
                        b.find(text, cx);
                    });
                    this.go(Page::Browse, cx);
                }
                StoreEvent::Project(project) => {
                    let project = *project;
                    this.browse.update(cx, |b, cx| b.show_project(project, cx));
                    this.go(Page::Browse, cx);
                }
                StoreEvent::Link(url) => {
                    crate::activate(window);
                    let url = url.clone();
                    this.browse.update(cx, |b, cx| {
                        if hopper::links::is_link(&url) {
                            b.open_link(&url, cx)
                        } else {
                            b.open_web_link(url, cx)
                        }
                    });
                    this.go(Page::Browse, cx);
                }
            }),
            cx.subscribe_in(&library, window, |this, _, event, window, cx| match event {
                LibraryEvent::Browse { root, class, dest } => {
                    let (root, class, dest) = (root.clone(), *class, dest.clone());
                    this.browse
                        .update(cx, |b, cx| b.browse_for(root, class, dest, cx));
                    this.go(Page::Browse, cx);
                }
                LibraryEvent::Find { root, text } => {
                    let (root, text) = (root.clone(), text.clone());
                    this.browse.update(cx, |b, cx| {
                        b.browse_for(root, hopper::cf::CLASS_MODS, None, cx);
                        b.find(text, cx);
                    });
                    this.go(Page::Browse, cx);
                }
                LibraryEvent::OpenProject { root, project } => {
                    let (root, project) = (root.clone(), *project);
                    this.browse.update(cx, |b, cx| b.open_project(root, project, cx));
                    this.go(Page::Browse, cx);
                }
                LibraryEvent::Compare(server) => {
                    let server = server.clone();
                    this.open_sync(Some(server), cx);
                }
                LibraryEvent::Servers(event) => this.servers_event(event, cx),
                LibraryEvent::BrowsePacks => {
                    this.browse
                        .update(cx, |b, cx| b.browse_class(hopper::cf::CLASS_MODPACKS, cx));
                    this.go(Page::Browse, cx);
                }
                LibraryEvent::First(choice) => this.start_first(*choice, window, cx),
                LibraryEvent::BringIn => {
                    crate::setup_wizard::open(this.store.clone(), cx.entity().downgrade(), false, window, cx)
                }
            }),
            cx.subscribe(&servers, |this, _, event, cx| this.servers_event(event, cx)),
            cx.subscribe(&browse, |this, _, event, cx| match event {
                BrowseEvent::OpenInstance(root) => {
                    let root = root.clone();
                    this.library.update(cx, |l, cx| l.open(root, cx));
                    this.go(Page::Library, cx);
                }
                BrowseEvent::OpenSettings => this.open_settings_at("cf-key", cx),
            }),
            cx.subscribe_in(&settings, window, |this, _, e: &crate::settings_page::SettingsEvent, window, cx| match e {
                crate::settings_page::SettingsEvent::RunSetup => {
                    crate::setup_wizard::open(this.store.clone(), cx.entity().downgrade(), false, window, cx)
                }
                crate::settings_page::SettingsEvent::BrowseSource(modrinth) => {
                    let modrinth = *modrinth;
                    this.browse.update(cx, |b, cx| b.set_source(modrinth, window, cx));
                }
                crate::settings_page::SettingsEvent::OpenServer(root) => this.open_server(root.clone(), cx),
            }),
        ];
        let mut view = Self {
            store,
            page: Page::Library,
            library,
            browse,
            servers,
            settings,
            focus: cx.focus_handle(),
            tasks,
            appearance,
            perf,
            _save_bounds: None,
            _mcp: None,
            mcp_applied: None,
            told_jobs: Default::default(),
            told_crashes: Default::default(),
            told_waits: Default::default(),
            palette: None,
            history: Default::default(),
            _auto_restart: None,
            _discord: None,
            _subscriptions: subs,
        };
        // Start where set in Settings, else where Hopper was left.
        let start = {
            let st = view.store.read(cx).settings();
            let key = if st.start_page.is_empty() { &st.last_page } else { &st.start_page };
            Page::from_key(key)
        };
        if let Some(p) = start
            && p != Page::Library
        {
            view.go(p, cx);
        }
        view.apply_args(window, cx);
        view._auto_restart = Some(Self::auto_restart(window, cx));
        view._discord = Some(crate::discord::start(cx));
        crate::java_form::init_java_gets(&view.store, cx);
        crate::setup_wizard::on_start(&view, window, cx);
        // One dialog at a time: the move offer waits for a start without
        // release notes.
        if !crate::whats_new::on_start(&view, window, cx) {
            crate::data_move::on_start(&view, window, cx);
        }
        // settings.json that didn't parse was kept aside: say so.
        if let Some(e) = hopper::settings::Settings::load_error() {
            cx.defer_in(window, move |_, window, cx| {
                window.push_notification(gpui_kit::component::notification::Notification::warning(e), cx)
            });
        }
        // Closing with work in flight asks first.
        window.on_window_should_close(cx, |window, cx| {
            let ok = quit_ok(window, cx);
            // Closing the window ends Hopper without the app's quit
            // callbacks, so Discord is cleared here too.
            if ok {
                crate::discord::shutdown();
                if let Err(e) = hopper::settings::flush() {
                    log::warn!("saving settings: {e:#}");
                }
            }
            ok
        });
        view.start_tray(window, cx);
        // "Follow Windows" follows it live.
        view._subscriptions.push(cx.observe_window_appearance(window, |this, _, cx| {
            let s = this.store.read(cx).settings();
            let forced = std::env::args().any(|a| a == "--theme");
            if s.theme_name.is_empty() && s.theme == 0 && !forced {
                let zoom = s.zoom;
                crate::theme::apply("", 0, zoom, cx);
            }
        }));
        // Remember where the window is, a moment after it stops moving.
        view._subscriptions.push(cx.observe_window_bounds(window, |this, window, cx| {
            // Not for dev runs at a given size or with the setup preview.
            if crate::dev_size().is_some() || std::env::args().any(|a| a == "--setup") {
                return;
            }
            let (b, maximized) = match window.window_bounds() {
                WindowBounds::Windowed(b) => (b, false),
                WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
            };
            let saved = hopper::settings::SavedWindow {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                width: f32::from(b.size.width),
                height: f32::from(b.size.height),
                maximized,
                display: window.display(cx).map(|d| display_name(d.as_ref())).unwrap_or_default(),
            };
            let store = this.store.clone();
            this._save_bounds = Some(cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(600))
                    .await;
                store
                    .update(cx, |s, cx| s.update_settings(|st| st.window = Some(saved), cx));
            }));
        }));
        crate::mcp::start(&mut view, window, cx);
        view
    }

    /// `--page browse|servers|sync`, `--search text` and `--server name`
    /// (its Sync tab),
    /// for scripted runs; a curseforge:// link opens in Browse.
    fn apply_args(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let args: Vec<String> = std::env::args().collect();
        if let Some(url) = args.iter().find(|a| hopper::links::is_link(a)).cloned() {
            self.browse.update(cx, |b, cx| b.open_link(&url, cx));
            self.go(Page::Browse, cx);
        }
        // A clicked mod link that started Hopper (see link_open.rs).
        if let Some(url) = crate::link_open::url_arg(&args) {
            self.browse.update(cx, |b, cx| b.open_web_link(url, cx));
            self.go(Page::Browse, cx);
        }
        window.focus(&self.focus, cx);
        let value = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1).cloned())
        };
        // A theme for this run only (screenshots).
        if let Some(t) = value("--theme").map(|t| t.trim_matches('"').to_string()) {
            let zoom = self.store.read(cx).settings().zoom;
            crate::theme::apply(&t, 0, zoom, cx);
            crate::theme::set_backdrop(window, crate::theme::backdrop(&t, 0, cx), cx.theme().mode.is_dark());
        }
        if let Some(q) = value("--search") {
            self.browse.update(cx, |b, cx| b.set_query(&q, window, cx));
        }
        if let Some(name) = value("--server") {
            // The rig's servers arrive a moment after start.
            cx.spawn(async move |this, cx| {
                for _ in 0..40 {
                    let done = this
                        .update(cx, |this, cx| {
                            let root = this
                                .store
                                .read(cx)
                                .servers()
                                .iter()
                                .find(|s| s.name.eq_ignore_ascii_case(&name))
                                .map(|s| s.root.clone());
                            if let Some(root) = root {
                                this.open_sync(Some(root), cx);
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
        }
        // The update preview for the first instance with a pack update, once
        // the update check has answered.
        if value("--dialog").as_deref() == Some("update") {
            let want = value("--instance").unwrap_or_default().to_lowercase();
            cx.spawn_in(window, async move |this, cx| {
                for _ in 0..60 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(500))
                        .await;
                    let found = this
                        .update_in(cx, |this, window, cx| {
                            let s = this.store.read(cx);
                            let hit = s
                                .instances()
                                .iter()
                                .filter(|i| i.name.to_lowercase().contains(&want))
                                .find_map(|i| s.pack_update(i).map(|f| (i.root.clone(), f.clone())));
                            if let Some((root, f)) = hit {
                                crate::pack_update::open(this.store.clone(), root, f, &[], window, cx);
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(true);
                    if found {
                        break;
                    }
                }
            })
            .detach();
        }
        // Dialogs need the window's root, which exists after this view.
        if let Some(d) = value("--dialog") {
            let want = value("--instance").unwrap_or_default().to_lowercase();
            let m = value("--mod").unwrap_or_default().to_lowercase();
            let state = value("--state").unwrap_or_else(|| "in-step".into());
            cx.defer_in(window, move |this, window, cx| match d.as_str() {
                "new" => crate::dialogs::open_create(this.store.clone(), window, cx),
                // The toasts with a button, with sample words, to check
                // their layout without a friend or GitHub to set them off.
                "toast-shared" | "toast-arrived" | "toast-github" => {
                    let root = this.store.read(cx).instances().first().map(|i| i.root.clone()).unwrap_or_default();
                    let (m, mod_name, who) = ("watermedia".to_string(), "WATERMeDIA: Multimedia API".to_string(), "McFawx".to_string());
                    let event = match d.as_str() {
                        "toast-shared" => StoreEvent::SettingsShared { root, m, mod_name, who },
                        "toast-arrived" => StoreEvent::SettingsArrived {
                            root,
                            wrote: hopper::configsync::Wrote1 { m, mod_name, n: 3, who, keys: Vec::new() },
                            group: "Weekend crew".to_string(),
                        },
                        _ => StoreEvent::GitHubLimited("GitHub won't answer this PC for the next 40 minutes.".to_string()),
                    };
                    this.store.update(cx, |_, cx| cx.emit(event));
                }
                // The friends notices of a group, with sample names: a new
                // pack offered (with the first pack instance's icon), a
                // locked mod kept, and the Friends panel's Try again bar.
                "toast-pack" | "toast-kept" | "given-up" => {
                    let s = this.store.read(cx);
                    let pack = s.instances().iter().find(|i| i.pack.as_ref().is_some_and(|p| p.project_id != 0)).cloned();
                    let root = s.instances().first().map(|i| i.root.clone()).unwrap_or_default();
                    let event = match d.as_str() {
                        "toast-pack" => {
                            let base = match pack.as_ref().and_then(|i| i.pack.as_ref()) {
                                Some(p) => hopper::sharecode::Base::Curse { project: p.project_id, file: p.file_id },
                                None => hopper::sharecode::Base::Plain { game_version: "1.21.1".into(), loader: "fabric".into() },
                            };
                            let code = hopper::sharecode::encode(&hopper::sharecode::Share { base, name: None, loader: None, entries: Vec::new() });
                            let e = hopper::mailbox::Event { from: "preview".into(), from_name: "Mia".into(), inst: "preview-pack".into(), name: "Mia's Skyblock".into(), code, ..Default::default() };
                            Some(StoreEvent::PackOffer { e: Box::new(e), group: String::new(), text: "Mia shared Mia's Skyblock. Get it?".into() })
                        }
                        "toast-kept" => Some(StoreEvent::Notice("Sodium stays as it is: you locked its version. Mia changed its version.".into(), false)),
                        _ => None,
                    };
                    match event {
                        Some(e) => this.store.update(cx, |_, cx| cx.emit(e)),
                        None => this.store.update(cx, |s, cx| s.preview_given_up(root, cx)),
                    }
                }
                // Made-up sync chips in the hero (group, server, both):
                // `--dialog sync-chip --state s-differ` or `--state cycle`.
                "sync-chip" => this.store.update(cx, |s, cx| s.preview_sync_chip(&state, cx)),
                // The back-from-away dialog and the pack update's friends block,
                // with made-up data (the real ones need a live group).
                "put-back" => crate::sync_preview::open_put_back(window, cx),
                // Closing with group changes the friends service hasn't taken.
                "leave-unsent" => crate::send_before_leave::open_preview(state == "also", window, cx),
                // After the server comparison has had time to finish.
                "side" => cx
                    .spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_secs(8)).await;
                        this.update_in(cx, |this, window, cx| {
                            let addons = this.library.read(cx).addons().clone();
                            addons.update(cx, |a, cx| a.preview_side_card(window, cx));
                        })
                        .ok();
                    })
                    .detach(),
                "versions" => {
                    let s = this.store.read(cx);
                    let pick = s.instances().iter().find(|i| i.pack.is_some()).map(|i| {
                        (
                            i.root.clone(),
                            i.pack.as_ref().map_or(0, |p| p.project_id),
                            s.pack_update(i).cloned(),
                        )
                    });
                    if let Some((root, pid, upd)) = pick {
                        crate::versions::open(this.store.clone(), root, pid, true, upd, window, cx);
                    }
                }
                // `--dialog mod-versions --instance "TNP" --mod "excessive"`.
                "mod-versions" => {
                    let s = this.store.read(cx);
                    let pick = s
                        .instances()
                        .iter()
                        .find(|i| i.name.to_lowercase().contains(&want))
                        .and_then(|i| {
                            let a = i.addons.iter().find(|a| a.name.to_lowercase().contains(&m))?;
                            Some((i.root.clone(), a.project_id))
                        });
                    if let Some((root, pid)) = pick {
                        crate::versions::open(this.store.clone(), root, pid, false, None, window, cx);
                    }
                }
                "export" => {
                    let root = this.store.read(cx).instances().first().map(|i| i.root.clone());
                    if let Some(r) = root {
                        crate::dialogs::open_export(this.store.clone(), r, window, cx);
                    }
                }
                // `--dialog share --instance "Star"`: the first match, else the first.
                "share" => {
                    let s = this.store.read(cx);
                    let root = s
                        .instances()
                        .iter()
                        .find(|i| i.name.to_lowercase().contains(&want))
                        .or(s.instances().first())
                        .map(|i| i.root.clone());
                    if let Some(r) = root {
                        crate::dialogs::open_share(this.store.clone(), r, window, cx);
                    }
                }
                // `--dialog relay-host-key --state first|how|changed|changed-ticked|signed-in`
                "relay-host-key" => crate::relay_setup::open_preview(&state, window, cx),
                // Made-up versions with long changelogs, to check how the
                // dialog scrolls: `--state 12:60` (versions : lines each), and
                // `--state 12:60:150` adds 150 older files to "Other versions".
                "versions-sample" => {
                    let mut parts = state.split(':');
                    let mut num = |default: usize| parts.next().and_then(|p| p.parse().ok()).unwrap_or(default);
                    let (n, lines, others) = (num(12), num(60), num(0));
                    crate::versions::open_sample(this.store.clone(), n, lines, others, window, cx);
                }
                // The roll-back pick list with `--state 300` made-up versions.
                "roll-back-sample" => crate::history_view::open_roll_back_sample(state.parse().unwrap_or(300), window, cx),
                "redeem" => crate::dialogs::open_redeem(this.store.clone(), window, cx),
                "accounts" => crate::accounts::open(this.store.clone(), window, cx),
                _ => {}
            });
        }
        if let Some(p) = value("--page") {
            let page = match p.as_str() {
                "browse" => Page::Browse,
                "servers" => Page::Servers,
                "sync" => return self.open_sync(None, cx),
                "settings" => Page::Settings,
                _ => Page::Library,
            };
            self.go(page, cx);
        }
    }

    /// What a server's page asks for: the Servers page, or the one in an
    /// instance's Server tab.
    fn servers_event(&mut self, event: &ServersEvent, cx: &mut Context<Self>) {
        match event {
            // The Library opens it itself.
            ServersEvent::SeeCrash(_) => {}
            ServersEvent::OpenSettings(id) => self.open_settings_at(id, cx),
            ServersEvent::BrowsePacks(place) => {
                let place = place.clone();
                self.browse.update(cx, |b, cx| b.browse_packs_for_server(place, cx));
                self.go(Page::Browse, cx);
            }
            ServersEvent::Browse { root, class } => {
                let (root, class) = (root.clone(), *class);
                self.browse.update(cx, |b, cx| b.browse_for(root, class, None, cx));
                self.go(Page::Browse, cx);
            }
            ServersEvent::BrowseInto { root, class, dest } => {
                let (root, class, dest) = (root.clone(), *class, dest.clone());
                self.browse.update(cx, |b, cx| b.browse_for(root, class, dest, cx));
                self.go(Page::Browse, cx);
            }
            ServersEvent::Find { root, text } => {
                let (root, text) = (root.clone(), text.clone());
                self.browse.update(cx, |b, cx| {
                    b.browse_for(root, hopper::cf::CLASS_MODS, None, cx);
                    b.find(text, cx);
                });
                self.go(Page::Browse, cx);
            }
            ServersEvent::OpenProject { root, project } => {
                let (root, project) = (root.clone(), *project);
                self.browse.update(cx, |b, cx| b.open_project(root, project, cx));
                self.go(Page::Browse, cx);
            }
            // "Not now" on the servers intro: back where the user was.
            ServersEvent::Leave => {
                if self.history.can_step(true) {
                    self.step(true, cx);
                } else {
                    self.go(Page::Library, cx);
                }
            }
        }
    }

    /// A server whose settings hold changes not saved yet, on either page
    /// that shows servers: its folder, the form, and whether it's the one in
    /// an instance's Server tab.
    fn unsaved_server(&self, skip: &[EntityId], cx: &App) -> Option<(std::path::PathBuf, Entity<crate::panel_tabs::settings::SettingsTab>, bool)> {
        [(&self.servers, false), (self.library.read(cx).server_page(), true)]
            .into_iter()
            .find_map(|(p, inside)| p.read(cx).unsaved_settings(skip, cx).map(|(root, form)| (root, form, inside)))
    }

    fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            Page::Browse => self.browse.update(cx, |b, cx| b.focus_search(window, cx)),
            Page::Settings => self.settings.update(cx, |s, cx| s.focus_search(window, cx)),
            _ => {
                self.go(Page::Library, cx);
                self.library.update(cx, |l, cx| l.focus_search(window, cx));
            }
        }
    }

    /// Ctrl+S: saves the settings of the instance or server on screen, like
    /// its Save button (nothing happens when nothing changed).
    fn save_settings(&mut self, _: &SaveSettings, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            Page::Library => self.library.update(cx, |l, cx| l.save_settings(window, cx)),
            Page::Servers => self.servers.update(cx, |s, cx| s.save_settings(window, cx)),
            _ => {}
        }
    }

    /// Zoom steps in percent.
    pub(crate) const ZOOMS: [u16; 10] = [67, 75, 80, 90, 100, 110, 125, 150, 175, 200];

    fn zoom_to(&mut self, zoom: u16, window: &mut Window, cx: &mut Context<Self>) {
        crate::theme::set_zoom(zoom, cx);
        self.store
            .update(cx, |s, cx| s.update_settings(|st| st.zoom = zoom, cx));
        window.push_notification(
            gpui_kit::component::notification::Notification::info(format!("Zoom {zoom}%")),
            cx,
        );
    }

    fn zoom_in(&mut self, _: &ZoomIn, window: &mut Window, cx: &mut Context<Self>) {
        let z = self.store.read(cx).settings().zoom;
        self.zoom_to(zoom_next(z), window, cx);
    }

    fn zoom_out(&mut self, _: &ZoomOut, window: &mut Window, cx: &mut Context<Self>) {
        let z = self.store.read(cx).settings().zoom;
        self.zoom_to(zoom_prev(z), window, cx);
    }

    fn zoom_reset(&mut self, _: &ZoomReset, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_to(100, window, cx);
    }

    fn refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        self.store.read(cx).refresh_later();
    }

    fn dropped(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        // On the Servers page a drop goes into the open server or nowhere:
        // never into the Library's instance, which isn't on screen.
        // A server open in the Library's Server tab takes them on the same tabs.
        let on_servers = self.page == Page::Servers;
        let server_page = match self.page {
            Page::Servers => Some(self.servers.clone()),
            Page::Library => self.library.read(cx).open_server_page().cloned(),
            _ => None,
        };
        if let Some(page) = server_page {
            if let Some(root) = page.read(cx).mods_drop_target() {
                let jars: Vec<std::path::PathBuf> = paths.paths().iter().filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar"))).cloned().collect();
                if jars.is_empty() {
                    window.push_notification(gpui_kit::component::notification::Notification::info("Drop .jar files here to add them to the server."), cx);
                    return;
                }
                if hopper::hopperd::is_remote_root(&root) {
                    // The panel says which mods it has already; asked then.
                    self.store.read(cx).add_server_jars(&root, jars);
                    return;
                }
                // On this PC: asked as for an instance.
                let mut conflicts = crate::drop_conflicts::find(&jars, &root.join("mods"));
                conflicts.iter_mut().for_each(|c| c.server = true);
                let store = self.store.clone();
                crate::drop_conflicts::ask(
                    conflicts,
                    Default::default(),
                    window,
                    cx,
                    std::rc::Rc::new(move |plan, _, cx| {
                        let kept: Vec<_> = jars.iter().filter(|p| !plan.skip.contains(p)).cloned().collect();
                        if !kept.is_empty() {
                            store.read(cx).add_dropped(kept, Some(root.clone()), "mods".into(), Vec::new(), plan.replace_old);
                        }
                    }),
                );
                return;
            }
            if let Some(files) = page.read(cx).files_drop_target() {
                let paths = paths.paths().to_vec();
                files.update(cx, |f, cx| f.drop_files(paths, window, cx));
                return;
            }
            // A modpack still becomes a new instance.
            if on_servers && !paths.paths().iter().all(|p| crate::store::is_pack(p).unwrap_or(false)) {
                window.push_notification(
                    gpui_kit::component::notification::Notification::info("Files can't be dropped here. Open the server's Mods or Files tab first."),
                    cx,
                );
                return;
            }
        }
        let (target, folder) = if on_servers { (None, "mods".to_string()) } else { self.library.read(cx).drop_target(cx) };
        let paths = paths.paths().to_vec();
        // Packs bringing mods from GitHub and other links: ask first.
        let pins: Vec<_> = paths
            .iter()
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip") || x.eq_ignore_ascii_case("mrpack")))
            .flat_map(|p| hopper::modpack::source_pins(p))
            .collect();
        let store = self.store.clone();
        // Jars that are a mod the instance has already: replace, keep both or skip.
        let conflicts = match &target {
            Some(root) if !folder.ends_with("datapacks") && !folder.starts_with("config/") && !folder.starts_with("global_packs/") => {
                crate::drop_conflicts::find(&paths, &root.join("mods"))
            }
            _ => Vec::new(),
        };
        crate::incoming_sources::gate(store.clone(), pins, window, cx, move |skip, window, cx| {
            let (store, paths, target, folder) = (store.clone(), paths.clone(), target.clone(), folder.clone());
            crate::drop_conflicts::ask(
                conflicts.clone(),
                Default::default(),
                window,
                cx,
                std::rc::Rc::new(move |plan, _, cx| {
                    let kept: Vec<_> = paths.iter().filter(|p| !plan.skip.contains(p)).cloned().collect();
                    if !kept.is_empty() {
                        store.read(cx).add_dropped(kept, target.clone(), folder.clone(), skip.clone(), plan.replace_old);
                    }
                }),
            );
        });
        self.go(Page::Library, cx);
    }

    /// One of the two ways to start (the empty Library's cards, the setup's
    /// last buttons): a pack opens Browse on modpacks; "Make my own" asks for
    /// the new game's name and version, then lands in Browse on mods with
    /// "Install into" already set to it.
    pub(crate) fn start_first(&mut self, choice: crate::first_choices::FirstChoice, window: &mut Window, cx: &mut Context<Self>) {
        use crate::first_choices::FirstChoice;
        match choice {
            FirstChoice::Pack => {
                self.browse.update(cx, |b, cx| b.browse_class(hopper::cf::CLASS_MODPACKS, cx));
                self.go(Page::Browse, cx);
            }
            FirstChoice::Own => {
                let me = cx.entity().downgrade();
                let then: std::rc::Rc<dyn Fn(std::path::PathBuf, &mut Window, &mut App)> = std::rc::Rc::new(move |root, _, cx| {
                    me.update(cx, |this, cx| {
                        this.library.update(cx, |l, cx| {
                            l.open(root.clone(), cx);
                        });
                        this.browse.update(cx, |b, cx| b.browse_for(root, hopper::cf::CLASS_MODS, None, cx));
                        this.go(Page::Browse, cx);
                    })
                    .ok();
                });
                crate::dialogs::open_create_then(self.store.clone(), Some(then), window, cx);
            }
        }
    }

    /// A page picked from the nav (or its shortcut). Browse picks up where
    /// it was left, for the same instance within a while; clicked again
    /// while showing, it starts fresh.
    pub(crate) fn nav(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("app.nav");
        if page == Page::Browse {
            if self.page == Page::Browse {
                self.browse.update(cx, |b, cx| b.reset(window, cx));
            } else {
                let root = self.library.read(cx).drop_target(cx).0;
                self.browse.update(cx, |b, cx| b.resume_or_reset(root, window, cx));
            }
        }
        self.go(page, cx);
    }

    pub(crate) fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.leaving(page, cx);
        self.page = page;
        if page == Page::Browse {
            let fallback = self.library.read(cx).drop_target(cx).0;
            self.browse.update(cx, |b, cx| b.shown(fallback, cx));
        }
        self.remember_page(cx);
        self.track(cx);
        crate::memlog::mark(&format!("page {}", page.label()), cx);
        cx.notify();
    }

    /// The page shown is about to change to `page`: the one left slows down.
    fn leaving(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page == Page::Browse && page != Page::Browse {
            self.browse.update(cx, |b, _| b.hidden());
        }
        if self.page == Page::Servers && page != Page::Servers {
            self.servers.update(cx, |s, cx| s.hidden(cx));
        }
        if page == Page::Servers && self.page != Page::Servers {
            self.servers.update(cx, |s, cx| s.shown(cx));
        }
        // A server in the Library's Server tab, the same.
        if let Some(p) = self.library.read(cx).open_server_page().cloned() {
            match (self.page == Page::Library, page == Page::Library) {
                (true, false) => p.update(cx, |p, cx| p.hidden(cx)),
                (false, true) => p.update(cx, |p, cx| p.shown(cx)),
                _ => {}
            }
        }
    }

    /// Saves the page shown, to start on it next time (not Settings).
    fn remember_page(&mut self, cx: &mut Context<Self>) {
        if self.page == Page::Settings {
            return;
        }
        let key = self.page.key();
        self.store.update(cx, |s, _| {
            if s.settings().last_page != key {
                s.update_settings_quietly(|st| st.last_page = key.to_string());
            }
        });
    }

    /// Notes where the app is, for back and forward.
    fn track(&mut self, cx: &mut Context<Self>) {
        use crate::nav::Loc;
        let loc = match self.page {
            Page::Library => {
                let (i, t, p) = self.library.read(cx).nav_loc(cx);
                Loc::Library(i, t, p)
            }
            Page::Browse => Loc::Browse(self.browse.update(cx, |b, _| {
                b.note_place();
                b.place_id()
            })),
            Page::Servers => {
                let (r, t) = self.servers.read(cx).nav_loc();
                Loc::Servers(r, t)
            }
            Page::Settings => Loc::Settings(self.settings.read(cx).category()),
        };
        self.history.saw(loc);
    }

    /// Esc: closes the project panel open beside a list.
    fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An open menu has the keyboard: this binding has no key context, so
        // it ranks above the menu's own Esc and would take the key first.
        // Passing it on lets the menu close, and only the menu.
        if window.context_stack().iter().any(|c| c.contains("PopupMenu")) {
            cx.propagate();
            return;
        }
        // The palette is on top: Esc closes only it, even when focus slipped
        // to the page below (a mod page that finished loading) so the
        // palette's own Esc binding never saw the key.
        if let Some(open) = self.palette.take() {
            open.close(window, cx);
            cx.notify();
            return;
        }
        // A notice popover that opened by itself isn't focused, so it never
        // sees the key: Esc closes it first.
        if crate::sync_chip::dismiss_auto(window, cx) {
            return;
        }
        // Esc leaves Settings the way the title bar's back arrow does.
        if self.page == Page::Settings {
            if self.history.can_step(true) {
                self.step(true, cx);
            }
            if self.page == Page::Settings {
                self.go(Page::Library, cx);
            }
            return;
        }
        match self.page {
            Page::Library => {
                let (i, t, p) = self.library.read(cx).nav_loc(cx);
                if p.is_some() {
                    self.library.update(cx, |l, cx| l.nav_restore(i, t, None, cx));
                    return;
                }
                // The Friends panel, an author page or a config file.
                if self.library.update(cx, |l, cx| l.close_dock(window, cx)) {
                    return;
                }
            }
            Page::Servers if self.servers.update(cx, |s, cx| s.close_peek(cx)) => return,
            Page::Browse if self.browse.read(cx).is_open() => {
                let class = self.browse.read(cx).nav_loc().0;
                self.browse.update(cx, |b, cx| b.nav_restore(class, None, cx));
                return;
            }
            _ => {}
        }
        cx.propagate();
    }

    /// Whether back (or forward) has somewhere to go.
    fn can_step(&self, back: bool, _cx: &App) -> bool {
        self.history.can_step(back)
    }

    /// Back or forward from the mouse, the keys or the title bar: what's
    /// open on top (the palette, a dialog, the image viewer, a sheet)
    /// closes first; then it steps.
    fn nav_step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.palette.take() {
            open.close(window, cx);
            cx.notify();
            return;
        }
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
            return;
        }
        if window.has_active_sheet(cx) {
            window.close_sheet(cx);
            return;
        }
        self.step(back, cx);
    }

    /// One step back (or forward) through the places visited.
    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        use crate::nav::Loc;
        let Some(loc) = self.history.step(back) else { return };
        if self.page != loc.page() {
            self.leaving(loc.page(), cx);
            self.page = loc.page();
            if self.page == Page::Browse {
                let fallback = self.library.read(cx).drop_target(cx).0;
                self.browse.update(cx, |b, cx| b.shown(fallback, cx));
            }
            self.remember_page(cx);
        }
        match loc {
            Loc::Library(i, t, p) => self.library.update(cx, |l, cx| l.nav_restore(i, t, p, cx)),
            Loc::Browse(id) => {
                self.browse.update(cx, |b, cx| b.goto_place(id, cx));
            }
            Loc::Servers(r, t) => self.servers.update(cx, |s, cx| s.nav_restore(r, t, cx)),
            Loc::Settings(c) => self.settings.update(cx, |s, cx| s.show(c, cx)),
        }
        self.track(cx);
        cx.notify();
    }

    /// Ctrl+,: Settings, ready to search.
    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.go(Page::Settings, cx);
        self.settings.update(cx, |s, cx| s.focus_search(window, cx));
    }

    /// Settings, showing a category.
    pub(crate) fn settings_category(
        &mut self,
        category: crate::settings_page::Category,
        cx: &mut Context<Self>,
    ) {
        self.settings.update(cx, |s, cx| s.show(category, cx));
        self.go(Page::Settings, cx);
    }

    /// Settings, showing one setting (lit up for a moment).
    pub(crate) fn open_settings_at(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.settings.update(cx, |s, cx| s.jump(id, cx));
        self.go(Page::Settings, cx);
    }

    /// Shows a server on the Servers page.
    pub(crate) fn open_server(&mut self, root: std::path::PathBuf, cx: &mut Context<Self>) {
        self.servers.update(cx, |s, cx| s.pick(root, cx));
        self.go(Page::Servers, cx);
    }

    /// A server's Sync tab on the Servers page: the server against its
    /// pack (the picked server's when `root` is None). What the Server
    /// sync page was.
    pub(crate) fn open_sync(&mut self, root: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        self.servers.update(cx, |s, cx| s.open_sync(root, cx));
        self.go(Page::Servers, cx);
    }

    /// Once an update is installed and no task is running, restarts into
    /// it right away; otherwise waits until the tasks finish. Games and
    /// hosted servers keep running through it.
    fn auto_restart(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
            let go = this.update(cx, |this, cx| {
                let store = this.store.read(cx);
                matches!(store.self_update(), Some(crate::store::SelfUpdate::Ready(_)))
                    && store.busy_reason().is_none()
                    // Waits too while server settings aren't saved.
                    && this.unsaved_server(&[], cx).is_none()
            });
            match go {
                Ok(true) => {
                    let _ = cx.update(|_, cx| crate::settings_page::restart(cx));
                    return;
                }
                Ok(false) => {}
                Err(_) => return,
            }
        })
    }

    /// Ctrl+K: opens the command palette, or closes it.
    fn toggle_appearance(&mut self, _: &ToggleAppearance, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance.update(cx, |a, cx| a.toggle(window, cx));
    }

    fn toggle_palette(&mut self, _: &CommandPalette, window: &mut Window, cx: &mut Context<Self>) {
        match self.palette.take() {
            Some(open) => open.close(window, cx),
            None => self.palette = Some(crate::palette::open(self, self.focus.clone(), window, cx)),
        }
        cx.notify();
    }

    /// The notification-area icon: its clicks, and notifications for what
    /// finishes or crashes while Hopper isn't in front.
    fn start_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.store.read(cx).settings().tray_icon {
            return;
        }
        // What's already done isn't news.
        self.told_jobs = self.store.read(cx).jobs().snapshot().iter().map(|j| j.id).collect();
        let events = crate::tray::start();
        self._subscriptions.push(cx.on_app_quit(|this, cx| {
            // Quitting stops hosted servers (saving the world); the
            // scheduler goes first so it doesn't restart them. A restart
            // leaves them running for the new Hopper to pick up.
            this.store.update(cx, |s, _| s.stop_scheduler());
            if !crate::settings_page::RESTARTING.load(std::sync::atomic::Ordering::SeqCst) {
                this.store.read(cx).local_panel().stop_all();
            }
            crate::tray::remove();
            // Group sync state still being written (off the UI thread).
            hopper::synccore::store::flush(std::time::Duration::from_secs(5));
            async {}
        }));
        if std::env::var_os("HOPPER_TEST_NOTIFY").is_some() {
            cx.background_executor()
                .spawn(async {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    crate::tray::notify("Hopper", "Test notification from Hopper.", false);
                })
                .detach();
        }
        cx.spawn_in(window, async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                for e in events.try_iter() {
                    let ok = cx.update(|window, cx| match e {
                        crate::tray::TrayEvent::Show => crate::activate(window),
                        crate::tray::TrayEvent::Quit => {
                            if quit_ok(window, cx) {
                                cx.quit()
                            }
                        }
                    });
                    if ok.is_err() {
                        return;
                    }
                }
            }
        })
        .detach();
        self._subscriptions
            .push(cx.observe_in(&self.store.clone(), window, |this, store_e, window, cx| {
                let away = !window.is_window_active();
                let store = store_e.read(cx);
                let mut ended = Vec::new();
                for j in store.jobs().snapshot() {
                    if !(j.done && this.told_jobs.insert(j.id)) {
                        continue;
                    }
                    // Work that went on after its dialog closed says how it ended.
                    if j.toast.is_some() {
                        ended.push(j.clone());
                    }
                    if away {
                        match &j.error {
                            Some(_) if j.cancelled => {}
                            Some(e) => crate::tray::notify(&j.title, e, true),
                            // One that waited for website downloads says how they went.
                            None if j.announce && j.waited > 0 => crate::tray::notify(&j.title, &format!("{}.", j.detail), j.waits_failed > 0),
                            None if j.announce => crate::tray::notify(&j.title, "Done.", false),
                            None => {}
                        }
                    }
                }
                // Quiet ones (a game start) only ever show a toast.
                for j in store.jobs().quiet_toasts() {
                    store.jobs().dismiss(j.id);
                    if this.told_jobs.insert(j.id) {
                        ended.push(j);
                    }
                }
                let waits = store.fetches_waiting_on_player();
                let waits: Vec<(String, String, String)> = waits
                    .into_iter()
                    .map(|(root, url, file)| {
                        let inst = store.instance(&root).map(|i| i.name.clone()).unwrap_or_else(|| "Hopper".into());
                        (inst, url, file)
                    })
                    .collect();
                for s in store.servers() {
                    let crashed = store.panel_stats(&s.root).is_some_and(|p| p.crashed);
                    if crashed && this.told_crashes.insert(s.root.clone()) {
                        crate::tray::notify(&format!("{} crashed", s.name), "Its panel reports a crash.", true);
                    } else if !crashed {
                        this.told_crashes.remove(&s.root);
                    }
                }
                for j in &ended {
                    // The update panel is in view and says it, with Undo and
                    // Play where the toast would sit.
                    let done = hopper::jobs::toast_of(j).is_some_and(|t| t.0 == hopper::jobs::ToastKind::Done);
                    if done && this.page == Page::Library && this.library.read(cx).pack_tells(j.id, cx) {
                        continue;
                    }
                    crate::job_toast::ended(&store_e, j, window, cx);
                }
                for (inst, url, file) in &waits {
                    if this.told_waits.insert(url.clone()) {
                        crate::job_toast::waiting(inst, url, file, window, cx);
                    }
                }
                let gone: Vec<String> = this.told_waits.iter().filter(|u| !waits.iter().any(|w| &w.1 == *u)).cloned().collect();
                for u in gone {
                    this.told_waits.remove(&u);
                    crate::job_toast::not_waiting(&u, window, cx);
                }
            }));
    }

    /// The version beside the logo. It opens Hopper's versions (update or
    /// roll back), and lights up when an update is out or installed.
    fn version_chip(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::store::SelfUpdate;
        let theme = cx.theme();
        let (muted, hover, radius) = (theme.muted_foreground, theme.list_hover, theme.radius);
        let state = self.store.read(cx).self_update().cloned();
        // (text, colour, icon, tooltip); no colour is the plain chip.
        let (text, color, icon, tip): (String, Option<Hsla>, Option<IconName>, String) = match &state {
            Some(SelfUpdate::Available(r)) => (
                format!("{} available", r.version),
                Some(theme.primary),
                Some(IconName::ArrowUp),
                format!("Hopper {} is out: see what's new and update", r.version),
            ),
            Some(SelfUpdate::Installing(v)) => (
                format!("Downloading {v}…"),
                Some(theme.info),
                Some(IconName::Download),
                "Downloading the new Hopper".into(),
            ),
            Some(SelfUpdate::Ready(v)) => (
                format!("Restart for {v}"),
                Some(theme.success),
                Some(IconName::RotateCcw),
                format!("Hopper {v} is installed: restart to use it"),
            ),
            _ => (
                format!("v{}", hopper::selfupdate::CURRENT),
                None,
                None,
                "Hopper versions: update or roll back".into(),
            ),
        };
        let ready = matches!(state, Some(SelfUpdate::Ready(_)));
        // An update on offer: a split pill. The solid half updates, and
        // Hopper restarts into it as soon as nothing is running; the
        // changelog half opens Hopper's versions on the new release.
        if let Some(SelfUpdate::Available(r)) = &state {
            let (accent, on_accent) = (theme.primary, theme.primary_foreground);
            let (tail_bg, tail_hover) = (theme.secondary, theme.secondary_hover);
            let tip_go = format!("Download Hopper {} and restart into it", r.version);
            let tip_notes = format!("What's new in {}", r.version);
            return h_flex()
                .h(rems(1.375))
                .rounded(radius)
                .overflow_hidden()
                .border_1()
                .border_color(accent.opacity(0.45))
                .text_xs()
                .font_semibold()
                .child(
                    h_flex()
                        .id("version-update")
                        .h_full()
                        .gap_1()
                        .pl_2()
                        .pr_2()
                        // overflow_hidden clips to a rectangle, not the
                        // rounded box, so each half rounds its own outer
                        // corners.
                        .rounded_tl(radius)
                        .rounded_bl(radius)
                        .clickable(cx)
                        .text_color(on_accent)
                        .bg(accent)
                        .hover(move |s| s.bg(accent.opacity(0.85)))
                        .child(Icon::new(IconName::RotateCcw).xsmall())
                        .child(format!("Update to {}", r.version))
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip_go.clone()).build(w, cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.install_self_update();
                                cx.notify();
                            })
                        })),
                )
                .child(
                    h_flex()
                        .id("version")
                        .h_full()
                        .px_1p5()
                        .rounded_tr(radius)
                        .rounded_br(radius)
                        .clickable(cx)
                        .text_color(accent)
                        .bg(tail_bg)
                        .hover(move |s| s.bg(tail_hover))
                        .child(Icon::new(IconName::ScrollText).xsmall())
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip_notes.clone()).build(w, cx))
                        .on_click(cx.listener(|this, _, window, cx| {
                            crate::hopper_versions::open(this.store.clone(), window, cx)
                        })),
                )
                .into_any_element();
        }
        h_flex()
            .id("version")
            .gap_1()
            .px_2()
            .h(rems(1.375))
            .rounded(radius)
            .text_xs()
            .clickable(cx)
            .map(|c| match color {
                Some(color) => c
                    .font_semibold()
                    .text_color(crate::theme::chip_ink(color))
                    .bg(color.opacity(0.12))
                    .border_1()
                    .border_color(color.opacity(0.3))
                    .hover(move |s| s.bg(color.opacity(0.2))),
                None => c.text_color(muted).hover(move |s| s.bg(hover)),
            })
            .children(icon.map(|i| Icon::new(i).xsmall()))
            .child(text)
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                if ready {
                    restart_ask(window, cx);
                } else {
                    crate::hopper_versions::open(this.store.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    fn title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        // No tooltips under an open dialog: GPUI can leave one stuck over it.
        let dialog = window.has_active_dialog(cx);
        let rem: f32 = cx.theme().font_size.into();
        let vw: f32 = window.viewport_size().width.into();
        let room = (vw - 3. * 34. - 12.).max(0.);
        let units = room / rem.max(1.);
        let (compact, tight, tiny) = (units < 60., units < 50., units < 38.);
        // Who plays: the Microsoft sign-in when Hopper launches directly,
        // else the launcher's account.
        let store = self.store.read(cx);
        // A name and face that open the Accounts dialog.
        let chip = |id: &'static str, name: String, face: AnyElement, tip: &'static str, cx: &mut Context<Self>| {
            let (hover, radius) = (cx.theme().list_hover, cx.theme().radius);
            h_flex()
                .id(id)
                .gap_2()
                .pl_2()
                .pr_1()
                .py_0p5()
                .rounded(radius)
                .clickable(cx)
                .hover(move |s| s.bg(hover))
                .when(!dialog, |d| d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx)))
                .when(!name.is_empty(), |r| r.child(div().text_xs().font_semibold().child(name)))
                .child(face)
                .on_click(cx.listener(|this, _, window, cx| {
                    crate::accounts::open(this.store.clone(), window, cx)
                }))
                .into_any_element()
        };
        // (name, face, tooltip) of who plays, or None for a sign-in button.
        // Only accounts signed in to Hopper itself; otherwise "Sign in".
        const TIP: &str = "Accounts, skin, cape and name";
        let who: Option<(String, AnyElement, &'static str)> = if let Some(a) = store.accounts().active() {
            Some((a.name.clone(), crate::accounts::head(store, a, rems(1.25), cx), TIP))
        } else if store.legacy_login() {
            let name = store.settings().signed_in_as.clone().unwrap_or_else(|| "Signed in".into());
            Some((name, widgets::thumb(None, rems(1.25), cx), TIP))
        } else {
            None
        };
        let account: AnyElement = match who {
            Some((name, face, tip)) => {
                // Narrow or zoomed in: the face alone (the name is its tooltip).
                let name = if compact { String::new() } else { name };
                chip("account", name, face, tip, cx)
            }
            None => Button::new("title-sign-in")
                .xsmall()
                .outline()
                .when(tight, |b| b.icon(IconName::User).tooltip("Sign in"))
                .when(!tight, |b| b.label("Sign in"))
                .on_click(cx.listener(|this, _, window, cx| {
                    crate::dialogs::open_sign_in(this.store.clone(), window, cx)
                }))
                .into_any_element(),
        };
        let version = self.version_chip(cx);
        // Settings sits apart from the page tabs, at the trailing edge.
        let selected = Page::ALL.iter().position(|p| *p == self.page);
        // Server tools off: Servers is a quiet word (or gone, if asked).
        let tools = self.store.read(cx).server_tools();
        let hide_servers = !tools && self.store.read(cx).settings().hide_servers_item;
        let theme = cx.theme();
        // The tools sit in an outlined track.
        let (line, radius) = (theme.border, theme.radius_lg);
        // The kit's bar never shrinks below its content, so a wide bar pushes
        // minimise / maximise / close off the window. Give the content exactly
        // the room left of the three 34px buttons and the bar's left padding,
        // and drop the least needed parts as the zoom grows or the window
        // narrows: first the Ctrl K label and the account name, then the page
        // names, last the version and the word "Hopper". `units` is that room
        // in rems; a full bar needs about 58.
        TitleBar::new().h(px(42.)).child(
            h_flex()
                .w(px(room))
                .flex_none()
                .overflow_hidden()
                .pr_2()
                .gap_3p5()
                .child(
                    h_flex()
                        .gap_2()
                        .child(widgets::logo().size_5())
                        .when(!tiny, |r| r.child(div().text_sm().font_semibold().child("Hopper")))
                        // Interactive parts occlude the bar's drag area: otherwise Windows
                        // reads a press on them as a window drag and the click never comes.
                        .when(!tiny, |r| r.child(div().occlude().child(version))),
                )
                .when(!tiny, |r| r.child(
                    h_flex()
                        .gap_0p5()
                        .occlude()
                        .child(
                            Button::new("nav-back")
                                .ghost()
                                .small()
                                .icon(IconName::ChevronLeft)
                                .when(!dialog, |b| b.tooltip("Back (Alt+Left)"))
                                .disabled(!self.can_step(true, cx))
                                .on_click(cx.listener(|this, _, window, cx| this.nav_step(true, window, cx))),
                        )
                        .child(
                            Button::new("nav-forward")
                                .ghost()
                                .small()
                                .icon(IconName::ChevronRight)
                                .when(!dialog, |b| b.tooltip("Forward (Alt+Right)"))
                                .disabled(!self.can_step(false, cx))
                                .on_click(cx.listener(|this, _, window, cx| this.nav_step(false, window, cx))),
                        ),
                ))
                .child(
                    h_flex()
                        .h_full()
                        .gap_0p5()
                        .occlude()
                        .children(Page::ALL.iter().enumerate().filter(|(_, p)| !(hide_servers && **p == Page::Servers)).map(|(ix, p)| {
                            // The page you're on: full-strength text, an
                            // accent icon and an underline.
                            let page = *p;
                            let active = selected == Some(ix);
                            let quiet = page == Page::Servers && !tools;
                            let theme = cx.theme();
                            let (accent, fg) = (theme.primary, theme.foreground);
                            let muted = if quiet { theme.muted_foreground.opacity(0.6) } else { theme.muted_foreground };
                            h_flex()
                                .id(SharedString::from(format!("nav:{}", p.label())))
                                .h(px(30.))
                                .gap_1p5()
                                .px_3()
                                .rounded(cx.theme().radius)
                                .text_sm()
                                .clickable(cx)
                                .map(|r| {
                                    if active {
                                        widgets::tab_selected(r.font_semibold(), cx)
                                    } else {
                                        r.text_color(muted).hover(|s| widgets::row_hover(s.text_color(fg), cx))
                                    }
                                })
                                .child(Icon::new(p.icon()).small().when(active && !quiet, |i| i.text_color(accent)))
                                .when(!tight, |r| r.child(p.label()))
                                .when(tight && !quiet && !dialog, |r| r.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(page.label()).build(w, cx)))
                                .when(quiet && !dialog, |r| {
                                    r.tooltip(|w, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new("Run a server for one of your packs").build(w, cx)
                                    })
                                })
                                .on_click(cx.listener(move |this, _, window, cx| this.nav(page, window, cx)))
                        })),
                )
                // The free room, holding the performance readout when on.
                .child(self.perf.clone())
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .occlude()
                        // What's going on: a missing key, then background tasks.
                        .when(hopper::cf::api_key().is_none(), |r| {
                            r.child(
                                div()
                                    .id("no-key")
                                    .text_xs()
                                    .text_color(cx.theme().warning)
                                    .tooltip(|w, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(
                                            "Add your CurseForge API key in Settings → CurseForge & Modrinth.",
                                        )
                                        .build(w, cx)
                                    })
                                    .clickable(cx)
                                    .on_click(cx.listener(|this, _, _, cx| this.open_settings_at("cf-key", cx)))
                                    .child(if tight { Icon::new(IconName::TriangleAlert).small().into_any_element() } else { div().child("No CurseForge key").into_any_element() }),
                            )
                        })
                        // A download window is open (it may sit behind Hopper).
                        .children(crate::fetch_progress::title_chip(cx))
                        .child(self.tasks.clone())
                        // Tools: search, re-read, settings.
                        .child(
                            h_flex()
                                .gap_0p5()
                                .p(px(2.))
                                .rounded(radius)
                                .border_1()
                                .border_color(line)
                                .child(
                                    Button::new("open-palette")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Search)
                                        .when(!compact, |b| b.label("Ctrl K"))
                                        .when(!dialog, |b| b.tooltip("Search or run a command (Ctrl+K)"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_palette(&CommandPalette, window, cx)
                                        })),
                                )
                                .child({
                                    // Open beside the Library: tinted. Something new
                                    // there (a friend's pack changed, a group
                                    // invitation): a dot, until the panel is opened.
                                    let open = self.page == Page::Library && self.library.read(cx).friends_open();
                                    let news = !open && self.store.read(cx).friends_news();
                                    // Shared packs with changes not sent yet
                                    // (offline, or the send failed): a count,
                                    // shown even with the panel open.
                                    let unsent = self.store.read(cx).unsent_packs().len();
                                    let tip: SharedString = if unsent > 0 {
                                        match unsent {
                                            1 => "Friends: changes to 1 pack are waiting to be sent".into(),
                                            n => format!("Friends: changes to {n} packs are waiting to be sent").into(),
                                        }
                                    } else if news {
                                        "Friends: something new from your friends".into()
                                    } else {
                                        "Friends: share packs and play the same ones as your friends".into()
                                    };
                                    let button = Button::new("open-friends")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Users)
                                        .selected(open)
                                        .when(!dialog, |b| b.tooltip(tip))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            // So Esc closes the panel without a click inside it first.
                                            if window.focused(cx).is_none() {
                                                window.focus(&this.focus, cx);
                                            }
                                            // From another page it opens the panel; on the
                                            // Library it opens or closes it.
                                            let away = this.page != Page::Library;
                                            this.go(Page::Library, cx);
                                            let open = this.library.read(cx).friends_open();
                                            if !(away && open) {
                                                this.library.update(cx, |l, cx| l.toggle_friends(cx));
                                            }
                                        }));
                                    if unsent > 0 {
                                        // The History button's badge, in the
                                        // same corner, so both read alike.
                                        let theme = cx.theme();
                                        let rem: f32 = theme.font_size.into();
                                        let label = if unsent > 99 { "99+".to_string() } else { unsent.to_string() };
                                        div()
                                            .relative()
                                            .flex_none()
                                            .child(button)
                                            .child(
                                                crate::widgets::count_badge(label, theme.primary, theme.primary_foreground, cx)
                                                    .absolute()
                                                    .top(px((rem * 0.0667).round()))
                                                    .right(px((rem * -0.1333).round())),
                                            )
                                            .into_any_element()
                                    } else if news {
                                        gpui_kit::component::badge::Badge::new()
                                            .dot()
                                            .color(cx.theme().primary)
                                            .child(button)
                                            .into_any_element()
                                    } else {
                                        button.into_any_element()
                                    }
                                })
                                .child(div().w(px(1.)).h(rems(0.9)).bg(line).mx_0p5())
                                // Grouped everyday tools: re-read, theme, settings.
                                .child(
                                    Button::new("refresh")
                                        .ghost()
                                        .small()
                                        .icon(IconName::RefreshCw)
                                        .when(!dialog, |b| b.tooltip("Re-read instances and servers from disk (F5)"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.refresh(&Refresh, window, cx)
                                        })),
                                )
                                .child(self.appearance.clone())
                                .child(
                                    Button::new("open-settings")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Settings)
                                        .selected(self.page == Page::Settings)
                                        .when(!dialog, |b| b.tooltip("Settings (Ctrl+,)"))
                                        .on_click(cx.listener(|this, _, _, cx| this.go(Page::Settings, cx))),
                                )
                                .child(div().w(px(1.)).h(rems(0.9)).bg(line).mx_0p5())
                                // Help and about: report a problem, GitHub, Hopper versions.
                                .child({
                                    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
                                    Button::new("help-menu")
                                        .ghost()
                                        .small()
                                        .icon(IconName::CircleQuestionMark)
                                        .when(!dialog, |b| b.tooltip("Report a problem or open Hopper on GitHub"))
                                        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, _| {
                                            menu.item(
                                                PopupMenuItem::new("Report a problem")
                                                    .icon(IconName::Bug)
                                                    .on_click(|_, _, cx| {
                                                        use hopper::report::{issue_url, App};
                                                        cx.open_url(&issue_url(App::Hopper, hopper::selfupdate::CURRENT, None))
                                                    }),
                                            )
                                            .item(
                                                PopupMenuItem::new("Hopper on GitHub")
                                                    .icon(IconName::Github)
                                                    .on_click(|_, _, cx| cx.open_url(hopper::report::REPO_URL)),
                                            )
                                        })
                                }),
                        )
                        .child(account),
                ),
        )
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::frame_log::start();
        let _t = crate::frame_log::span("app.render");
        crate::fetch_progress::follow_app(window, cx);
        // Cached: a page re-renders only when it (or what it reads) changes,
        // not on every frame of a dialog or spinner animating above it.
        // Browse and the Library cache their own columns instead (`part.rs`),
        // as do Servers its tabs while its hero moves: GPUI redraws
        // everything inside a cached view that redraws, so their cached
        // parts would never be reused when a GIF in a description, a logo or
        // the hero's backdrop moves on.
        let page: AnyView = match self.page {
            Page::Library => self.library.clone().into(),
            Page::Browse => self.browse.clone().into(),
            Page::Servers => self.servers.clone().into(),
            Page::Settings => self.settings.clone().into(),
        };
        let page = match self.page {
            Page::Browse | Page::Library => page.into_any_element(),
            Page::Servers if crate::hero_drift::moving(cx) => page.into_any_element(),
            _ => page.cached(StyleRefinement::default().size_full()).into_any_element(),
        };
        if crate::perf::on() {
            let screen = match self.page {
                Page::Library => format!("Library · {}", self.library.read(cx).tab_label()),
                p => p.label().to_string(),
            };
            self.perf.update(cx, |p, _| p.set_screen(screen));
        }
        let title = self.title_bar(window, cx);
        let overlay = self.tasks.update(cx, |t, cx| t.overlay(window, cx));
        let appearance_pop = self.appearance.update(cx, |t, cx| t.overlay(window, cx));
        let friends_pop = (self.page == Page::Library && self.library.read(cx).friends_shown(cx))
            .then(|| self.library.read(cx).friends().clone())
            .and_then(|f| f.update(cx, |f, cx| f.overlay(window, cx)));
        // A notice popover paints above these, so it waits for them to close.
        let covered = window.has_active_dialog(cx) || self.tasks.read(cx).is_open() || appearance_pop.is_some() || friends_pop.is_some();
        crate::sync_chip::covered_state(covered, window);
        let theme = cx.theme();
        let ring = theme.primary;
        v_flex()
            .id("app")
            .children(crate::frame_log::first())
            .track_focus(&self.focus)
            // Esc is an action, which only reaches the app when something in it
            // has the keyboard. A click on a button or the bare page can leave
            // nothing focused, so Esc would do nothing (Friends opened from the
            // toolbar icon): take the focus back unless a field or panel has it.
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, window, cx| {
                if window.focused(cx).is_none() {
                    window.focus(&this.focus, cx);
                }
            }))
            .on_action(cx.listener(Self::find))
            .on_action(cx.listener(Self::save_settings))
            .on_action(cx.listener(Self::refresh))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::zoom_reset))
            .on_action(cx.listener(Self::toggle_palette))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::toggle_appearance))
            .on_action(cx.listener(|this, _: &OpenCfKey, _, cx| this.open_settings_at("cf-key", cx)))
            .on_action(cx.listener(|this, _: &OpenPushSetting, _, cx| this.open_settings_at("push-by-hand", cx)))
            .on_action(cx.listener(|this, _: &GoLibrary, _, cx| this.go(Page::Library, cx)))
            .on_action(cx.listener(|this, _: &GoBack, window, cx| this.nav_step(true, window, cx)))
            .on_action(cx.listener(|this, _: &ClosePanel, window, cx| this.close_panel(window, cx)))
            .on_action(cx.listener(|this, _: &GoForward, window, cx| this.nav_step(false, window, cx)))
            // The mouse's back and forward buttons, anywhere in the window:
            // over the palette or a dialog too, which they close first.
            .child({
                let view = cx.entity().downgrade();
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                            let MouseButton::Navigate(dir) = e.button else { return };
                            if phase == DispatchPhase::Bubble {
                                let back = dir == NavigationDirection::Back;
                                view.update(cx, |this, cx| this.nav_step(back, window, cx)).ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_0()
            })
            .on_action(cx.listener(|this, _: &GoBrowse, window, cx| {
                this.nav(Page::Browse, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GoServers, _, cx| this.go(Page::Servers, cx)))
            .on_action(cx.listener(|this, _: &GoSync, _, cx| this.open_sync(None, cx)))
            .on_action(cx.listener(|this, _: &PrevInstance, _, cx| {
                this.go(Page::Library, cx);
                this.library.update(cx, |l, cx| l.step_instance(-1, cx));
            }))
            .on_action(cx.listener(|this, _: &NextInstance, _, cx| {
                this.go(Page::Library, cx);
                this.library.update(cx, |l, cx| l.step_instance(1, cx));
            }))
            .on_drop(cx.listener(Self::dropped))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_2().border_color(ring))
            .size_full()
            .relative()
            // No background here: the root under this paints it once, and a
            // second coat would make glass themes opaque.
            .text_color(theme.foreground)
            .child(title)
            .child(div().flex_1().min_h_0().child(widgets::enter(
                ElementId::Name(format!("page-{}", self.page.label()).into()),
                div().size_full().child(page),
            )))
            .children(overlay)
            .children(appearance_pop)
            .children(friends_pop)
            .children(widgets::link_menu_overlay(window, cx))
            .children(self.palette.as_ref().map(|p| p.view()))
            .child(crate::toasts::layer(window, cx))
            // A playing video's window hides under the palette and dialogs.
            .child({
                let covered = self.palette.is_some();
                canvas(
                    move |_, window, cx| crate::video::frame(covered, window, cx),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_0()
            })
            // Mouse-wheel notches glide (Settings > Appearance).
            .child(crate::smooth_scroll::catcher())
            .children(crate::frame_log::end())
    }
}

/// Restarts into an installed update, asking about unsaved server settings
/// first. Deferred: it reads the app, which may be handling the click.
pub(crate) fn restart_ask(window: &mut Window, cx: &mut App) {
    window.defer(cx, |window, cx| restart_unless_unsaved(Vec::new(), window, cx));
}

fn restart_unless_unsaved(skip: Vec<EntityId>, window: &mut Window, cx: &mut App) {
    if settled(skip, window, cx, std::rc::Rc::new(restart_unless_unsaved)) {
        crate::settings_page::restart(cx);
    }
}

fn app_view(window: &mut Window, cx: &mut App) -> Option<Entity<AppView>> {
    window.root::<gpui_kit::component::Root>().flatten().and_then(|r| r.read(cx).view().clone().downcast::<AppView>().ok())
}

/// Whether no server's Settings holds unsaved changes (but those in `skip`).
/// Otherwise asks, as the web panel does on leaving Settings, and runs
/// `then` once saved or discarded.
fn settled(
    skip: Vec<EntityId>,
    window: &mut Window,
    cx: &mut App,
    then: std::rc::Rc<dyn Fn(Vec<EntityId>, &mut Window, &mut App)>,
) -> bool {
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
    let Some(app) = app_view(window, cx) else { return true };
    let Some((root, tab, inside)) = app.read(cx).unsaved_server(&skip, cx) else { return true };
    let name = app.read(cx).store.read(cx).server(&root).map_or_else(|| "the server".to_string(), |s| widgets::short_label(&s.name, 40));
    let mut done = skip;
    done.push(tab.entity_id());
    // The tray's Quit can come while Hopper is behind other windows.
    crate::activate(window);
    window.open_dialog(cx, move |dialog, window, cx| {
        let (app, root, tab, then, done) = (app.downgrade(), root.clone(), tab.clone(), then.clone(), done.clone());
        let discard = {
            let (then, done) = (then.clone(), done.clone());
            Button::new("leave-discard").outline().label("Discard changes").on_click(move |_, window, cx| {
                window.close_dialog(cx);
                let (then, done) = (then.clone(), done.clone());
                window.defer(cx, move |window, cx| then(done, window, cx));
            })
        };
        dialog
            .title(format!("Save {name}'s settings before leaving?"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child("Your changes are dropped unless you save them."))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("leave-cancel").outline().label("Cancel")))
                    .child(discard)
                    .child(DialogAction::new().child(Button::new("leave-save").primary().label("Save"))),
            )
            .on_ok(move |_, window, cx| {
                let (app, root, then, done) = (app.clone(), root.clone(), then.clone(), done.clone());
                tab.update(cx, |v, cx| {
                    let saved = std::rc::Rc::new(move |ok: bool, window: &mut Window, cx: &mut App| {
                        if ok {
                            return then(done.clone(), window, cx);
                        }
                        // Stay, and show the form with what went wrong.
                        app.update(cx, |a, cx| {
                            if inside {
                                a.library.update(cx, |l, cx| l.open_server_settings(&root, cx));
                                a.go(Page::Library, cx);
                                return;
                            }
                            a.open_server(root.clone(), cx);
                            a.servers.update(cx, |s, cx| s.set_tab_named("Settings", cx));
                        })
                        .ok();
                    });
                    v.save_then(saved, window, cx);
                });
                true
            })
    });
    false
}

/// Whether quitting can go ahead now. With unsaved server settings, tasks
/// running or servers hosted here up, asks instead (and quits from the
/// dialog) and returns false.
fn quit_ok(window: &mut Window, cx: &mut App) -> bool {
    quit_after(Vec::new(), window, cx)
}

fn quit_after(skip: Vec<EntityId>, window: &mut Window, cx: &mut App) -> bool {
    let Some(app) = app_view(window, cx) else { return true };
    let store = app.read(cx).store.clone();
    let then = {
        let store = store.clone();
        std::rc::Rc::new(move |skip, window: &mut Window, cx: &mut App| {
            if quit_after(skip, window, cx) {
                quit_now(&store, cx);
            }
        })
    };
    if !settled(skip, window, cx, then) {
        return false;
    }
    let store = app.read(cx).store.clone();
    let tasks = store.read(cx).jobs().snapshot().iter().filter(|j| !j.done).count();
    let servers = store.read(cx).local_panel().all().iter().filter(|s| s.state().is_alive()).count();
    // Pick up what the player changed in the last half second, so it counts.
    store.update(cx, |s, cx| s.sync_tick(cx));
    let unsent: usize = store.read(cx).sync_unsent().iter().map(|(_, n)| n).sum();
    if tasks == 0 && servers == 0 && unsent == 0 {
        return true;
    }
    let mut what = Vec::new();
    if tasks > 0 {
        what.push(format!("{tasks} task{} still running", if tasks == 1 { " is" } else { "s are" }));
    }
    if servers > 0 {
        what.push(format!(
            "{servers} server{} hosted here will be stopped (saving the world)",
            if servers == 1 { "" } else { "s" }
        ));
    }
    let text = what.join("; ") + ".";
    if unsent > 0 {
        // Changes this PC hasn't handed to the friends service: offer to send
        // them first. The same dialog says what else the close ends.
        let also = (!what.is_empty()).then(|| {
            let mut t = text.clone();
            t.replace_range(..1, &t[..1].to_uppercase());
            t
        });
        crate::send_before_leave::open(
            crate::send_before_leave::Leaving {
                unsent: {
                    let store = store.clone();
                    std::rc::Rc::new(move |cx| store.read(cx).sync_unsent().iter().map(|(_, n)| n).sum())
                },
                send: {
                    let store = store.clone();
                    std::rc::Rc::new(move |cx| store.update(cx, |s, cx| s.sync_send_now(cx)))
                },
                close: {
                    let store = store.clone();
                    std::rc::Rc::new(move |cx| quit_now(&store, cx))
                },
                also,
            },
            window,
            cx,
        );
        return false;
    }
    window.open_alert_dialog(cx, move |alert, _, _| {
        let store = store.clone();
        alert
            .title("Quit Hopper?")
            .description(text.clone())
            .button_props(
                gpui_kit::component::dialog::DialogButtonProps::default()
                    .ok_text("Quit")
                    .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                    .show_cancel(true),
            )
            .on_ok(move |_, _, cx| {
                quit_now(&store, cx);
                true
            })
    });
    false
}

/// Ends Hopper: stops the scheduler, stops the servers hosted here (off the
/// UI thread, saving their worlds), then quits.
fn quit_now(store: &Entity<Store>, cx: &mut App) {
    store.update(cx, |s, _| s.stop_scheduler());
    let local = store.read(cx).local_panel();
    cx.spawn(async move |cx| {
        cx.background_spawn(async move { local.stop_all() }).await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(test)]
mod window_tests {
    use super::saved_display;
    use gpui_kit::{Bounds, Pixels, point, px, size};
    use hopper::settings::SavedWindow;

    fn screen(id: &str, x: f32, y: f32, w: f32, h: f32) -> (String, Bounds<Pixels>) {
        (id.to_string(), Bounds::new(point(px(x), px(y)), size(px(w), px(h))))
    }

    fn window(display: &str, x: f32, y: f32) -> SavedWindow {
        SavedWindow { x, y, width: 1200., height: 800., maximized: false, display: display.into() }
    }

    #[::core::prelude::v1::test]
    fn the_window_goes_back_to_the_monitor_it_was_on() {
        // The main one in the middle, one to the left and one to the right.
        let screens = [screen("main", 0., 0., 2560., 1440.), screen("left", -1920., 200., 1920., 1080.), screen("right", 2560., 0., 2560., 1440.)];
        assert_eq!(saved_display(&window("main", 100., 100.), &screens), Some((0, true)));
        assert_eq!(saved_display(&window("left", -1700., 300.), &screens), Some((1, true)));
        assert_eq!(saved_display(&window("right", 3000., 200.), &screens), Some((2, true)));
        // Saved by an older Hopper, or the monitor got a new id: by its place.
        assert_eq!(saved_display(&window("", 3000., 200.), &screens), Some((2, true)));
        assert_eq!(saved_display(&window("right before", 3000., 200.), &screens), Some((2, true)));
        // Half over the edge: still the one with its middle.
        assert_eq!(saved_display(&window("right", 2100., 200.), &screens), Some((2, true)));
        // Unplugged: nowhere to go back to, so the main one, centered.
        assert_eq!(saved_display(&window("right", 3000., 200.), &screens[..2]), None);
        assert_eq!(saved_display(&window("", 3000., 200.), &screens[..2]), None);
        assert_eq!(saved_display(&window("right", 3000., 200.), &[]), None);
    }

    #[::core::prelude::v1::test]
    fn a_place_that_no_longer_holds_centers_on_the_same_monitor() {
        // The right monitor now runs at a smaller size, or moved.
        let screens = [screen("main", 0., 0., 2560., 1440.), screen("right", 2560., 0., 1280., 720.)];
        assert_eq!(saved_display(&window("right", 3900., 700.), &screens), Some((1, false)));
        // The title bar is above every screen: it couldn't be moved back.
        assert_eq!(saved_display(&window("main", 100., -300.), &screens), Some((0, false)));
    }

    #[::core::prelude::v1::test]
    fn two_scales_can_share_a_place_and_the_id_tells_them_apart() {
        // A 4K monitor at 200% right of a 2560 wide one at 100%: in logical
        // pixels it starts at 1280, inside the main one's.
        let screens = [screen("main", 0., 0., 2560., 1440.), screen("4k", 1280., 0., 1920., 1080.)];
        assert_eq!(saved_display(&window("4k", 1400., 100.), &screens), Some((1, true)));
        assert_eq!(saved_display(&window("main", 1300., 100.), &screens), Some((0, true)));
    }
}

#[cfg(test)]
mod zoom_tests {
    use super::{zoom_next, zoom_prev};

    #[::core::prelude::v1::test]
    fn zoom_steps_up_and_down_and_stops_at_the_ends() {
        assert_eq!(zoom_next(100), 110);
        assert_eq!(zoom_prev(100), 90);
        // Off the table (an old setting) still lands on a step.
        assert_eq!(zoom_next(101), 110);
        assert_eq!(zoom_prev(101), 100);
        assert_eq!(zoom_next(200), 200);
        assert_eq!(zoom_prev(67), 67);
        // Walking up from the bottom visits every step once.
        let mut z = 67;
        let mut seen = vec![z];
        while zoom_next(z) != z {
            z = zoom_next(z);
            seen.push(z);
        }
        assert_eq!(seen, crate::app::AppView::ZOOMS);
    }
}
