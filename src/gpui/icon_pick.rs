//! The "Change icon" dialog: made-up icons to pick from, or a file. For
//! instances and servers.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::icongen;

use crate::panel_tabs::Target;
use crate::store::{Store, StoreEvent};
use crate::widgets::{self, Clickable as _};

const COLUMNS: usize = 6;
const COUNT: usize = 12;
/// A tile's ring (`border_2`) and the air inside it, in px.
const RING: f32 = 2.;
const PAD: f32 = 3.;

/// What the player chose.
pub enum Pick {
    /// A made-up icon, as PNG bytes.
    Made(Vec<u8>),
    /// Their own file: the caller asks for it.
    File,
}

struct Grid {
    size: u32,
    tiles: Vec<(icongen::Design, Arc<Image>)>,
    chosen: Option<usize>,
    then: Rc<dyn Fn(Pick, &mut Window, &mut App)>,
}

impl Grid {
    fn shuffle(&mut self, cx: &mut Context<Self>) {
        self.tiles = icongen::designs(icongen::random_seed(), COUNT)
            .into_iter()
            // Twice the tile's usual size, so it stays sharp when zoomed.
            .filter_map(|d| Some((d, Arc::new(Image::from_bytes(ImageFormat::Png, d.png(128).ok()?)))))
            .collect();
        self.chosen = None;
        cx.notify();
    }

    /// Applies the marked tile and closes; false with none marked.
    fn apply(view: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let this = view.read(cx);
        let Some((design, _)) = this.chosen.and_then(|i| this.tiles.get(i)) else { return false };
        let (design, size, then) = (*design, this.size, this.then.clone());
        match design.png(size) {
            Ok(png) => then(Pick::Made(png), window, cx),
            Err(e) => window.push_notification(Notification::error(format!("Couldn't make the icon: {e:#}")), cx),
        }
        true
    }
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let primary = cx.theme().primary;
        let radius = cx.theme().radius_lg;
        // Pulled out by the tiles' ring and padding, so the pictures line up
        // with the title and the buttons.
        v_flex().mx(px(-RING - PAD)).gap_2().children(self.tiles.chunks(COLUMNS).enumerate().map(|(r, row)| {
            h_flex().justify_between().children(row.iter().enumerate().map(|(c, (_, image))| {
                let i = r * COLUMNS + c;
                div()
                    .id(("icon-tile", i))
                    .flex_none()
                    .p(px(PAD))
                    .rounded(radius)
                    .border_2()
                    .border_color(transparent_black())
                    .hover(|s| widgets::row_hover(s, cx))
                    .when(self.chosen == Some(i), |d| d.border_color(primary))
                    .clickable(cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.chosen = Some(i);
                        cx.notify();
                    }))
                    .child(img(image.clone()).size(rems(3.5)).rounded(cx.theme().radius))
            }))
        }))
    }
}

/// Opens the dialog. `then` gets the choice; a made-up icon is `size` pixels
/// square. Escape or closing does nothing.
pub fn open(size: u32, then: impl Fn(Pick, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
    let grid = cx.new(|cx| {
        let mut g = Grid { size, tiles: Vec::new(), chosen: None, then: Rc::new(then) };
        g.shuffle(cx);
        g
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        let (shuffle, file, ok, enter) = (grid.clone(), grid.clone(), grid.clone(), grid.clone());
        dialog
            .title("Change icon")
            .w(rems(30.).to_pixels(window.rem_size()))
            .margin_top(rems(widgets::DIALOG_TOP).to_pixels(window.rem_size()))
            .child(grid.clone())
            .footer(
                DialogFooter::new()
                    .w_full()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("icon-shuffle")
                                    .outline()
                                    .icon(gpui_kit::assets::IconName::Shuffle)
                                    .label("Shuffle")
                                    .on_click(move |_, _, cx| shuffle.update(cx, |g, cx| g.shuffle(cx))),
                            )
                            .child(Button::new("icon-file").outline().label("Choose a file…").on_click(move |_, window, cx| {
                                let then = file.read(cx).then.clone();
                                window.close_dialog(cx);
                                then(Pick::File, window, cx);
                            })),
                    )
                    .child(
                        Button::new("icon-use")
                            .primary()
                            .label("Use this icon")
                            .disabled(grid.read(cx).chosen.is_none())
                            .on_click(move |_, window, cx| {
                                if Grid::apply(&ok, window, cx) {
                                    window.close_dialog(cx);
                                }
                            }),
                    ),
            )
            .on_ok(move |_, window, cx| Grid::apply(&enter, window, cx))
    });
}

/// The dialog for an instance on this PC.
pub fn open_instance(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    open(
        icongen::SIZE,
        move |pick, window, cx| match pick {
            Pick::File => crate::library::change_icon(store.clone(), root.clone(), window, cx),
            Pick::Made(png) => {
                // `set_icon` takes a file, the same as a picked one.
                let tmp = std::env::temp_dir().join(format!("hopper-made-{}.png", icongen::random_seed()));
                let r = std::fs::write(&tmp, png).map_err(|e| format!("{e:#}")).and_then(|()| {
                    store.update(cx, |s, cx| {
                        let r = s.set_icon(&root, &tmp);
                        cx.notify();
                        r
                    })
                });
                let _ = std::fs::remove_file(&tmp);
                if let Err(e) = r {
                    window.push_notification(Notification::error(format!("Couldn't set the icon: {e}")), cx);
                }
            }
        },
        window,
        cx,
    );
}

/// The dialog for a server: the picture goes up as its `server-icon.png`
/// (the file it replaces is kept, as for any upload). `done` gets the new
/// picture once it's there.
pub fn open_server(target: Target, done: impl Fn(Vec<u8>, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
    let done: Rc<dyn Fn(Vec<u8>, &mut Window, &mut App)> = Rc::new(done);
    open(
        icongen::SERVER_SIZE,
        move |pick, window, cx| {
            let (target, done) = (target.clone(), done.clone());
            match pick {
                Pick::Made(png) => upload(target, png, done, window, cx),
                Pick::File => {
                    let paths = cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("Server icon (64 × 64 PNG)".into()),
                    });
                    window
                        .spawn(cx, async move |cx| {
                            let Ok(Ok(Some(paths))) = paths.await else { return };
                            let Some(path) = paths.into_iter().next() else { return };
                            let read = std::fs::read(&path).map_err(|e| format!("Couldn't read {}: {e}", path.display()));
                            cx.update(|window, cx| match read {
                                Ok(bytes) if png_size(&bytes).is_some() => upload(target, bytes, done, window, cx),
                                Ok(_) => window.push_notification(Notification::error("The server icon has to be a PNG (64 × 64)."), cx),
                                Err(e) => window.push_notification(Notification::error(e), cx),
                            })
                            .ok();
                        })
                        .detach();
                }
            }
        },
        window,
        cx,
    );
}

fn upload(target: Target, png: Vec<u8>, done: Rc<dyn Fn(Vec<u8>, &mut Window, &mut App)>, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            let sent = png.clone();
            let r = cx
                .background_spawn(async move {
                    let tmp = std::env::temp_dir().join(format!("hopper-made-{}.png", icongen::random_seed()));
                    let r = std::fs::write(&tmp, sent)
                        .map_err(|e| format!("{e:#}"))
                        .and_then(|()| target.client.upload(target.id(), &tmp, icongen::SERVER_FILE).map_err(|e| format!("{e:#}")));
                    let _ = std::fs::remove_file(&tmp);
                    r
                })
                .await;
            cx.update(|window, cx| match r {
                Ok(()) => {
                    if let Some((w, h)) = png_size(&png).filter(|s| *s != (64, 64)) {
                        window.push_notification(
                            Notification::warning(format!("That picture is {w} × {h}; Minecraft shows only 64 × 64 icons.")),
                            cx,
                        );
                    }
                    window.push_notification(Notification::success("Server icon changed. The server list shows it after a restart."), cx);
                    done(png, window, cx);
                }
                Err(e) => window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx),
            })
            .ok();
        })
        .detach();
}

/// A PNG's width and height from its header.
fn png_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 24 || &b[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let n = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    Some((n(16), n(20)))
}

/// Whether Hopper can set this server's picture: not on an SFTP or FTP site,
/// whose folder here is only a copy.
pub fn server_can_change(store: &Store, root: &std::path::Path) -> bool {
    store.server(root).is_some() && store.site_of(root).is_none()
}

/// [`open_server`] for the server at `root`, from its page or its menus.
pub fn open_server_of(store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
    let Some(remote) = store.read(cx).server(&root).map(|s| s.remote.clone()) else { return };
    let target = match remote {
        Some(r) => Target::new(r),
        None => Ok(Target::local(&root, None)),
    };
    match target {
        Ok(target) => open_server(
            target,
            move |png, _, cx| store.update(cx, |_, cx| cx.emit(StoreEvent::ServerIcon { root: root.clone(), png })),
            window,
            cx,
        ),
        Err(e) => window.push_notification(Notification::error(hopper::plain_error::plain(e)), cx),
    }
}
