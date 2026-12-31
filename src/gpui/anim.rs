//! Animated GIFs and WebPs played at their own pace.
//!
//! GPUI's `img()` animates a GIF by redrawing its view on every display
//! frame (60–144 a second) while it is on screen. A [`Clip`] is the frames
//! as separate still images instead: a page shows the one for "now" and
//! redraws only when the frame changes (see [`Clip::wait_now`]), usually
//! 10–20 times a second.
//!
//! A small clip is decoded once and kept whole. A big one (a long 800px
//! GIF is hundreds of MB decoded) streams: a thread decodes a frame or two
//! ahead, looping, and frames that have been shown are handed back with
//! [`Clip::take_shown`] so the UI can free their GPU copies.

use gpui_kit::RenderImage;
use image::AnimationDecoder;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How big a clip may get, decoded.
#[derive(Clone, Copy)]
pub struct Limits {
    /// Frames are scaled down to this width at most.
    pub max_width: u32,
    /// Clips whose frames fit in this many bytes are decoded once and kept.
    pub keep_budget: usize,
    /// Streamed clips (big ones) are scaled down further: frames are
    /// decoded again each loop, and a smaller frame is cheaper at every step.
    pub stream_width: u32,
    /// A streamed clip keeps its frames compressed after the first loop, up
    /// to this many bytes; one that doesn't fit decodes the file every loop.
    pub stream_cache: usize,
}

/// GIFs in a page: many can be on screen and a dozen are kept, and the
/// description column is narrower than this.
pub const PAGE: Limits = Limits {
    max_width: 720,
    keep_budget: 48 << 20,
    stream_width: 560,
    stream_cache: 40 << 20,
};

/// Project logos in lists and headers (see `logos.rs`): small, and up to
/// a few dozen at once, so each is kept whole when it fits.
pub const LOGO: Limits = Limits {
    max_width: crate::logos::WIDTH,
    keep_budget: 16 << 20,
    stream_width: 96,
    stream_cache: 4 << 20,
};

/// The one GIF in the image viewer, shown big. It is freed when the viewer
/// moves on or closes, so it can take more.
pub const VIEWER: Limits = Limits {
    max_width: 1920,
    keep_budget: 192 << 20,
    stream_width: 1280,
    stream_cache: 128 << 20,
};
/// How often a stream that fell behind its decoder looks again.
const LATE_RETRY: Duration = Duration::from_millis(15);

pub struct Clip {
    inner: Inner,
    made: Instant,
    /// When a page last drew it, in ms after `made` (see [`Clip::unseen_for`]).
    seen: AtomicU64,
}

enum Inner {
    /// Every frame, decoded once.
    Kept {
        frames: Vec<Arc<RenderImage>>,
        /// When each frame ends, in ms from the start of the loop.
        ends: Vec<u64>,
        /// When playback started (when it was decoded).
        start: Instant,
    },
    Streamed(Mutex<Stream>),
}

struct Stream {
    /// Frames from the decoder thread, with how long each shows (ms).
    rx: Receiver<(Arc<RenderImage>, u64)>,
    current: Arc<RenderImage>,
    /// When `current` gives way to the next frame.
    due: Instant,
    /// Frames shown and replaced, waiting for [`Clip::take_shown`].
    shown: Vec<Arc<RenderImage>>,
}

impl Clip {
    fn new(inner: Inner) -> Self {
        Clip { inner, made: Instant::now(), seen: AtomicU64::new(0) }
    }

    fn kept(frames: Vec<Arc<RenderImage>>, ends: Vec<u64>) -> Self {
        Self::new(Inner::Kept { frames, ends, start: Instant::now() })
    }

    /// How long since a page last drew it (since it was made, if none has).
    /// The store lets clips go that no page shows any more.
    pub fn unseen_for(&self) -> Duration {
        let seen = Duration::from_millis(self.seen.load(Ordering::Relaxed));
        self.made.elapsed().saturating_sub(seen)
    }

    /// About how many bytes its frames take, decoded (and as much again on
    /// the GPU once drawn). A streamed clip holds the frame shown and the
    /// next one.
    pub fn bytes(&self) -> usize {
        let size = |f: &RenderImage| f.as_bytes(0).map_or(0, <[u8]>::len);
        match &self.inner {
            Inner::Kept { frames, .. } => frames.iter().map(|f| size(f)).sum(),
            Inner::Streamed(s) => size(&s.lock().unwrap_or_else(|e| e.into_inner()).current) * 2,
        }
    }

    /// The frame to show now.
    pub fn frame_now(&self) -> Arc<RenderImage> {
        self.seen.store(now_ms(self.made), Ordering::Relaxed);
        match &self.inner {
            Inner::Kept { frames, ends, start } => {
                frames[index_at(ends, now_ms(*start))].clone()
            }
            Inner::Streamed(s) => {
                let mut s = s.lock().unwrap_or_else(|e| e.into_inner());
                s.advance();
                s.current.clone()
            }
        }
    }

    /// How long until the frame shown now changes.
    pub fn wait_now(&self) -> Duration {
        match &self.inner {
            Inner::Kept { ends, start, .. } => wait_at(ends, now_ms(*start)),
            Inner::Streamed(s) => {
                let s = s.lock().unwrap_or_else(|e| e.into_inner());
                s.due.saturating_duration_since(Instant::now()).max(LATE_RETRY)
            }
        }
    }

    /// Frames no longer shown, whose GPU copies can go. Kept clips reuse
    /// theirs, so only a streamed one has any.
    pub fn take_shown(&self) -> Vec<Arc<RenderImage>> {
        match &self.inner {
            Inner::Kept { .. } => Vec::new(),
            Inner::Streamed(s) => {
                std::mem::take(&mut s.lock().unwrap_or_else(|e| e.into_inner()).shown)
            }
        }
    }

    /// Every frame it holds, to free when the clip goes.
    pub fn frames(&self) -> Vec<Arc<RenderImage>> {
        match &self.inner {
            Inner::Kept { frames, .. } => frames.clone(),
            Inner::Streamed(s) => {
                let s = s.lock().unwrap_or_else(|e| e.into_inner());
                s.shown.iter().cloned().chain([s.current.clone()]).collect()
            }
        }
    }
}

impl Stream {
    /// Moves on to every frame whose time has come that the decoder has
    /// ready. One that is late is skipped to, not played catch-up.
    fn advance(&mut self) {
        let now = Instant::now();
        while now >= self.due {
            match self.rx.try_recv() {
                Ok((img, ms)) => {
                    self.shown.push(std::mem::replace(&mut self.current, img));
                    let next = self.due + Duration::from_millis(ms);
                    self.due = if next < now { now + Duration::from_millis(ms) } else { next };
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }
}

fn now_ms(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64
}

fn index_at(ends: &[u64], ms: u64) -> usize {
    let total = ends.last().copied().unwrap_or(1).max(1);
    ends.partition_point(|&e| e <= ms % total).min(ends.len().saturating_sub(1))
}

fn wait_at(ends: &[u64], ms: u64) -> Duration {
    let total = ends.last().copied().unwrap_or(1).max(1);
    let end = ends[index_at(ends, ms)];
    Duration::from_millis(end.saturating_sub(ms % total).max(1))
}

/// A frame delay as browsers treat it: under 20 ms means 100 ms.
fn delay_ms(d: image::Delay) -> u64 {
    let (n, den) = d.numer_denom_ms();
    let ms = (n as u64) / (den.max(1) as u64);
    if ms < 20 { 100 } else { ms }
}

/// The largest animation canvas decoded, in pixels (4096x4096).
const MAX_CANVAS_PX: u64 = 4096 * 4096;

/// The frames of the GIF or animated WebP at `path`, decoded and ready to
/// upload: scaled to at most `max` wide, BGRA as GPUI wants.
fn frames(
    path: &Path,
    max: u32,
) -> anyhow::Result<Option<impl Iterator<Item = anyhow::Result<(Arc<RenderImage>, u64)>>>> {
    use image::ImageDecoder;
    use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
    // Every frame gets a canvas of the image's full size, and these decoders
    // set no limit: a GIF claiming 65535x65535 would ask for 17 GB.
    let fits = |(w, h): (u32, u32)| {
        anyhow::ensure!(w as u64 * h as u64 <= MAX_CANVAS_PX, "{w}x{h} is too big to play");
        Ok(())
    };
    let reader = std::io::BufReader::new(std::fs::File::open(path)?);
    let frames = match image::ImageFormat::from_path(path)? {
        image::ImageFormat::Gif => {
            let d = GifDecoder::new(reader)?;
            fits(d.dimensions())?;
            d.into_frames()
        }
        image::ImageFormat::WebP => {
            let mut d = WebPDecoder::new(reader)?;
            if !d.has_animation() {
                return Ok(None);
            }
            fits(d.dimensions())?;
            d.set_background_color(image::Rgba([0, 0, 0, 0]))?;
            d.into_frames()
        }
        _ => return Ok(None),
    };
    Ok(Some(frames.map(move |frame| {
        let frame = frame?;
        let ms = delay_ms(frame.delay());
        let mut buf = frame.into_buffer();
        if buf.width() > max {
            let h = (buf.height() as u64 * max as u64 / buf.width() as u64).max(1) as u32;
            // Box averaging: several times faster than a filtered resize,
            // and every frame of a stream goes through it.
            buf = image::imageops::thumbnail(&buf, max, h);
        }
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        Ok((Arc::new(RenderImage::new(vec![image::Frame::new(buf)])), ms))
    })))
}

/// Page-sized clips decoded at once. Each decodes up to its `keep_budget`
/// of frames before it knows whether to keep them or stream: a fast flip
/// through project pages started a dozen and the heap peaked 230 MB above
/// what the clips kept.
const BIG_DECODERS: usize = 2;

/// Holds one of the [`BIG_DECODERS`] places while a big clip decodes.
struct BigDecode;

fn big_gate() -> &'static (Mutex<usize>, std::sync::Condvar) {
    static GATE: std::sync::OnceLock<(Mutex<usize>, std::sync::Condvar)> = std::sync::OnceLock::new();
    GATE.get_or_init(Default::default)
}

impl BigDecode {
    /// Waits for a place (the caller is a decoder thread, never the UI's).
    fn wait() -> BigDecode {
        let (busy, free) = big_gate();
        let mut n = busy.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= BIG_DECODERS {
            n = free.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        *n += 1;
        BigDecode
    }
}

impl Drop for BigDecode {
    fn drop(&mut self) {
        let (busy, free) = big_gate();
        *busy.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        free.notify_one();
    }
}

/// The GIF or WebP at `path` to play, no wider than `width` (or
/// `limits.max_width`). `None` when it has a single frame.
pub fn decode(path: &Path, width: Option<u32>, limits: Limits) -> anyhow::Result<Option<Clip>> {
    // Logos are small and quick: they never wait behind a page's GIFs.
    let _place = (limits.keep_budget >= PAGE.keep_budget).then(BigDecode::wait);
    let max = width.unwrap_or(limits.max_width).clamp(1, limits.max_width);
    let Some(mut all) = frames(path, max)? else { return Ok(None) };
    let (mut out, mut ends, mut bytes, mut at) = (Vec::new(), Vec::new(), 0usize, 0u64);
    for f in &mut all {
        // A GIF cut off by the download cap ends where the cut is.
        let (img, ms) = match f {
            Ok(f) => f,
            Err(_) if !out.is_empty() => break,
            Err(e) => return Err(e),
        };
        bytes += img.as_bytes(0).map_or(0, <[u8]>::len);
        if bytes > limits.keep_budget {
            // Release the trial frames and decoder canvas before the
            // streaming decoder allocates another full-size canvas.
            drop((out, img, all));
            return stream(path.to_path_buf(), max.min(limits.stream_width), limits.stream_cache);
        }
        at += ms;
        ends.push(at);
        out.push(img);
    }
    Ok((out.len() >= 2).then(|| Clip::kept(out, ends)))
}

/// A clip whose frames a thread decodes as they're needed, looping.
fn stream(path: PathBuf, max: u32, cache: usize) -> anyhow::Result<Option<Clip>> {
    // The frame showing plus one ready: little memory, no stutter.
    let (tx, rx) = sync_channel(1);
    std::thread::Builder::new()
        .name("gif".into())
        .spawn(move || decode_loop(&path, max, cache, &tx))?;
    let Ok((current, ms)) = rx.recv() else {
        anyhow::bail!("no frames");
    };
    let due = Instant::now() + Duration::from_millis(ms);
    Ok(Some(Clip::new(Inner::Streamed(Mutex::new(Stream { rx, current, due, shown: Vec::new() })))))
}

/// A decoded frame kept LZ4-compressed: BGRA pixels, size, and how long
/// it shows (ms). The pixels are stored XORed with the frame before, which
/// is mostly zeros (most of a GIF stays put from frame to frame) and packs
/// several times smaller, so long clips fit the cache too.
struct Packed {
    bytes: Vec<u8>,
    w: u32,
    h: u32,
    ms: u64,
}

impl Packed {
    /// Packs `img` against `prev`, the pixels of the frame packed before it
    /// (empty for the first), which become `img`'s.
    fn pack(img: &RenderImage, ms: u64, prev: &mut Vec<u8>) -> Option<Self> {
        let size = img.size(0);
        let raw = img.as_bytes(0)?;
        if prev.len() != raw.len() {
            *prev = vec![0; raw.len()];
        }
        xor(prev, raw);
        let bytes = lz4_flex::compress_prepend_size(prev);
        prev.copy_from_slice(raw);
        Some(Packed { bytes, w: size.width.0 as u32, h: size.height.0 as u32, ms })
    }

    /// Unpacks against `prev`, the pixels of the frame unpacked before it
    /// (empty for the first), which become this frame's.
    fn unpack(&self, prev: &mut Vec<u8>) -> Option<(Arc<RenderImage>, u64)> {
        let mut raw = lz4_flex::decompress_size_prepended(&self.bytes).ok()?;
        if prev.len() == raw.len() {
            xor(&mut raw, prev);
        }
        prev.clone_from(&raw);
        let buf = image::RgbaImage::from_raw(self.w, self.h, raw)?;
        Some((Arc::new(RenderImage::new(vec![image::Frame::new(buf)])), self.ms))
    }
}

fn xor(into: &mut [u8], with: &[u8]) {
    into.iter_mut().zip(with).for_each(|(a, b)| *a ^= b);
}

/// Sends the frames of `path` round and round until the clip is dropped
/// (the send fails). A frame that won't decode ends the loop there (a GIF
/// cut off by the download cap); one before any frame ends playback.
///
/// The first loop decodes the file and keeps each frame compressed (up to
/// `cache` bytes); later loops unpack those, which costs a fraction of
/// decoding a big GIF again.
fn decode_loop(path: &Path, max: u32, cache: usize, tx: &SyncSender<(Arc<RenderImage>, u64)>) {
    let mut packed: Option<Vec<Packed>> = Some(Vec::new());
    loop {
        if let Some(frames) = packed.as_ref().filter(|p| !p.is_empty()) {
            let mut prev = Vec::new();
            for f in frames {
                let Some(frame) = f.unpack(&mut prev) else { return };
                if tx.send(frame).is_err() {
                    return;
                }
            }
            continue;
        }
        let Ok(Some(all)) = frames(path, max) else { return };
        let mut sent = 0;
        let mut kept = 0usize;
        let mut prev = Vec::new();
        for f in all {
            let Ok(frame) = f.inspect_err(|e| log::debug!("gif {}: {e:#}", path.display())) else {
                break;
            };
            if let Some(p) = packed.as_mut() {
                match Packed::pack(&frame.0, frame.1, &mut prev) {
                    Some(pk) if kept + pk.bytes.len() <= cache => {
                        kept += pk.bytes.len();
                        p.push(pk);
                    }
                    _ => packed = None,
                }
            }
            if tx.send(frame).is_err() {
                return;
            }
            sent += 1;
        }
        if sent == 0 {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gif(dir: &Path, delays: &[u32], w: u32) -> std::path::PathBuf {
        use image::codecs::gif::{GifEncoder, Repeat};
        let path = dir.join(format!("a{w}-{}.gif", delays.len()));
        let mut enc = GifEncoder::new(std::fs::File::create(&path).unwrap());
        enc.set_repeat(Repeat::Infinite).unwrap();
        for (i, &d) in delays.iter().enumerate() {
            let px = image::RgbaImage::from_pixel(w, 2, image::Rgba([i as u8 * 80, 0, 0, 255]));
            let delay = image::Delay::from_numer_denom_ms(d, 1);
            enc.encode_frame(image::Frame::from_parts(px, 0, 0, delay)).unwrap();
        }
        drop(enc);
        path
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-anim-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_viewer_decodes_wider_than_a_page() {
        let dir = dir("viewer");
        let path = gif(&dir, &[100, 100], 1000);
        let page = decode(&path, None, PAGE).unwrap().unwrap();
        assert_eq!(page.frame_now().size(0).width.0, 720);
        let big = decode(&path, None, VIEWER).unwrap().unwrap();
        assert_eq!(big.frame_now().size(0).width.0, 1000);
    }

    #[test]
    fn frames_follow_their_delays() {
        let dir = dir("kept");
        // 10 ms counts as 100 ms, as in browsers.
        let clip = decode(&gif(&dir, &[50, 200, 10], 4), None, PAGE).unwrap().unwrap();
        let Inner::Kept { ends, frames, .. } = &clip.inner else { panic!("small clips are kept") };
        assert_eq!(ends, &vec![50, 250, 350]);
        assert_eq!(index_at(ends, 0), 0);
        assert_eq!(index_at(ends, 49), 0);
        assert_eq!(index_at(ends, 50), 1);
        assert_eq!(index_at(ends, 300), 2);
        assert_eq!(index_at(ends, 350), 0, "loops");
        assert_eq!(wait_at(ends, 60), Duration::from_millis(190));
        assert_eq!(frames.len(), 3);
        // Wide frames shrink to the width asked for.
        let wide = decode(&gif(&dir, &[100, 100], 40), Some(10), PAGE).unwrap().unwrap();
        assert_eq!(wide.frame_now().size(0).width.0, 10);
        // One frame: nothing to play.
        assert!(decode(&gif(&dir, &[100], 4), None, PAGE).unwrap().is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn cut_off_gifs_play_what_they_have() {
        let dir = dir("cut");
        let full = gif(&dir, &[100, 100, 100, 100], 40);
        let bytes = std::fs::read(&full).unwrap();
        let cut = dir.join("cut.gif");
        std::fs::write(&cut, &bytes[..bytes.len() * 3 / 4]).unwrap();
        let clip = decode(&cut, None, PAGE).unwrap().unwrap();
        let Inner::Kept { frames, .. } = &clip.inner else { panic!("small clips are kept") };
        assert!((2..4).contains(&frames.len()), "{} frames", frames.len());
        // Streamed, it loops over the same part.
        let s = decode(&cut, None, Limits { keep_budget: 1, ..PAGE }).unwrap().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        s.frame_now();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn packed_frames_unpack_to_the_same_pixels() {
        let frame = |seed: u8| {
            let buf = image::RgbaImage::from_fn(5, 3, |x, y| {
                image::Rgba([seed, (x as u8).wrapping_mul(seed), y as u8, if x == 2 { seed } else { 255 }])
            });
            RenderImage::new(vec![image::Frame::new(buf)])
        };
        let frames = [frame(1), frame(7), frame(7), frame(200)];
        let mut prev = Vec::new();
        let packed: Vec<Packed> = frames.iter().map(|f| Packed::pack(f, 50, &mut prev).unwrap()).collect();
        // Twice round, as a looping clip unpacks them.
        for _ in 0..2 {
            let mut prev = Vec::new();
            for (f, p) in frames.iter().zip(&packed) {
                let (img, ms) = p.unpack(&mut prev).unwrap();
                assert_eq!(img.as_bytes(0), f.as_bytes(0));
                assert_eq!(ms, 50);
            }
        }
    }

    #[test]
    fn big_clips_stream_and_hand_back_shown_frames() {
        let dir = dir("stream");
        // Three 4x2 frames are 96 bytes: over a 40 byte budget.
        let clip = decode(&gif(&dir, &[20, 20, 20], 4), None, Limits { keep_budget: 40, ..PAGE }).unwrap().unwrap();
        assert!(matches!(clip.inner, Inner::Streamed(_)));
        let first = clip.frame_now();
        assert!(clip.take_shown().is_empty());
        // Frames come round and round; each one replaced is handed back once.
        let mut seen = 0;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(25));
            if !Arc::ptr_eq(&clip.frame_now(), &first) {
                seen += 1;
            }
        }
        assert!(seen > 0, "it moves on");
        let shown = clip.take_shown();
        assert!(shown.len() >= 4, "it loops: {} shown", shown.len());
        assert!(clip.take_shown().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn big_clips_decode_a_couple_at_a_time() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (now, most) = (now.clone(), most.clone());
                std::thread::spawn(move || {
                    let _place = BigDecode::wait();
                    let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                    now.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        let most = most.load(Ordering::SeqCst);
        assert!((1..=BIG_DECODERS).contains(&most), "{most} at once");
    }
}
