//! Cached remote images and animated clips, and the workers that fetch them.

use super::{Msg, Store};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A cached remote image.
#[derive(Clone)]
pub(super) enum Image {
    Loading,
    Ready(PathBuf),
    Failed,
}

/// How soon a wanted image is fetched: what is on screen first, then what
/// is about to be, then guesses at what will be opened next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    /// On screen now: a peek's gallery strip, the picture in the viewer.
    Now,
    /// Shows soon: a description's pictures, icons in lists.
    Soon,
    /// Warmed ahead in case it's opened (full-size gallery images): only
    /// [`LATER_WORKERS`] at a time, so they never hold up the others.
    Later,
}

/// Image workers; at most [`LATER_WORKERS`] of them on [`Lane::Later`].
const IMAGE_WORKERS: usize = 6;

const LATER_WORKERS: usize = 2;

/// Images waiting for a worker, by lane.
#[derive(Default)]
pub(super) struct ImageQueue {
    lanes: [std::collections::VecDeque<String>; 3],
    later_running: usize,
}

impl ImageQueue {
    fn lane_ix(l: Lane) -> usize {
        match l {
            Lane::Now => 0,
            Lane::Soon => 1,
            Lane::Later => 2,
        }
    }

    /// The next image a free worker takes, and whether it's a warm-up.
    fn take(&mut self) -> Option<(String, bool)> {
        for i in 0..2 {
            if let Some(u) = self.lanes[i].pop_front() {
                return Some((u, false));
            }
        }
        if self.later_running < LATER_WORKERS {
            let u = self.lanes[2].pop_front()?;
            self.later_running += 1;
            return Some((u, true));
        }
        None
    }

    /// Moves `url`, still waiting in a slower lane, up to `lane`.
    fn promote(&mut self, url: &str, lane: Lane) {
        let to = Self::lane_ix(lane);
        for i in to + 1..3 {
            if let Some(at) = self.lanes[i].iter().position(|u| u == url) {
                self.lanes[i].remove(at);
                self.lanes[to].push_back(url.to_string());
                return;
            }
        }
    }

    /// Takes the waiting ones of `urls` off the queue; returns those taken.
    fn cancel(&mut self, urls: &std::collections::HashSet<&str>) -> Vec<String> {
        let mut gone = Vec::new();
        for lane in &mut self.lanes {
            lane.retain(|u| {
                let keep = !urls.contains(u.as_str());
                if !keep {
                    gone.push(u.clone());
                }
                keep
            });
        }
        gone
    }
}

/// An image key wanted animated (see [`Store::want_anim`]).
pub(super) enum Anim {
    /// Waiting for the image itself to be cached.
    Waiting,
    Decoding,
    Ready(Arc<crate::anim::Clip>),
    /// One frame, too big, or failed: the still is shown.
    Still,
}

/// Decoded clips kept at once; the oldest goes (and frees its GPU copies).
const ANIMS_KEPT: usize = 12;

/// Small clips (logos, see `logos.rs`) kept at once, counted apart: a page
/// of results shows a dozen or two, and each is a few hundred KB.
const SMALL_ANIMS_KEPT: usize = 40;

/// Bytes of decoded page GIFs kept at once, and of logos. Each byte is held
/// twice once drawn (the frames here and their GPU copies), and a count alone
/// let a dozen long GIFs keep over a GB after a run of description pages.
const ANIMS_BUDGET: usize = 64 << 20;

const SMALL_ANIMS_BUDGET: usize = 16 << 20;

/// A clip no page has drawn for this long goes: a page that shows it again
/// decodes it again, which is far cheaper than keeping every GIF met.
const ANIM_LINGER: Duration = Duration::from_secs(20);

/// A clip drawn this recently is on screen, and never goes to make room:
/// it would only be decoded again on the next frame.
const ANIM_GRACE: Duration = Duration::from_secs(2);

/// How often ready clips are checked against [`ANIM_LINGER`].
const ANIM_SWEEP: Duration = Duration::from_secs(5);

/// Which ready clips go, given each one's key, bytes and how long since a
/// page drew it: any unseen for `linger`, then the longest unseen until at
/// most `kept` clips and `budget` bytes are left. None seen within `grace`.
fn anims_to_drop(
    clips: &[(String, usize, Duration)],
    kept: usize,
    budget: usize,
    grace: Duration,
    linger: Duration,
) -> Vec<String> {
    let (mut gone, mut left): (Vec<_>, Vec<_>) = clips.iter().partition(|c| c.2 >= linger);
    left.sort_by_key(|c| std::cmp::Reverse(c.2));
    let (mut count, mut bytes) = (left.len(), left.iter().map(|c| c.1).sum::<usize>());
    for c in left {
        if (count <= kept && bytes <= budget) || c.2 < grace {
            break;
        }
        gone.push(c);
        count -= 1;
        bytes -= c.1;
    }
    gone.into_iter().map(|c| c.0.clone()).collect()
}

/// Whether clip `key` is a small one (a logo), see [`SMALL_ANIMS_KEPT`].
fn small_anim(key: &str) -> bool {
    matches!(anim_parts(key).1, Some(w) if w <= crate::anim::LOGO.max_width)
}

/// Marks the key of a clip decoded big for the image viewer (see
/// [`Store::want_anim_view`]), apart from the page's copy of the same image.
pub(super) const VIEW_SUFFIX: &str = "#view";

/// The key of image `url`'s big clip for the image viewer.
pub fn view_key(url: &str) -> String {
    format!("{url}{VIEW_SUFFIX}")
}

/// What a clip key decodes: the URL, the width to show it at, and how big
/// it may get.
fn anim_parts(key: &str) -> (&str, Option<u32>, crate::anim::Limits) {
    match key.strip_suffix(VIEW_SUFFIX) {
        Some(url) => (url, None, crate::anim::VIEWER),
        None => {
            let (url, width) = hopper::imgcache::split_width(key);
            let small = width.is_some_and(|w| w <= crate::anim::LOGO.max_width);
            (url, width, if small { crate::anim::LOGO } else { crate::anim::PAGE })
        }
    }
}

/// Logs an image that failed at warn, once per URL: the list asks for the
/// same icon again on every scroll.
fn warn_once(url: &str, step: &str, e: &anyhow::Error) {
    static SEEN: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.get_or_insert_with(Default::default).insert(format!("{step}|{url}")) {
        log::warn!("image {url}: {step} failed: {e:#}");
    }
}

impl Store {
    /// The local file for an image URL once it is cached.
    pub fn image(&self, url: &str) -> Option<&Path> {
        match self.images.get(url) {
            Some(Image::Ready(p)) => Some(p),
            _ => None,
        }
    }

    /// Whether the image could not be fetched (gone, blocked, not a picture).
    /// Pages show its alt text instead of a blank gap.
    pub fn image_failed(&self, url: &str) -> bool {
        matches!(self.images.get(url), Some(Image::Failed))
    }

    /// The playable frames of image key `key`, once decoded (see
    /// [`Self::want_anim`]).
    pub fn anim(&self, key: &str) -> Option<&Arc<crate::anim::Clip>> {
        match self.anims.get(key) {
            Some(Anim::Ready(c)) => Some(c),
            _ => None,
        }
    }

    /// Whether image key `key` was asked for with [`Self::want_anim`].
    pub fn anim_known(&self, key: &str) -> bool {
        self.anims.contains_key(key)
    }

    /// Whether clip `key` is still on its way (downloading or decoding).
    pub fn anim_pending(&self, key: &str) -> bool {
        matches!(self.anims.get(key), Some(Anim::Waiting | Anim::Decoding))
    }

    /// Frames streamed clips have moved past, whose GPU copies can go
    /// (`window.drop_image`).
    pub fn take_shown_frames(&self) -> Vec<Arc<gpui_kit::RenderImage>> {
        self.anims
            .values()
            .filter_map(|a| match a {
                Anim::Ready(c) => Some(c.take_shown()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// Like [`Self::want_image`], and if it's an animated GIF or WebP also
    /// decodes its frames to play (others show a still, see the workers).
    pub fn want_anim(&mut self, key: &str) {
        self.want_anim_in(key, Lane::Soon);
    }

    /// [`Self::want_anim`] in `lane`; true when it queued the download (see
    /// [`Self::want_image_in`]).
    pub fn want_anim_in(&mut self, key: &str, lane: Lane) -> bool {
        if key.is_empty() {
            return false;
        }
        if self.anims.contains_key(key) {
            // Asked before: it may still be waiting, and is wanted sooner now.
            return self.want_image_in(key, lane);
        }
        let base = hopper::imgcache::split_width(key).0;
        let animated = hopper::imgcache::path_for(base)
            .is_some_and(|p| hopper::imgcache::maybe_animated(&p));
        if !animated {
            self.anims.insert(key.to_string(), Anim::Still);
            return self.want_image_in(key, lane);
        }
        self.anims.insert(key.to_string(), Anim::Waiting);
        match self.images.get(key) {
            Some(Image::Ready(_)) => {
                self.decode_anim(key.to_string());
                false
            }
            Some(Image::Failed) => {
                self.anims.insert(key.to_string(), Anim::Still);
                false
            }
            _ => self.want_image_in(key, lane),
        }
    }

    /// Like [`Self::want_anim`] for the image viewer: image `url` decoded
    /// big, as [`view_key`]. Let it go with [`Self::forget_anim`] once the
    /// viewer moves on.
    pub fn want_anim_view(&mut self, url: &str) {
        let key = view_key(url);
        if url.is_empty() || self.anims.contains_key(&key) {
            return;
        }
        let animated = hopper::imgcache::path_for(url).is_some_and(|p| hopper::imgcache::maybe_animated(&p));
        if !animated {
            self.anims.insert(key, Anim::Still);
            return self.want_image(url);
        }
        self.anims.insert(key.clone(), Anim::Waiting);
        match self.images.get(url) {
            Some(Image::Ready(_)) => self.decode_anim(key),
            Some(Image::Failed) => {
                self.anims.insert(key, Anim::Still);
            }
            _ => self.want_image(url),
        }
    }

    /// Lets go of clips no page shows any more, and of the least recently
    /// shown past [`ANIMS_KEPT`] / [`ANIMS_BUDGET`] (logos and page GIFs each
    /// against their own), freeing their GPU copies. A page still showing
    /// one asks for it again.
    pub(super) fn trim_anims(&mut self, cx: &mut App) {
        self.anims_ready.retain(|k| matches!(self.anims.get(k), Some(Anim::Ready(_))));
        for small in [false, true] {
            let clips: Vec<(String, usize, Duration)> = self
                .anims_ready
                .iter()
                .filter(|k| small_anim(k) == small)
                .filter_map(|k| match self.anims.get(k) {
                    Some(Anim::Ready(c)) => Some((k.clone(), c.bytes(), c.unseen_for())),
                    _ => None,
                })
                .collect();
            let (kept, budget) = if small { (SMALL_ANIMS_KEPT, SMALL_ANIMS_BUDGET) } else { (ANIMS_KEPT, ANIMS_BUDGET) };
            for key in anims_to_drop(&clips, kept, budget, ANIM_GRACE, ANIM_LINGER) {
                self.forget_anim(&key, cx);
            }
        }
    }

    /// Runs [`Self::trim_anims`] every [`ANIM_SWEEP`] while any clip is
    /// ready, so pages left behind free their GIFs without anything else
    /// happening.
    pub(super) fn sweep_anims(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ANIM_SWEEP).await;
                let more = this.update(cx, |s, cx| {
                    s.trim_anims(cx);
                    s.anim_sweep = !s.anims_ready.is_empty();
                    s.anim_sweep
                });
                if !matches!(more, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Drops clip `key` and frees its GPU copies.
    pub fn forget_anim(&mut self, key: &str, cx: &mut App) {
        self.anims_ready.retain(|k| k != key);
        if let Some(Anim::Ready(c)) = self.anims.remove(key) {
            for f in c.frames() {
                cx.drop_image(f, None);
            }
        }
    }

    /// Decodes the cached original of `key` on a thread.
    pub(super) fn decode_anim(&mut self, key: String) {
        self.anims.insert(key.clone(), Anim::Decoding);
        self.spawn(move || {
            let (base, width, limits) = anim_parts(&key);
            let clip = hopper::imgcache::cached(base)
                .ok_or_else(|| anyhow::anyhow!("not cached"))
                .and_then(|p| crate::anim::decode(&p, width, limits))
                .inspect_err(|e| log::debug!("animating {key}: {e:#}"))
                .ok()
                .flatten()
                .map(Arc::new);
            Msg::Anim { key, clip }
        });
    }

    /// [`Self::want_image`] for a long list in the order it is shown. Each
    /// look into the disk cache costs about 0.1 ms, which added up to a
    /// frozen window when a 1,000-mod pack's list opened: the first screenful
    /// is looked up now, the rest on other threads (their keys wait as
    /// loading until the answer comes, a few ms later).
    pub fn want_images_spread(&mut self, urls: &[String]) {
        const NOW: usize = 60;
        let mut rest: Vec<String> = Vec::new();
        for (i, url) in urls.iter().enumerate() {
            if i < NOW || url.is_empty() || self.images.contains_key(url.as_str()) {
                self.want_image(url);
            } else {
                // A held-back key, so the same one isn't looked up twice.
                self.images.insert(url.clone(), Image::Loading);
                rest.push(url.clone());
            }
        }
        if rest.is_empty() {
            return;
        }
        self.spawn(move || Msg::ImagesProbed(hopper::imgcache::cached_many(&rest)));
    }

    /// Starts caching `url` unless it is cached or on its way.
    pub fn want_image(&mut self, url: &str) {
        self.want_image_in(url, Lane::Soon);
    }

    /// [`Self::want_image`] ahead of everything else: it's on screen now.
    pub fn want_image_now(&mut self, url: &str) {
        self.want_image_in(url, Lane::Now);
    }

    /// Caches `url` in `lane`; one already waiting in a slower lane moves
    /// up. True when this queued it (so it can be called off, see
    /// [`Self::cancel_images`]).
    pub fn want_image_in(&mut self, url: &str, lane: Lane) -> bool {
        if url.is_empty() {
            return false;
        }
        if let Some(had) = self.images.get(url) {
            if matches!(had, Image::Loading) && lane != Lane::Later {
                let (queue, _) = &*self.image_queue;
                queue.lock().unwrap_or_else(|e| e.into_inner()).promote(url, lane);
            }
            return false;
        }
        let still = hopper::imgcache::cached(url).filter(|p| !hopper::imgcache::maybe_animated(p));
        if let Some(p) = still {
            crate::img_log::mark("disk", url);
            hopper::imgcache::touch(&p);
            self.images.insert(url.to_string(), Image::Ready(p));
            return false;
        }
        crate::img_log::want("want", url);
        self.images.insert(url.to_string(), Image::Loading);
        let (queue, ready) = &*self.image_queue;
        queue.lock().unwrap_or_else(|e| e.into_inner()).lanes[ImageQueue::lane_ix(lane)].push_back(url.to_string());
        ready.notify_one();
        true
    }

    /// Calls off those of `urls` not being fetched yet (a peek that was
    /// closed): they're forgotten, so asking again starts over.
    pub fn cancel_images(&mut self, urls: &[String]) {
        if urls.is_empty() {
            return;
        }
        let set: std::collections::HashSet<&str> = urls.iter().map(String::as_str).collect();
        let gone = {
            let (queue, _) = &*self.image_queue;
            queue.lock().unwrap_or_else(|e| e.into_inner()).cancel(&set)
        };
        for u in gone {
            crate::img_log::mark("cancel", &u);
            self.images.remove(&u);
            for key in [view_key(&u), u] {
                if matches!(self.anims.get(&key), Some(Anim::Waiting)) {
                    self.anims.remove(&key);
                }
            }
        }
    }

    /// Keeps the image cache to the size picked in Settings, after `delay`:
    /// the pictures used longest ago go, never an installed mod's icon.
    pub fn prune_images(&self, delay: Duration) {
        let Some(max) = hopper::imgcache::limit_bytes(self.settings.image_cache_gb) else {
            return;
        };
        let keep = hopper::imgcache::keep_set(
            self.instances.iter().flat_map(|i| i.addons.iter()).map(|a| a.icon.as_str()),
        );
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            hopper::imgcache::prune(max, &keep);
        });
    }

    /// Forgets the images found so far (the cache was cleared): lists ask
    /// for them again and they download anew.
    pub fn forget_images(&mut self, cx: &mut App) {
        self.images.retain(|_, v| matches!(v, Image::Loading));
        // Clips hold decoded frames and GPU copies of them: free those too,
        // or every GIF seen stays in the atlas until the app closes.
        let keys: Vec<String> = self.anims.keys().cloned().collect();
        for key in keys {
            self.forget_anim(&key, cx);
        }
        self.anims.clear();
        // Packs' logos and account heads show everywhere and are asked for
        // once, when read: ask again. Lists ask again when they show.
        let icons: Vec<String> = self.instances.iter().filter_map(|i| i.icon.clone()).collect();
        for url in icons {
            self.want_image(&url);
        }
        for a in self.accounts.list.clone() {
            match &a.skin_url {
                Some(u) => self.want_image(u),
                None => self.want_image(&a.fallback_avatar()),
            }
        }
    }

    /// A few threads fetch images from a queue, rather than a thread (and a
    /// connection) per image when a big pack opens. What's on screen goes
    /// first (see [`Lane`]).
    pub(super) fn start_image_workers(&self) {
        // A minute in: by then the lists on screen have marked their icons
        // as used, and none is cleared while the list is looking it up.
        self.prune_images(Duration::from_secs(60));
        for _ in 0..IMAGE_WORKERS {
            let (q, tx, wake) = (self.image_queue.clone(), self.tx.clone(), self.wake.clone());
            std::thread::spawn(move || {
                let (queue, ready) = &*q;
                loop {
                    let (url, later) = {
                        let mut list = queue.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(u) = list.take() {
                                break u;
                            }
                            list = ready.wait(list).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    // Animated icons show their first frame: GPUI redraws the
                    // whole window for every GIF frame on screen. A width
                    // in the key (`#w=156`) scales the copy down to it.
                    // A still or scaled copy that fails falls back to the
                    // downloaded file, so something shows rather than nothing.
                    let (base, width) = hopper::imgcache::split_width(&url);
                    let path = hopper::imgcache::fetch(base)
                        .map(|p| {
                            let p = hopper::imgcache::still(&p)
                                .inspect_err(|e| warn_once(&url, "still frame", e))
                                .unwrap_or(p);
                            match width {
                                Some(w) => hopper::imgcache::resized(&p, w)
                                    .inspect_err(|e| warn_once(&url, "resize", e))
                                    .unwrap_or(p),
                                None => p,
                            }
                        })
                        .inspect_err(|e| warn_once(&url, "download", e))
                        .ok();
                    if later {
                        queue.lock().unwrap_or_else(|e| e.into_inner()).later_running -= 1;
                        // A warm-up slot is free: a worker waiting on it can go.
                        ready.notify_one();
                    }
                    if tx.send(Msg::Image { url, path }).is_err() {
                        return;
                    }
                    wake();
                }
            });
        }
    }
}

#[cfg(test)]
mod anim_key_tests {
    use super::{anim_parts, small_anim, view_key};

    #[test]
    fn logos_are_small_clips_and_page_gifs_are_not() {
        assert!(small_anim("https://x/a.gif#w=128"));
        assert!(!small_anim("https://x/a.gif#w=400"));
        assert!(!small_anim("https://x/a.gif"));
        assert!(!small_anim(&view_key("https://x/a.gif")));
        assert_eq!(anim_parts("https://x/a.gif#w=128").2.max_width, crate::anim::LOGO.max_width);
        assert_eq!(anim_parts("https://x/a.gif#w=400").2.max_width, crate::anim::PAGE.max_width);
    }
}

#[cfg(test)]
mod anim_trim_tests {
    use super::anims_to_drop;
    use std::time::Duration;

    const MB: usize = 1 << 20;
    const GRACE: Duration = Duration::from_secs(2);
    const LINGER: Duration = Duration::from_secs(20);

    fn clip(key: &str, mb: usize, unseen_s: u64) -> (String, usize, Duration) {
        (key.to_string(), mb * MB, Duration::from_secs(unseen_s))
    }

    fn dropped(clips: &[(String, usize, Duration)], kept: usize, budget_mb: usize) -> Vec<String> {
        let mut d = anims_to_drop(clips, kept, budget_mb * MB, GRACE, LINGER);
        d.sort();
        d
    }

    #[test]
    fn a_few_small_clips_on_screen_all_stay() {
        let clips = [clip("a", 2, 0), clip("b", 3, 1), clip("c", 1, 10)];
        assert!(dropped(&clips, 12, 64).is_empty());
    }

    #[test]
    fn clips_no_page_drew_for_a_while_go_whatever_room_is_left() {
        let clips = [clip("old", 1, 20), clip("older", 1, 300), clip("shown", 1, 0)];
        assert_eq!(dropped(&clips, 12, 64), ["old", "older"]);
    }

    #[test]
    fn over_budget_the_longest_unseen_go_first() {
        // 120 MB of 40 MB clips against 64 MB: two go, the one drawn last stays.
        let clips = [clip("a", 40, 5), clip("b", 40, 15), clip("c", 40, 3)];
        assert_eq!(dropped(&clips, 12, 64), ["a", "b"]);
    }

    #[test]
    fn over_the_count_the_longest_unseen_go_first() {
        let clips: Vec<_> = (0..5).map(|i| clip(&format!("k{i}"), 1, 3 + i)).collect();
        assert_eq!(dropped(&clips, 3, 64), ["k3", "k4"]);
    }

    #[test]
    fn clips_on_screen_never_go_to_make_room() {
        // A page showing three 40 MB GIFs keeps them, over the budget.
        let clips = [clip("a", 40, 0), clip("b", 40, 1), clip("c", 40, 0), clip("gone", 40, 6)];
        assert_eq!(dropped(&clips, 12, 64), ["gone"]);
    }
}
