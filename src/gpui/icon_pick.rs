//! The "Change icon" dialog: made-up icons to pick from, or a file.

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

use crate::store::Store;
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
