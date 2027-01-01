//! Hopper on GPUI: the window, theme and top-level navigation.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod addons;
mod addons_extra;
mod addons_remove;
mod args_editor;
mod backups_view;
mod data_move;
mod image_viewer;
mod img_log;
mod drop_conflicts;
mod incoming_sources;
mod anim;
mod appearance;
mod app;
mod brand;
mod browse;
mod clip_watch;
mod config_editor;
mod config_compare;
mod config_pushes;
mod config_view;
mod configs_tab;
mod configs;
mod content;
mod datapacks;
mod dialogs;
mod first_choices;
mod discord;
mod drag_pick;
mod files_changes;
mod fetch_progress;
mod job_toast;
#[cfg(windows)]
mod fetch_window;
mod friends;
mod shared_settings;
mod crash_help;
mod crash_card;
mod crash_view;
mod hero;
mod hero_drift;
mod icon_pick;
mod host_dialog;
mod history_button;
mod history_view;
mod hopper_versions;
mod inst_settings;
mod join_help;
mod group_needs;
mod jar_share_ui;
mod group_pack;
mod java_form;
mod java_sync;
mod window_form;
mod launchers_list;
mod library;
mod lazy_rows;
mod line_select;
mod link_open;
mod logos;
mod logs;
mod mcp;
mod mcp_changes;
mod mcp_content;
mod mcp_data;
mod mcp_servers;
mod nav;
mod rest;
mod perf;
mod notice_slot;
mod world_notice;
mod restart_list;
mod downloads_chip;
mod sync_cards;
mod sync_chip;
mod sync_preview;
mod send_before_leave;
mod sync_put_back;
mod pack_lookup;
mod pack_store;
mod pack_panel;
mod pack_where;
mod pack_update;
mod palette;
mod peers;
mod perf_view;
mod picture;
mod frame_log;
mod smooth_scroll;
mod revert_ui;
mod rigsync;
mod relay_card;
mod relay_setup;
mod relays_list;
mod server_control;
mod server_delete;
mod delete_ask;
mod recently_deleted_ui;
mod server_crash;
mod log_files;
mod crash_list;
mod server_logs;
mod server_head;
mod server_nav;
mod server_overview;
mod server_progress;
mod server_state;
mod server_power;
mod panel_tabs;
mod part;
mod servers;
mod selection;
mod settings_page;
mod setup_wizard;
mod side_card;
mod skin_viewer;
mod skins;
mod source_dialog;
mod store;
mod stuck;
mod theme;
mod toasts;
mod memlog;
mod wakes;
mod procinfo;
#[cfg(feature = "memprof")]
mod memprof;
#[cfg(feature = "memprof")]
#[global_allocator]
static ALLOC: memprof::Alloc = memprof::Alloc;
mod thumbs;
mod tasks;
mod translation;
mod tray;
mod versions;
mod video;
#[cfg(windows)]
mod video_window;
mod whats_new;
mod switch;
mod widgets;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

fn main() {
    load_env();
    // Before the window exists, so a panic leaves a crash log: its folder
    // comes from the environment, which `load_env` may set.
    if let Some(dirs) = hopper::paths::dirs() {
        hopper::panic_log::install("Hopper", env!("CARGO_PKG_VERSION"), dirs.data_dir());
        // A crash keeps the last settings change too.
        let logged = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            hopper::settings::flush_on_panic();
            logged(info);
        }));
    }
    init_logging();
    // Windows' Installed apps → Uninstall runs this.
    if std::env::args().any(|a| a == "--uninstall") {
        uninstall();
        return;
    }
    // The window that fetches website-only files: `--fetch DIR URL...`.
    let args: Vec<String> = std::env::args().collect();
    // Crash help's reading of a folder's newest crash, for checking rules:
    // `hopper --crash-explain <instance or server folder> > out.txt`.
    if args.get(1).is_some_and(|a| a == "--crash-explain") && args.len() > 2 {
        print!("{}", hopper::crashdetect::explain(std::path::Path::new(&args[2])));
        return;
    }
    #[cfg(windows)]
    if args.get(1).is_some_and(|a| a == "--fetch") && args.len() > 2 {
        let parallel = args[3..].iter().find_map(|a| a.strip_prefix("--parallel=")?.parse().ok()).unwrap_or(1);
        let urls = args[3..].iter().filter(|a| !a.starts_with("--")).cloned().collect();
        let look = fetch_window::Look::from_args(&args[3..]);
        std::process::exit(fetch_window::run(args[2].clone().into(), urls, parallel, look));
    }
    // Website-only pack zips come through the same window, one at a time.
    #[cfg(windows)]
    hopper::modpack::set_website_fetcher(Box::new(|dir, url, on| {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let code = fetch_progress::run_window(dir, &[url.to_string()], 1, on);
        log::info!("download window for {url}: {code:?}");
        code == Some(0)
    }));
    // The window that plays a description's video: `--video URL [--owner HWND]`.
    #[cfg(windows)]
    if args.get(1).is_some_and(|a| a == "--video") && args.len() > 2 {
        let owner = (args.get(3).map(String::as_str) == Some("--owner"))
            .then(|| args.get(4)?.parse().ok())
            .flatten();
        std::process::exit(video_window::run(&args[2], owner));
    }
    // Windows passing on a clicked link (Hopper picked for links): a mod
    // goes to the open Hopper, anything else to the browser.
    if let Some(link_open::Route::Done) = link_open::route(&args) {
        return;
    }
    // A curseforge:// link while Hopper is already open: hand it over.
    if let Some(url) = std::env::args().skip(1).find(|a| hopper::links::is_link(a))
        && hopper::links::forward(&url)
    {
        return;
    }
    // Every early return above is a helper run (a link, a download window);
    // only the real app keeps a log, so those can't rotate its file away.
    hopper::applog::attach(env!("CARGO_PKG_VERSION"));
    gpui_kit::application()
        .with_assets(brand::Assets)
        .run(move |cx| {
            // Old "changes in the files" results and any jar left in the scan temp folder.
            std::thread::spawn(hopper::changelog_files::tidy);
            cx.on_app_quit(|_| {
                hopper::changelog_files::clear_temp();
                // Settings are saved in the background: the last change
                // goes to disk before the process ends.
                if let Err(e) = hopper::settings::flush() {
                    log::warn!("saving settings: {e:#}");
                }
                async {}
            })
            .detach();
            gpui_kit::init(cx);
            thumbs::init(cx);
            gpui_kit::component::set_locale("en");
            app::bind_keys(cx);
            addons::bind_keys(cx);
            browse::bind_keys(cx);
            palette::bind_keys(cx);
            appearance::bind_keys(cx);
            let saved = hopper::settings::Settings::load();
            let (name, mode, zoom) = saved
                .as_ref()
                .map_or((String::new(), 0, 100), |s| (s.theme_name.clone(), s.theme, s.zoom));
            theme::apply(&name, mode, zoom, cx);
            toasts::init(cx);
            // A test window (`HOPPER_TEST_WINDOW=1`) goes to a monitor the
            // player isn't working on; with one monitor it stays on the primary.
            let other = test_display(cx);
            let (bounds, display_id) = match (other, dev_size()) {
                (Some((id, room)), s) => {
                    let want = s.unwrap_or(size(px(1440.), px(900.)));
                    // Leaves a margin so the title bar and edges stay on that monitor.
                    let fit = size(want.width.min(room.width - px(80.)), want.height.min(room.height - px(120.)));
                    (WindowBounds::Windowed(Bounds::centered(Some(id), fit, cx)), Some(id))
                }
                (None, Some(s)) => (WindowBounds::Windowed(Bounds::centered(None, s, cx)), None),
                (None, None) => app::start_bounds(saved.and_then(|s| s.window), cx),
            };
            let options = WindowOptions {
                window_background: theme::appearance(theme::backdrop(&name, mode, cx)),
                window_bounds: Some(bounds),
                display_id,
                window_min_size: Some(size(px(960.), px(600.))),
                focus: !no_focus(),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("Hopper");
                let dark = gpui_kit::component::ActiveTheme::theme(cx).mode.is_dark();
                theme::set_backdrop(window, theme::backdrop(&name, mode, cx), dark);
                cx.new(|cx| app::AppView::new(window, cx))
            })
            .expect("open the main window");
        });
}

/// `--no-focus`: a test run that never takes the keyboard from the app
/// in front. The window opens behind it without activating, and `--mcp`
/// input goes straight to Hopper instead of bringing it forward first.
pub(crate) fn no_focus() -> bool {
    test_window() || std::env::args().any(|a| a == "--no-focus")
}

/// `HOPPER_TEST_WINDOW=1`: a test build that must not disturb the player.
/// Its window opens on a monitor other than the primary one (when there
/// is one) and nothing in Hopper takes the keyboard or comes to the front,
/// so everything `--no-focus` does applies too.
pub(crate) fn test_window() -> bool {
    std::env::var("HOPPER_TEST_WINDOW").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Brings Hopper's window to the front, except in a test run that must
/// leave the player's windows alone.
pub(crate) fn activate(window: &Window) {
    if !no_focus() {
        window.activate_window();
    }
}

/// The first monitor that isn't the primary one, with its size, for
/// [`test_window`] runs. `None` when not a test run or with one monitor.
fn test_display(cx: &App) -> Option<(DisplayId, Size<Pixels>)> {
    if !test_window() {
        return None;
    }
    let primary = cx.primary_display().map(|d| d.id());
    cx.displays()
        .into_iter()
        .find(|d| Some(d.id()) != primary)
        .map(|d| (d.id(), d.bounds().size))
}

/// `--size 1100x700`: a window of that size for this run (screenshots),
/// whose place isn't remembered.
pub(crate) fn dev_size() -> Option<Size<Pixels>> {
    let args: Vec<String> = std::env::args().collect();
    let v = args.iter().position(|a| a == "--size").and_then(|i| args.get(i + 1))?;
    let (w, h) = v.split_once('x')?;
    Some(size(px(w.trim().parse().ok()?), px(h.trim().parse().ok()?)))
}

/// Hopper's own log: info from Hopper's code, warnings from everything it
/// uses (`RUST_LOG` still overrides), to stderr and, once the app really
/// starts (`hopper::applog::attach`), to `logs\hopper.log`.
fn init_logging() {
    use std::io::Write as _;
    let mut b = env_logger::Builder::new();
    b.filter_level(log::LevelFilter::Warn);
    for own in ["hopper", "hopper_core"] {
        b.filter_module(own, log::LevelFilter::Info);
    }
    if let Ok(spec) = std::env::var("RUST_LOG") {
        b.parse_filters(&spec);
    }
    b.format(|buf, r| {
        // GPUI's `log_err` leaves the target empty for crates outside its
        // own repo, which made "RefCell already borrowed" untraceable: name
        // the file and line instead.
        let at;
        let target = match (r.target(), r.file(), r.line()) {
            ("", Some(file), Some(line)) => {
                at = format!("{}:{line}", source_short(file));
                at.as_str()
            }
            (t, _, _) => t,
        };
        let text = hopper::applog::line(&hopper::time::log_stamp(), r.level(), target, &r.args().to_string());
        buf.write_all(text.as_bytes())
    });
    b.target(env_logger::Target::Pipe(Box::new(hopper::applog::Pipe)));
    b.init();
    // A panic belongs in the log next to what led up to it (the crash log
    // and stderr keep theirs).
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let at = info.location().map_or_else(|| "unknown".to_string(), |l| format!("{}:{}", l.file(), l.line()));
        log::error!("panic at {at}: {}", info.payload_as_str().unwrap_or("no message"));
        previous(info);
    }));
}

/// `crate-1.2.3/src/file.rs` from a source path anywhere on disk (a
/// registry checkout, a git checkout, a build machine's folder).
fn source_short(file: &str) -> String {
    let file = file.replace('\\', "/");
    match file.rsplit_once("/src/") {
        Some((head, tail)) => format!("{}/src/{tail}", head.rsplit('/').next().unwrap_or(head)),
        None => file,
    }
}

#[cfg(test)]
mod log_target_tests {
    #[test]
    fn source_short_keeps_crate_and_file() {
        let reg = r"C:\Users\a\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\gpui-pre-0.3.9\src\window.rs";
        assert_eq!(super::source_short(reg), "gpui-pre-0.3.9/src/window.rs");
        assert_eq!(super::source_short("/home/a/gpui/src/app/async_context.rs"), "gpui/src/app/async_context.rs");
        assert_eq!(super::source_short("build.rs"), "build.rs");
    }
}

/// CF_API_KEY and friends: `.env` next to the exe, the working dir, then
/// the repo's (for dev builds started from elsewhere).
fn load_env() {
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        hopper::env::load(&dir.join(".env"));
    }
    hopper::env::load(std::path::Path::new(".env"));
    hopper::env::load(std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/.env"
    )));
}

/// Asks, then removes Hopper's shortcuts, its Installed apps entry and its
/// folder. Settings and saved keys stay, for a reinstall.
fn uninstall() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDYES, MB_ICONERROR, MB_ICONQUESTION, MB_OK, MB_YESNO, MessageBoxW,
        };
        use windows::core::HSTRING;
        let ask = |text: &str, style| unsafe {
            MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Uninstall Hopper"), style)
        };
        let sure = ask(
            "Remove Hopper from this PC?\n\nYour instances, servers, settings and saved keys stay.",
            MB_YESNO | MB_ICONQUESTION,
        );
        if sure != IDYES {
            return;
        }
        if let Err(e) = hopper::setup::uninstall() {
            ask(&format!("Hopper couldn't be removed:\n{e:#}"), MB_OK | MB_ICONERROR);
        }
    }
}
