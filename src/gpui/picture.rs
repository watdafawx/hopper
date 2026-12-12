//! Copying a picture or its web address: what the right-click menu of every
//! picture and the image viewer's button do.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use std::path::PathBuf;

/// A picture on screen.
#[derive(Clone, Debug)]
pub enum Picture {
    /// One from the web, by its original address (never a cache file).
    Web(String),
    /// A local file, such as a screenshot.
    File(PathBuf),
}

impl Picture {
    /// The address to copy; a local file has none.
    pub fn address(&self) -> Option<&str> {
        match self {
            Picture::Web(u) => (u.starts_with("https://") || u.starts_with("http://")).then_some(u.as_str()),
            Picture::File(_) => None,
        }
    }

    /// Whether it can go on the clipboard as a picture: an SVG (a badge)
    /// can't.
    pub fn copyable(&self) -> bool {
        let path = match self {
            Picture::Web(u) => hopper::imgcache::cached(u),
            Picture::File(p) => Some(p.clone()),
        };
        !path.is_some_and(|p| hopper::imgcache::is_svg(&p))
    }
}

/// Puts the picture on the clipboard at its full size (the original file,
/// not the smaller copy on screen), and says how it went. An animated one
/// copies as its first frame.
pub fn copy_image(picture: Picture, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            let ready = cx.background_spawn(async move { load(picture) }).await;
            cx.update(|window, cx| match ready.and_then(|r| put(r, cx)) {
                Ok(()) => window.push_notification(Notification::success("Copied the image."), cx),
                Err(e) => {
                    log::warn!("copy image: {e:#}");
                    window.push_notification(Notification::error(format!("Couldn't copy the image. {}", why(&e))), cx);
                }
            })
            .ok();
        })
        .detach();
}

/// Why a copy failed, in a player's words.
fn why(e: &anyhow::Error) -> String {
    if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        "The file is no longer there.".into()
    } else if e.downcast_ref::<image::ImageError>().is_some() {
        "Hopper can't read this kind of picture.".into()
    } else {
        hopper::plain_error::plain(format!("{e:#}"))
    }
}

pub fn copy_address(address: &str, window: &mut Window, cx: &mut App) {
    crate::clip_watch::ignore(address);
    cx.write_to_clipboard(ClipboardItem::new_string(address.to_string()));
    window.push_notification(Notification::success("Copied the image address."), cx);
}

/// The clipboard's two forms of a picture.
struct Ready {
    /// Keeps transparency: what Discord and most editors take.
    png: Vec<u8>,
    /// A Windows bitmap, the one Paint and older programs take.
    #[cfg_attr(not(windows), allow(dead_code))]
    dib: Vec<u8>,
}

/// The original file's bytes (downloaded if only a small copy is cached),
/// decoded. Blocking.
fn load(picture: Picture) -> anyhow::Result<Ready> {
    let path = match picture {
        Picture::Web(url) => hopper::imgcache::fetch(&url)?,
        Picture::File(p) => p,
    };
    forms(std::fs::read(path)?)
}

fn forms(bytes: Vec<u8>) -> anyhow::Result<Ready> {
    // By what the bytes are: some sites serve a PNG under a .webp name.
    let img = image::load_from_memory(&bytes)?;
    let rgba = img.to_rgba8();
    let dib = dib(&rgba);
    let png = if image::guess_format(&bytes).is_ok_and(|f| f == image::ImageFormat::Png) {
        bytes
    } else {
        let mut out = Vec::new();
        rgba.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)?;
        out
    };
    Ok(Ready { png, dib })
}

/// `CF_DIB` bytes: a 40-byte header, then 32-bit BGRA rows from the bottom
/// up. Many programs ignore its alpha, so see-through parts go on white
/// (they would paste black).
fn dib(img: &image::RgbaImage) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let size = w as usize * h as usize * 4;
    let mut out = Vec::with_capacity(40 + size);
    for v in [40u32, w, h] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    for v in [0u32, size as u32, 0, 0, 0, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for row in img.rows().rev() {
        for p in row {
            let [r, g, b, a] = p.0;
            let on_white = |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
            out.extend_from_slice(&[on_white(b), on_white(g), on_white(r), 255]);
        }
    }
    out
}

/// GPUI's clipboard writes only the "PNG" format on Windows, which Paint and
/// many other programs can't paste, so both forms are written here.
#[cfg(windows)]
fn put(ready: Ready, _: &mut App) -> anyhow::Result<()> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_DIB;

    unsafe fn set(format: u32, bytes: &[u8]) -> anyhow::Result<()> {
        unsafe {
            let global = windows::core::Owned::new(GlobalAlloc(GMEM_MOVEABLE, bytes.len())?);
            let to = GlobalLock(*global);
            anyhow::ensure!(!to.is_null(), "no memory for the clipboard");
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), to.cast::<u8>(), bytes.len());
            GlobalUnlock(*global).ok();
            SetClipboardData(format, Some(HANDLE(global.0)))?;
            // The clipboard owns the memory now.
            std::mem::forget(global);
        }
        Ok(())
    }

    unsafe {
        // Another program may hold the clipboard for a moment.
        let mut opened = OpenClipboard(None);
        for _ in 0..10 {
            if opened.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            opened = OpenClipboard(None);
        }
        opened?;
        let wrote = (|| {
            EmptyClipboard()?;
            set(RegisterClipboardFormatW(windows::core::w!("PNG")), &ready.png)?;
            set(u32::from(CF_DIB.0), &ready.dib)
        })();
        CloseClipboard().ok();
        wrote
    }
}

#[cfg(not(windows))]
fn put(ready: Ready, cx: &mut App) -> anyhow::Result<()> {
    cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, ready.png)));
    Ok(())
}

#[cfg(test)]
mod tests {
    // Not `*`: GPUI has a `test` attribute of its own.
    use super::{Picture, forms, why};

    #[test]
    fn a_failure_is_said_in_plain_words() {
        let gone = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(why(&gone), "The file is no longer there.");
        let odd = forms(b"<svg/>".to_vec()).err().unwrap();
        assert_eq!(why(&odd), "Hopper can't read this kind of picture.");
    }

    #[test]
    fn only_a_web_picture_has_an_address() {
        assert_eq!(Picture::Web("https://cdn/x.png".into()).address(), Some("https://cdn/x.png"));
        assert_eq!(Picture::Web("file:///C:/cache/x.png".into()).address(), None);
        assert_eq!(Picture::Web(r"C:\cache\x.png".into()).address(), None);
        assert_eq!(Picture::File("shot.png".into()).address(), None);
    }

    #[test]
    fn the_bitmap_is_full_size_bottom_up_and_see_through_goes_white() {
        let mut img = image::RgbaImage::new(2, 2);
        img.put_pixel(0, 0, image::Rgba([10, 20, 30, 255]));
        img.put_pixel(0, 1, image::Rgba([0, 0, 0, 0]));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let ready = forms(png.clone()).unwrap();
        assert_eq!(ready.png, png, "a PNG goes on as it is");
        let d = &ready.dib;
        assert_eq!(d.len(), 40 + 2 * 2 * 4);
        assert_eq!(d[4..12], [2, 0, 0, 0, 2, 0, 0, 0]);
        // The bottom row comes first.
        assert_eq!(d[40..44], [255, 255, 255, 255]);
        assert_eq!(d[48..52], [30, 20, 10, 255]);
    }

    #[test]
    fn another_format_is_made_into_a_png() {
        let mut jpg = Vec::new();
        image::RgbImage::new(3, 2).write_to(&mut std::io::Cursor::new(&mut jpg), image::ImageFormat::Jpeg).unwrap();
        let ready = forms(jpg).unwrap();
        assert_eq!(image::guess_format(&ready.png).unwrap(), image::ImageFormat::Png);
        assert!(forms(b"<svg/>".to_vec()).is_err());
    }
}
