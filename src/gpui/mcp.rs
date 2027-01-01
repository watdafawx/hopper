//! The GPUI side of Hopper's MCP server (`--mcp`): answers tool calls on
//! the UI thread. Input goes through GPUI's own event dispatch, so an agent
//! can click, hover and type in this window without desktop control.

use crate::app::{AppView, Page};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use hopper::mcp::{self, Command, Reply, Request, text};
use serde_json::{Value, json};
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// The server running now (its port), and the last start's outcome for
/// Settings: the port it listens on, or why it couldn't.
static RUNNING: std::sync::Mutex<Option<(u16, mcp::Server)>> = std::sync::Mutex::new(None);
static RX: std::sync::Mutex<Option<Receiver<Request>>> = std::sync::Mutex::new(None);
static STATUS: std::sync::Mutex<Option<Result<u16, String>>> = std::sync::Mutex::new(None);

/// `Some(Ok(port))` while the server runs, `Some(Err(why))` when it
/// couldn't start, `None` while it's off.
pub fn status() -> Option<Result<u16, String>> {
    STATUS.lock().ok()?.clone()
}

/// Started from the command line (`--mcp`, or `HOPPER_MCP`): the server
/// runs whatever the Settings switch says.
pub fn forced_on() -> bool {
    std::env::args().any(|a| a == "--mcp") || std::env::var_os("HOPPER_MCP").is_some()
}

/// The port Settings asks for (`HOPPER_MCP_PORT` wins, for a second copy).
pub fn port_of(s: &hopper::settings::Settings) -> u16 {
    std::env::var("HOPPER_MCP_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .or_else(|| s.mcp_port.trim().parse().ok())
        .unwrap_or(mcp::DEFAULT_PORT)
}

/// Starts, moves or stops the server to match (on, port), and sets which
/// tools it offers.
fn apply(on: bool, port: u16, changes: bool, window: bool) {
    mcp::set_access(changes, window);
    let Ok(mut running) = RUNNING.lock() else { return };
    if running.as_ref().is_some_and(|(p, _)| *p == port) && on {
        return;
    }
    if let Some((_, server)) = running.take() {
        server.stop();
    }
    if let Ok(mut rx) = RX.lock() {
        *rx = None;
    }
    let status = if on {
        match mcp::start(port, || {}) {
            Ok((rx, server)) => {
                *running = Some((port, server));
                if let Ok(mut slot) = RX.lock() {
                    *slot = Some(rx);
                }
                Some(Ok(port))
            }
            Err(e) => {
                log::error!("MCP: {e:#}");
                Some(Err(format!("{e:#}")))
            }
        }
    } else {
        None
    };
    if let Ok(mut s) = STATUS.lock() {
        *s = status;
    }
}

/// What Settings (or `--mcp`, or `HOPPER_MCP=1`, which also allows window
/// control) asks of the server: (on, port, changes, window control).
pub type Wanted = (bool, u16, bool, bool);

/// Follows the MCP settings: the server and its 30 ms request loop run
/// only while MCP is on. With it off nothing ticks; a settings change
/// (any store update) turns it on at once.
pub fn start(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let store = view.store.clone();
    cx.observe_in(&store, window, |this, _, window, cx| sync(this, window, cx)).detach();
    sync(view, window, cx);
}

fn sync(this: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let dev = forced_on();
    let s = this.store.read(cx).settings();
    let want: Wanted = (s.mcp_enabled || dev, port_of(s), s.mcp_changes, s.mcp_window || dev);
    if this.mcp_applied == Some(want) {
        return;
    }
    let first = this.mcp_applied.is_none();
    this.mcp_applied = Some(want);
    apply(want.0, want.1, want.2, want.3);
    if !want.0 {
        this._mcp = None;
    } else if this._mcp.is_none() {
        this._mcp = Some(serve(window, cx));
    }
    if !first {
        // Settings shows whether it started.
        this.store.update(cx, |_, cx| cx.notify());
    }
}

/// Answers the server's requests on the UI thread, every 30 ms.
fn serve(window: &mut Window, cx: &mut Context<AppView>) -> Task<()> {
    cx.spawn_in(window, async move |this, cx| {
        loop {
            let slept = std::time::Instant::now();
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
            // How late the timer fired is how long the UI thread was busy
            // (drawing, loading) since the last tick: see `probe`.
            crate::wakes::hit(&crate::wakes::MCP);
            probe::tick(slept.elapsed().saturating_sub(Duration::from_millis(30)));
            let requests: Vec<Request> = RX
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|rx| rx.try_iter().collect()))
                .unwrap_or_default();
            for (cmd, reply) in requests {
                // Input goes through the window, outside any view's update,
                // since handlers update the views themselves.
                let r = match cmd {
                    Command::Data(name, args) => {
                        let ok = this.update(cx, |this, cx| crate::mcp_data::answer(this, &name, args, reply, cx));
                        if ok.is_err() {
                            return;
                        }
                        continue;
                    }
                    Command::State | Command::Navigate(_) => {
                        this.update_in(cx, |this, window, cx| answer(this, cmd, window, cx))
                    }
                    Command::Screenshot => match screenshot(cx) {
                        Some(r) => Ok(r),
                        None => return,
                    },
                    cmd => {
                        // Timed like navigates: a slow click handler shows in the frame log.
                        let what = match &cmd {
                            Command::Click { .. } => "click",
                            Command::Key(_) => "key",
                            Command::Type(_) => "type",
                            Command::Scroll { .. } => "scroll",
                            Command::Drag { .. } => "drag",
                            _ => "",
                        };
                        let t = std::time::Instant::now();
                        let r = cx.update(|window, cx| input(cmd, window, cx));
                        if !what.is_empty() {
                            crate::frame_log::note(what, t.elapsed().as_secs_f64() * 1000.);
                        }
                        r
                    }
                };
                let Ok(r) = r else { return };
                let _ = reply.send(r);
            }
        }
    })
}

fn answer(app: &mut AppView, cmd: Command, window: &mut Window, cx: &mut Context<AppView>) -> Reply {
    match cmd {
        Command::State => Ok(vec![text(
            serde_json::to_string_pretty(&state(app, window, cx)).unwrap_or_default(),
        )]),
        Command::Navigate(v) => {
            probe::begin(&v);
            let t = std::time::Instant::now();
            navigate(app, &v, window, cx);
            crate::frame_log::note("nav", t.elapsed().as_secs_f64() * 1000.);
            probe::handled();
            Ok(vec![text("ok")])
        }
        _ => Err("not a view command".into()),
    }
}

fn input(cmd: Command, window: &mut Window, cx: &mut App) -> Reply {
    // A click sent to an inactive window is often swallowed by the first
    // activation. Bring the test window forward before anything that inputs,
    // so `--mcp` works while another app (even a game) is in front. Not
    // with `--no-focus`: someone is using the PC, and input reaches Hopper
    // directly anyway.
    if !crate::no_focus() && !matches!(&cmd, Command::Screenshot | Command::State | Command::Navigate(_) | Command::Data(..)) {
        window.activate_window();
    }
    let scale = window.scale_factor();
    let at = |x: f32, y: f32| point(px(x / scale), px(y / scale));
    let done = || Ok(vec![text("done")]);
    match cmd {
        Command::Screenshot | Command::State | Command::Navigate(_) | Command::Data(..) => {
            Err("not an input command".into())
        }
        Command::Hover { x, y } => {
            move_to(at(x, y), window, cx);
            done()
        }
        Command::Click { x, y, double, button } => {
            let button = match button.as_str() {
                "right" => MouseButton::Right,
                "middle" => MouseButton::Middle,
                "back" => MouseButton::Navigate(NavigationDirection::Back),
                "forward" => MouseButton::Navigate(NavigationDirection::Forward),
                _ => MouseButton::Left,
            };
            let position = at(x, y);
            move_to(position, window, cx);
            for click_count in 1..=if double { 2 } else { 1 } {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position,
                        click_count,
                        // Held through `modifiers`, as for a Shift+click.
                        modifiers: window.modifiers(),
                        ..Default::default()
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button,
                        position,
                        click_count,
                        // Held through `modifiers`, as for a Shift+click.
                        modifiers: window.modifiers(),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            done()
        }
        Command::Drag { from, to, hold, resume } => {
            let start = at(from.0, from.1);
            if !resume {
                move_to(start, window, cx);
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: start,
                        click_count: 1,
                        // Held through `modifiers`, as for a Ctrl+drop.
                        modifiers: window.modifiers(),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            const STEPS: usize = 8;
            let mut position = start;
            for i in 1..=STEPS {
                let t = i as f32 / STEPS as f32;
                position = at(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: window.modifiers(),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            if !hold {
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        click_count: 1,
                        modifiers: window.modifiers(),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            done()
        }
        Command::Scroll { x, y, dy, notches } => {
            let position = at(x, y);
            move_to(position, window, cx);
            window.dispatch_event(
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position,
                    // A notch moves three lines, Windows' default.
                    delta: if notches {
                        ScrollDelta::Lines(point(0., -dy * 3.))
                    } else {
                        ScrollDelta::Pixels(point(px(0.), px(-dy / scale)))
                    },
                    // Shift / Ctrl held with `modifiers` count, as for a real wheel.
                    modifiers: window.modifiers(),
                    ..Default::default()
                }),
                cx,
            );
            done()
        }
        Command::Type(s) => {
            for c in s.chars() {
                let key = if c == ' ' { "space".to_string() } else { c.to_string() };
                let mut k = Keystroke::parse(&key).map_err(|e| e.to_string())?;
                k.key_char = Some(c.to_string());
                window.dispatch_keystroke(k, cx);
            }
            done()
        }
        Command::Key(name) => {
            // "ctrl+down": modifiers, then the key.
            let mut parts: Vec<&str> = name.split('+').collect();
            let last = parts.pop().unwrap_or_default();
            let key = key_name(last).ok_or(format!("unknown key {name}"))?;
            let mods: Vec<String> = parts.iter().map(|m| m.trim().to_lowercase()).collect();
            let combo = mods.into_iter().chain([key.to_string()]).collect::<Vec<_>>().join("-");
            let k = Keystroke::parse(&combo).map_err(|e| e.to_string())?;
            window.dispatch_keystroke(k, cx);
            done()
        }
        Command::Modifiers { shift, ctrl, alt } => {
            window.dispatch_event(
                PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                    modifiers: Modifiers { shift, control: ctrl, alt, ..Default::default() },
                    ..Default::default()
                }),
                cx,
            );
            done()
        }
    }
}

fn move_to(position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            modifiers: window.modifiers(),
            ..Default::default()
        }),
        cx,
    );
}

/// MCP key names in GPUI's keystroke syntax.
fn key_name(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => "enter",
        "escape" | "esc" => "escape",
        "tab" => "tab",
        "backspace" => "backspace",
        "delete" => "delete",
        "arrowup" | "up" => "up",
        "arrowdown" | "down" => "down",
        "arrowleft" | "left" => "left",
        "arrowright" | "right" => "right",
        "pageup" => "pageup",
        "pagedown" => "pagedown",
        "home" => "home",
        "space" => "space",
        "end" => "end",
        "," | "comma" => ",",
        // Letters and digits, for shortcuts like ctrl+c.
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => {
            return Some(Box::leak(k.to_string().into_boxed_str()));
        }
        _ => return None,
    })
}

/// `{tab, instance, view, search, server, chips, toast}`, like the dev arguments.
fn navigate(app: &mut AppView, v: &Value, window: &mut Window, cx: &mut Context<AppView>) {
    let s = |k: &str| v[k].as_str().map(str::to_string);
    // Server sync is a server's Sync tab now: "sync" still goes there.
    let sync_tab = s("tab").is_some_and(|t| {
        let t = t.to_lowercase().replace(' ', "");
        t == "sync" || t == "serversync"
    });
    if sync_tab {
        app.open_sync(None, cx);
    } else if let Some(tab) = s("tab") {
        let page = std::iter::once(Page::Settings)
            .chain(Page::ALL)
            .into_iter()
            .find(|p| p.label().to_lowercase().replace(' ', "").starts_with(&tab.to_lowercase()));
        if let Some(p) = page {
            app.go(p, cx);
        }
    }
    // {"settings": "java"}: a category of Settings, or a setting's id.
    if let Some(w) = s("settings") {
        match crate::settings_page::entry_id(&w) {
            Some(id) => app.open_settings_at(id, cx),
            None => {
                if let Some(c) = crate::settings_page::Category::find(&w) {
                    app.settings_category(c, cx);
                }
            }
        }
    }
    if s("instance").is_some() || s("view").is_some() {
        app.go(Page::Library, cx);
        let (inst, view) = (s("instance"), s("view"));
        app.library
            .update(cx, |l, cx| l.navigate(inst.as_deref(), view.as_deref(), cx));
    }
    // {"chips": "s-differ+run"}: made-up hero chips (see `sync_chip::PREVIEWS`),
    // "off" puts the real ones back; {"toast": "text"} shows a toast.
    if let Some(name) = s("chips") {
        app.store.update(cx, |st, cx| {
            st.sync_chip_preview = (name != "off").then_some(name);
            cx.notify();
        });
    }
    // {"stuck": "<instance name>"}: a made-up stuck report ("off" clears it);
    // with "memory": true it ran out of memory.
    if let Some(name) = s("stuck") {
        app.store.update(cx, |st, cx| st.preview_stuck(if name == "off" { "" } else { &name }, v["memory"].as_bool().unwrap_or(false), cx));
    }
    if let Some(text) = s("toast") {
        window.push_notification(gpui_kit::component::notification::Notification::info(text), cx);
    }
    if s("dialog").as_deref() == Some("accounts") {
        crate::accounts::open(app.store.clone(), window, cx);
    }
    // Made-up data for the sync dialogs (see `sync_preview`).
    match s("dialog").as_deref() {
        Some("put-back") => crate::sync_preview::open_put_back(window, cx),
        _ => {}
    }
    // A preview: it never marks the setup done.
    if s("dialog").as_deref() == Some("setup") {
        crate::setup_wizard::open(app.store.clone(), cx.entity().downgrade(), true, window, cx);
    }
    if let Some(q) = s("search") {
        app.go(Page::Browse, cx);
        app.browse.update(cx, |b, cx| b.set_query(&q, window, cx));
    }
    // {"project": 238222}: a CurseForge project's page in Browse, so a
    // script can walk many description pages (memory checks).
    if let Some(id) = v["project"].as_u64() {
        app.go(Page::Browse, cx);
        app.browse.update(cx, |b, cx| b.show_project(id, cx));
    }
    // `server_tab` with an instance's Server tab open: that page's tab.
    if let (None, Some(tab), Page::Library, Some(page)) = (s("server"), s("server_tab"), app.page, app.library.read(cx).open_server_page().cloned()) {
        page.update(cx, |v, cx| v.set_tab_named(&tab, cx));
    }
    if let Some(name) = s("server") {
        let name = name.to_lowercase();
        let root = app
            .store
            .read(cx)
            .servers()
            .iter()
            .find(|s| s.name.to_lowercase().contains(&name))
            .map(|s| s.root.clone());
        if let Some(root) = root {
            app.open_sync(Some(root), cx);
            // `server_tab`: one of its tabs by name ("worlds", "data packs").
            if let Some(tab) = s("server_tab") {
                app.servers.update(cx, |v, cx| v.set_tab_named(&tab, cx));
            }
        }
    }
}

fn state(app: &AppView, window: &Window, cx: &App) -> Value {
    let store = app.store.read(cx);
    json!({
        "page": app.page.label(),
        "theme": theme_state(window, cx),
        "zoom": store.settings().zoom,
        "scale": window.scale_factor(),
        "viewport": [f32::from(window.viewport_size().width), f32::from(window.viewport_size().height)],
        // Fitted rows' bounds (widgets::fit_report), for layout checks.
        "fits": crate::widgets::fit_report(),
        "selected_instance": app.library.read(cx).selected().and_then(|r| store.instance(r)).map(|i| i.name.clone()),
        "instances": store.instances().iter().map(|i| json!({
            "name": i.name,
            "minecraft": i.game_version,
            "loader": i.loader,
            "pack_version": i.pack.as_ref().map(|p| p.version.clone()),
            "addons": i.addons.len(),
        })).collect::<Vec<_>>(),
        "servers": store.servers().iter().map(|s| json!({
            "name": s.name,
            "port": s.port(),
            "loader": s.loader,
        })).collect::<Vec<_>>(),
        "nav_timing": probe::report(),
        // Idle timer wake-up counts (see wakes.rs), to check that an idle
        // Hopper isn't ticking.
        "wakes": crate::wakes::report(),
        "jobs": store.jobs().snapshot().iter().map(|j| json!({
            "title": j.title, "detail": j.detail, "done": j.done, "error": j.error,
        })).collect::<Vec<_>>(),
    })
}

/// Timing for the screen a `navigate` just opened, read back through
/// `state` ("nav_timing"). The MCP loop wakes every 30 ms; each tick that
/// fires late marks a stretch the UI thread was busy (building the screen,
/// drawing it), so the stalls after a navigate show how long it took to
/// become usable and when the last data arrived. Nothing is logged unless
/// a client navigates, and no names or paths are kept.
mod probe {
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    struct Probe {
        t0: Instant,
        what: String,
        /// Time spent inside the navigate call itself.
        sync_ms: f64,
        /// (start ms after the call, length ms) of each stall over 8 ms.
        stalls: Vec<(f64, f64)>,
    }

    static LAST: Mutex<Option<Probe>> = Mutex::new(None);

    pub fn begin(v: &Value) {
        let what = ["tab", "view", "settings", "search", "server_tab"]
            .iter()
            .filter_map(|k| v[*k].as_str().map(|s| format!("{k}={s}")))
            .collect::<Vec<_>>()
            .join(" ");
        if let Ok(mut l) = LAST.lock() {
            *l = Some(Probe { t0: Instant::now(), what, sync_ms: 0., stalls: vec![] });
        }
    }

    pub fn handled() {
        if let Ok(mut l) = LAST.lock()
            && let Some(p) = l.as_mut()
        {
            p.sync_ms = p.t0.elapsed().as_secs_f64() * 1000.;
        }
    }

    pub fn tick(late: Duration) {
        if late < Duration::from_millis(8) {
            return;
        }
        if let Ok(mut l) = LAST.lock()
            && let Some(p) = l.as_mut()
            && p.stalls.len() < 200
        {
            let end = p.t0.elapsed().as_secs_f64() * 1000.;
            let len = late.as_secs_f64() * 1000.;
            p.stalls.push((end - len, len));
        }
    }

    pub fn report() -> Value {
        let l = LAST.lock().ok();
        let Some(p) = l.as_ref().and_then(|l| l.as_ref()) else {
            return Value::Null;
        };
        let r = |x: f64| (x * 10.).round() / 10.;
        let busy: f64 = p.stalls.iter().map(|s| s.1).sum();
        let last_end = p.stalls.iter().map(|s| s.0 + s.1).fold(0., f64::max);
        json!({
            "what": p.what,
            "age_ms": r(p.t0.elapsed().as_secs_f64() * 1000.),
            "navigate_call_ms": r(p.sync_ms),
            "stalls": p.stalls.iter().map(|s| json!([r(s.0), r(s.1)])).collect::<Vec<_>>(),
            "busy_ms": r(busy),
            "settled_ms": r(last_end),
        })
    }
}

fn theme_state(_: &Window, cx: &App) -> Value {
    let t = gpui_kit::component::Theme::global(cx);
    json!({
        "name": t.theme_name().to_string(),
        "background": format!("{:?}", t.colors.background),
        "token_background": format!("{:?}", t.tokens.background),
    })
}

/// A screenshot is taken between updates, never inside one: Windows'
/// PrintWindow makes the window paint itself on the spot, and that paint
/// calls back into GPUI, which can't draw while an update holds the app (the
/// frame was lost and the log said "RefCell already borrowed"). `None` when
/// the window is gone.
fn screenshot(cx: &mut AsyncWindowContext) -> Option<Reply> {
    let (target, scale) = cx.update(|window, _| (capture_target(window), window.scale_factor())).ok()?;
    let shot = target.and_then(capture).and_then(|(w, h, rgba)| Ok((w, h, encode_png(w, h, rgba)?)));
    Some(shot.map(|(w, h, png)| vec![mcp::image_png(png), text(format!("{w}x{h} px, {scale} px per point"))]))
}

fn encode_png(w: u32, h: u32, rgba: Vec<u8>) -> Result<String, String> {
    use base64::Engine;
    let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("bad screenshot size")?;
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(png.into_inner()))
}

/// The window's HWND, for `capture` after the update ends.
#[cfg(windows)]
fn capture_target(window: &Window) -> Result<isize, String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        return Err("not a Win32 window".into());
    };
    Ok(h.hwnd.get())
}

/// The window's client area as RGBA, drawn by the window itself (so it
/// works behind other windows).
#[cfg(windows)]
fn capture(hwnd: isize) -> Result<(u32, u32, Vec<u8>), String> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};

    let hwnd = HWND(hwnd as *mut _);
    // SAFETY: plain GDI calls on our own live window; every object made here
    // is released before returning.
    unsafe {
        let mut r = RECT::default();
        windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut r)
            .map_err(|e| e.to_string())?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return Err("the window is minimized".into());
        }
        let wdc = GetDC(Some(hwnd));
        let mdc = CreateCompatibleDC(Some(wdc));
        let bmp = CreateCompatibleBitmap(wdc, w, h);
        let old = SelectObject(mdc, bmp.into());
        // Client area only, with DirectComposition content.
        let ok = PrintWindow(hwnd, mdc, PRINT_WINDOW_FLAGS(1 | 2)).as_bool();
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let lines = GetDIBits(
            mdc,
            bmp,
            0,
            h as u32,
            Some(buf.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        SelectObject(mdc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mdc);
        ReleaseDC(Some(hwnd), wdc);
        if !ok || lines == 0 {
            return Err("could not capture the window".into());
        }
        for p in buf.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        Ok((w as u32, h as u32, buf))
    }
}

/// The window's pixels on X11 (also XWayland), read with GetImage. A
/// Wayland window can't be read from outside, so screenshots need X11 there.
#[cfg(all(unix, not(target_os = "macos")))]
fn capture_target(window: &Window) -> Result<u32, String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
    match handle.as_raw() {
        RawWindowHandle::Xcb(h) => Ok(h.window.get()),
        RawWindowHandle::Xlib(h) => Ok(h.window as u32),
        _ => Err("screenshots need X11: start Hopper with WAYLAND_DISPLAY unset (it then uses XWayland)".into()),
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn capture(id: u32) -> Result<(u32, u32, Vec<u8>), String> {
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};

    let err = |e: &dyn std::fmt::Display| format!("could not capture the window: {e}");
    let (conn, _) = x11rb::connect(None).map_err(|e| err(&e))?;
    let g = conn.get_geometry(id).map_err(|e| err(&e))?.reply().map_err(|e| err(&e))?;
    let (w, h) = (u32::from(g.width), u32::from(g.height));
    if w == 0 || h == 0 {
        return Err("the window is minimized".into());
    }
    let img = conn
        .get_image(ImageFormat::Z_PIXMAP, id, 0, 0, g.width, g.height, !0)
        .map_err(|e| err(&e))?
        .reply()
        .map_err(|e| err(&e))?;
    // 24- and 32-bit visuals both come back as 4 bytes per pixel, BGRX.
    let mut buf = img.data;
    if buf.len() != (w * h * 4) as usize {
        return Err(format!("unexpected image format (depth {})", img.depth));
    }
    for p in buf.chunks_exact_mut(4) {
        p.swap(0, 2);
        p[3] = 255;
    }
    Ok((w, h, buf))
}

#[cfg(target_os = "macos")]
fn capture_target(_: &Window) -> Result<(), String> {
    Err("screenshots are not available on macOS yet".into())
}

#[cfg(target_os = "macos")]
fn capture(_: ()) -> Result<(u32, u32, Vec<u8>), String> {
    Err("screenshots are not available on macOS yet".into())
}
