//! Made-up instance and server icons: a white symbol on a solid colour, picked by a seed.
//!
//! The symbols are Lucide icons (ISC licence, `assets/icongen/LICENSE-LUCIDE`).

use std::hash::{BuildHasher as _, Hasher as _};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use resvg::{tiny_skia, usvg};

use crate::instances::Instance;

/// The size an instance's icon is saved at.
pub const SIZE: u32 = 256;
/// The size Minecraft shows a server's `server-icon.png` at, and no other.
pub const SERVER_SIZE: u32 = 64;
/// A server's picture, in its folder.
pub const SERVER_FILE: &str = "server-icon.png";
/// The biggest picture taken in to make a server icon from.
const MAX_SOURCE: usize = 8 << 20;

macro_rules! symbols {
    ($($name:literal),+) => {
        [$(($name, include_str!(concat!("../assets/icongen/", $name, ".svg")))),+]
    };
}

/// Name and drawing of each symbol.
const SYMBOLS: [(&str, &str); 16] = symbols!(
    "box", "pickaxe", "sword", "leaf", "flame", "cog", "star", "castle", "moon", "mountain", "zap", "gem", "shield", "axe",
    "compass", "crown"
);

/// Backgrounds, each dark enough for a white symbol (3:1 or better).
const COLOURS: [[u8; 3]; 8] = [
    [0xc6, 0x28, 0x28], // red
    [0xbf, 0x55, 0x0a], // orange
    [0x8d, 0x6e, 0x0c], // gold
    [0x2e, 0x7d, 0x32], // green
    [0x00, 0x79, 0x6b], // teal
    [0x15, 0x65, 0xc0], // blue
    [0x6a, 0x3f, 0xb5], // purple
    [0xad, 0x14, 0x57], // pink
];

/// One made-up icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Design {
    symbol: usize,
    colour: usize,
}

impl Design {
    pub fn symbol(self) -> &'static str {
        SYMBOLS[self.symbol].0
    }

    /// The icon as a `size` × `size` PNG.
    pub fn png(self, size: u32) -> anyhow::Result<Vec<u8>> {
        let [r, g, b] = COLOURS[self.colour];
        let file = SYMBOLS[self.symbol].1;
        // The symbol's shapes, without the file's own <svg> wrapper.
        let shapes = file
            .split_once('>')
            .and_then(|(_, rest)| rest.rsplit_once("</svg>"))
            .map(|(inner, _)| inner)
            .ok_or_else(|| anyhow::anyhow!("bad symbol file"))?;
        // A 24-unit symbol centred on a 40-unit square.
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 40 40"><rect width="40" height="40" fill="#{r:02x}{g:02x}{b:02x}"/><g transform="translate(8 8)" fill="none" stroke="#ffffff" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{shapes}</g></svg>"##
        );
        let tree = usvg::Tree::from_str(&svg, &usvg::Options::default())?;
        let mut map = tiny_skia::Pixmap::new(size, size).ok_or_else(|| anyhow::anyhow!("no icon size"))?;
        resvg::render(&tree, tiny_skia::Transform::identity(), &mut map.as_mut());
        // Opaque all over, so premultiplied pixels are plain ones.
        let img = image::RgbaImage::from_raw(size, size, map.take()).ok_or_else(|| anyhow::anyhow!("bad pixels"))?;
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)?;
        Ok(out.into_inner())
    }
}

/// A seed that differs on every call.
pub fn random_seed() -> u64 {
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

/// SplitMix64: small, and all a shuffle needs.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn shuffled(len: usize, state: &mut u64) -> Vec<usize> {
    let mut v: Vec<usize> = (0..len).collect();
    for i in (1..len).rev() {
        v.swap(i, (next(state) % (i as u64 + 1)) as usize);
    }
    v
}

/// `count` designs for a seed: no symbol twice (up to the number there are),
/// and every colour used before one repeats.
pub fn designs(seed: u64, count: usize) -> Vec<Design> {
    let mut state = seed;
    let symbols = shuffled(SYMBOLS.len(), &mut state);
    let colours = shuffled(COLOURS.len(), &mut state);
    (0..count).map(|i| Design { symbol: symbols[i % symbols.len()], colour: colours[i % colours.len()] }).collect()
}

/// Writes a random icon into an instance's folder and returns its path.
pub fn write_random(root: &Path) -> anyhow::Result<PathBuf> {
    let png = designs(random_seed(), 1)[0].png(SIZE)?;
    // The name `set_icon` uses, so a later pick replaces this file.
    let path = root.join("hopper-icon-new.png");
    std::fs::write(&path, png)?;
    Ok(path)
}

/// Any picture (PNG, JPEG, WebP, GIF) as a server icon: a 64 × 64 PNG.
pub fn server_png(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(bytes.len() <= MAX_SOURCE, "That picture is too big.");
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    // A small file can still claim a huge picture.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let img = reader.decode()?.resize_to_fill(SERVER_SIZE, SERVER_SIZE, image::imageops::FilterType::Lanczos3);
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// An instance's picture as a server icon; `None` when it has none Hopper
/// can read.
pub fn instance_server_png(inst: &Instance) -> Option<Vec<u8>> {
    let icon = inst.icon.as_deref().filter(|i| !i.is_empty())?;
    let bytes = if icon.starts_with("http://") || icon.starts_with("https://") {
        crate::cf::agent().get(icon).call().ok()?.body_mut().with_config().limit(MAX_SOURCE as u64).read_to_vec().ok()?
    } else {
        std::fs::read(icon).ok()?
    };
    server_png(&bytes).ok()
}

/// Gives a server just made a picture: `own` when the player's app sent one,
/// else the instance's it was made from, else a made-up one. A picture that
/// came with the server's files stays. Best effort: none is fine too.
pub fn give_server_icon(root: &Path, own: Option<&[u8]>, inst: Option<&Instance>) {
    let path = root.join(SERVER_FILE);
    if path.exists() {
        return;
    }
    let png = own
        .and_then(|b| server_png(b).ok())
        .or_else(|| inst.and_then(instance_server_png))
        .or_else(|| designs(random_seed(), 1)[0].png(SERVER_SIZE).ok());
    let Some(png) = png else { return };
    // Never over a file that is there.
    let r = std::fs::File::create_new(&path).and_then(|mut f| f.write_all(&png));
    if let Err(e) = r {
        log::warn!("writing {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seed_makes_the_same_pngs() {
        let all = designs(7, 12);
        assert_eq!(all, designs(7, 12));
        assert_ne!(all, designs(8, 12));
        let symbols: std::collections::HashSet<_> = all.iter().map(|d| d.symbol()).collect();
        assert_eq!(symbols.len(), 12);
        let colours: std::collections::HashSet<_> = all.iter().take(8).map(|d| d.colour).collect();
        assert_eq!(colours.len(), 8);
        for colour in 0..COLOURS.len() {
            let img = image::load_from_memory(&Design { symbol: 0, colour }.png(64).unwrap()).unwrap().to_rgba8();
            assert_eq!(img.dimensions(), (64, 64));
            let [r, g, b] = COLOURS[colour];
            assert_eq!(img.get_pixel(0, 0).0, [r, g, b, 255]);
        }
    }

    #[test]
    fn every_symbol_draws_in_white() {
        for symbol in 0..SYMBOLS.len() {
            let png = Design { symbol, colour: 0 }.png(64).unwrap();
            let img = image::load_from_memory(&png).unwrap().to_rgba8();
            let white = img.pixels().filter(|p| p.0[..3].iter().all(|&c| c > 240)).count();
            assert!(white > 40, "{}: {white}", SYMBOLS[symbol].0);
        }
    }

    #[test]
    fn colours_carry_white() {
        let lin = |c: u8| {
            let c = c as f32 / 255.;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        for [r, g, b] in COLOURS {
            let l = 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
            assert!(1.05 / (l + 0.05) >= 4.5, "{r:02x}{g:02x}{b:02x}");
        }
    }

    #[test]
    fn a_new_server_gets_an_icon_and_keeps_one_it_has() {
        let dir = tempfile::tempdir().unwrap();
        let read = |d: &Path| std::fs::read(d.join(SERVER_FILE)).unwrap();
        let size = |b: &[u8]| image::load_from_memory(b).unwrap().to_rgba8().dimensions();
        // Nothing to go on: a made-up one.
        let a = dir.path().join("a");
        std::fs::create_dir(&a).unwrap();
        give_server_icon(&a, None, None);
        assert_eq!(size(&read(&a)), (64, 64));
        // What came with the files stays.
        std::fs::write(a.join(SERVER_FILE), b"from the pack").unwrap();
        give_server_icon(&a, None, None);
        assert_eq!(read(&a), b"from the pack");
        // The instance's picture, shrunk.
        let own = dir.path().join("own.png");
        let green = designs(1, 1)[0].png(SIZE).unwrap();
        std::fs::write(&own, &green).unwrap();
        let inst = Instance { icon: Some(own.to_string_lossy().into_owned()), ..Default::default() };
        let b = dir.path().join("b");
        std::fs::create_dir(&b).unwrap();
        give_server_icon(&b, None, Some(&inst));
        assert_eq!(read(&b), server_png(&green).unwrap());
        // A sent picture wins over the instance's; one that isn't a picture doesn't.
        let sent = designs(2, 1)[0].png(64).unwrap();
        for (name, bytes, want) in [("c", &sent[..], server_png(&sent).unwrap()), ("d", b"junk", server_png(&green).unwrap())] {
            let d = dir.path().join(name);
            std::fs::create_dir(&d).unwrap();
            give_server_icon(&d, Some(bytes), Some(&inst));
            assert_eq!(read(&d), want);
        }
    }

    #[test]
    fn a_new_instance_gets_an_icon() {
        let root = tempfile::tempdir().unwrap();
        let inst = crate::modpack::create(root.path(), "Fresh", "1.21.1", "").unwrap();
        let icon = PathBuf::from(inst.icon.unwrap());
        assert!(icon.starts_with(&inst.root));
        assert!(image::open(&icon).is_ok());
        // A copy keeps a picture of its own.
        let copy = crate::instance_ops::copy_into(&crate::instances::load(&inst.root).unwrap(), root.path(), &crate::jobs::Jobs::default().start("t")).unwrap();
        let copied = PathBuf::from(crate::instances::load(&copy).unwrap().icon.unwrap());
        assert!(copied.starts_with(&copy) && copied.is_file());
    }
}
