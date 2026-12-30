//! The Servers page: what each server is and runs, and (its Sync tab) the
//! server against its pack. With server tools off, an intro to them.

use crate::panel_tabs;
use crate::widgets::Clickable as _;
use hopper::hopperd::is_remote_root;
use crate::rigsync::SyncPanel;
use crate::server_control::{ControlEvent, ServerControl};
use crate::store::{Making, Store};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::model::ModInfo;
use hopper::panel::PanelStats;
use hopper::server::{Manager, ServerInfo, Status, ping_text};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

/// The color of a server's state light: the panel's state when there is
/// one, else whether the server answers pings.
fn status_color(status: Option<&Status>, panel: Option<&PanelStats>, cx: &App) -> Hsla {
    let theme = cx.theme();
    match (panel, status) {
        (Some(p), _) if p.progress.as_ref().is_some_and(|g| g.stuck) => theme.danger,
        (Some(p), _) if p.crashed || p.wake_failed && !p.running => theme.danger,
        (Some(p), _) if p.starting || p.stopping || p.updating || p.sleeping() => theme.warning,
        // Running in the panel but not answering yet: still loading.
        (Some(p), Some(Status::Online { .. })) if p.running => theme.success,
        (Some(p), _) if p.running => theme.warning,
        (Some(_), _) => theme.muted_foreground,
        (None, Some(Status::Online { .. })) => theme.success,
        (None, Some(Status::Offline)) => theme.muted_foreground,
        (None, None) => theme.border,
    }
}

/// The server's last ping as a status chip beside the state chips: the
/// round trip (tinted by how good it is), "Didn't answer" in red, a spinner
/// while a ping is on its way. Clicking pings again.
fn ping_pill(store: &Entity<Store>, server: &ServerInfo, cx: &App) -> AnyElement {
    let s = store.read(cx);
    let theme = cx.theme();
    let pinging = s.pinging(&server.root);
    let (color, text): (Hsla, SharedString) = match (pinging, s.status(&server.root)) {
        (true, _) => (theme.muted_foreground, "Pinging".into()),
        (_, None) => (theme.muted_foreground, "Ping".into()),
        (_, Some(st)) => (
            widgets::ping_color(st.ms(), cx),
            match st.ms() {
                Some(ms) => ping_text(ms).into(),
                None => "Didn't answer".into(),
            },
        ),
    };
    let (store, srv) = (store.clone(), server.clone());
    let hover = color.opacity(0.2);
    widgets::pill(text, color, false)
        .id("ping")
        .clickable(cx)
        .hover(move |st| st.bg(hover))
        .tooltip(|window, cx| {
            gpui_kit::component::tooltip::Tooltip::new("Ping it again, like the multiplayer screen").build(window, cx)
        })
        // An hourglass, not a spinner: an offline server's ping takes seconds,
        // and each spinner frame drew the whole page again.
        .when(pinging, |d| d.child(Icon::new(IconName::Hourglass).xsmall().text_color(color)))
        .on_click(move |_, _, cx| {
            if store.read(cx).pinging(&srv.root) {
                return;
            }
            store.update(cx, |s, cx| {
                s.ping(&srv);
                cx.notify();
            })
        })
        .into_any_element()
}


/// Small signal bars for a server that answers, with its ping on hover
/// (the server list's rows and the Library's Server tab).
pub(crate) fn ping_bars(root: &std::path::Path, ms: u32, cx: &App) -> Stateful<Div> {
    div()
        .id(ElementId::Name(format!("ping-bars:{}", root.display()).into()))
        .flex_none()
        .child(widgets::signal_bars(Some(ms), px(10.), cx))
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(ping_text(ms)).build(w, cx))
}

/// A server without a picture: its initials on a tile tinted from its name
/// (the same name always gets the same tint).
fn letter_tile(name: &str, text: Rems) -> Div {
    let initials: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    let hue = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360;
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(hsla(hue as f32 / 360., 0.32, 0.3, 1.))
        .text_color(hsla(hue as f32 / 360., 0.5, 0.88, 1.))
        .text_size(text)
        .font_weight(FontWeight::BOLD)
        .child(initials)
}

/// A server's picture (its server-icon.png or its pack's logo, else a
/// letter tile) with its state light on the corner, like a status badge.
fn server_thumb(art: Option<&std::path::Path>, name: &str, size: Rems, light: Option<Hsla>, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .relative()
        .flex_none()
        .size(size)
        .child(
            div()
                .size_full()
                .rounded(theme.radius)
                .overflow_hidden()
                .bg(theme.muted)
                .map(|d| match art {
                    Some(p) => d.child(img(crate::thumbs::source_in(crate::thumbs::Cat::ServerArt, p, crate::thumbs::Want::Rems(size), cx)).size_full().rounded(theme.radius).object_fit(ObjectFit::Cover)),
                    None => d.child(letter_tile(name, size * 0.36)),
                }),
        )
        .when_some(light, |d, c| {
            d.child(
                div()
                    .absolute()
                    .right(px(-3.))
                    .bottom(px(-3.))
                    .size(px(11.))
                    .rounded_full()
                    .bg(c)
                    .border_2()
                    .border_color(theme.sidebar),
            )
        })
}

/// A MOTD as the multiplayer list draws it: Minecraft's colors, bold and
/// italic; its two lines side by side.
fn motd_line(raw: &str, cx: &App) -> Option<Div> {
    let text = hopper::instance_ops::unescape_property(raw).replace('\n', "  ");
    let spans = hopper::instance_ops::mc_spans(&text);
    if spans.iter().all(|s| s.text.trim().is_empty()) {
        return None;
    }
    let fg = cx.theme().foreground;
    Some(
        h_flex()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .children(spans.into_iter().map(move |s| {
                let color = s.color.map_or(fg, |c| rgb(c).into());
                div()
                    .flex_none()
                    .text_color(color)
                    .when(s.bold, |d| d.font_weight(FontWeight::BOLD))
                    .when(s.italic, |d| d.italic())
                    .when(s.underline, |d| d.underline())
                    .when(s.strike, |d| d.line_through())
                    .child(s.text)
            })),
    )
}

/// The state word for a header pill: short, as the list's pills say it.
fn short_state(status: Option<&Status>, panel: Option<&PanelStats>) -> String {
    match (panel, status) {
        (Some(p), _) if p.progress.is_some() => p.progress.as_ref().map(|g| g.pill()).unwrap_or_default(),
        (Some(p), _) if p.wake_failed && !p.running => "Couldn't wake".into(),
        (Some(p), _) if p.crashed => "Crashed".into(),
        (Some(p), _) if p.starting => "Starting".into(),
        (Some(p), _) if p.running => {
            let up = p.up_text();
            if up.is_empty() { "Running".into() } else { format!("Running · {}", up.trim_start_matches("Up ").trim_start_matches("up ")) }
        }
        (Some(p), _) if p.sleeping() && p.wakes_on_join => "Sleeping · wakes on join".into(),
        (Some(p), _) if p.sleeping() => "Sleeping".into(),
        (Some(_), _) => "Stopped".into(),
        (None, Some(Status::Online { .. })) => "Online".into(),
        (None, Some(Status::Offline)) => "Offline".into(),
        (None, None) => "Checking".into(),
    }
}

/// "No servers yet", with the Host action when the page has one.
fn no_servers(
    on_host: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    on_browse: Rc<dyn Fn(Option<String>, &mut Window, &mut App)>,
    cx: &App,
) -> Div {
    widgets::empty_state(
        IconName::Server,
        "No servers yet",
        Some("Host one on this PC, or put server folders in the servers folder.".into()),
        cx,
    )
    .when_some(on_host, |c, host| {
        c.child(
            Button::new("host-server-empty")
                .small()
                .primary()
                .icon(IconName::Plus)
                .label("Host a server")
                .on_click(move |_, window, cx| host(window, cx)),
        )
    })
    .child(
        Button::new("browse-packs-empty")
            .small()
            .outline()
            .icon(IconName::Compass)
            .label("Browse modpacks")
            .on_click(move |_, window, cx| on_browse(None, window, cx)),
    )
}

/// The server list's width: a rail of status tiles when dragged narrow.
/// The least room (rem) a server's page keeps beside the list before the list
/// folds to its rail; Library's `LIST_PAGE_MIN`.
const SERVER_PAGE_MIN: f32 = 20.0;
/// The least height (rem) a server tab gets under the header; below it the
/// page scrolls (Library's `DETAIL_CONTENT_MIN`).
const SERVER_BODY_MIN: f32 = 28.0;
const LIST_PANEL: widgets::PanelSpec = widgets::PanelSpec::new("servers.list", 18., 14., 30.).rail(10., 4.5);

/// The server list down the leading side, or a rail of tiles when
/// `collapsed`.
fn server_list(
    id: &'static str,
    store: &Entity<Store>,
    picked: Option<&PathBuf>,
    arts: &HashMap<PathBuf, PathBuf>,
    collapsed: bool,
    rem: Pixels,
    on_pick: Rc<dyn Fn(PathBuf, &mut Window, &mut App)>,
    on_host: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    on_browse: Rc<dyn Fn(Option<String>, &mut Window, &mut App)>,
    cx: &App,
) -> Stateful<Div> {
    if collapsed {
        return server_rail(id, store, picked, arts, on_pick, cx);
    }
    let s = store.read(cx);
    let theme = cx.theme();
    let instances: Vec<(PathBuf, String)> = s
        .instances()
        .iter()
        .map(|i| (i.root.clone(), i.name.clone()))
        .collect();
    // Running servers first within each group.
    let running = |srv: &ServerInfo| {
        s.panel_stats(&srv.root).map_or_else(
            || matches!(s.status(&srv.root), Some(Status::Online { .. })),
            |p| p.running || p.starting,
        )
    };
    let row_for = |srv: &ServerInfo| {
        let active = picked == Some(&srv.root);
        let root = srv.root.clone();
        let pick = on_pick.clone();
        let paired = s.paired(srv).map(|i| i.name.clone());
        // Not paired yet: a quiet link that lists the packs (a paired
        // server changes its pack on its Sync tab).
        let pairing: Option<AnyElement> = if paired.is_none() {
            let names: Vec<String> = instances.iter().map(|(_, n)| n.clone()).collect();
            let roots: Vec<PathBuf> = instances.iter().map(|(r, _)| r.clone()).collect();
            let (store, server_root) = (store.clone(), srv.root.clone());
            Some(
                Button::new(ElementId::Name(format!("pair-link:{}", srv.root.display()).into()))
                    .ghost()
                    .xsmall()
                    .text_color(theme.muted_foreground)
                    .icon(IconName::Link)
                    .label("Pair a pack…")
                    .tooltip("Choose the instance this server runs, to compare their mods")
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu.min_w(rems(13.).to_pixels(rem)).max_h(rems(26.).to_pixels(rem)).scrollable(true);
                        for (ix, n) in names.iter().enumerate() {
                            let (store, roots, sr) = (store.clone(), roots.clone(), server_root.clone());
                            menu = menu.item(PopupMenuItem::new(n.clone()).on_click(move |_, _, cx| {
                                if let Some(r) = roots.get(ix) {
                                    let r = r.clone();
                                    store.update(cx, |s, cx| s.set_pairing(&sr, &r, cx));
                                }
                            }));
                        }
                        menu
                    })
                    .into_any_element(),
            )
        } else {
            None
        };
        // One quiet line: loader and pack; the address and other panel
        // in its tooltip.
        let mut sub: Vec<String> = Vec::new();
        if let Some(l) = srv.loader.as_deref().filter(|l| !l.trim().is_empty()) {
            sub.push(hopper::server::loader_facts(l).0);
        }
        if let Some(p) = &paired {
            sub.push(p.clone());
        }
        let tip: Option<SharedString> = caption_for(s, srv).map(Into::into);
        let row = h_flex()
            .id(ElementId::Name(
                format!("server:{}", srv.root.display()).into(),
            ))
            .gap_3()
            .px_2()
            .py_1p5()
            .rounded(theme.radius_lg)
            .clickable(cx)
            .when(active, |r| widgets::row_selected(r, cx))
            .when(!active, |r| r.hover(|s| widgets::row_hover(s, cx)))
            .on_click(move |_, w, cx| pick(root.clone(), w, cx))
            .context_menu({
                let (store, root) = (store.clone(), srv.root.clone());
                let pack = s.paired(srv).map(|i| i.root.clone());
                move |menu, _, cx| {
                    let go = |compare: bool| {
                        let (store, root) = (store.clone(), root.clone());
                        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                            store.update(cx, |_, cx| {
                                cx.emit(crate::store::StoreEvent::ShowServer { root: root.clone(), compare })
                            })
                        }
                    };
                    let r = root.clone();
                    // Read when the menu opens: Start, or Restart and Stop,
                    // and the first address players join by (as the web list).
                    let power = crate::server_power::menu_items(&store, &root, cx);
                    let address = {
                        let s = store.read(cx);
                        match s.panel_stats(&root) {
                            Some(p) if !p.addresses.is_empty() => p.addresses.first().cloned(),
                            _ => hopper::hosting::router::RouteSettings::load(&root).addresses.into_iter().next(),
                        }
                    };
                    let menu = menu.item(PopupMenuItem::new("Open").icon(IconName::Server).on_click(go(false)));
                    let menu = if power.is_empty() {
                        menu
                    } else {
                        power.into_iter().fold(menu.separator(), |m, (label, icon, a)| {
                            let (store, root) = (store.clone(), root.clone());
                            m.item(PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| {
                                crate::server_power::request(store.clone(), root.clone(), a, window, cx)
                            }))
                        })
                        .separator()
                    };
                    menu
                        .when(pack.is_some(), |m| {
                            let (store, pack) = (store.clone(), pack.clone().unwrap_or_default());
                            m.item(
                                PopupMenuItem::new("Sync with pack")
                                    .icon(IconName::ArrowLeftRight)
                                    .on_click(go(true)),
                            )
                            .item(PopupMenuItem::new("Open its pack").icon(IconName::Package).on_click(
                                move |_, _, cx| {
                                    store.update(cx, |_, cx| {
                                        cx.emit(crate::store::StoreEvent::ShowInstance(pack.clone()))
                                    })
                                },
                            ))
                        })
                        .separator()
                        .when(crate::icon_pick::server_can_change(store.read(cx), &root), |m| {
                            let (store, root) = (store.clone(), root.clone());
                            m.item(PopupMenuItem::new("Change icon…").icon(IconName::Image).on_click(move |_, window, cx| {
                                crate::icon_pick::open_server_of(store.clone(), root.clone(), window, cx)
                            }))
                        })
                        .item(
                            PopupMenuItem::new("Open folder")
                                .icon(IconName::FolderOpen)
                                .on_click(move |_, _, _| crate::store::open_path(&r)),
                        )
                        .when_some(address, |m, a| {
                            m.item(PopupMenuItem::new("Copy address").icon(IconName::Copy).on_click(
                                move |_, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(a.clone()));
                                    window.push_notification(
                                        gpui_kit::component::notification::Notification::success(format!("Copied {a}")),
                                        cx,
                                    );
                                },
                            ))
                        })
                }
            })
            .child(server_thumb(
                arts.get(&srv.root).map(PathBuf::as_path),
                &srv.name,
                rems(2.5),
                Some(status_color(s.status(&srv.root), s.panel_stats(&srv.root), cx)),
                cx,
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_medium()
                                    .truncate()
                                    .child(srv.name.clone()),
                            )
                            // Its ping, while it answers.
                            .when_some(s.status(&srv.root).and_then(|st| st.ms()), |r, ms| {
                                r.child(ping_bars(&srv.root, ms, cx))
                            })
                            // A stopped server is just the grey light on its
                            // picture; pills are for running, starting and
                            // failing ones.
                            .when_some(s.panel_stats(&srv.root).filter(|p| p.running || p.starting || p.crashed), |r, p| {
                                let live = p.running && !p.starting && !p.stopping && !p.crashed;
                                let text = if let Some(g) = &p.progress {
                                    g.pill()
                                } else if live {
                                    format!("{}/{}", p.online, p.max)
                                } else {
                                    p.state().to_string()
                                };
                                r.when_some(p.tps.filter(|_| live), |r, t| {
                                    r.child(widgets::tps_chip(
                                        ElementId::Name(format!("tps:{}", srv.root.display()).into()),
                                        &t,
                                        cx,
                                    ))
                                })
                                .child(widgets::pill(text, status_color(s.status(&srv.root), Some(p), cx), live))
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .min_w_0()
                            .when(!sub.is_empty(), |r| {
                                r.child(
                                    widgets::caption(sub.join(" · "), cx)
                                        .id(ElementId::Name(format!("server-sub:{}", srv.root.display()).into()))
                                        .text_xs()
                                        .min_w_0()
                                        .truncate()
                                        .when_some(tip, |d, t| {
                                            d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(t.clone()).build(w, cx))
                                        }),
                                )
                            })
                            .children(pairing.map(|p| div().flex_none().child(p))),
                    ),
            );
        row.into_any_element()
    };
    let mut rows: Vec<AnyElement> = Vec::new();
    // Servers being made show in their group at once, with progress.
    let making = s.making();
    for g in groups(s) {
        let folded = s.settings().collapsed_groups.contains(&g.key);
        let mine: Vec<&Making> = making
            .iter()
            .filter(|m| match &g.kind {
                GroupKind::Local => m.place.is_none(),
                GroupKind::Panel(id) => m.place.as_ref() == Some(id) && m.node.is_none(),
                GroupKind::Node(panel, node) => m.place.as_ref() == Some(panel) && m.node.as_ref() == Some(node),
                GroupKind::Folder | GroupKind::Site(_) => false,
            })
            .collect();
        let mut members: Vec<&ServerInfo> = s.servers().iter().filter(|x| g.has(s, x)).collect();
        // A server whose Ready row is still up shows once, as that row.
        members.retain(|srv| !mine.iter().any(|m| m.root.as_ref() == Some(&srv.root)));
        if members.is_empty() && mine.is_empty() && matches!(g.kind, GroupKind::Folder) {
            continue;
        }
        members.sort_by_key(|srv| !running(srv));
        rows.push(group_head(&g, members.len() + mine.len(), folded, store, on_host.clone(), on_browse.clone(), cx));
        if !folded {
            rows.extend(mine.into_iter().filter_map(|m| making_row(m, store, on_pick.clone(), cx)));
            rows.extend(members.into_iter().map(|srv| row_for(srv)));
        }
    }
    let empty = s.servers().is_empty() && making.is_empty();
    let collapse = {
        let store = store.clone();
        Button::new("servers-collapse")
            .ghost()
            .small()
            .icon(IconName::PanelLeftClose)
            .tooltip("Hide server list")
            .on_click(move |_, _, cx| widgets::SidePanel::new(LIST_PANEL).set_collapsed(true, &store, cx))
    };
    v_flex()
        .id(id)
        .size_full()
        .px_2()
        .py_4()
        .gap_1()
        .child(
            v_flex()
                .px_2()
                .pb_2()
                .gap_0p5()
                .child(
                    h_flex()
                        .child(div().flex_1().min_w_0().truncate().text_lg().font_semibold().child("Servers"))
                        .child({
                            let store = store.clone();
                            Button::new("servers-refresh")
                                .ghost()
                                .small()
                                .icon(IconName::RefreshCw)
                                .tooltip("Check every server and panel again now")
                                .on_click(move |_, _, cx| store.update(cx, |s, cx| {
                                    s.rediscover_servers();
                                    cx.notify();
                                }))
                        })
                        .child({
                            let on_browse = on_browse.clone();
                            Button::new("browse-packs")
                                .ghost()
                                .small()
                                .icon(IconName::Compass)
                                .tooltip("Browse modpacks to host")
                                .on_click(move |_, window, cx| on_browse(None, window, cx))
                        })
                        .child({
                            let store = store.clone();
                            Button::new("new-server")
                                .ghost()
                                .small()
                                .icon(IconName::Plus)
                                .tooltip("New server")
                                .on_click(move |_, window, cx| crate::host_dialog::open_on(store.clone(), None, None, window, cx))
                        })
                        .child(collapse),
                ),
        )
        .children(rows)
        .when(empty, |r| {
            r.child(no_servers(on_host, on_browse.clone(), cx))
        })
}

/// After this many seconds without an answer a panel's group says it is
/// waiting, and offers Try again.
const SLOW_SECS: u64 = 4;

/// Where a group of servers in the list comes from.
enum GroupKind {
    /// A paired Hopper Server, by id.
    Panel(String),
    /// A node behind a paired Hopper Server: (panel id, node id). Its own
    /// group, as in the panel's web UI: a node is another machine.
    Node(String, String),
    /// The servers folder (and the Crafty / MCSS panel that runs it).
    Folder,
    /// Servers over SFTP / FTP, by site id.
    Site(String),
    /// Servers Hopper hosts on this PC.
    Local,
}

struct Group {
    kind: GroupKind,
    /// For `collapsed_groups`.
    key: String,
    name: String,
    /// What it is ("Crafty", "SFTP"). Empty for a Hopper Server and its
    /// nodes: they get the web UI's chip (`machine_chip`) and "N servers".
    what: String,
}

impl Group {
    fn has(&self, s: &Store, x: &ServerInfo) -> bool {
        match &self.kind {
            GroupKind::Panel(id) => x.remote.as_ref().is_some_and(|r| &r.panel == id && hopper::hopperd::node_of(&r.id).is_none()),
            GroupKind::Node(panel, node) => x.remote.as_ref().is_some_and(|r| &r.panel == panel && hopper::hopperd::node_of(&r.id) == Some(node.as_str())),
            GroupKind::Local => s.is_hosted(&x.root),
            GroupKind::Folder => x.remote.is_none() && !s.is_hosted(&x.root) && s.site_of(&x.root).is_none(),
            GroupKind::Site(id) => s.site_of(&x.root).as_ref() == Some(id),
        }
    }
}

/// The list's groups: each paired Hopper Server followed by its nodes,
/// then the servers folder, then this PC.
fn groups(s: &Store) -> Vec<Group> {
    let st = s.settings();
    let mut out: Vec<Group> = Vec::new();
    for p in st.hopper_panels_on() {
        out.push(Group { kind: GroupKind::Panel(p.id.clone()), key: format!("panel:{}", p.id), name: p.name.clone(), what: String::new() });
        let mut nodes: Vec<String> = s
            .servers()
            .iter()
            .filter_map(|x| x.remote.as_ref().filter(|r| r.panel == p.id).and_then(|r| hopper::hopperd::node_of(&r.id)).map(str::to_string))
            .collect();
        // A node with no servers yet still gets its group (and its +).
        nodes.extend(s.node_heads(&p.id).into_iter().flat_map(|h| h.nodes.iter().map(|n| n.id.clone())));
        nodes.sort();
        nodes.dedup();
        let named = |n: &str| s.node_head(&p.id, n).map(|h| h.name.clone()).unwrap_or_else(|| hopper::hopperd::node_name(&p.id, n));
        let mut nodes: Vec<(String, String)> = nodes.into_iter().map(|n| (named(&n), n)).collect();
        nodes.sort_by_key(|(name, _)| name.to_lowercase());
        out.extend(nodes.into_iter().map(|(name, n)| Group {
            key: format!("node:{}:{n}", p.id),
            kind: GroupKind::Node(p.id.clone(), n),
            name,
            what: String::new(),
        }));
    }
    let folder = st.servers_root.trim();
    out.push(Group {
        kind: GroupKind::Folder,
        key: "folder".into(),
        name: if folder.is_empty() { "Server folder".into() } else { folder.to_string() },
        what: {
            let mut kinds: Vec<&str> = hopper::panel::panels(st).iter().map(|p| hopper::panel::short_name(&p.kind)).collect();
            kinds.dedup();
            kinds.join(", ")
        },
    });
    out.extend(st.file_sites.iter().map(|f| Group {
        kind: GroupKind::Site(f.id.clone()),
        key: format!("site:{}", f.id),
        name: f.label(),
        what: f.proto.to_uppercase(),
    }));
    out.push(Group { kind: GroupKind::Local, key: "local".into(), name: "This PC".into(), what: "hosted by Hopper".into() });
    out
}

/// A group's header: fold chevron, state light, name, what it is, and a +
/// to make a server there.
fn group_head(
    g: &Group,
    n: usize,
    folded: bool,
    store: &Entity<Store>,
    on_host: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    on_browse: Rc<dyn Fn(Option<String>, &mut Window, &mut App)>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let s = store.read(cx);
    // A panel that hasn't answered in a while says so, with Try again.
    let slow = match &g.kind {
        GroupKind::Panel(id) => s.panel_waiting(id).filter(|w| w.as_secs() >= SLOW_SECS),
        _ => None,
    };
    // A node's own state, when its panel says (hopperd 0.64+): its light
    // and the line under its name, as in the web UI.
    let head = match &g.kind {
        GroupKind::Node(panel, node) => s.node_head(panel, node).filter(|_| s.panel_error(panel).is_none()),
        _ => None,
    };
    let (light, error) = match (&g.kind, head) {
        (GroupKind::Node(..), Some(h)) => {
            use hopper::hopperd_nodes::{Light, Tone};
            let light = match h.light() {
                Light::Good => theme.success,
                Light::Busy => theme.warning,
                Light::Bad => theme.danger,
            };
            let line = h.line(now_secs(), hopper::update_list::ago_text);
            (Some(light), line.map(|(t, tone)| (t, if tone == Tone::Trouble { theme.danger } else { theme.muted_foreground })))
        }
        (GroupKind::Panel(id) | GroupKind::Node(id, _), _) => match s.panel_error(id) {
            // Busy, not down: the servers stay listed and it's asked again by itself.
            _ if let Some(n) = s.panel_slowed(id) => {
                (Some(theme.warning), Some((format!("Hopper Server asked to slow down. Trying again in {n} s."), theme.muted_foreground)))
            }
            _ if slow.is_some() => (Some(theme.warning), slow.map(|w| (format!("Waiting for {}… ({} s)", g.name, w.as_secs()), theme.muted_foreground))),
            Some(e) => (Some(theme.danger), Some((hopper::plain_error::plain(e), theme.danger))),
            None if s.panel_listed(id) => (Some(theme.success), None),
            None => (Some(theme.warning), None),
        },
        (GroupKind::Site(id), _) => match s.site_error(id) {
            Some(e) => (Some(theme.danger), Some((e.to_string(), theme.danger))),
            None if s.site_listed(id) => (Some(theme.success), None),
            None => (Some(theme.warning), None),
        },
        _ => (None, None),
    };
    let key = g.key.clone();
    let fold = {
        let store = store.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let key = key.clone();
            store.update(cx, |s, cx| {
                s.update_settings(
                    |st| {
                        if !st.collapsed_groups.remove(&key) {
                            st.collapsed_groups.insert(key);
                        }
                    },
                    cx,
                )
            })
        }
    };
    // A Hopper Server and its nodes read as in the web UI: a tinted chip
    // for how it's connected, then "N servers". The rest keep their kind.
    let chip = machine_chip(g, s, cx);
    let what = if chip.is_some() {
        if n == 1 { "1 server".to_string() } else { format!("{n} servers") }
    } else if g.what.is_empty() {
        format!("{n}")
    } else {
        format!("{} · {n}", g.what)
    };
    let browse: Option<AnyElement> = match &g.kind {
        GroupKind::Panel(_) | GroupKind::Local => {
            let place = if let GroupKind::Panel(id) = &g.kind { Some(id.clone()) } else { None };
            Some(
                Button::new(ElementId::Name(format!("group-browse:{}", g.key).into()))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Compass)
                    .tooltip(format!("Browse modpacks to host on {}", g.name))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_browse(place.clone(), window, cx)
                    })
                    .into_any_element(),
            )
        }
        GroupKind::Node(..) | GroupKind::Folder | GroupKind::Site(_) => None,
    };
    let add: Option<AnyElement> = match &g.kind {
        GroupKind::Panel(id) => {
            let (store, id) = (store.clone(), id.clone());
            Some(
                Button::new(ElementId::Name(format!("group-new:{}", g.key).into()))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .tooltip(format!("New server on {}", g.name))
                    .on_click(move |_, window, cx| {
                        // Not a click on the header too (that folds it).
                        cx.stop_propagation();
                        crate::host_dialog::open_on(store.clone(), Some(id.clone()), None, window, cx)
                    })
                    .into_any_element(),
            )
        }
        GroupKind::Local => on_host.map(|host| {
            Button::new("group-new:local")
                .ghost()
                .xsmall()
                .icon(IconName::Plus)
                .tooltip("Host a server on this PC")
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    host(window, cx)
                })
                .into_any_element()
        }),
        // A node joined at Manage takes a fresh server, as in the web UI;
        // only while it's connected (the main makes it there at once).
        GroupKind::Node(panel, node) if head.is_some_and(|h| h.ceiling == "manage" && h.state == "connected") => {
            let (store, panel, node) = (store.clone(), panel.clone(), node.clone());
            Some(
                Button::new(ElementId::Name(format!("group-new:{}", g.key).into()))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .tooltip(format!("New server on {}", g.name))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        crate::host_dialog::open_on_node(store.clone(), panel.clone(), node.clone(), window, cx)
                    })
                    .into_any_element(),
            )
        }
        GroupKind::Node(..) | GroupKind::Folder | GroupKind::Site(_) => None,
    };
    let retry: Option<AnyElement> = match &g.kind {
        GroupKind::Panel(id) if s.panel_slowed(id).is_none() && (slow.is_some() || s.panel_error(id).is_some()) => {
            let (store, id) = (store.clone(), id.clone());
            Some(
                Button::new(ElementId::Name(format!("group-retry:{}", g.key).into()))
                    .outline()
                    .xsmall()
                    .label("Try again")
                    .tooltip(format!("Ask {} for its servers again", g.name))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        store.update(cx, |s, cx| s.refresh_panel(&id, cx));
                    })
                    .into_any_element(),
            )
        }
        _ => None,
    };
    // Update, for someone the panel lets update its nodes.
    let update = match (&g.kind, head) {
        (GroupKind::Node(panel, node), Some(h)) if h.can_update => {
            let version = s.node_heads(panel).map(|v| v.version.clone()).unwrap_or_default();
            Some((panel.clone(), node.clone(), g.name.clone(), version))
        }
        _ => None,
    };
    let web = match &g.kind {
        GroupKind::Panel(id) | GroupKind::Node(id, _) => s.settings().hopper_panels.iter().find(|p| &p.id == id).map(|p| p.url.clone()),
        _ => None,
    };
    v_flex()
        .child(
            h_flex()
                .id(ElementId::Name(format!("group:{}", g.key).into()))
                .px_2()
                .pt_3()
                .pb_1()
                .gap_1p5()
                .rounded(theme.radius)
                .clickable(cx)
                .hover(|st| widgets::row_hover(st, cx))
                .on_click(fold)
                .context_menu({
                    let store = store.clone();
                    move |menu, _, _| {
                        let menu = match update.clone() {
                            Some((panel, node, name, version)) => {
                                let store = store.clone();
                                menu.item(
                                    PopupMenuItem::new(format!("Update to Hopper Server {version}"))
                                        .icon(IconName::RefreshCw)
                                        .on_click(move |_, window, cx| confirm_node_update(&store, &panel, &node, &name, &version, window, cx)),
                                )
                            }
                            None => menu,
                        };
                        match web.clone() {
                            Some(url) => menu.item(
                                PopupMenuItem::new("Open in browser")
                                    .icon(IconName::ExternalLink)
                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                            ),
                            None => menu,
                        }
                    }
                })
                .child(
                    Icon::new(if folded { IconName::ChevronRight } else { IconName::ChevronDown })
                        .xsmall()
                        .text_color(theme.muted_foreground),
                )
                .when_some(light, |r, c| r.child(div().size_1p5().flex_none().rounded_full().bg(c)))
                .child({
                    // Gets the room the fixed bits leave and ends in an ellipsis;
                    // the whole name is in the tooltip. "Try again" sits on
                    // the line below with the error, so it can't squeeze it.
                    let full: SharedString = g.name.clone().into();
                    div()
                        .id(ElementId::Name(format!("group-name:{}", g.key).into()))
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(g.name.clone())
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(w, cx))
                })
                .children(chip)
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(what))
                .children(browse)
                .children(add),
        )
        .when_some(error.filter(|_| !folded), |c, (e, color)| {
            c.child(
                h_flex()
                    .px_3()
                    .pb_1()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().text_xs().text_color(color).child(e))
                    .children(retry),
            )
        })
        .into_any_element()
}

/// The chip after a group's name for a paired Hopper Server ("This panel")
/// or one of its nodes ("Node"): the same words, tint and tooltip as the
/// web UI's list (`lib/machines.js`). Desktop pairs as a device, so it has
/// no "Signed in" kind. None for the folder, sites and this PC.
fn machine_chip(g: &Group, s: &Store, cx: &App) -> Option<AnyElement> {
    let (label, tip) = match &g.kind {
        GroupKind::Panel(_) => ("This panel", "This panel.".to_string()),
        GroupKind::Node(panel, node) => {
            let via = s.settings().hopper_panels.iter().find(|p| &p.id == panel).map(|p| p.name.clone()).unwrap_or_default();
            let ceiling = s.node_head(panel, node).map(|h| h.ceiling.clone()).unwrap_or_default();
            let mut c = ceiling.chars();
            let limit = c.next().map(|f| format!(" This panel may: {}{}.", f.to_uppercase(), c.as_str())).unwrap_or_default();
            ("Node", format!("A node of {via}: it connects there by itself.{limit}"))
        }
        _ => return None,
    };
    let color = cx.theme().muted_foreground;
    Some(
        div()
            .id(ElementId::Name(format!("group-chip:{}", g.key).into()))
            .flex_none()
            .child(widgets::chip(color).child(label))
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
            .into_any_element(),
    )
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Asks before updating a node, as the web UI does; the node downloads the
/// release from GitHub itself.
fn confirm_node_update(store: &Entity<Store>, panel: &str, node: &str, name: &str, version: &str, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
    let (store, panel, node) = (store.clone(), panel.to_string(), node.to_string());
    let title = format!("Update {name} to Hopper Server {version}?");
    window.open_dialog(cx, move |dialog, window, _| {
        let (store, panel, node) = (store.clone(), panel.clone(), node.clone());
        dialog
            .title(title.clone())
            .w(rems(26.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(div().text_sm().child("It downloads the new Hopper Server from GitHub and restarts into it, as its own update does. Its servers keep running."))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("node-update-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("node-update-ok").primary().label("Update"))),
            )
            .on_ok(move |_, _, cx| {
                store.read(cx).update_node(&panel, &node);
                true
            })
    });
}

/// A server being made: its name, what the job is doing with a progress
/// bar and Cancel; then Ready with Start and Open, or a grey Cancelled, or
/// what went wrong. It stays until opened, started or dismissed.
fn making_row(
    m: &Making,
    store: &Entity<Store>,
    on_pick: Rc<dyn Fn(PathBuf, &mut Window, &mut App)>,
    cx: &App,
) -> Option<AnyElement> {
    let s = store.read(cx);
    // Its task was cleared from Tasks: the row goes too.
    let Some(j) = s.job_state(m.job) else {
        s.forget_making(m.job);
        return None;
    };
    let theme = cx.theme();
    let ok = j.done && j.error.is_none();
    let (line, color) = if !j.done {
        (if j.detail.is_empty() { "Getting ready".to_string() } else { j.detail.clone() }, theme.muted_foreground)
    } else if j.cancelled {
        ("Cancelled. Nothing was made.".to_string(), theme.muted_foreground)
    } else if let Some(e) = &j.error {
        (e.lines().next().unwrap_or_default().to_string(), theme.danger)
    } else if m.start {
        (format!("{} · starting", j.detail), theme.success)
    } else {
        (j.detail.clone(), theme.success)
    };
    let job = m.job;
    let key = |what: &str| ElementId::Name(format!("making-{what}:{job}").into());
    let buttons = h_flex().flex_none().gap_1().map(|r| {
        if !j.done {
            let store = store.clone();
            return r.child(
                Button::new(key("cancel"))
                    .outline()
                    .xsmall()
                    .label("Cancel")
                    .on_click(move |_, _, cx| store.read(cx).jobs().cancel(job)),
            );
        }
        if ok {
            let open = {
                let (store, pick, root) = (store.clone(), on_pick.clone(), m.root.clone());
                Button::new(key("open")).outline().xsmall().label("Open").on_click(move |_, window, cx| {
                    store.read(cx).forget_making(job);
                    if let Some(r) = &root {
                        pick(r.clone(), window, cx);
                    }
                    cx.refresh_windows();
                })
            };
            let start = (!m.start && m.root.is_some()).then(|| {
                let (store, pick, made) = (store.clone(), on_pick.clone(), m.clone());
                // Start is green, as everywhere.
                Button::new(key("start")).success().xsmall().icon(IconName::Play).label("Start").on_click(move |_, window, cx| {
                    store.update(cx, |s, cx| {
                        s.start_made(&made, cx);
                        s.forget_making(job);
                    });
                    if let Some(r) = &made.root {
                        pick(r.clone(), window, cx);
                    }
                })
            });
            return r.children(start).child(open);
        }
        let failed = j.error.clone().filter(|_| !j.cancelled).map(|e| format!("{}: {e}", j.title));
        let store = store.clone();
        r.children(failed.map(|d| {
            Button::new(key("copy")).ghost().xsmall().label("Copy details").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(d.clone()))
            })
        }))
        .child(Button::new(key("dismiss")).ghost().xsmall().label("Dismiss").on_click(move |_, _, cx| {
            let s = store.read(cx);
            s.forget_making(job);
            s.jobs().dismiss(job);
            cx.refresh_windows();
        }))
    });
    let progress = (!j.done).then(|| {
        let fill = j.progress.unwrap_or(0.0).clamp(0.0, 1.0);
        div()
            .mt_1()
            .h(px(3.))
            .w_full()
            .rounded_full()
            .bg(theme.border)
            .child(div().h_full().rounded_full().bg(theme.primary).w(relative(fill.max(0.03))))
    });
    Some(
        h_flex()
            .id(key("row"))
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(theme.radius)
            .when(ok, |r| r.bg(theme.success.opacity(widgets::alpha::SELECTED)))
            .when(!ok, |r| r.hover(|st| widgets::row_hover(st, cx)))
            .child(server_thumb(None, &m.name, rems(2.25), None, cx).when(!j.done, |t| t.opacity(0.6)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_medium().truncate().child(m.name.clone()))
                    .child(div().text_xs().truncate().text_color(color).child(line))
                    .children(progress),
            )
            .child(buttons)
            .into_any_element(),
    )
}

/// The quiet line under a server's name: its address on a Hopper Server,
/// and whether the servers folder's panel runs it too.
fn caption_for(s: &Store, srv: &ServerInfo) -> Option<String> {
    srv.remote.as_ref()?;
    let mut parts: Vec<String> = Vec::new();
    if let Some(l) = &srv.loader {
        parts.push(l.clone());
    }
    if let Some(a) = s.panel_stats(&srv.root).and_then(|p| p.addresses.first()) {
        parts.push(a.clone());
    }
    if s.also_in_folder(srv) || !matches!(srv.manager, Manager::Unknown) {
        parts.push(format!(
            "also in {}",
            match srv.manager {
                Manager::Mcss => "MCSS",
                _ => "Crafty",
            }
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The collapsed server list: a tile per server with its status light,
/// and a button to open the list again.
fn server_rail(
    id: &'static str,
    store: &Entity<Store>,
    picked: Option<&PathBuf>,
    arts: &HashMap<PathBuf, PathBuf>,
    on_pick: Rc<dyn Fn(PathBuf, &mut Window, &mut App)>,
    cx: &App,
) -> Stateful<Div> {
    let s = store.read(cx);
    let theme = cx.theme();
    let mut ordered: Vec<&ServerInfo> = s.servers().iter().collect();
    ordered.sort_by_key(|srv| s.is_hosted(&srv.root));
    let tiles: Vec<AnyElement> = ordered
        .into_iter()
        .map(|srv| {
            let active = picked == Some(&srv.root);
            let (root, pick) = (srv.root.clone(), on_pick.clone());
            let name: SharedString = srv.name.clone().into();
            div()
                .id(ElementId::Name(format!("server-tile:{}", srv.root.display()).into()))
                .relative()
                .size(rems(2.75))
                .flex_none()
                .p_0p5()
                .rounded(theme.radius_lg)
                .clickable(cx)
                .when(active, |r| widgets::row_selected(r, cx))
                .when(!active, |r| r.hover(|s| widgets::row_hover(s, cx)))
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(w, cx))
                .on_click(move |_, w, cx| pick(root.clone(), w, cx))
                .child(server_thumb(
                    arts.get(&srv.root).map(PathBuf::as_path),
                    &srv.name,
                    rems(2.5),
                    Some(status_color(s.status(&srv.root), s.panel_stats(&srv.root), cx)),
                    cx,
                ))
                .into_any_element()
        })
        .collect();
    let store = store.clone();
    v_flex()
        .id(id)
        .size_full()
        .items_center()
        .py_3()
        .gap_2()
        .child(
            Button::new("servers-expand")
                .ghost()
                .small()
                .icon(IconName::PanelLeftOpen)
                .tooltip("Show server list")
                .on_click(move |_, _, cx| widgets::SidePanel::new(LIST_PANEL).set_collapsed(false, &store, cx)),
        )
        .children(tiles)
}

// ---- Servers page --------------------------------------------------------

pub struct ServersView {
    store: Entity<Store>,
    /// The server list's width.
    list_panel: widgets::SidePanel,
    /// The Overview's modpack description, its GIFs playing.
    pack_desc: Entity<widgets::DescView>,
    picked: Option<PathBuf>,
    /// Jars in each server's mods folder.
    mods: HashMap<PathBuf, Option<Result<Vec<ModInfo>, String>>>,
    filter: Entity<InputState>,
    query: String,
    scroll: UniformListScrollHandle,
    /// Start, stop and the console, through the server panel.
    control: Entity<ServerControl>,
    /// The Sync tab: the server against its pack.
    sync: Entity<SyncPanel>,
    /// The Logs & crashes tab.
    logs: Entity<crate::server_logs::ServerLogsView>,
    /// The Configs tab: the instance's config editor, on the server's files.
    configs: Entity<crate::configs_tab::ConfigsTab>,
    /// The one-line crash notice above every tab but Logs & crashes.
    strip: Entity<crate::server_crash::CrashStrip>,
    /// The tabs only a Hopper Server's servers have.
    p_files: Entity<panel_tabs::files::FilesTab>,
    /// A Hopper Server's mod backups (Mods › History).
    /// The Mods tab: the instance Mods table, on the server's mods.
    mods_table: Entity<crate::addons::AddonsView>,
    /// The server the Mods table was last pointed at.
    mods_shown: Option<PathBuf>,
    /// The Mods table's notices as last drawn: the page redraws when they
    /// change ([`crate::addons::AddonsView::notice_sig`]).
    notice_sig: u64,
    /// The Worlds tab: the instance's Worlds view, on the server.
    worlds: Entity<crate::content::WorldsView>,
    /// The Data packs tab: the instance's data pack table, on the server's
    /// worlds; and the server it was last pointed at.
    dp_table: Entity<crate::addons::AddonsView>,
    dp_shown: Option<PathBuf>,
    /// A server on this PC answered in process, for the tabs Hopper Server
    /// servers reach through their panel (Worlds).
    local_target: Option<panel_tabs::Target>,
    /// A server on this PC's Backups tab shows its backup mod's backups
    /// rather than Hopper's own.
    backups_mod: bool,
    /// The header's History button for the picked panel server.
    history_btn: std::cell::RefCell<Option<Entity<crate::history_button::HistoryButton>>>,
    p_players: Entity<panel_tabs::players::PlayersTab>,
    p_backups: Entity<panel_tabs::backups::BackupsTab>,
    p_schedule: Entity<panel_tabs::schedule::ScheduleTab>,
    p_settings: Entity<panel_tabs::settings::SettingsTab>,
    /// The server `p_settings` is for.
    settings_of: Option<PathBuf>,
    /// Settings of servers left with edits not saved yet, as they were:
    /// picking the server again brings them back.
    settings_kept: HashMap<PathBuf, Entity<panel_tabs::settings::SettingsTab>>,
    /// A mod page was opened from this tab (Settings, a crash card) rather
    /// than from the Mods table.
    page_peek: bool,
    /// The picked server's panel, when it's on a Hopper Server.
    target: Option<Result<panel_tabs::Target, String>>,
    /// The (server, tab) a panel tab was last shown for.
    p_shown: Option<(PathBuf, usize)>,
    /// Which tab (one of the `TAB_*` codes).
    tab: usize,
    /// The Sync tab was open when the page was left.
    sync_away: bool,
    /// The Overview's modpack readme shows in full.
    pack_open: bool,
    /// Each server's server-icon.png on this PC, by root: (the panel's
    /// stamp for it, the file once there).
    icons: HashMap<PathBuf, (Option<u64>, Option<PathBuf>)>,
    /// Header art blurred for its backdrop, by art path.
    blurs: HashMap<PathBuf, Option<PathBuf>>,
    /// Each server's server pack record as of the store's `server_rev`,
    /// for the version the header names (`None` while it's read).
    pack_markers: std::cell::RefCell<HashMap<PathBuf, (u64, Option<Option<hopper::server_pack_update::Marker>>)>>,
    /// The detail area's width in rem, for the header's figures.
    detail_w: f32,
    /// The header's pills and actions, and the tab bar, fitted to the room
    /// the page has (see `widgets::Fit`).
    hero_pills: widgets::Fit,
    hero_actions: widgets::Fit,
    /// The figures box over the header actions (`hero::HeroFit::stats`).
    hero_stats: widgets::Fit,
    tabs_fit: widgets::Fit,
    _subscriptions: Vec<Subscription>,
}

/// The header's levels for a narrow page (`widgets::Fit`): 1 the open
/// button without how it reaches the panel, 2 that button as its icon,
/// 3 Stop and Restart as icons.
const HEADER_FIT_MAX: usize = 3;
/// The Mods table pads itself as on an instance's page, inside the server
/// body's own padding: it's drawn this much wider on each side (rem) so its
/// rows line up with the tabs and get the room an instance's rows get.
const MODS_INSET: f32 = 1.5;

/// The Sync tab's code (see [`tabs_for`]).
pub const TAB_SYNC: usize = 5;
const TAB_OVERVIEW: usize = 0;
const TAB_CONSOLE: usize = 1;
const TAB_BACKUPS: usize = 2;
const TAB_SETTINGS: usize = 3;
const TAB_MODS: usize = 4;
const TAB_FILES: usize = 6;
const TAB_PLAYERS: usize = 7;
const TAB_SCHEDULE: usize = 8;
const TAB_LOGS: usize = 9;
const TAB_CONFIGS: usize = 10;
const TAB_WORLDS: usize = 11;
const TAB_DATAPACKS: usize = 12;

/// A server's tabs, in order, as codes: a Hopper Server's servers have the
/// panel's tabs (in the panel's order), others the ones Hopper reads itself.
/// A server reached over SFTP / FTP (`site`) has no Worlds, Data packs or
/// Backups: Hopper only holds a copy of some of its files. A folder on this PC has
/// the panel's tabs too, answered here; Schedule only when Hopper runs it
/// (`hosted`): the schedule is Hopper's to carry out.
fn tabs_for(remote: bool, site: bool, hosted: bool) -> &'static [usize] {
    if remote {
        // The Data packs table reads the panel's list (`packs_where_api`).
        &[TAB_OVERVIEW, TAB_CONSOLE, TAB_LOGS, TAB_FILES, TAB_MODS, TAB_CONFIGS, TAB_WORLDS, TAB_DATAPACKS, TAB_PLAYERS, TAB_BACKUPS, TAB_SCHEDULE, TAB_SETTINGS, TAB_SYNC]
    } else if site {
        &[TAB_OVERVIEW, TAB_CONSOLE, TAB_LOGS, TAB_SETTINGS, TAB_MODS, TAB_CONFIGS, TAB_SYNC]
    } else if hosted {
        &[TAB_OVERVIEW, TAB_CONSOLE, TAB_LOGS, TAB_FILES, TAB_MODS, TAB_CONFIGS, TAB_WORLDS, TAB_DATAPACKS, TAB_PLAYERS, TAB_BACKUPS, TAB_SCHEDULE, TAB_SETTINGS, TAB_SYNC]
    } else {
        &[TAB_OVERVIEW, TAB_CONSOLE, TAB_LOGS, TAB_FILES, TAB_MODS, TAB_CONFIGS, TAB_WORLDS, TAB_DATAPACKS, TAB_PLAYERS, TAB_BACKUPS, TAB_SETTINGS, TAB_SYNC]
    }
}

fn tab_icon(code: usize) -> IconName {
    match code {
        TAB_OVERVIEW => IconName::Info,
        TAB_CONSOLE => IconName::SquareTerminal,
        TAB_BACKUPS => IconName::Archive,
        TAB_SETTINGS => IconName::Settings2,
        TAB_MODS => IconName::Puzzle,
        TAB_FILES => IconName::FolderOpen,
        TAB_PLAYERS => IconName::Users,
        TAB_SCHEDULE => IconName::Clock,
        TAB_LOGS => IconName::Stethoscope,
        // The same icon as an instance's Configs tab.
        TAB_CONFIGS => IconName::FileCog,
        // The same icons as an instance's Worlds and Packs tabs.
        TAB_WORLDS => IconName::Globe,
        TAB_DATAPACKS => IconName::Database,
        _ => IconName::ArrowLeftRight,
    }
}

fn tab_name(code: usize) -> &'static str {
    match code {
        TAB_OVERVIEW => "Overview",
        TAB_CONSOLE => "Console",
        TAB_BACKUPS => "Backups",
        TAB_SETTINGS => "Settings",
        TAB_MODS => "Mods",
        TAB_FILES => "Files",
        TAB_PLAYERS => "Players",
        TAB_SCHEDULE => "Schedule",
        TAB_LOGS => "Logs & crashes",
        TAB_CONFIGS => "Configs",
        TAB_WORLDS => "Worlds",
        TAB_DATAPACKS => "Data packs",
        _ => "Sync",
    }
}

/// What the Servers page asks the app to do.
pub enum ServersEvent {
    /// Settings › Servers, at one setting (the panel's address, the
    /// servers folder).
    OpenSettings(&'static str),
    /// The Mods table's Add content: Browse, installing into the server.
    Browse { root: PathBuf, class: u32 },
    /// Browse, installing into one folder of the server (a world's data
    /// packs).
    BrowseInto { root: PathBuf, class: u32, dest: Option<String> },
    /// The Mods table's search for a missing mod, in Browse.
    Find { root: PathBuf, text: String },
    /// A mod's page in Browse, from the Mods table.
    OpenProject { root: PathBuf, project: u64 },
    /// "Not now" on the intro: back to where the user was.
    Leave,
    /// Browse modpacks to host a server: on a paired Hopper Server (its
    /// id), or on this PC when `None`. From the list's Browse icons.
    BrowsePacks(Option<String>),
}

impl EventEmitter<ServersEvent> for ServersView {}

impl ServersView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter jars"));
        let control = cx.new(|cx| {
            let mut c = ServerControl::new(store.clone(), window, cx);
            // The Servers page is about the server: the full rate.
            c.set_active(true, cx);
            c
        });
        let sync = cx.new(|cx| {
            let mut p = SyncPanel::new(store.clone(), window, cx);
            p.set_in_server_page(true);
            p
        });
        let strip = cx.new(|cx| crate::server_crash::CrashStrip::new(store.clone(), cx));
        let subs = vec![
            cx.observe(&control, |_, _, cx| cx.notify()),
            cx.observe(&sync, |_, _, cx| cx.notify()),
            cx.observe(&strip, |_, _, cx| cx.notify()),
            cx.subscribe(&strip, |this, _, e: &crate::server_crash::StripEvent, cx| match e {
                crate::server_crash::StripEvent::SeeWhy(rel) => this.see_crash(rel.clone(), cx),
                crate::server_crash::StripEvent::Fixed => {
                    if let Some(r) = this.picked.clone() {
                        this.scan(r, true, cx);
                    }
                }
            }),
            cx.subscribe(&control, |this, _, e: &ControlEvent, cx| match e {
                ControlEvent::SetUp => cx.emit(ServersEvent::OpenSettings("panel-url")),
                // This page has a Console tab of its own.
                ControlEvent::Console => this.set_tab(TAB_CONSOLE, cx),
                // Only the sync tab's card asks for itself.
                ControlEvent::Card(_) => {}
            }),
            cx.subscribe(&store, |this, _, e: &crate::store::StoreEvent, cx| match e {
                crate::store::StoreEvent::PanelChanged(root, areas) => this.panel_changed(root, areas, cx),
                crate::store::StoreEvent::ServerIcon { root, png } => this.icon_changed(root, png, cx),
                _ => {}
            }),
            cx.observe(&store, |this, _, cx| {
                this.ensure_pick(cx);
                this.want_icons(cx);
                this.retarget(cx);
                cx.notify();
            }),
            cx.subscribe_in(&filter, window, |this, state, e, _, cx| {
                if matches!(e, InputEvent::Change) {
                    this.query = state.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
            }),
        ];
        let pack_desc = cx.new(|cx| widgets::DescView::new(store.clone(), window, cx));
        let logs = cx.new(|cx| crate::server_logs::ServerLogsView::new(store.clone(), window, cx));
        let configs = cx.new(|cx| crate::configs_tab::ConfigsTab::new(store.clone(), window, cx));
        let p_files = cx.new(|cx| panel_tabs::files::FilesTab::new(store.clone(), window, cx));
        let mods_table = cx.new(|cx| crate::addons::AddonsView::new(store.clone(), window, cx));
        let peek = mods_table.read(cx).peek().clone();
        let mut subs = subs;
        subs.push(crate::browse::observe_peek(&peek, cx, |_, cx| cx.notify()));
        // The open tab's view is cached; the page around it isn't (its hero
        // animates), so the tab misses the page's changes unless told.
        subs.push(cx.observe_self(|this, cx| {
            if let Some(tab) = this.tab_view() {
                App::notify(cx, tab);
            }
        }));
        subs.push(cx.observe(&mods_table, |this, t, cx| {
            let sig = t.read(cx).notice_sig(cx);
            if sig != this.notice_sig {
                this.notice_sig = sig;
                cx.notify();
            }
        }));
        subs.push(cx.subscribe(&mods_table, |this, _, e: &crate::addons::AddonsEvent, cx| {
            use crate::addons::AddonsEvent as E;
            match e {
                // A notice's button for the Mods list, clicked on another tab.
                E::ShowMods if this.tab != TAB_MODS => this.set_tab(TAB_MODS, cx),
                E::AddContent { root, class } | E::AddTo { root, class, .. } => {
                    cx.emit(ServersEvent::Browse { root: root.clone(), class: *class })
                }
                E::Find { root, text } => cx.emit(ServersEvent::Find { root: root.clone(), text: text.clone() }),
                E::OpenProject { root, project } => cx.emit(ServersEvent::OpenProject { root: root.clone(), project: *project }),
                _ => {}
            }
        }));
        let worlds = cx.new(|cx| crate::content::WorldsView::new(store.clone(), window, cx));
        subs.push(cx.subscribe_in(&worlds, window, |this, _, e: &crate::content::ContentEvent, window, cx| match e {
            crate::content::ContentEvent::Browse { class, dest } => {
                if let Some(root) = this.picked.clone() {
                    cx.emit(ServersEvent::BrowseInto { root, class: *class, dest: dest.clone() })
                }
            }
            crate::content::ContentEvent::OpenFiles(rel) => this.open_files_at(rel.clone(), window, cx),
        }));
        let dp_table = cx.new(|cx| crate::addons::AddonsView::new(store.clone(), window, cx));
        subs.push(cx.subscribe(&dp_table, |_, _, e: &crate::addons::AddonsEvent, cx| {
            use crate::addons::AddonsEvent as E;
            match e {
                E::AddContent { root, class } => cx.emit(ServersEvent::Browse { root: root.clone(), class: *class }),
                E::AddTo { root, class, dest } => {
                    cx.emit(ServersEvent::BrowseInto { root: root.clone(), class: *class, dest: Some(dest.clone()) })
                }
                E::OpenProject { root, project } => cx.emit(ServersEvent::OpenProject { root: root.clone(), project: *project }),
                _ => {}
            }
        }));
        let p_players = cx.new(|cx| panel_tabs::players::PlayersTab::new(store.clone(), window, cx));
        let p_backups = cx.new(|cx| panel_tabs::backups::BackupsTab::new(store.clone(), window, cx));
        let p_schedule = cx.new(|cx| panel_tabs::schedule::ScheduleTab::new(store.clone(), window, cx));
        cx.subscribe_in(&p_schedule, window, |this, _, e: &panel_tabs::schedule::ScheduleEvent, window, cx| match e {
            panel_tabs::schedule::ScheduleEvent::Sleep => this.open_settings_page("general", window, cx),
        })
        .detach();
        let p_settings = Self::new_settings(&store, &control, window, cx);
        let mut v = Self {
            store,
            list_panel: widgets::SidePanel::new(LIST_PANEL),
            pack_desc,
            picked: None,
            mods: HashMap::new(),
            filter,
            query: String::new(),
            scroll: UniformListScrollHandle::new(),
            control,
            sync,
            logs,
            configs,
            strip,
            p_files,
            mods_table,
            notice_sig: 0,
            worlds,
            dp_table,
            dp_shown: None,
            local_target: None,
            backups_mod: false,
            mods_shown: None,
            history_btn: Default::default(),
            p_players,
            p_backups,
            p_schedule,
            p_settings,
            settings_of: None,
            settings_kept: HashMap::new(),
            page_peek: false,
            target: None,
            p_shown: None,
            tab: 0,
            sync_away: false,
            pack_open: false,
            icons: HashMap::new(),
            blurs: HashMap::new(),
            pack_markers: Default::default(),
            detail_w: 80.0,
            hero_pills: Default::default(),
            hero_actions: Default::default(),
            hero_stats: Default::default(),
            tabs_fit: Default::default(),
            _subscriptions: subs,
        };
        v.ensure_pick(cx);
        v.want_icons(cx);
        v
    }

    fn ensure_pick(&mut self, cx: &mut Context<Self>) {
        let first = self
            .store
            .read(cx)
            .servers()
            .first()
            .map(|s| s.root.clone());
        if self.picked.is_none()
            && let Some(r) = first
        {
            self.pick(r, cx);
        }
    }

    /// Where the Servers page is, for back and forward.
    pub(crate) fn nav_loc(&self) -> (Option<PathBuf>, usize) {
        (self.picked.clone(), self.tab)
    }

    /// Goes back (or forward) to a place `nav_loc` gave.
    pub(crate) fn nav_restore(&mut self, root: Option<PathBuf>, tab: usize, cx: &mut Context<Self>) {
        if let Some(r) = root
            && self.picked.as_ref() != Some(&r)
        {
            self.pick(r, cx);
        }
        self.set_tab(tab, cx);
    }

    /// Ctrl+S on the Settings tab: saves its settings.
    pub(crate) fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == TAB_SETTINGS && self.settings_of == self.picked {
            self.p_settings.update(cx, |v, cx| v.save_if_changed(window, cx));
        }
    }

    /// A server whose Settings form holds unsaved changes, the picked one
    /// first, leaving out the forms in `skip` (already answered).
    pub(crate) fn unsaved_settings(&self, skip: &[EntityId], cx: &App) -> Option<(PathBuf, Entity<panel_tabs::settings::SettingsTab>)> {
        self.settings_of
            .iter()
            .map(|root| (root, &self.p_settings))
            .chain(self.settings_kept.iter())
            .find(|(_, v)| !skip.contains(&v.entity_id()) && v.read(cx).has_changes(cx))
            .map(|(root, v)| (root.clone(), v.clone()))
    }

    fn new_settings(
        store: &Entity<Store>,
        control: &Entity<ServerControl>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<panel_tabs::settings::SettingsTab> {
        let (store, control) = (store.clone(), control.clone());
        let v = cx.new(|cx| panel_tabs::settings::SettingsTab::new(store, control, window, cx));
        cx.subscribe_in(&v, window, |this, _, e: &panel_tabs::settings::SettingsEvent, window, cx| match e {
            panel_tabs::settings::SettingsEvent::StartAndWatch => {
                this.control.update(cx, |c, cx| c.request(hopper::panel::PanelAction::Start, window, cx));
                this.set_tab(TAB_CONSOLE, cx);
            }
            panel_tabs::settings::SettingsEvent::Peek(project) => this.peek_beside(*project, cx),
        })
        .detach();
        v
    }

    /// Makes `p_settings` the one for the server in `root`. The last
    /// server's stays aside while it has edits not saved yet.
    fn settings_for(&mut self, root: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_of.as_deref() == Some(root) {
            return;
        }
        let next = match self.settings_kept.remove(root) {
            Some(v) => v,
            None => Self::new_settings(&self.store, &self.control, window, cx),
        };
        let was = std::mem::replace(&mut self.p_settings, next);
        if let Some(old) = self.settings_of.replace(root.to_path_buf())
            && was.read(cx).unsaved(cx)
        {
            self.settings_kept.insert(old, was);
        }
    }

    /// Settings, on one of its pages (the header's version, Schedule's sleep).
    fn open_settings_page(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.picked.clone() else { return };
        self.set_tab(TAB_SETTINGS, cx);
        self.settings_for(&root, window, cx);
        self.p_settings.update(cx, |v, cx| v.open_page_named(page, window, cx));
    }

    /// Esc: closes the project page docked beside the Mods tab, or beside
    /// Settings. False when none is open.
    pub(crate) fn close_peek(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(p) = self.mods_peek(cx) else { return false };
        p.update(cx, |p, cx| p.dismiss_peek(cx));
        true
    }

    /// Opens the picked server's tab called `name` (any case), for scripts.
    pub(crate) fn set_tab_named(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(code) = (0..=TAB_DATAPACKS).find(|c| tab_name(*c).eq_ignore_ascii_case(name.trim())) {
            self.set_tab(code, cx);
        }
    }

    pub(crate) fn pick(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.picked = Some(root.clone());
        self.page_peek = false;
        self.retarget(cx);
        self.scan(root.clone(), false, cx);
        self.control.update(cx, |c, cx| c.show(root.clone(), cx));
        // The Worlds and Data packs tabs follow the pick.
        self.show_worlds(false, cx);
        if self.tab == TAB_DATAPACKS {
            self.show_datapacks(cx);
        }
        if self.tab == TAB_SYNC {
            self.sync.update(cx, |p, cx| p.show(root, cx));
        }
        cx.notify();
    }

    /// Shows one of the server's tabs: the console polls only on its own,
    /// and Sync compares again each time it opens.
    pub(crate) fn set_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        let was = self.tab;
        if was != tab {
            crate::hero_drift::kick(1., (tab as i32 - was as i32).signum() as f32);
        }
        self.tab = tab;
        self.control.update(cx, |c, cx| c.set_console_open(tab == TAB_CONSOLE, cx));
        if tab == TAB_WORLDS {
            self.show_worlds(true, cx);
        }
        if was != tab {
            self.page_peek = false;
            // Opened again, it reads the files again.
            if tab == TAB_SETTINGS {
                self.p_shown = None;
            }
        }
        if tab == TAB_DATAPACKS {
            self.dp_shown = None;
            self.show_datapacks(cx);
        }
        if tab == TAB_SYNC {
            self.sync_away = false;
            if let Some(r) = self.picked.clone() {
                self.sync.update(cx, |p, cx| p.show(r, cx));
            }
        } else if was == TAB_SYNC {
            self.sync.update(cx, |p, cx| p.hidden(cx));
        }
        if let Some(r) = self.picked.clone() {
            self.strip.update(cx, |s, cx| s.refresh(r, cx));
        }
        // Looked at: the Logs & crashes tab's dot goes.
        if tab == TAB_LOGS
            && let Some(k) = self.strip.read(cx).unseen_key()
        {
            self.store.update(cx, |s, cx| s.hide_notice(&k, cx));
        }
        // Logs & crashes polls the server only while it's open.
        if was == TAB_LOGS && tab != TAB_LOGS {
            self.logs.update(cx, |v, cx| v.hidden(cx));
        }
        cx.notify();
    }

    /// Logs & crashes of server `root`, on crash report `rel`.
    pub(crate) fn open_logs(&mut self, root: PathBuf, rel: Option<String>, cx: &mut Context<Self>) {
        if self.picked.as_ref() != Some(&root) {
            self.picked = Some(root.clone());
            self.retarget(cx);
            self.scan(root.clone(), false, cx);
            self.control.update(cx, |c, cx| c.show(root, cx));
        }
        self.see_crash(rel, cx);
    }

    /// "See why" on the crash notice: Logs & crashes, on that report.
    fn see_crash(&mut self, rel: Option<String>, cx: &mut Context<Self>) {
        self.set_tab(TAB_LOGS, cx);
        if let Some(root) = self.picked.clone() {
            self.logs.update(cx, |v, cx| {
                v.show(root, cx);
                v.open_report(rel, cx);
            });
        }
    }

    /// A server's Sync tab (the picked one's when `root` is None).
    pub(crate) fn open_sync(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        if let Some(r) = root
            && self.picked.as_ref() != Some(&r)
        {
            self.picked = Some(r.clone());
            self.retarget(cx);
            self.scan(r.clone(), false, cx);
            self.control.update(cx, |c, cx| c.show(r, cx));
        }
        self.set_tab(TAB_SYNC, cx);
    }

    /// The page went out of view: the Sync tab's polls slow down.
    pub(crate) fn hidden(&mut self, cx: &mut Context<Self>) {
        // Players' pings refresh only while the tab is on screen.
        self.p_players.update(cx, |v, _| v.pause());
        // Back in view, Settings reads the files again.
        if matches!(self.tab, TAB_PLAYERS | TAB_SETTINGS) {
            self.p_shown = None;
        }
        if self.tab == TAB_SYNC {
            self.sync.update(cx, |p, cx| p.hidden(cx));
            self.sync_away = true;
        }
        // Back in view, drawing the tab starts it again.
        if self.tab == TAB_LOGS {
            self.logs.update(cx, |v, cx| v.hidden(cx));
        }
        // The server's stats poll (3 requests every 1-2 s) slows to its idle
        // pace instead of running for as long as the app is open.
        self.control.update(cx, |c, cx| {
            c.set_console_open(false, cx);
            c.set_active(false, cx);
        });
    }

    /// Back in view: an open Sync tab compares again.
    pub(crate) fn shown(&mut self, cx: &mut Context<Self>) {
        let console = self.tab == TAB_CONSOLE;
        self.control.update(cx, |c, cx| {
            c.set_active(true, cx);
            c.set_console_open(console, cx);
        });
        if std::mem::take(&mut self.sync_away)
            && self.tab == TAB_SYNC
            && let Some(r) = self.picked.clone()
        {
            self.sync.update(cx, |p, cx| p.show(r, cx));
        }
    }

    /// Shows a picture just set, from a file of its own: the one in the
    /// server folder keeps its name, so the picture caches would hold the
    /// old one.
    fn icon_changed(&mut self, root: &std::path::Path, png: &[u8], cx: &mut Context<Self>) {
        let Some(dir) = hopper::paths::dirs().map(|d| d.cache_dir().join("server-icons")) else { return };
        let to = dir.join(format!("new-{}.png", hopper::icongen::random_seed()));
        if std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&to, png)).is_err() {
            return;
        }
        // The stamp stays, so this holds until the panel reports a newer one.
        self.icons.entry(root.to_path_buf()).or_insert((Some(0), None)).1 = Some(to);
        cx.notify();
    }

    /// Finds each server's picture: server-icon.png in its folder, or for a
    /// Hopper Server the panel's copy, fetched once per change into the
    /// cache. Asks for paired packs' logos too (the fallback).
    fn want_icons(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let cache = hopper::paths::dirs().map(|d| d.cache_dir().join("server-icons"));
        let mut fetch = Vec::new();
        let mut logos = Vec::new();
        for srv in store.servers() {
            if let Some(u) = store.paired(srv).and_then(|i| i.icon.clone())
                && store.image(&u).is_none()
            {
                logos.push(u);
            }
            // A folder's icon is looked for once; a panel's when its stamp
            // changes (or first shows).
            let stamp = match &srv.remote {
                Some(_) => store.panel_stats(&srv.root).and_then(|p| p.icon),
                None => Some(0),
            };
            if self.icons.get(&srv.root).is_some_and(|(s, _)| *s == stamp) {
                continue;
            }
            let found = match (&srv.remote, stamp) {
                (_, None) => None,
                (None, Some(_)) => Some(srv.root.join("server-icon.png")).filter(|p| p.is_file()),
                (Some(r), Some(m)) => {
                    let safe = |t: &str| t.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect::<String>();
                    let local = cache.as_ref().map(|c| c.join(format!("{}-{}-{m}.png", safe(&r.panel), safe(&r.id))));
                    match local {
                        Some(l) if l.is_file() => Some(l),
                        Some(l) => {
                            fetch.push((srv.root.clone(), r.clone(), l));
                            None
                        }
                        None => None,
                    }
                }
            };
            self.icons.insert(srv.root.clone(), (stamp, found));
        }
        if !logos.is_empty() {
            self.store.update(cx, |s, _| logos.iter().for_each(|u| s.want_image(u)));
        }
        for (root, remote, local) in fetch {
            cx.spawn(async move |this, cx| {
                let to = local.clone();
                let r = cx
                    .background_spawn(async move {
                        hopper::hopperd::Client::for_remote(&remote)?.icon(&remote.id, &to)
                    })
                    .await;
                match r {
                    Ok(()) => {
                        this.update(cx, |this, cx| {
                            if let Some(e) = this.icons.get_mut(&root) {
                                e.1 = Some(local);
                            }
                            cx.notify();
                        })
                        .ok();
                    }
                    Err(e) => log::debug!("server icon {}: {e:#}", root.display()),
                }
            })
            .detach();
        }
    }

    /// Each server's picture: its own icon, else its pack's logo.
    fn arts(&self, cx: &App) -> HashMap<PathBuf, PathBuf> {
        let store = self.store.read(cx);
        store
            .servers()
            .iter()
            .filter_map(|srv| {
                let own = self.icons.get(&srv.root).and_then(|(_, p)| p.clone());
                let logo = || {
                    let u = store.paired(srv)?.icon.clone()?;
                    store.image(&u).map(std::path::Path::to_path_buf)
                };
                own.or_else(logo).map(|p| (srv.root.clone(), p))
            })
            .collect()
    }

    /// Reads `server`'s server pack record for the header (again after the
    /// app changed the server's files).
    fn want_marker(&self, server: &ServerInfo, cx: &mut Context<Self>) {
        let rev = self.store.read(cx).server_rev();
        let mut markers = self.pack_markers.borrow_mut();
        if markers.get(&server.root).is_some_and(|(r, _)| *r == rev) {
            return;
        }
        let old = markers.get(&server.root).and_then(|(_, m)| m.clone());
        // The last answer stays up while the new one is read.
        markers.insert(server.root.clone(), (rev, old));
        drop(markers);
        let server = server.clone();
        cx.spawn(async move |this, cx| {
            let root = server.root.clone();
            let m = cx.background_spawn(async move { hopper::server_pack_update::recorded_on(&server) }).await;
            this.update(cx, |this, cx| {
                if let Some(e) = this.pack_markers.borrow_mut().get_mut(&root).filter(|(r, _)| *r == rev) {
                    e.1 = Some(m);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Starts blurring `art` for the header's backdrop, once.
    fn want_blur(&mut self, art: &std::path::Path, cx: &mut Context<Self>) {
        if self.blurs.contains_key(art) {
            return;
        }
        let art = art.to_path_buf();
        self.blurs.insert(art.clone(), None);
        cx.spawn(async move |this, cx| {
            let src = art.clone();
            match cx.background_spawn(async move {
                crate::hero_drift::prepare(&src);
                hopper::imgcache::blurred(&src)
            }).await {
                Ok(p) => {
                    this.update(cx, |this, cx| {
                        this.blurs.insert(art, Some(p));
                        cx.notify();
                    })
                    .ok();
                }
                Err(e) => log::debug!("blur {}: {e:#}", art.display()),
            }
        })
        .detach();
    }

    /// The picked server's panel, made again when it changes.
    fn retarget(&mut self, cx: &mut Context<Self>) {
        let remote = self.picked.as_ref().and_then(|r| self.store.read(cx).server(r)).and_then(|s| s.remote.clone());
        let same = matches!((&self.target, &remote), (Some(Ok(t)), Some(r)) if &t.remote == r);
        let site = self.picked.as_ref().is_some_and(|r| self.store.read(cx).site_of(r).is_some());
        let hosted = self.picked.as_ref().is_some_and(|r| self.store.read(cx).is_hosted(r));
        if !tabs_for(remote.is_some(), site, hosted).contains(&self.tab) {
            self.tab = TAB_OVERVIEW;
        }
        // A server folder on this PC: the same routes, answered here.
        let local = self.picked.clone().filter(|_| remote.is_none() && !site);
        if self.local_target.as_ref().and_then(|t| t.local.as_ref()) != local.as_ref() {
            self.local_target = local.map(|root| {
                let proc = self.store.read(cx).local_panel().get(&hopper::hosting::local_api::LocalApi::id_of(&root));
                panel_tabs::Target::local(&root, proc)
            });
        }
        if !same {
            self.target = remote.map(panel_tabs::Target::new);
            self.p_shown = None;
            self.p_players.update(cx, |v, _| v.pause());
        }
    }

    /// Its server changed elsewhere (the web panel, another PC, its disk):
    /// the open panel tab loads again, unless it holds edits not saved yet.
    fn panel_changed(&mut self, root: &std::path::Path, areas: &[String], cx: &mut Context<Self>) {
        if self.picked.as_deref() != Some(root) {
            return;
        }
        let any = |want: &[&str]| areas.iter().any(|a| a == "*" || want.contains(&a.as_str()));
        let reload = match self.tab {
            TAB_FILES => any(&["files", "mods", "configs", "worlds", "backups", "server", "players", "schedule"]),
            TAB_MODS => any(&["mods"]),
            TAB_PLAYERS => any(&["players"]),
            TAB_BACKUPS => any(&["backups"]),
            TAB_SCHEDULE => any(&["schedule"]) && !self.p_schedule.read(cx).unsaved(),
            TAB_SETTINGS => any(&["server"]) && !self.p_settings.read(cx).unsaved(cx),
            _ => false,
        };
        if reload {
            // Rendering shows the tab again, which loads it.
            self.p_shown = None;
            cx.notify();
        }
    }

    /// The header's History button for the picked server, made once per
    /// server. It opens the same History dialog as an instance's: on the
    /// server's folder here, or through its panel on a Hopper Server.
    fn history_button(&self, cx: &mut Context<Self>) -> Option<Entity<crate::history_button::HistoryButton>> {
        let root = self.picked.clone()?;
        if self.store.read(cx).server(&root).is_some_and(|s| s.remote.is_none()) {
            let mut slot = self.history_btn.borrow_mut();
            if let Some(b) = slot.as_ref().filter(|b| b.read(cx).is_for(&root)) {
                return Some(b.clone());
            }
            let store = self.store.clone();
            let b = cx.new(|cx| crate::history_button::HistoryButton::new(store, root, cx));
            *slot = Some(b.clone());
            return Some(b);
        }
        let Some(Ok(t)) = self.target.clone() else { return None };
        let mut slot = self.history_btn.borrow_mut();
        if let Some(b) = slot.as_ref().filter(|b| b.read(cx).is_panel(&t)) {
            return Some(b.clone());
        }
        let (store, t2) = (self.store.clone(), t.clone());
        let store_for_button = self.store.clone();
        let open: std::rc::Rc<dyn Fn(&mut Window, &mut App)> =
            std::rc::Rc::new(move |window, cx| crate::backups_view::open_panel(store.clone(), root.clone(), t2.clone(), window, cx));
        let b = cx.new(|cx| crate::history_button::HistoryButton::for_panel(store_for_button, t, open, cx));
        *slot = Some(b.clone());
        Some(b)
    }

    /// The picked server on a Hopper Server shows a panel tab: tell the tab
    /// (once per server and tab, so it loads on opening).
    fn show_panel_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = match (&self.target, self.tab) {
            (Some(Ok(t)), _) => t.clone(),
            // A server on this PC: these tabs are answered here.
            (None, TAB_FILES | TAB_PLAYERS | TAB_BACKUPS | TAB_SCHEDULE | TAB_SETTINGS) => match self.local_target.clone() {
                Some(t) => t,
                // Hopper's copy of a server on an SFTP or FTP site.
                None if self.tab == TAB_SETTINGS => match &self.picked {
                    Some(root) => panel_tabs::Target::local(root, None),
                    None => return,
                },
                None => return,
            },
            _ => return,
        };
        let Some(root) = self.picked.clone() else { return };
        let key = (root, self.tab);
        if self.p_shown.as_ref() == Some(&key) {
            return;
        }
        self.p_shown = Some(key);
        if self.tab != TAB_PLAYERS {
            self.p_players.update(cx, |v, _| v.pause());
        }
        match self.tab {
            TAB_FILES => self.p_files.update(cx, |v, cx| v.show(t, window, cx)),
            TAB_PLAYERS => self.p_players.update(cx, |v, cx| v.show(t, window, cx)),
            TAB_BACKUPS => self.p_backups.update(cx, |v, cx| v.show(t, window, cx)),
            TAB_SCHEDULE => self.p_schedule.update(cx, |v, cx| v.show(t, window, cx)),
            TAB_SETTINGS => {
                if let Some(root) = self.picked.clone() {
                    self.settings_for(&root, window, cx);
                }
                self.p_settings.update(cx, |v, cx| v.show(t, window, cx))
            }
            _ => {}
        }
    }

    /// The Mods tab shows the instance Mods table: on a Hopper Server and
    /// in a folder on this PC. A server reached over SFTP / FTP keeps the
    /// plain jar list (Hopper only has a copy of its files).
    fn mods_table_for(&self, s: &ServerInfo, cx: &App) -> bool {
        s.remote.is_some() || self.store.read(cx).site_of(&s.root).is_none()
    }

    /// The Mods tab's content: the Mods table. Its History is the header's
    /// History button, as on an instance.
    fn mods_area(&self, s: &ServerInfo, cx: &mut Context<Self>) -> AnyElement {
        if let Some(e) = self.store.read(cx).server_mods_error(&s.root).map(str::to_string)
            && self.store.read(cx).instance(&s.root).is_none()
        {
            return widgets::empty_state(IconName::TriangleAlert, "Can't read this server's mods", Some(e.into()), cx).into_any_element();
        }
        crate::library::cached(self.mods_table.clone())
    }

    /// The open tab's cached view. None for the tabs drawn with the page,
    /// and for the panels the page observes (telling those would loop).
    fn tab_view(&self) -> Option<EntityId> {
        Some(match self.tab {
            TAB_MODS => self.mods_table.entity_id(),
            TAB_CONFIGS => self.configs.entity_id(),
            TAB_WORLDS => self.worlds.entity_id(),
            TAB_DATAPACKS => self.dp_table.entity_id(),
            TAB_LOGS => self.logs.entity_id(),
            TAB_FILES => self.p_files.entity_id(),
            TAB_PLAYERS => self.p_players.entity_id(),
            TAB_SCHEDULE => self.p_schedule.entity_id(),
            TAB_BACKUPS => self.p_backups.entity_id(),
            TAB_SETTINGS => self.p_settings.entity_id(),
            _ => return None,
        })
    }

    /// The picked server's way in for the Worlds tab: its panel on a Hopper
    /// Server, else its folder here.
    fn world_target(&self) -> Option<panel_tabs::Target> {
        match &self.target {
            Some(Ok(t)) => Some(t.clone()),
            Some(Err(_)) => None,
            None => self.local_target.clone(),
        }
    }

    /// Points the Worlds tab at the picked server (`again`: read it again).
    fn show_worlds(&mut self, again: bool, cx: &mut Context<Self>) {
        let (Some(root), Some(t)) = (self.picked.clone(), self.world_target()) else { return };
        let running = self.control.read(cx).running().unwrap_or(false) || self.store.read(cx).status(&root).is_some_and(|st| st.ms().is_some());
        self.worlds.update(cx, |w, cx| w.show_server(root, t, running, again, cx));
    }

    /// Points the Data packs table at the picked server's worlds.
    fn show_datapacks(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.picked.as_ref().and_then(|p| self.store.read(cx).server(p)).cloned() else { return };
        if self.dp_shown.as_ref() == Some(&s.root) {
            return;
        }
        self.dp_shown = Some(s.root.clone());
        self.dp_table.update(cx, |a, cx| a.show_server_class(s.root.clone(), &s.name, hopper::cf::CLASS_DATAPACKS, cx));
    }

    /// A folder of the server on a Hopper Server, in its Files tab.
    fn open_files_at(&mut self, rel: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(t)) = self.target.clone() else { return };
        self.set_tab(TAB_FILES, cx);
        self.p_shown = self.picked.clone().map(|r| (r, TAB_FILES));
        self.p_files.update(cx, |v, cx| v.show_at(t, rel, window, cx));
    }

    /// Points the Mods table at the picked server when its Mods tab opens.
    /// A server on this PC: on every tab, for the notice slot above them (a
    /// Hopper Server's list is fetched, so only once its Mods tab opens).
    fn show_mods_table(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.picked.as_ref().and_then(|p| self.store.read(cx).server(p)).cloned() else { return };
        if self.tab != TAB_MODS && s.remote.is_some() {
            return;
        }
        if self.mods_shown.as_ref() == Some(&s.root) || !self.mods_table_for(&s, cx) {
            return;
        }
        self.mods_shown = Some(s.root.clone());
        self.mods_table.update(cx, |a, cx| a.show_server(s.root.clone(), &s.name, cx));
    }

    /// Where files dropped on the window go: the server whose Mods table is
    /// open.
    pub fn mods_drop_target(&self) -> Option<PathBuf> {
        (self.tab == TAB_MODS).then(|| self.mods_shown.clone()).flatten().filter(|r| Some(r) == self.picked.as_ref())
    }

    /// The Files tab, when it's the one open: dropped files upload there.
    pub fn files_drop_target(&self) -> Option<Entity<panel_tabs::files::FilesTab>> {
        let (root, tab) = self.p_shown.as_ref()?;
        (self.tab == TAB_FILES && *tab == TAB_FILES && Some(root) == self.picked.as_ref() && !matches!(self.target, Some(Err(_))))
            .then(|| self.p_files.clone())
    }

    /// A mod's page beside the picked server, whichever tab it was opened from.
    fn peek_beside(&mut self, project: u64, cx: &mut Context<Self>) {
        let Some(root) = self.picked.clone() else { return };
        self.page_peek = true;
        let peek = self.mods_table.read(cx).peek().clone();
        peek.update(cx, |p, cx| p.peek_project(root, Some(project), cx));
        cx.notify();
    }

    /// Takes a mod link about the picked server, or the pack it runs, so it
    /// opens here and not on the pack's page in the Library.
    pub(crate) fn take_peek(&mut self, root: &std::path::Path, project: u64, cx: &mut Context<Self>) -> bool {
        let ours = self.picked.as_deref().is_some_and(|picked| {
            let store = self.store.read(cx);
            picked == root || store.server(picked).and_then(|s| store.paired(s)).is_some_and(|i| i.root == root)
        });
        if ours {
            self.peek_beside(project, cx);
        }
        ours
    }

    /// The Mods table's project page, while it's open on the Mods tab, or
    /// one opened from another tab.
    fn mods_peek(&self, cx: &App) -> Option<Entity<crate::browse::BrowseView>> {
        let p = self.mods_table.read(cx).peek().clone();
        let mods = self.tab == TAB_MODS && self.mods_shown.is_some() && self.mods_shown == self.picked;
        ((mods || self.page_peek) && p.read(cx).is_open()).then_some(p)
    }

    fn scan(&mut self, root: PathBuf, again: bool, cx: &mut Context<Self>) {
        if is_remote_root(&root) {
            return;
        }
        if !again && self.mods.contains_key(&root) {
            return;
        }
        self.mods.insert(root.clone(), None);
        cx.spawn(async move |this, cx| {
            let dir = root.join("mods");
            let r = cx
                .background_spawn(async move {
                    // Over SFTP / FTP: fetch what changed into Hopper's copy first.
                    hopper::remotefs::refresh_path(&dir).map_err(|e| format!("{e:#}"))?;
                    hopper::scan::scan_folder(&dir).map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                this.mods.insert(root, Some(r));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn rows(&self) -> Vec<ModInfo> {
        let Some(Some(Ok(mods))) = self.picked.as_ref().and_then(|p| self.mods.get(p)) else {
            return Vec::new();
        };
        mods.iter()
            .filter(|m| {
                hopper::fuzzy::words_match(&self.query, &[&m.mod_name, &m.file_name])
            })
            .cloned()
            .collect()
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = self.rows();
        let theme = cx.theme();
        rows[range.start.min(rows.len())..range.end.min(rows.len())]
            .iter()
            .map(|m| {
                h_flex()
                    .w_full()
                    .h_9()
                    .px_3()
                    .gap_4()
                    .rounded(theme.radius)
                    .hover(|s| s.bg(theme.list_hover))
                    .child(
                        div()
                            .w_64()
                            .flex_none()
                            .text_sm()
                            .font_medium()
                            .truncate()
                            .child(m.mod_name.clone()),
                    )
                    .child(
                        div()
                            .w_40()
                            .flex_none()
                            .text_sm()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(m.version.clone()),
                    )
                    .child(
                        div()
                            .w_16()
                            .flex_none()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(m.side.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(m.file_name.clone()),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// The server's own problems, for the chip beside the run state pill
    /// (and again for the chip's popover, each time it draws): the crash (not
    /// on Logs & crashes, which shows it in full) and a stuck start.
    fn run_notices(&self, root: &std::path::Path, cx: &mut Context<Self>) -> Vec<crate::notice_slot::Notice> {
        let mut notices: Vec<crate::notice_slot::Notice> = Vec::new();
        if self.tab != TAB_LOGS {
            let up = crate::rigsync::server_online(self.store.read(cx), Some(self.control.read(cx)), root);
            self.strip.update(cx, |st, cx| st.show(root.to_path_buf(), up, cx));
            notices.extend(self.strip.update(cx, |st, cx| st.notice(cx)));
        }
        // The control polls this server every second or two; the store's
        // copy is slower.
        let fresh = self.control.read(cx).stats_of(root).cloned();
        let pstats = fresh.or_else(|| self.store.read(cx).panel_stats(root).cloned());
        let view = cx.entity().downgrade();
        notices.extend(crate::stuck::server_stuck_bar(&self.store, root, pstats.as_ref(), &self.control, move |rel, _, cx| {
            view.update(cx, |this, cx| this.see_crash(rel, cx)).ok();
        }, cx));
        notices
    }

    /// The chip beside the run state pill: red "Crashed" or "Looks stuck ·
    /// N min"; its notice's buttons are on its strip in the dock.
    fn run_chip(&self, root: &std::path::Path, notices: &[crate::notice_slot::Notice], cx: &mut Context<Self>) -> Option<crate::sync_chip::Chip> {
        let crashed = notices.iter().any(|n| n.id == "srv-crash");
        let minutes = {
            let fresh = self.control.read(cx).stats_of(root).cloned();
            let stats = fresh.or_else(|| self.store.read(cx).panel_stats(root).cloned());
            stats.and_then(|s| s.stuck).and_then(|r| hopper::syncchip::stuck_minutes(&r.headline))
        };
        let problem = if crashed { hopper::syncchip::RunProblem::Crashed } else { hopper::syncchip::RunProblem::Stuck { minutes } };
        let key = format!("server:{}", root.display());
        crate::notice_slot::run_chip(&key, &key, problem, notices)
    }

    /// Every other notice the server has, for its "Needs you" chip (and again
    /// for the chip's popover, each time it draws): the Mods table's.
    fn page_notices(&self, root: &std::path::Path, cx: &mut Context<Self>) -> Vec<crate::notice_slot::Notice> {
        let mut notices: Vec<_> = self.control.update(cx, |c, cx| c.moved_notice(root, cx)).into_iter().collect();
        notices.extend(self.control.update(cx, |c, cx| c.world_notice(root, cx)));
        notices.extend(self.mods_table.update(cx, |a, cx| a.notices(root, cx)));
        notices
    }

    fn detail(&self, s: &ServerInfo, art: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The sync chip with the server's pack (every tab; the Sync tab's
        // own `show` takes over when it opens).
        let paired = self.store.read(cx).server_tools() && self.store.read(cx).paired(s).is_some();
        let made_up = self.store.read(cx).sync_chip_preview.clone();
        let chips: Vec<crate::sync_chip::Chip> = if let Some(name) = made_up {
            crate::sync_chip::preview(&name).into_iter().filter_map(|c| crate::sync_chip::settled(c, window, cx)).collect()
        } else if paired {
            if self.sync.read(cx).server() != Some(s.root.as_path()) {
                self.sync.update(cx, |p, cx| p.quiet(s.root.clone(), cx));
            }
            // The server's sync chip, then Restart to load while it runs.
            let sync = self.sync.update(cx, |p, cx| p.chip(true, cx)).and_then(|c| crate::sync_chip::settled(c, window, cx));
            let restart = self.sync.update(cx, |p, cx| p.restart_chip(cx));
            sync.into_iter().chain(restart).collect()
        } else {
            Vec::new()
        };
        // The page's notices are strips docked under the tab's content. Every
        // notice the server has that no other chip says is summed up after
        // the sync chip in "Needs you" (see `page_notices`); the run state's
        // problem comes first, the chip after its pill. A click on either
        // flashes its strip.
        let mut chips = chips;
        let mut dock = None;
        if self.store.read(cx).sync_chip_preview.is_none() {
            let dock_key = format!("server:{}", s.root.display());
            let run_notices = self.run_notices(&s.root, cx);
            let page_notices = self.page_notices(&s.root, cx);
            let at = chips.iter().take_while(|c| c.look.source.is_sync()).count();
            chips.splice(at..at, crate::notice_slot::chip(&dock_key, &page_notices));
            chips.splice(0..0, self.run_chip(&s.root, &run_notices, cx));
            dock = crate::notice_slot::dock(&dock_key, run_notices.into_iter().chain(page_notices).collect(), window, cx);
        }
        // The paired pack's page, for the Overview.
        let pack_id = self
            .store
            .read(cx)
            .paired(s)
            .and_then(|i| i.pack.as_ref())
            .map_or(0, |p| p.project_id);
        if self.tab == 0 && pack_id != 0 {
            self.store.update(cx, |st, _| st.want_pack_page(pack_id));
        }
        if pack_id != 0 {
            self.want_marker(s, cx);
        }
        let marker = self.pack_markers.borrow().get(&s.root).and_then(|(_, m)| m.clone()).flatten();
        // The control polls this server every second or two; the store's
        // copy is slower, so the header's pill follows the control's.
        let fresh = self.control.read(cx).stats_of(&s.root).cloned();
        let store = self.store.read(cx);
        let status = store.status(&s.root);
        let pstats = fresh.or_else(|| store.panel_stats(&s.root).cloned());
        let paired = store.paired(s).cloned();
        let remote = s.remote.is_some();
        let also = remote && (store.also_in_folder(s) || !matches!(s.manager, Manager::Unknown));
        let manager = match s.manager {
            _ if store.is_hosted(&s.root) => "Hopper, on this PC",
            _ if remote => "Hopper Server",
            Manager::Crafty => "Crafty",
            Manager::Mcss => "MCSS",
            Manager::Unknown => "Unknown",
        };
        let mut info = DescriptionList::horizontal()
            .columns(2)
            .label_width(rems(8.));
        // Live numbers (CPU, memory, players, world) are the cards' job;
        // this table is for what stays put.
        if store.is_hosted(&s.root) {
            let sched = hopper::hosting::Schedule::load(&s.root);
            if let Some(n) = hopper::hosting::schedule::describe_next_restart(
                &sched,
                hopper::hosting::schedule::LocalTime::now(),
            ) {
                info = info.item("Next restart", n, 1);
            }
            if let Some(why) = store.schedule_gave_up(&s.root) {
                info = info.item("Crash restarts", why, 1);
            }
        }
        let hosted_meta = hopper::hosting::HostedMeta::load(&s.root);
        let (loader_label, loader_mc) = match (&s.loader, &hosted_meta) {
            (Some(l), _) => {
                let (label, mc) = hopper::server::loader_facts(l);
                (Some(label), mc)
            }
            (None, Some(m)) => (Some(hopper::server::loader_facts(&m.loader).0), Some(m.minecraft.clone())),
            (None, None) => (None, None),
        };
        // The pinged version is the truth while it runs.
        let minecraft = pstats
            .as_ref()
            .map(|p| p.version.trim().to_string())
            .filter(|v| v.starts_with("1."))
            .or(loader_mc);
        let mut info = info
            .item("Managed by", manager, 1)
            .item("Loader", loader_label.clone().unwrap_or("Unknown".into()), 1)
            .item("Java", s.java.clone().unwrap_or("Unknown".into()), 1)
            .item(
                "Max memory",
                s.max_memory.clone().unwrap_or("Unknown".into()),
                1,
            )
            .item("Port", s.port().to_string(), 1);
        // Set in Hopper Server (Settings › Address).
        let addresses = match &pstats {
            Some(p) if remote => p.addresses.clone(),
            _ => hopper::hosting::router::RouteSettings::load(&s.root).addresses,
        };
        if !addresses.is_empty() {
            info = info.item("Address", addresses.join(", "), 1);
        }
        let mut pack_version = None;
        if let Some(inst) = &paired {
            let ok = s.loader.as_deref() == Some(inst.loader.replace('-', " ").as_str());
            info = info.item(
                "Pack loader",
                format!(
                    "{}{}",
                    crate::store::loader_label(&inst.loader),
                    if ok { " (matches)" } else { " (differs)" }
                ),
                1,
            );
            // The server's own version: the instance updates first and the
            // server can stay behind.
            let own = store.instance(&s.root).and_then(|i| i.pack.as_ref());
            if let Some(v) = hopper::server_pack_update::server_version(own, marker.as_ref(), inst.pack.as_ref()) {
                let theirs = inst.pack.as_ref().map(|p| p.version.trim()).filter(|p| !p.is_empty() && *p != v);
                let shown = match theirs {
                    Some(p) => format!("{v} (your pack: {p})"),
                    None => v.clone(),
                };
                info = info.item("Pack version", shown, 1);
                pack_version = Some(v);
            }
        }
        let relay_checks = self.control.read(cx).relay_checks(&s.root);
        // server.properties, in words (the MOTD is in the header).
        for (key, label) in [
            ("max-players", "Max players"),
            ("level-name", "World name"),
            ("difficulty", "Difficulty"),
            ("gamemode", "Game mode"),
            ("view-distance", "View distance"),
            ("online-mode", "Online mode"),
            ("white-list", "Whitelist"),
        ] {
            let Some(v) = s.properties.get(key).map(|v| v.trim()).filter(|v| !v.is_empty()) else { continue };
            let v = match key {
                "view-distance" => format!("{v} chunks"),
                // As the web panel's Overview: Off alone reads as if anyone could join.
                "online-mode" if relay_checks => format!("{} · checked by the relay", if v == "true" { "On" } else { "Off" }),
                "online-mode" | "white-list" => if v == "true" { "On" } else { "Off" }.to_string(),
                "level-name" | "max-players" => hopper::instance_ops::strip_formatting(v),
                // "hard" → "Hard", as the game's menus say it.
                _ => {
                    let v = hopper::instance_ops::strip_formatting(v);
                    let mut c = v.chars();
                    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
                }
            };
            info = info.item(label, v, 1);
        }
        let (root, server) = (s.root.clone(), s.clone());
        let jars: AnyElement = match self.mods.get(&s.root) {
            None | Some(None) => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(widgets::caption("Reading jars", cx))
                .into_any_element(),
            Some(Some(Err(e))) => div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(e.clone())
                .into_any_element(),
            Some(Some(Ok(_))) => {
                let n = self.rows().len();
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        uniform_list(
                            "server-jars",
                            n,
                            cx.processor(|this, r: Range<usize>, _, cx| this.render_rows(r, cx)),
                        )
                        .track_scroll(&self.scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.scroll)
                    .into_any_element()
            }
        };
        // The Mods table's "All" once it lists this server: its refresh reads
        // the folder again and this page's own scan doesn't, so the two
        // counts drifted apart.
        let n_jars = match self.store.read(cx).instance(&s.root).filter(|_| self.mods_shown.as_ref() == Some(&s.root)) {
            Some(i) => self.mods_table.read(cx).shown_total(i, hopper::cf::CLASS_MODS),
            None => self.rows().len(),
        };
        let theme = cx.theme().clone();
        // The header: like an instance's, with the server's picture.
        let light = status_color(status, pstats.as_ref(), cx);
        let mut pill_names: Vec<SharedString> = vec![short_state(status, pstats.as_ref()).into(), manager.into()];
        let mut pills: Vec<AnyElement> = vec![
            widgets::pill(short_state(status, pstats.as_ref()), light, true).into_any_element(),
            widgets::pill(manager, theme.muted_foreground, false).into_any_element(),
        ];
        if also {
            pill_names.push(if matches!(s.manager, Manager::Mcss) { "Also in MCSS" } else { "Also in Crafty" }.into());
            pills.push(
                widgets::pill(
                    if matches!(s.manager, Manager::Mcss) { "Also in MCSS" } else { "Also in Crafty" },
                    theme.muted_foreground,
                    false,
                )
                .into_any_element(),
            );
        }
        // A panel that says it is stopped won't answer a ping: no chip that
        // can only say so. A ping that failed is a problem, so it goes first:
        // the pills fold from the end into "+N" and the first one never
        // folds, so the problem stays visible at any width.
        if !pstats.as_ref().is_some_and(|p| !p.running && !p.starting) && self.store.read(cx).pingable(&server) {
            let failed = !self.store.read(cx).pinging(&server.root)
                && self.store.read(cx).status(&server.root).is_some_and(|st| st.ms().is_none());
            let at = if failed { 0 } else { pills.len() };
            pill_names.insert(at, if failed { "Didn't answer" } else { "Ping" }.into());
            pills.insert(at, ping_pill(&self.store, &server, cx));
        }
        let fact_texts: Vec<String> = [
            minecraft.as_ref().map(|v| format!("Minecraft {v}")),
            loader_label.as_ref().map(|l| l.to_string()),
            pack_version.as_ref().map(|v| format!("v{v}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        // Both open Settings on the version, as in the web panel.
        let version_fact = |id: &'static str, fact: Div, cx: &mut Context<Self>| {
            let fg = theme.foreground;
            fact.id(id)
                .clickable(cx)
                .hover(move |s| s.text_color(fg))
                .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Change Minecraft or loader version").build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.open_settings_page("version", window, cx)))
        };
        let facts = crate::hero::facts_row(cx)
            .when_some(minecraft, |r, v| {
                r.child(version_fact("server-minecraft", crate::hero::fact(IconName::Box, theme.success, format!("Minecraft {v}")), cx))
            })
            .when_some(loader_label, |r, l| r.child(version_fact("server-loader", crate::hero::fact(IconName::Blocks, theme.warning, l), cx)))
            .when_some(pack_version, |r, v| {
                let v = if v.starts_with(|c: char| c.is_ascii_digit()) { format!("v{v}") } else { v };
                // Opens the pack's versions and changelogs for this server,
                // as the instance header's version does.
                let (store, server, fg) = (self.store.clone(), s.clone(), theme.foreground);
                r.child(
                    crate::hero::fact(IconName::Tag, theme.info, v)
                        .id("server-pack-version")
                        .when(pack_id != 0, |d| {
                            d.clickable(cx)
                                .hover(move |s| s.text_color(fg))
                                .tooltip(|window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new("Pack versions and changelogs").build(window, cx)
                                })
                                .on_click(move |_, window, cx| {
                                    crate::versions::open_server(store.clone(), server.clone(), window, cx)
                                })
                        }),
                )
            })
            .when_some(addresses.first().cloned(), |r, a| r.child(crate::hero::soft_fact(IconName::Globe, a, cx)));
        let motd = s.properties.get("motd").and_then(|m| motd_line(m, cx)).map(|m| m.text_sm().into_any_element());
        // Figures: live ones while it runs, what it's set to while not.
        let live = pstats.as_ref().filter(|p| p.running && !p.starting);
        let mut stats: Vec<(String, String)> = Vec::new();
        match live {
            Some(p) => {
                stats.push((format!("{}/{}", p.online, p.max), "Players".into()));
                if let Some(t) = p.tps {
                    stats.push((t.text(), "TPS".into()));
                }
                if !p.mem.is_empty() {
                    stats.push((p.mem.clone(), "Memory".into()));
                }
            }
            None => {
                if let Some(m) = s.properties.get("max-players").filter(|m| !m.trim().is_empty()) {
                    stats.push((m.trim().to_string(), "Slots".into()));
                }
                if !remote && matches!(self.mods.get(&s.root), Some(Some(Ok(_)))) {
                    stats.push((n_jars.to_string(), "Mods".into()));
                }
                if let Some(m) = &s.max_memory {
                    stats.push((m.clone(), "Max memory".into()));
                }
            }
        }
        stats.truncate(crate::library::hero_room(self.detail_w));
        let blur = art.as_ref().and_then(|a| self.blurs.get(a).cloned().flatten());
        let lv = self.hero_actions.level();
        let mut key_parts: Vec<String> = Vec::new();
        let open = {
            // How this PC reaches the panel, as the panel sees it (the web
            // panel's status bar says the same).
            let via = pstats.as_ref().and_then(|p| p.via).filter(|_| remote);
            let tls = s.remote.as_ref().is_some_and(|r| r.base.starts_with("https:"));
            let word = if remote { "Open in browser" } else { "Folder" };
            key_parts.push(format!("{word}{via:?}"));
            let b = Button::new("open-server")
                .outline()
                .icon(if remote { IconName::ExternalLink } else { IconName::FolderOpen })
                // Narrow: without how it's reached, then the icon alone.
                .map(|b| match (lv, via) {
                    (0, Some(v)) => b.label(format!("{word} · {v}")),
                    (0 | 1, _) => b.label(word),
                    _ => b.when(via.is_none(), |b| b.tooltip(word)),
                })
                .on_click(move |_, _, _| crate::store::open_path(&root));
            let via = via.filter(|_| lv == 0 || lv >= 2);
            match via {
                Some(v) => b
                    .when(tls, |b| b.child(Icon::new(IconName::Lock).xsmall().text_color(theme.muted_foreground)))
                    .tooltip(format!(
                        "{} · {}",
                        match v {
                            "LAN" => "The panel is on your network",
                            "Tailscale" => "The panel is reached over Tailscale",
                            "Local" => "The panel is on this PC",
                            _ => "The panel is reached over the internet",
                        },
                        if tls { "encrypted" } else { "not encrypted (http)" }
                    )),
                None => b,
            }
        };
        let actions = h_flex()
            // At the last level the row takes the room it's given: the
            // status note gives way first (cut short, whole on hover).
            .map(|r| if lv > HEADER_FIT_MAX { r.flex_shrink(1.).min_w_0() } else { r.flex_none() })
            // Past the last level a button that has no room drops to a second
            // line rather than being cut off at the edge.
            .map(|r| if lv > HEADER_FIT_MAX { r.flex_wrap().justify_end() } else { r.flex_nowrap() })
            .gap_2()
            .child(self.control.update(cx, |c, cx| if lv >= 3 { c.controls_hero_compact(cx) } else { c.controls_hero(cx) }))
            // flex_none: only the status note may shrink; a squeezed button
            // would draw over its neighbour.
            .child(div().flex_none().child(open))
            .children(self.history_button(cx))
            .children(self.control.update(cx, |c, cx| c.more_button(cx)));
        // Past Overview the hero folds to one row: the tab's content gets the room.
        let render_hero = crate::hero::render; // one header on every tab, so it does not jump
        let header = render_hero(
            crate::hero::Hero {
                change_art: crate::icon_pick::server_can_change(self.store.read(cx), &s.root).then(|| {
                    let (store, root) = (self.store.clone(), s.root.clone());
                    Box::new(move |window: &mut Window, cx: &mut App| crate::icon_pick::open_server_of(store.clone(), root.clone(), window, cx))
                        as Box<dyn Fn(&mut Window, &mut App)>
                }),
                title_el: None,
                art,
                blur,
                no_art: letter_tile(&s.name, rems(2.25)).into_any_element(),
                pills,
                chips,
                title: s.name.clone().into(),
                facts,
                summary: motd,
                stats,
                actions,
                inline_actions: false,
                title_extra: None,
                fit: Some(crate::hero::HeroFit {
                    pills: self.hero_pills.clone(),
                    pill_names,
                    actions: self.hero_actions.clone(),
                    stats: self.hero_stats.clone(),
                    actions_max: HEADER_FIT_MAX,
                    actions_key: widgets::fit_key(key_parts.iter().map(|s| s.as_str())),
                    facts: fact_texts,
                    view: cx.entity_id(),
                }),
            },
            cx,
        );
        // At least SERVER_BODY_MIN tall: under it the page scrolls instead of
        // squeezing the tab's list to nothing (zoom 200 in a small window).
        let body = v_flex()
            .flex_1()
            .min_h(rems(SERVER_BODY_MIN))
            .px_6()
            .pt_2()
            .pb_5()
            .map(|c| if self.tab == TAB_OVERVIEW { c.gap_5() } else { c.gap_3() })
            .child({
                let codes = tabs_for(remote, self.store.read(cx).site_of(&s.root).is_some(), self.store.read(cx).is_hosted(&s.root));
                let danger = cx.theme().danger;
                let logs_dot = self.strip.read(cx).unseen_key().is_some_and(|k| !self.store.read(cx).notice_hidden(&k));
                let online = pstats.as_ref().filter(|p| p.running).map(|p| p.online);
                // Narrow: the other tabs shrink to icons, then the last tabs
                // fold into "More (N)", then the open tab is an icon too, as
                // on the instance page (`widgets::TabLevel`). The open tab,
                // and Logs & crashes while it has a crash to show, never fold.
                let max = widgets::TabLevel::max(codes.len());
                let lv = widgets::TabLevel::at(self.tabs_fit.level(), codes.len());
                let lt = lv.folds;
                let dialog = window.has_active_dialog(cx);
                let labels: Vec<String> = codes
                    .iter()
                    .map(|&code| match code {
                        TAB_MODS if !remote => format!("Mods {n_jars}"),
                        TAB_PLAYERS => online.map_or("Players".to_string(), |n| format!("Players {n}")),
                        _ => tab_name(code).to_string(),
                    })
                    .collect();
                let pinned = |c: usize| c == self.tab || (c == TAB_LOGS && logs_dot);
                let mut folded: Vec<usize> = Vec::new();
                for &c in codes.iter().rev() {
                    if folded.len() == lt {
                        break;
                    }
                    if !pinned(c) {
                        folded.push(c);
                    }
                }
                folded.reverse();
                let shown: Vec<(usize, String)> =
                    codes.iter().zip(labels.iter()).filter(|(c, _)| !folded.contains(c)).map(|(c, l)| (*c, l.clone())).collect();
                let shown_codes: Vec<usize> = shown.iter().map(|(c, _)| *c).collect();
                let key = widgets::fit_key(
                    labels.iter().map(|s| s.as_str()).chain([tab_name(self.tab), if logs_dot { "dot" } else { "" }]),
                );
                let bar = TabBar::new("server-tabs")
                    .underline()
                    .selected_index(shown_codes.iter().position(|c| *c == self.tab).unwrap_or(0))
                    .children(shown.iter().map(|(code, label)| {
                        let dot = *code == TAB_LOGS && logs_dot && self.tab != TAB_LOGS;
                        // Labels go first: only the open tab keeps its words.
                        let open = *code == self.tab;
                        if lv.icons && !(open && !lv.tiny) {
                            let icon = widgets::tab_icon_only(
                                ElementId::Name(format!("server-tab-icon:{code}").into()),
                                tab_icon(*code),
                                label.clone().into(),
                                dialog,
                            );
                            return Tab::new().aria_label(label.clone()).child(icon).when(dot, |t| t.suffix(widgets::tab_dot(danger)));
                        }
                        Tab::new()
                            .prefix(Icon::new(tab_icon(*code)).small())
                            .label(label.clone())
                            .when(dot, |t| t.suffix(widgets::tab_dot(danger)))
                    }))
                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(code) = shown_codes.get(*ix) {
                            this.set_tab(*code, cx)
                        }
                    }));
                let more = (!folded.is_empty()).then(|| {
                    let view = cx.entity();
                    let list: Vec<(usize, String)> =
                        folded.iter().map(|c| (*c, labels[codes.iter().position(|x| x == c).unwrap_or(0)].clone())).collect();
                    let items = list.iter().map(|(c, l)| (l.clone().into(), tab_icon(*c))).collect();
                    widgets::tabs_more_button("server-tabs-more", items, lv.tiny, dialog, move |i, _, cx| {
                        let code = list[i].0;
                        view.update(cx, |this, cx| this.set_tab(code, cx));
                    })
                });
                self.tabs_fit.wrap(
                    "server-tabs-fit",
                    h_flex()
                        .gap_2()
                        .child(div().id("server-tabs-scroll").flex_1().min_w_0().overflow_x_scroll().child(bar))
                        .children(more.map(|m| div().flex_none().child(m))),
                    max,
                    key,
                    cx.entity_id(),
                )
            })

            .when(self.tab == TAB_BACKUPS, |c| {
                let running = pstats.as_ref().is_some_and(|p| p.running || p.starting) || self.store.read(cx).status(&s.root).is_some_and(|st| st.ms().is_some());
                self.p_backups.update(cx, |v, cx| v.set_running(running, cx));
                c
            })
            .when(self.tab == TAB_SCHEDULE, |c| {
                let sleep = pstats.as_ref().map_or(0, |p| p.sleep_minutes);
                self.p_schedule.update(cx, |v, cx| v.set_sleep(sleep, cx));
                c
            })
            .when(self.tab == TAB_SETTINGS, |c| {
                let ping = || self.store.read(cx).status(&s.root).map(|st| st.ms().is_some());
                let running = pstats.as_ref().map(|p| p.running || p.starting).or_else(ping);
                let icon = self.icons.get(&s.root).and_then(|(_, p)| p.clone());
                let start = self.control.read(cx).start_offer(cx);
                self.p_settings.update(cx, |v, cx| {
                    v.set_running(running, cx);
                    v.set_start(start, cx);
                    v.set_icon(icon, cx);
                });
                c
            })
            .when(remote && matches!(self.tab, TAB_FILES | TAB_MODS | TAB_PLAYERS | TAB_SCHEDULE | TAB_SETTINGS), |c| {
                let body: AnyElement = match &self.target {
                    Some(Err(e)) => widgets::empty_state(IconName::TriangleAlert, "Can't reach this panel", Some(e.clone().into()), cx)
                        .into_any_element(),
                    _ => match self.tab {
                        TAB_FILES => crate::library::cached(self.p_files.clone()),
                        TAB_MODS => self.mods_area(s, cx),
                        TAB_PLAYERS => crate::library::cached(self.p_players.clone()),
                        TAB_SCHEDULE => crate::library::cached(self.p_schedule.clone()),
                        _ => crate::library::cached(self.p_settings.clone()),
                    },
                };
                c.child(div().flex_1().min_h_0().when(self.tab == TAB_MODS, |d| d.mx(rems(-MODS_INSET))).child(body))
            })
            .when(self.tab == TAB_OVERVIEW, |c| {
                let players = self.control.update(cx, |ctl, cx| ctl.players_view(cx));
                let rcon = self.control.update(cx, |ctl, cx| ctl.rcon_notice(cx));
                let relay = self.control.update(cx, |ctl, cx| ctl.relay_card(cx));
                // Stopped, the cards would be all dashes: the header's
                // figures say what there is.
                let cards = pstats
                    .as_ref()
                    .is_some_and(|p| p.running || p.starting || p.crashed)
                    .then(|| self.control.update(cx, |ctl, cx| ctl.stat_cards(cx)))
                    .flatten();
                if pack_id != 0 {
                    self.pack_desc.update(cx, |d, _| d.show_pack(pack_id));
                }
                let pack = (pack_id != 0).then(|| {
                    let store = self.store.read(cx);
                    let page = store.pack_page(pack_id);
                    let icon = match page {
                        Some(crate::store::PackPage::Ready(m, ..)) => m.icon().and_then(|u| store.image(u)),
                        _ => None,
                    };
                    let ready = matches!(page, Some(crate::store::PackPage::Ready(..)));
                    let open = self.pack_open;
                    let theme = cx.theme().clone();
                    v_flex()
                        .gap_3()
                        .child(div().text_base().font_weight(FontWeight::BOLD).child("Modpack"))
                        // A long readme is clipped until asked for.
                        .child(
                            div()
                                .when(ready && !open, |d| d.max_h(rems(24.)).overflow_hidden())
                                .child(widgets::pack_page(page, icon, &self.pack_desc, true, cx)),
                        )
                        .when(ready, |c| {
                            c.child(
                                h_flex().justify_center().child(
                                    Button::new("pack-more")
                                        .ghost()
                                        .small()
                                        .text_color(theme.muted_foreground)
                                        .icon(if open { IconName::ChevronUp } else { IconName::ChevronDown })
                                        .label(if open { "Show less" } else { "Show more" })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pack_open = !this.pack_open;
                                            cx.notify();
                                        })),
                                ),
                            )
                        })
                });
                c.child(
                    v_flex()
                        .id("server-overview")
                        .flex_1()
                        .min_h_0()
                        .gap_5()
                        .children(rcon)
                        .children(cards)
                        .children(relay)
                        .child(div().text_sm().child(info))
                        .children(players)
                        .children(pack)
                        .overflow_y_scrollbar(),
                )
            })
            .when(self.tab == TAB_CONSOLE, |c| {
                c.child(self.control.update(cx, |ctl, cx| ctl.console_view(window, cx)))
            })
            .when(self.tab == TAB_CONFIGS, |c| {
                // Read from the folder here, or through the panel of the
                // Hopper Server the server runs on.
                let source = match (&s.remote, &self.target) {
                    (None, _) => Some(crate::config_view::Source::Local),
                    (Some(_), Some(Ok(t))) => Some(crate::config_view::Source::Panel(t.clone())),
                    _ => None,
                };
                let running = pstats.as_ref().is_some_and(|p| p.running || p.starting) || self.store.read(cx).status(&s.root).is_some_and(|st| st.ms().is_some());
                let body: AnyElement = match source {
                    Some(source) => {
                        let root = s.root.clone();
                        self.configs.update(cx, |v, cx| v.show_server(root, crate::config_view::ServerSide { source, running }, cx));
                        crate::library::cached(self.configs.clone())
                    }
                    None => match &self.target {
                        Some(Err(e)) => widgets::empty_state(IconName::TriangleAlert, "Can't reach this panel", Some(e.clone().into()), cx).into_any_element(),
                        _ => widgets::skeleton_rows(6, rems(2.5), cx).into_any_element(),
                    },
                };
                // The editor runs to the page's edges, as on an instance.
                c.child(div().flex_1().min_h_0().mx(rems(-1.5)).mb(rems(-1.25)).child(body))
            })
            .when(self.tab == TAB_WORLDS, |c| {
                let body: AnyElement = match (&self.target, self.world_target()) {
                    (Some(Err(e)), _) => widgets::empty_state(IconName::TriangleAlert, "Can't reach this panel", Some(e.clone().into()), cx).into_any_element(),
                    (_, Some(_)) => crate::library::cached(self.worlds.clone()),
                    _ => widgets::skeleton_rows(4, rems(5.), cx).into_any_element(),
                };
                // The world cards run to the page's edges, as on an instance.
                c.child(div().flex_1().min_h_0().mx(rems(-1.5)).child(body))
            })
            .when(self.tab == TAB_DATAPACKS, |c| {
                let body = crate::library::cached(self.dp_table.clone());
                c.child(div().flex_1().min_h_0().child(body))
            })
            .when(self.tab == TAB_LOGS, |c| {
                let root = s.root.clone();
                self.logs.update(cx, |v, cx| v.show(root, cx));
                c.child(div().flex_1().min_h_0().child(crate::library::cached(self.logs.clone())))
            })
            .when(!remote && matches!(self.tab, TAB_FILES | TAB_PLAYERS | TAB_SCHEDULE | TAB_SETTINGS), |c| {
                let body: AnyElement = match self.tab {
                    TAB_FILES => crate::library::cached(self.p_files.clone()),
                    TAB_PLAYERS => crate::library::cached(self.p_players.clone()),
                    TAB_SETTINGS => crate::library::cached(self.p_settings.clone()),
                    _ => crate::library::cached(self.p_schedule.clone()),
                };
                c.child(div().flex_1().min_h_0().child(body))
            })
            .when(self.tab == TAB_BACKUPS, |c| {
                // Hopper's own backups (made here, scheduled, or from a world
                // card), and beside them what a backup mod in the server keeps.
                let tabs = TabBar::new("server-backups-sub")
                    .underline()
                    .small()
                    .selected_index(if self.backups_mod { 1 } else { 0 })
                    .child(Tab::new().label("Hopper's backups"))
                    .child(Tab::new().label("Backup mod"))
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.backups_mod = *ix == 1;
                        // Read again: the mod writes them on its own.
                        if this.backups_mod {
                            this.control.update(cx, |c, cx| c.load_mod_backups(cx));
                        }
                        cx.notify();
                    }));
                let body: AnyElement = if self.backups_mod {
                    div()
                        .id("server-backups")
                        .size_full()
                        .child(self.control.update(cx, |ctl, cx| ctl.backups_view(cx)))
                        .overflow_y_scrollbar()
                        .into_any_element()
                } else {
                    match &self.target {
                        Some(Err(e)) if remote => widgets::empty_state(IconName::TriangleAlert, "Can't reach this panel", Some(e.clone().into()), cx).into_any_element(),
                        _ => crate::library::cached(self.p_backups.clone()),
                    }
                };
                c.child(v_flex().flex_1().min_h_0().gap_2().child(tabs).child(div().flex_1().min_h_0().child(body)))
            })
            .when(self.tab == TAB_MODS && !remote && self.mods_table_for(s, cx), |c| {
                let area = self.mods_area(s, cx);
                c.child(div().flex_1().min_h_0().mx(rems(-MODS_INSET)).child(area))
            })
            .when(self.tab == TAB_MODS && !remote && !self.mods_table_for(s, cx), |c| c.child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                div()
                                    .w_56()
                                    .child(widgets::search_input(&self.filter).small().cleanable(true)),
                            )
                            .child(
                                Button::new("rescan-jars")
                                    .ghost()
                                    .small()
                                    .icon(IconName::RefreshCw)
                                    .tooltip("Read the jars again")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(p) = this.picked.clone() {
                                            this.scan(p, true, cx);
                                        }
                                    })),
                            ),
                    )
                    .child(jars),
            ))
            // Cached like the other tabs: the page draws each frame a task
            // runs (the Tasks button turns), the comparison only when it changes.
            // Not in `tab_view`: the page observes this panel, so telling it
            // of the page's changes would go round for ever.
            .when(self.tab == TAB_SYNC, |c| {
                c.child(div().flex_1().min_h_0().child(crate::library::cached(self.sync.clone())))
            });
        // The notices under the content, never over it.
        div()
            .id("server-detail-scroll")
            .size_full()
            .child(v_flex().w_full().min_h_full().child(header).child(body).children(dock))
            .overflow_y_scrollbar()
            .into_any_element()
    }
}

impl ServersView {
    /// Server tools are off: what they do and three ways in. Each way turns
    /// them on and carries on with the job; "Not now" leaves them off.
    fn intro(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let way = |id: &'static str, icon: IconName, title: &'static str, text: &'static str, button: Button| {
            v_flex()
                .id(id)
                .flex_1()
                .min_w_0()
                .gap_1()
                .p_4()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.4))
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(icon).small().text_color(theme.muted_foreground))
                        .child(div().text_sm().font_semibold().child(title)),
                )
                .child(div().flex_1().text_xs().text_color(theme.muted_foreground).pb_2().child(text))
                .child(h_flex().child(button))
        };
        let host = Button::new("intro-host")
            .small()
            .primary()
            .label("Pick a pack…")
            .on_click(cx.listener(|this, _, window, cx| {
                this.store.update(cx, |s, cx| s.set_server_tools(true, cx));
                crate::host_dialog::open(this.store.clone(), None, window, cx)
            }));
        let panel = Button::new("intro-panel")
            .small()
            .outline()
            .label("Connect…")
            .on_click(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| s.set_server_tools(true, cx));
                cx.emit(ServersEvent::OpenSettings("panel-kind"))
            }));
        let folder = Button::new("intro-folder")
            .small()
            .outline()
            .label("Choose folder…")
            .on_click(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| s.set_server_tools(true, cx));
                cx.emit(ServersEvent::OpenSettings("servers-root"))
            }));
        v_flex()
            .id("servers-intro")
            .size_full()
            .items_center()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(44.))
                    .px_6()
                    .pt(rems(5.))
                    .pb_6()
                    .gap_5()
                    .items_center()
                    .child(
                        div()
                            .size_12()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.muted)
                            .child(Icon::new(IconName::Server).text_color(theme.muted_foreground)),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .items_center()
                            .child(div().text_lg().font_semibold().child("Run a server for your packs"))
                            .child(
                                div()
                                    .text_sm()
                                    .text_center()
                                    .text_color(theme.muted_foreground)
                                    .child("Host one on this PC, connect a server panel you already use, or keep a server's mods in step with its pack."),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_3()
                            .items_stretch()
                            .child(way(
                                "intro-way-host",
                                IconName::Monitor,
                                "Host on this PC",
                                "From a pack's server files, Java picked for you.",
                                host,
                            ))
                            .child(way(
                                "intro-way-panel",
                                IconName::SquareTerminal,
                                "Connect a panel",
                                "Crafty, Pterodactyl / Pelican, MCSS or Hopper Server.",
                                panel,
                            ))
                            .child(way(
                                "intro-way-folder",
                                IconName::FolderOpen,
                                "Add a server folder",
                                "A server you run yourself, to sync with its pack.",
                                folder,
                            )),
                    )
                    .child(
                        Button::new("intro-not-now")
                            .ghost()
                            .small()
                            .label("Not now")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ServersEvent::Leave))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ServersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _t = crate::frame_log::span("servers.render");
        if !self.store.read(cx).server_tools() {
            return self.intro(cx);
        }
        let view = cx.entity();
        let view2 = view.clone();
        // The page keeps PAGE_MIN beside a docked mod page, as on Library:
        // the mod page gives way first, down to its minimum, then the
        // server list folds to its rail while the mod page is open.
        let win = window.viewport_size().width / window.rem_size();
        let docked = self.mods_peek(cx);
        self.list_panel.fold_for(false);
        let open = self.list_panel.layout(self.store.read(cx).settings(), window);
        // Too narrow for the page to stay readable beside even the smallest
        // dock (a small window at high zoom): the mod page floats over the
        // page's right edge, and the list stays as it is.
        let list_rail = self.list_panel.spec.rail.map_or(open.width, |(_, r)| r);
        let overlay = docked.is_some() && widgets::dock_overlay(win, list_rail, widgets::PAGE_READABLE);
        let tight = if overlay { win - open.width < widgets::PAGE_READABLE } else { win - open.width - widgets::DOCK.min < widgets::PAGE_MIN };
        // A page with less than SERVER_PAGE_MIN beside the list (a small window
        // at high zoom) can't show its tab: the list folds to its rail then too,
        // as Library's does.
        let cramped = win - open.width < SERVER_PAGE_MIN;
        self.list_panel.fold_for(!open.collapsed && ((docked.is_some() && tight) || cramped));
        let layout = self.list_panel.layout(self.store.read(cx).settings(), window);
        let collapsed = layout.collapsed;
        if let Some(p) = &docked
            && p.read(cx).cap_dock(Some(if overlay { widgets::dock_float_cap(win) } else { widgets::dock_cap(win, layout.width, widgets::PAGE_MIN) }))
        {
            p.update(cx, |_, cx| cx.notify());
        }
        // The Sync tab fits its rows to the room beside the list and a
        // docked mod page.
        let peek_w = docked.map_or(0.0, |p| p.read(cx).panel_width(window, cx));
        let room = window.viewport_size().width / window.rem_size() - layout.width - if overlay { 0.0 } else { peek_w };
        // Its view is cached: a new room draws it again.
        self.sync.update(cx, |p, cx| {
            if p.room != Some(room) {
                p.room = Some(room);
                cx.notify();
            }
        });
        self.detail_w = room;
        // The header, tabs and toolbars fit themselves to this in the same
        // frame, so they keep up with a dragged edge.
        widgets::set_page_room(f32::from(window.rem_size()) * room);
        let arts = self.arts(cx);
        if let Some(a) = self.picked.as_ref().and_then(|p| arts.get(p)).cloned() {
            self.want_blur(&a, cx);
        }
        let list = server_list(
            "servers-list",
            &self.store,
            self.picked.as_ref(),
            &arts,
            collapsed,
            window.rem_size(),
            Rc::new(move |root, _, cx| view.update(cx, |v, cx| v.pick(root, cx))),
            {
                let store = self.store.clone();
                Some(Rc::new(move |window: &mut Window, cx: &mut App| {
                    crate::host_dialog::open(store.clone(), None, window, cx)
                }))
            },
            Rc::new(move |place, _, cx| view2.update(cx, |_, cx| cx.emit(ServersEvent::BrowsePacks(place)))),
            cx,
        )
        .overflow_y_scrollbar();
        let theme = cx.theme();
        let (bg, border) = (theme.sidebar, theme.sidebar_border);
        let list = widgets::side_panel("servers-list-resize", &self.list_panel, |p| &mut p.list_panel, &self.store, list, window, cx)
            .bg(bg)
            .border_r_1()
            .border_color(border);
        let server = self
            .picked
            .as_ref()
            .and_then(|p| self.store.read(cx).server(p))
            .cloned();
        self.show_panel_tab(window, cx);
        self.show_mods_table(cx);
        let detail: AnyElement = match server {
            Some(s) => widgets::enter(
                ElementId::Name(format!("server-detail:{}", s.root.display()).into()),
                div().size_full().child(self.detail(&s, arts.get(&s.root).cloned(), window, cx)),
            ),
            None if self.store.read(cx).servers().is_empty() => {
                let store = self.store.clone();
                let view3 = cx.entity();
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(no_servers(
                        Some(Rc::new(move |window: &mut Window, cx: &mut App| {
                            crate::host_dialog::open(store.clone(), None, window, cx)
                        })),
                        Rc::new(move |place, _, cx| view3.update(cx, |_, cx| cx.emit(ServersEvent::BrowsePacks(place)))),
                        cx,
                    ))
                    .into_any_element()
            }
            None => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(widgets::caption("Pick a server.", cx))
                .into_any_element(),
        };
        // A mod's page from the Mods table, docked beside the page.
        let peek = self.mods_peek(cx);
        let peek_w = peek.as_ref().map_or(0.0, |p| p.read(cx).panel_width(window, cx));
        self.mods_table.update(cx, |a, _| {
            a.room = Some(room);
            a.list_open = !collapsed;
        });
        let peek = peek.map(|p| {
            let d = div().w(rems(peek_w)).flex_none().h_full().child(p);
            if overlay { widgets::float_dock(d, peek_w, cx).into_any_element() } else { d.into_any_element() }
        });
        h_flex()
            .relative()
            .size_full()
            .items_stretch()
            // The docked peek's edge saves itself; re-lay out as it moves.
            .on_drag_move(cx.listener(|_, _: &DragMoveEvent<widgets::PanelDrag>, _, cx| cx.notify()))
            .child(list)
            .child(div().flex_1().min_w_0().h_full().child(detail))
            .children(peek)
            .into_any_element()
    }
}
