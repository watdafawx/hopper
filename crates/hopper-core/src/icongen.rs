//! Made-up instance icons: a white symbol on a solid colour, picked by a seed.
//!
//! The symbols are Lucide icons (ISC licence, `assets/icongen/LICENSE-LUCIDE`).

use std::hash::{BuildHasher as _, Hasher as _};
use std::path::{Path, PathBuf};

use resvg::{tiny_skia, usvg};

/// The size an instance's icon is saved at.
pub const SIZE: u32 = 256;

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
