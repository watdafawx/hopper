//! Pictures (icons, Browse results, banners, gallery shots, the viewer's
//! image, server art) decoded at the size they are shown, and kept to a
//! memory budget.
//!
//! GPUI's `img(path)` decodes the whole file and keeps the decoded copy
//! (and its GPU copy) for as long as the app runs. A 256 px CurseForge
//! icon shown 40 px wide costs 256 KB of heap and as much video memory;
//! a 1,100-mod list that has been scrolled once holds about 280 MB of
//! them. [`source`] gives `img()` an image from this cache instead: decoded
//! no wider than the icon needs (see [`width_for`]) and, past
//! [`BUDGET`], the icons used longest ago are dropped (and their GPU copies
//! with `window.drop_image`). A dropped icon that is drawn again decodes
//! again from the file on a thread.

use gpui_kit::*;
use image::imageops::FilterType;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Decoded icons are kept up to this many bytes (a 128 px icon is 64 KB, so
/// about 1,500 of them).
pub const BUDGET: usize = 96 << 20;

/// What the pictures of Browse's cards and mod pages ([`Cat::Browse`],
/// [`Cat::Gallery`]) may hold apart from the rest: they come in hundreds
/// per search and are not looked at again once the page is left.
pub const WEB_BUDGET: usize = 40 << 20;

/// What each of the two may hold while Hopper is in the background: a
/// screenful, with the header art.
const AWAY_BUDGET: usize = 16 << 20;

/// Icons used within this long are never dropped: they are on screen, or were
/// a moment ago (a view GPUI reuses without drawing it again isn't asking).
const GRACE: Duration = Duration::from_secs(10);

/// The width to decode a picture shown `px` device pixels wide: `headroom`
/// times that (the GPU's own downscale from twice the size looks as crisp as
/// from the full file), in steps of 32 so a resized window or a zoom change
/// asks for few different sizes.
pub fn width_for_in(px: f32, headroom: f32) -> u32 {
    let want = (px.max(1.0) * headroom).ceil() as u32;
    want.div_ceil(32) * 32
}

/// [`width_for_in`] at the usual 2x.
#[cfg(test)]
pub fn width_for(px: f32) -> u32 {
    width_for_in(px, 2.0)
}

/// What a picture is for: they are counted (and the viewer's released) apart.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Cat {
    /// Mod, pack and instance icons in lists.
    Icons,
    /// Browse's result cards and category icons.
    Browse,
    /// An instance's or server's header art and its backdrop.
    Banner,
    /// The small screenshots under a mod's description.
    Gallery,
    /// The image viewer's picture; let go when it closes.
    Viewer,
    /// A server's picture in lists and its header.
    ServerArt,
}

impl Cat {
    pub const ALL: [Cat; 6] = [Cat::Icons, Cat::Browse, Cat::Banner, Cat::Gallery, Cat::Viewer, Cat::ServerArt];

    pub fn name(self) -> &'static str {
        match self {
            Cat::Icons => "icons",
            Cat::Browse => "browse",
            Cat::Banner => "banners",
            Cat::Gallery => "gallery",
            Cat::Viewer => "viewer",
            Cat::ServerArt => "server_art",
        }
    }

    /// Pictures shown close to their own size need no spare resolution;
    /// small ones are decoded at twice.
    fn headroom(self) -> f32 {
        match self {
            Cat::Viewer => 1.0,
            Cat::Banner | Cat::Gallery => 1.5,
            _ => 2.0,
        }
    }
}

/// How big a picture is shown.
#[derive(Clone, Copy)]
pub enum Want {
    /// Its width, in rems.
    Rems(Rems),
    /// Its width in logical pixels.
    Px(f32),
    /// A picture in a description, which gets at most this many logical
    /// pixels: decoded for exactly those, with nothing to spare (they are the
    /// big ones). 0 is "not measured yet": nothing is decoded.
    Shown(f32),
    /// As wide as the window.
    Window,
}

/// The width to decode a [`Want::Shown`] picture, at the window's `scale`.
/// Never fewer pixels than logical ones: running text sizes a picture by its
/// pixels, so a narrower copy would be drawn smaller.
fn shown_width(logical: f32, scale: f32) -> u32 {
    width_for_in(logical * scale.max(1.0), 1.0)
}

/// What is kept and how big it is; chooses what goes when it grows too big.
/// (Separate from the images so it can be tested.)
#[derive(Default)]
pub struct Lru {
    items: HashMap<(PathBuf, u32), (usize, Instant)>,
    bytes: usize,
}

impl Lru {
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Notes that `key` (of `size` bytes) is in use at `now`.
    pub fn touch(&mut self, key: &(PathBuf, u32), size: usize, now: Instant) {
        match self.items.get_mut(key) {
            Some(e) => e.1 = now,
            None => {
                self.bytes += size;
                self.items.insert(key.clone(), (size, now));
            }
        }
    }

    /// Forgets `key`.
    pub fn remove(&mut self, key: &(PathBuf, u32)) {
        if let Some((size, _)) = self.items.remove(key) {
            self.bytes -= size;
        }
    }

    /// The keys to drop so that at most `budget` bytes remain: the ones used
    /// longest ago first, none used within `grace` of `now`. They are
    /// forgotten here.
    pub fn evict(&mut self, budget: usize, now: Instant, grace: Duration) -> Vec<(PathBuf, u32)> {
        if self.bytes <= budget {
            return Vec::new();
        }
        let mut old: Vec<_> = self
            .items
            .iter()
            .filter(|(_, (_, at))| now.saturating_duration_since(*at) >= grace)
            .map(|(k, (size, at))| (*at, k.clone(), *size))
            .collect();
        old.sort_by_key(|(at, _, _)| *at);
        let mut gone = Vec::new();
        for (_, key, size) in old {
            if self.bytes <= budget {
                break;
            }
            self.items.remove(&key);
            self.bytes -= size;
            gone.push(key);
        }
        gone
    }
}

enum State {
    Loading,
    Ready(Arc<RenderImage>, Cat),
    Failed,
}

/// The icons, by file and decoded width. One for the whole app (see [`init`]).
pub struct Thumbs {
    shown: HashMap<(PathBuf, u32), State>,
    lru: Lru,
    /// The Browse and Gallery pictures, held to [`WEB_BUDGET`].
    web: Lru,
    me: WeakEntity<Thumbs>,
    /// Views to draw again for pictures that came in, and whether that
    /// redraw is on its way (see [`Thumbs::redraw_soon`]).
    redraw: HashSet<EntityId>,
    redraw_due: bool,
}

/// How often the budgets are checked with nothing drawing.
const SWEEP_EVERY: Duration = Duration::from_secs(15);

/// Pictures decoded this close together share one redraw.
const REDRAW_AFTER: Duration = Duration::from_millis(50);

struct Holder(Entity<Thumbs>);

impl gpui_kit::Global for Holder {}

/// Makes the app's icon cache.
pub fn init(cx: &mut App) {
    let e = cx.new(|cx| Thumbs { shown: HashMap::new(), lru: Lru::default(), web: Lru::default(), me: cx.entity().downgrade(), redraw: HashSet::new(), redraw_due: false });
    let weak = e.downgrade();
    cx.set_global(Holder(e));
    // The budget is otherwise held only when a picture is drawn or lands:
    // after leaving Browse nothing is, and its pictures would sit over it.
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(SWEEP_EVERY).await;
            let alive = weak.update(cx, |this, cx| this.trim(Instant::now(), None, cx));
            if alive.is_err() {
                break;
            }
        }
    })
    .detach();
}

/// `path` decoded no wider than `width` (never scaled up), as the BGRA
/// pixels GPUI draws.
pub fn decode(path: &Path, width: u32) -> anyhow::Result<RenderImage> {
    let mut buf = image::ImageReader::open(path)?.with_guessed_format()?.decode()?.into_rgba8();
    if buf.width() > width {
        let h = (buf.height() as u64 * width as u64 / buf.width() as u64).max(1) as u32;
        buf = image::imageops::resize(&buf, width, h, FilterType::CatmullRom);
    }
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Ok(RenderImage::new(vec![image::Frame::new(buf)]))
}

fn bytes_of(img: &RenderImage) -> usize {
    let s = img.size(0);
    s.width.0 as usize * s.height.0 as usize * 4
}

impl Thumbs {
    fn load(&mut self, cat: Cat, path: &Path, width: u32, window: &mut Window, cx: &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let key = (path.to_path_buf(), width);
        let now = Instant::now();
        match self.shown.get(&key) {
            Some(State::Ready(img, c)) => {
                let (img, c) = (img.clone(), *c);
                self.lru_of(c).touch(&key, bytes_of(&img), now);
                self.trim(now, Some(window), cx);
                Some(Ok(img))
            }
            Some(State::Loading) => None,
            Some(State::Failed) => Some(Err(ImageCacheError::Asset("icon can't be read".into()))),
            None => {
                self.shown.insert(key.clone(), State::Loading);
                let (view, me, path) = (window.current_view(), self.me.clone(), key.0.clone());
                let svg = cx.svg_renderer();
                cx.spawn(async move |cx| {
                    // Off the UI thread, the first look at the file too: it
                    // can take milliseconds (a hard disk, a virus scan).
                    let decoded = cx
                        .background_spawn(async move {
                            // A description can ask for dozens of full-size
                            // screenshots at once: two decode at a time.
                            static GALLERY: async_lock::Semaphore = async_lock::Semaphore::new(2);
                            let _permit = match cat {
                                Cat::Gallery => Some(GALLERY.acquire().await),
                                _ => None,
                            };
                            if hopper::imgcache::is_svg(&path) {
                                // As GPUI would draw it, but kept here: its
                                // own cache never lets a picture go.
                                anyhow::Ok(svg.render_single_frame(&std::fs::read(&path)?, 1.0)?)
                            } else {
                                decode(&path, width).map(Arc::new)
                            }
                        })
                        .await;
                    me.update(cx, |this, cx| {
                        match decoded {
                            Ok(img) => {
                                let now = Instant::now();
                                this.keep(key, img, cat, now);
                                // Pictures landing faster than they are
                                // looked at (a fast flip) never hit the
                                // cache, so the budget is held here too.
                                this.trim(now, None, cx);
                            }
                            Err(e) => {
                                log::debug!("icon {}: {e:#}", key.0.display());
                                this.shown.insert(key, State::Failed);
                            }
                        }
                        // The view that asked draws it.
                        this.redraw_soon(view, cx);
                    })
                    .ok();
                })
                .detach();
                None
            }
        }
    }

    /// Has `view` draw the pictures that came in for it. They land one by
    /// one as they decode: a page opening with dozens of new icons drew its
    /// whole list again for each, so the ones landing close together share
    /// a redraw.
    fn redraw_soon(&mut self, view: EntityId, cx: &mut Context<Self>) {
        self.redraw.insert(view);
        if std::mem::replace(&mut self.redraw_due, true) {
            return;
        }
        cx.spawn(async move |me, cx| {
            cx.background_executor().timer(REDRAW_AFTER).await;
            me.update(cx, |this, cx| {
                this.redraw_due = false;
                for v in std::mem::take(&mut this.redraw) {
                    App::notify(cx, v);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The widest copy of `path` already decoded, shown while the size asked
    /// for decodes: a resized panel keeps its pictures instead of blanking.
    fn stand_in(&mut self, path: &Path, now: Instant) -> Option<Arc<RenderImage>> {
        let (key, img, cat) = self
            .shown
            .iter()
            .filter_map(|(k, s)| match s {
                State::Ready(img, cat) if k.0 == path => Some((k, img, *cat)),
                _ => None,
            })
            .max_by_key(|(k, _, _)| k.1)
            .map(|(k, img, cat)| (k.clone(), img.clone(), cat))?;
        self.lru_of(cat).touch(&key, bytes_of(&img), now);
        Some(img)
    }

    /// Keeps a decoded picture, counted from now: one whose page was left
    /// before it decoded is never asked for again, and uncounted it would
    /// never be dropped.
    fn keep(&mut self, key: (PathBuf, u32), img: Arc<RenderImage>, cat: Cat, now: Instant) {
        self.lru_of(cat).touch(&key, bytes_of(&img), now);
        self.shown.insert(key, State::Ready(img, cat));
    }

    /// Which budget a picture of `cat` counts against.
    fn lru_of(&mut self, cat: Cat) -> &mut Lru {
        if matches!(cat, Cat::Browse | Cat::Gallery) { &mut self.web } else { &mut self.lru }
    }

    fn trim(&mut self, now: Instant, window: Option<&mut Window>, cx: &mut App) {
        self.trim_to(BUDGET, WEB_BUDGET, now, window, cx);
    }

    fn trim_to(&mut self, budget: usize, web: usize, now: Instant, mut window: Option<&mut Window>, cx: &mut App) {
        let mut gone = self.lru.evict(budget, now, GRACE);
        gone.extend(self.web.evict(web, now, GRACE));
        if gone.is_empty() {
            return;
        }
        for key in gone {
            if let Some(State::Ready(img, _)) = self.shown.remove(&key) {
                cx.drop_image(img, window.as_deref_mut());
            }
        }
        // A view GPUI reuses without drawing it again still points at the
        // dropped picture's place on the GPU, where the next one lands.
        cx.refresh_windows();
        // Their pixels are free heap now: give it back to Windows.
        hopper::heap::trim_soon();
    }
}

/// An image source for `img()`: the picture at `path`, of kind `cat`, decoded
/// for a display `want` wide at the window's scale. Plain `path` when there
/// is no cache. Animated files (GIF, WebP) are left to GPUI: they are
/// played, not shown still.
pub fn source_in(cat: Cat, path: &Path, want: Want, cx: &App) -> ImageSource {
    cache(cx).source(cat, path, want)
}

/// The app's picture cache, for code that makes image sources without an
/// `App` at hand (a text view's image callback).
#[derive(Clone)]
pub struct Cache(Option<Entity<Thumbs>>);

/// See [`Cache`].
pub fn cache(cx: &App) -> Cache {
    Cache(cx.try_global::<Holder>().map(|g| g.0.clone()))
}

impl Cache {
    /// [`source_in`].
    pub fn source(&self, cat: Cat, path: &Path, want: Want) -> ImageSource {
        source_with(self.0.clone(), cat, path, want)
    }
}

fn source_with(cache: Option<Entity<Thumbs>>, cat: Cat, path: &Path, want: Want) -> ImageSource {
    let plain = || ImageSource::Resource(Resource::Path(path.into()));
    let Some(cache) = cache else {
        return plain();
    };
    // GIFs aren't decoded here: GPUI plays them.
    if hopper::imgcache::maybe_animated(path) {
        return plain();
    }
    let path: PathBuf = path.to_path_buf();
    ImageSource::Custom(Arc::new(move |window, cx| {
        let scale = window.scale_factor();
        let sized = |px: f32| width_for_in(px * scale, cat.headroom());
        let width = match want {
            Want::Rems(r) => sized(f32::from(r.to_pixels(window.rem_size()))),
            Want::Px(p) => sized(p),
            Want::Shown(w) if w <= 0. => return None,
            Want::Shown(w) => shown_width(w, scale),
            Want::Window => sized(f32::from(window.viewport_size().width)),
        };
        cache.update(cx, |c, cx| {
            let loaded = c.load(cat, &path, width, window, cx);
            match want {
                Want::Shown(_) if loaded.is_none() => c.stand_in(&path, Instant::now()).map(Ok),
                _ => loaded,
            }
        })
    }))
}

/// Lets go of all but the pictures drawn last, for while nobody looks: what
/// is on screen stays, so coming back shows no blanks.
pub fn shrink(cx: &mut App) {
    let Some(cache) = cx.try_global::<Holder>().map(|g| g.0.clone()) else { return };
    cache.update(cx, |c, cx| c.trim_to(AWAY_BUDGET, AWAY_BUDGET, Instant::now(), None, cx));
}

/// Lets go of every picture of `cat` (and its GPU copy): the viewer closed.
pub fn release(cat: Cat, cx: &mut App) {
    let Some(cache) = cx.try_global::<Holder>().map(|g| g.0.clone()) else { return };
    let gone: Vec<Arc<RenderImage>> = cache.update(cx, |c, _| {
        let keys: Vec<_> = c
            .shown
            .iter()
            .filter(|(_, s)| matches!(s, State::Ready(_, k) if *k == cat))
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter()
            .filter_map(|k| {
                c.lru.remove(&k);
                c.web.remove(&k);
                match c.shown.remove(&k) {
                    Some(State::Ready(img, _)) => Some(img),
                    _ => None,
                }
            })
            .collect()
    });
    if !gone.is_empty() {
        // See `trim_to`.
        cx.refresh_windows();
    }
    for img in gone {
        cx.drop_image(img, None);
    }
}

/// How many pictures of each [`Cat`] are held, and their decoded bytes.
pub fn stats(cx: &App) -> Vec<(Cat, usize, usize)> {
    let mut out: Vec<(Cat, usize, usize)> = Cat::ALL.iter().map(|c| (*c, 0, 0)).collect();
    if let Some(h) = cx.try_global::<Holder>() {
        for s in h.0.read(cx).shown.values() {
            if let State::Ready(img, cat) = s {
                let row = out.iter_mut().find(|r| r.0 == *cat).expect("every Cat is listed");
                row.1 += 1;
                row.2 += bytes_of(img);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui_kit's own `test` macro would shadow #[test].
    use super::{Cat, GRACE, Lru, Thumbs, bytes_of, decode, shown_width, width_for, width_for_in};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn key(n: u32) -> (PathBuf, u32) {
        (PathBuf::from(format!("{n}.png")), 128)
    }

    #[test]
    fn a_picture_nobody_drew_is_counted_and_can_go() {
        let mut t = Thumbs { shown: Default::default(), lru: Lru::default(), web: Lru::default(), me: gpui_kit::WeakEntity::new_invalid(), redraw: Default::default(), redraw_due: false };
        let frame = image::Frame::new(image::RgbaImage::new(8, 8));
        let at = Instant::now();
        t.keep(key(1), Arc::new(gpui_kit::RenderImage::new(vec![frame])), Cat::Gallery, at);
        assert_eq!(t.web.bytes(), 8 * 8 * 4);
        assert_eq!(t.web.evict(0, at + Duration::from_secs(60), GRACE), vec![key(1)]);
    }

    #[test]
    fn width_steps_and_headroom() {
        assert_eq!(width_for(40.0), 96);
        assert_eq!(width_for(50.0), 128);
        assert_eq!(width_for(75.0), 160);
        assert_eq!(width_for(0.0), 32);
    }

    #[test]
    fn headroom_by_kind() {
        // A viewer picture is decoded at the size it is shown, an icon at twice.
        assert_eq!(width_for_in(1000.0, 1.0), 1024);
        assert_eq!(width_for_in(1000.0, 2.0), 2016);
        assert_eq!(width_for_in(200.0, 1.5), 320);
        assert_eq!(width_for_in(0.0, 1.0), 32);
    }

    #[test]
    fn a_description_picture_has_at_least_the_pixels_it_is_drawn_with() {
        assert_eq!(shown_width(768.0, 2.0), 1536);
        assert_eq!(shown_width(768.0, 1.25), 960);
        // Below 100% it still gets one per logical pixel, or it would lay out
        // smaller.
        assert_eq!(shown_width(768.0, 0.75), 768);
    }

    #[test]
    fn another_size_stands_in_while_one_decodes() {
        let mut t = Thumbs { shown: Default::default(), lru: Lru::default(), web: Lru::default(), me: gpui_kit::WeakEntity::new_invalid(), redraw: Default::default(), redraw_due: false };
        let at = Instant::now();
        let img = |w| Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(image::RgbaImage::new(w, 1))]));
        let path = PathBuf::from("a.png");
        assert!(t.stand_in(&path, at).is_none());
        t.keep((path.clone(), 8), img(8), Cat::Gallery, at);
        t.keep((path.clone(), 16), img(16), Cat::Gallery, at);
        t.keep((PathBuf::from("b.png"), 32), img(32), Cat::Gallery, at);
        assert_eq!(bytes_of(&t.stand_in(&path, at).unwrap()), 16 * 4);
    }

    #[test]
    fn removed_keys_free_their_bytes() {
        let mut l = Lru::default();
        let t = Instant::now();
        l.touch(&key(1), 100, t);
        l.touch(&key(2), 50, t);
        l.remove(&key(1));
        l.remove(&key(9));
        assert_eq!((l.len(), l.bytes()), (1, 50));
    }

    #[test]
    fn nothing_goes_under_the_budget() {
        let mut l = Lru::default();
        let t = Instant::now();
        for n in 0..10 {
            l.touch(&key(n), 100, t);
        }
        assert!(l.evict(1000, t + Duration::from_secs(60), GRACE).is_empty());
        assert_eq!((l.len(), l.bytes()), (10, 1000));
    }

    #[test]
    fn oldest_go_first_down_to_the_budget() {
        let mut l = Lru::default();
        let t = Instant::now();
        for n in 0..10 {
            l.touch(&key(n), 100, t + Duration::from_secs(n as u64));
        }
        // Icon 0 is touched again: it is now the newest.
        l.touch(&key(0), 100, t + Duration::from_secs(20));
        let gone = l.evict(600, t + Duration::from_secs(60), GRACE);
        assert_eq!(gone, vec![key(1), key(2), key(3), key(4)]);
        assert_eq!((l.len(), l.bytes()), (6, 600));
    }

    #[test]
    fn icons_used_a_moment_ago_stay_even_over_budget() {
        let mut l = Lru::default();
        let t = Instant::now();
        for n in 0..10 {
            l.touch(&key(n), 100, t);
        }
        // All used just now (on screen): none may go, however far over.
        assert!(l.evict(100, t + Duration::from_secs(1), GRACE).is_empty());
        assert_eq!(l.len(), 10);
        // Later they may.
        assert_eq!(l.evict(100, t + Duration::from_secs(30), GRACE).len(), 9);
    }

    #[test]
    fn decodes_no_wider_than_asked_and_never_scales_up() {
        let dir = std::env::temp_dir().join(format!("hopper-thumbs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.png");
        image::RgbaImage::from_pixel(256, 256, image::Rgba([10, 20, 30, 255])).save(&p).unwrap();
        let small = decode(&p, 96).unwrap();
        assert_eq!(bytes_of(&small), 96 * 96 * 4);
        let whole = decode(&p, 512).unwrap();
        assert_eq!(bytes_of(&whole), 256 * 256 * 4);
        std::fs::remove_dir_all(&dir).ok();
    }
}
