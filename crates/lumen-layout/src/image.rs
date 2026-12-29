//! Images layout sizes and paints, and the pixels kept for them.
//!
//! A decoded image takes four bytes a pixel, often far more than the page shows: photos are
//! served at several times the size they are drawn at, and most of a long page is outside the
//! viewport. An image made from encoded bytes ([`LayoutImage::encoded`]) therefore keeps only
//! what the last frame drew:
//!
//! - it is decoded when a frame first draws it, not when it arrives;
//! - it keeps the smallest power-of-two reduction of its natural size that still covers the
//!   size drawn, so a photo drawn at a quarter of its size keeps a sixteenth of its pixels;
//! - a frame that does not draw it releases its pixels, and the next one that does decodes it
//!   again from the encoded bytes.
//!
//! Decoding a photo takes long enough to hold up a frame, so a frame that paints an image near
//! the viewport, but not in it yet, starts decoding it on a background thread
//! ([`LayoutImage::prefetch`]). By the time the page scrolls it into view the pixels are there;
//! if they are not, the frame waits for the decode already under way, so what a frame draws
//! does not depend on timing. One worker thread decodes them in turn; at most
//! [`MAX_BACKGROUND_DECODES`] wait or run at once, holding at most
//! [`MAX_BACKGROUND_DECODE_BYTES`] of decoded pixels between them.
//!
//! Layout always uses the natural size. Images given as pixels ([`LayoutImage::new`]: SVG
//! rasterizations, canvases, tests) keep them as they are.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use lumen_display::SharedPixels;
use lumen_error::LumenError;
use lumen_limits::{MemoryReservation, ResourceLimits};

/// Decodes encoded image bytes.
pub type ImageDecoder = fn(&[u8], &ResourceLimits) -> Result<DecodedPixels, LumenError>;

/// What an [`ImageDecoder`] returns.
#[derive(Debug)]
pub struct DecodedPixels {
    pub width: u32,
    pub height: u32,
    /// RGBA8 pixels of that size.
    pub pixels: Vec<u8>,
    /// Counts the pixels as memory of the images being decoded, until they are reduced to the
    /// size drawn. `None` when the decoder does not account for its memory.
    pub memory: Option<MemoryReservation<'static>>,
}

impl From<(u32, u32, Vec<u8>)> for DecodedPixels {
    fn from((width, height, pixels): (u32, u32, Vec<u8>)) -> Self {
        Self {
            width,
            height,
            pixels,
            memory: None,
        }
    }
}

/// An image asset supplied to layout for `<img>` sizing and painting, CSS backgrounds and
/// list markers.
#[derive(Debug, Clone)]
pub struct LayoutImage {
    /// Natural width, in pixels.
    pub width: u32,
    /// Natural height, in pixels.
    pub height: u32,
    pixels: Arc<ImagePixels>,
}

#[derive(Debug)]
struct ImagePixels {
    source: Option<EncodedImage>,
    state: Mutex<PixelState>,
}

struct EncodedImage {
    bytes: Arc<[u8]>,
    decode: ImageDecoder,
    limits: ResourceLimits,
}

impl std::fmt::Debug for EncodedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncodedImage")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct PixelState {
    kept: Option<Kept>,
    /// A decode running on a background thread.
    pending: Option<Arc<PendingDecode>>,
    /// Whether the frame being painted drew the image, or started decoding it.
    used: bool,
}

/// Decodes running on background threads, across all images.
/// The decodes running on background threads and the bytes of pixels they hold.
static BACKGROUND_DECODES: Mutex<(usize, usize)> = Mutex::new((0, 0));
/// At most this many images wait for or go through the decode worker at once.
pub const MAX_BACKGROUND_DECODES: usize = 4;
/// At most this many bytes of pixels are held by background decodes at once: a decode holds
/// the image at its natural size before reducing it. One image larger than this decodes on its
/// own, when no other does.
pub const MAX_BACKGROUND_DECODE_BYTES: usize = 16 * 1024 * 1024;

/// An image the decode worker decodes ahead of the frame that draws it.
struct DecodeJob {
    source: EncodedImage,
    natural: (u32, u32),
    target: (u32, u32),
    pending: Arc<PendingDecode>,
    log_dir: Option<std::path::PathBuf>,
    /// Its place among the decodes under way, given back once it is done.
    _slot: DecodeSlot,
}

/// The thread that decodes images ahead of the frames that draw them, started with the first
/// such image. One thread, kept for the process, decodes them one after another: the memory a
/// decode frees is the next one's, where a thread for each image would leave each its own.
/// `None` when the thread could not start.
fn decode_worker() -> Option<&'static std::sync::mpsc::SyncSender<DecodeJob>> {
    static WORKER: std::sync::OnceLock<Option<std::sync::mpsc::SyncSender<DecodeJob>>> =
        std::sync::OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (sender, jobs) = std::sync::mpsc::sync_channel::<DecodeJob>(MAX_BACKGROUND_DECODES);
            std::thread::Builder::new()
                .name("lumen-image-decode".into())
                .spawn(move || {
                    for job in jobs {
                        lumen_error::set_thread_log_dir_override(job.log_dir.clone());
                        // Finishes even if decoding panics, so a frame never waits forever.
                        let pixels = std::panic::catch_unwind(|| {
                            decode_at(&job.source, job.natural, job.target)
                        })
                        .ok()
                        .flatten();
                        job.pending.finish(pixels);
                    }
                })
                .ok()
                .map(|_| sender)
        })
        .as_ref()
}

/// Pixels a background thread decodes at `width` x `height`.
#[derive(Debug)]
struct PendingDecode {
    width: u32,
    height: u32,
    /// `None` while decoding; then the pixels, or `None` when the decode failed.
    result: Mutex<Option<Option<Vec<u8>>>>,
    done: Condvar,
}

impl PendingDecode {
    /// Waits for the decode and takes its pixels.
    fn wait(&self) -> Option<Vec<u8>> {
        let mut result = self.result.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(pixels) = result.take() {
                return pixels;
            }
            result = self
                .done
                .wait(result)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn finish(&self, pixels: Option<Vec<u8>>) {
        *self.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(pixels);
        self.done.notify_all();
    }
}

/// Counts a background decode while it runs, even if the decoder panics.
struct DecodeSlot {
    bytes: usize,
}

impl DecodeSlot {
    /// A place for a decode that holds `bytes`, when the decodes running leave one.
    fn take(bytes: usize) -> Option<Self> {
        let mut running = BACKGROUND_DECODES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (count, held) = *running;
        if !admits(count, held, bytes) {
            return None;
        }
        *running = (count + 1, held.saturating_add(bytes));
        Some(Self { bytes })
    }
}

/// Whether one more decode holding `bytes` may start while `count` decodes hold `held`.
fn admits(count: usize, held: usize, bytes: usize) -> bool {
    let fits = held
        .checked_add(bytes)
        .is_some_and(|total| total <= MAX_BACKGROUND_DECODE_BYTES);
    count < MAX_BACKGROUND_DECODES && (fits || count == 0)
}

impl Drop for DecodeSlot {
    fn drop(&mut self) {
        let mut running = BACKGROUND_DECODES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *running = (
            running.0.saturating_sub(1),
            running.1.saturating_sub(self.bytes),
        );
    }
}

#[derive(Debug, Clone)]
struct Kept {
    width: u32,
    height: u32,
    pixels: SharedPixels,
}

impl PartialEq for LayoutImage {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && (Arc::ptr_eq(&self.pixels, &other.pixels)
                || self.rgba_pixels() == other.rgba_pixels())
    }
}

impl Eq for LayoutImage {}

impl LayoutImage {
    /// An image whose pixels are given: `width * height` RGBA8 pixels, kept as they are.
    #[must_use]
    pub fn new(width: u32, height: u32, rgba_pixels: impl Into<SharedPixels>) -> Self {
        Self {
            width,
            height,
            pixels: Arc::new(ImagePixels {
                source: None,
                state: Mutex::new(PixelState {
                    kept: Some(Kept {
                        width,
                        height,
                        pixels: rgba_pixels.into(),
                    }),
                    pending: None,
                    used: false,
                }),
            }),
        }
    }

    /// An image of natural size `width` x `height` decoded from `bytes` by `decode` when a
    /// frame draws it. `decoded`, when given, holds pixels of the natural size already decoded:
    /// they serve until a frame draws the image smaller or does not draw it.
    #[must_use]
    pub fn encoded(
        width: u32,
        height: u32,
        bytes: Arc<[u8]>,
        decode: ImageDecoder,
        limits: &ResourceLimits,
        decoded: Option<SharedPixels>,
    ) -> Self {
        Self {
            width,
            height,
            pixels: Arc::new(ImagePixels {
                source: Some(EncodedImage {
                    bytes,
                    decode,
                    limits: *limits,
                }),
                state: Mutex::new(PixelState {
                    kept: decoded.map(|pixels| Kept {
                        width,
                        height,
                        pixels,
                    }),
                    pending: None,
                    used: false,
                }),
            }),
        }
    }

    /// The largest size of the pixels the image keeps: its natural size, or for an encoded
    /// image wider or taller than the limits allow, the reduction of it that fits them.
    #[must_use]
    pub fn pixel_size(&self) -> (u32, u32) {
        match &self.pixels.source {
            Some(source) => self.kept_size(source, self.width, self.height),
            None => (self.width, self.height),
        }
    }

    /// The pixels of [`Self::pixel_size`], decoding them when they are not kept.
    #[must_use]
    pub fn full_pixels(&self) -> Option<SharedPixels> {
        let (width, height) = self.pixel_size();
        self.pixels_for(width, height)
            .filter(|(w, h, _)| (*w, *h) == (width, height))
            .map(|(_, _, pixels)| pixels)
    }

    fn kept_size(&self, source: &EncodedImage, need_w: u32, need_h: u32) -> (u32, u32) {
        let (max_w, max_h) = (
            source.limits.max_image_width,
            source.limits.max_image_height,
        );
        if self.width <= max_w && self.height <= max_h {
            return reduced_size(self.width, self.height, need_w, need_h);
        }
        let (mut w, mut h) = (self.width, self.height);
        while (w > max_w || h > max_h) && (w > 1 || h > 1) {
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        reduced_size(w, h, need_w, need_h)
    }

    /// Pixels of the natural size, decoding them when they are not kept.
    #[must_use]
    pub fn rgba_pixels(&self) -> Option<SharedPixels> {
        self.pixels_for(self.width, self.height)
            .filter(|(w, h, _)| (*w, *h) == (self.width, self.height))
            .map(|(_, _, pixels)| pixels)
    }

    /// Pixels to draw the image at `need_width` x `need_height` pixels, as
    /// `(width, height, pixels)`: the smallest kept size that covers it, never more than the
    /// natural size. Marks the image as drawn by the frame being painted.
    #[must_use]
    pub fn pixels_for(
        &self,
        need_width: u32,
        need_height: u32,
    ) -> Option<(u32, u32, SharedPixels)> {
        let mut state = self.pixels.lock();
        state.used = true;
        let Some(source) = &self.pixels.source else {
            return state
                .kept
                .as_ref()
                .map(|kept| (kept.width, kept.height, kept.pixels.clone()));
        };
        let (target_w, target_h) = self.kept_size(source, need_width, need_height);
        // A decode started ahead of this frame: its pixels, once it finishes.
        if let Some(pending) = state.pending.take() {
            if let Some(pixels) = pending.wait() {
                state.kept = Some(Kept {
                    width: pending.width,
                    height: pending.height,
                    pixels: pixels.into(),
                });
            }
        }
        if let Some(kept) = &state.kept {
            if kept.width >= target_w && kept.height >= target_h {
                if kept.width == target_w && kept.height == target_h {
                    return Some((kept.width, kept.height, kept.pixels.clone()));
                }
                // Larger than this frame needs: keep the reduction instead.
                let smaller = downscale(&kept.pixels, kept.width, kept.height, target_w, target_h);
                let next = Kept {
                    width: target_w,
                    height: target_h,
                    pixels: smaller.into(),
                };
                let out = (next.width, next.height, next.pixels.clone());
                state.kept = Some(next);
                return Some(out);
            }
        }
        let pixels = decode_at(source, (self.width, self.height), (target_w, target_h))?;
        let next = Kept {
            width: target_w,
            height: target_h,
            pixels: pixels.into(),
        };
        let out = (next.width, next.height, next.pixels.clone());
        state.kept = Some(next);
        Some(out)
    }

    /// Starts decoding, on a background thread, the pixels a frame needs to draw the image at
    /// `need_width` x `need_height`, so that the frame that draws it does not wait for the
    /// decode. Keeps the image's pixels through this frame. Does nothing for images given as
    /// pixels, when the pixels are kept or being decoded, or when the decodes already running
    /// leave no room ([`MAX_BACKGROUND_DECODES`], [`MAX_BACKGROUND_DECODE_BYTES`]).
    pub fn prefetch(&self, need_width: u32, need_height: u32) {
        let mut state = self.pixels.lock();
        state.used = true;
        let Some(source) = &self.pixels.source else {
            return;
        };
        let (target_w, target_h) = self.kept_size(source, need_width, need_height);
        let covered = |w: u32, h: u32| w >= target_w && h >= target_h;
        if state
            .kept
            .as_ref()
            .is_some_and(|k| covered(k.width, k.height))
            || state
                .pending
                .as_ref()
                .is_some_and(|p| covered(p.width, p.height))
        {
            return;
        }
        // The decoded image at its natural size, then the reduction kept.
        let bytes = [(self.width, self.height), (target_w, target_h)]
            .iter()
            .map(|&(w, h)| (w as usize).saturating_mul(h as usize).saturating_mul(4))
            .fold(0usize, usize::saturating_add);
        let Some(slot) = DecodeSlot::take(bytes) else {
            return;
        };
        let pending = Arc::new(PendingDecode {
            width: target_w,
            height: target_h,
            result: Mutex::new(None),
            done: Condvar::new(),
        });
        let job = EncodedImage {
            bytes: Arc::clone(&source.bytes),
            decode: source.decode,
            limits: source.limits,
        };
        let queued = DecodeJob {
            source: job,
            natural: (self.width, self.height),
            target: (target_w, target_h),
            pending: Arc::clone(&pending),
            // Errors the decoder records go where this thread's go.
            log_dir: lumen_error::thread_log_dir_override(),
            _slot: slot,
        };
        if decode_worker().is_some_and(|worker| worker.try_send(queued).is_ok()) {
            state.pending = Some(pending);
        }
    }

    /// Ends a frame: an image made from encoded bytes that the frame did not draw gives its
    /// pixels back.
    pub fn end_frame(&self) {
        let mut state = self.pixels.lock();
        if !state.used && self.pixels.source.is_some() {
            state.kept = None;
            state.pending = None;
        }
        state.used = false;
    }

    /// Bytes of pixels the image keeps now.
    #[must_use]
    pub fn kept_pixel_bytes(&self) -> usize {
        self.pixels
            .lock()
            .kept
            .as_ref()
            .map_or(0, |kept| kept.pixels.len())
    }
}

/// Decodes `source`, of natural size `natural`, at `target` (a reduction of it).
fn decode_at(source: &EncodedImage, natural: (u32, u32), target: (u32, u32)) -> Option<Vec<u8>> {
    let decoded = (source.decode)(&source.bytes, &source.limits).ok()?;
    let (w, h) = (decoded.width, decoded.height);
    if (w, h) != natural {
        return None;
    }
    // `decoded.memory` is given back on return, after the pixels it stands for are reduced.
    Some(if target == natural {
        decoded.pixels
    } else {
        downscale(&decoded.pixels, w, h, target.0, target.1)
    })
}

impl ImagePixels {
    fn lock(&self) -> MutexGuard<'_, PixelState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The smallest of the natural size halved `k` times (`k >= 0`) that still covers `need`.
fn reduced_size(width: u32, height: u32, need_w: u32, need_h: u32) -> (u32, u32) {
    let (mut w, mut h) = (width, height);
    loop {
        let (half_w, half_h) = (w / 2, h / 2);
        if half_w == 0 || half_h == 0 || half_w < need_w.max(1) || half_h < need_h.max(1) {
            return (w, h);
        }
        (w, h) = (half_w, half_h);
    }
}

/// `src` (`src_w` x `src_h` RGBA8) reduced to `dst_w` x `dst_h` by averaging the source pixels
/// each destination pixel covers. Colors are averaged weighted by alpha, so transparent pixels
/// do not darken the edges they border.
fn downscale(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let (sw, sh, dw, dh) = (
        src_w as usize,
        src_h as usize,
        dst_w.max(1) as usize,
        dst_h.max(1) as usize,
    );
    let mut out = vec![0u8; dw * dh * 4];
    if src.len() < sw * sh * 4 {
        return out;
    }
    for dy in 0..dh {
        let y0 = dy * sh / dh;
        let y1 = ((dy + 1) * sh / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = dx * sw / dw;
            let x1 = ((dx + 1) * sw / dw).max(x0 + 1).min(sw);
            let mut sum = [0u64; 4];
            for y in y0..y1 {
                let row = &src[(y * sw + x0) * 4..(y * sw + x1) * 4];
                for px in row.as_chunks::<4>().0 {
                    let a = u64::from(px[3]);
                    sum[0] += u64::from(px[0]) * a;
                    sum[1] += u64::from(px[1]) * a;
                    sum[2] += u64::from(px[2]) * a;
                    sum[3] += a;
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u64;
            let o = (dy * dw + dx) * 4;
            for c in 0..3 {
                if let Some(value) = (sum[c] + sum[3] / 2).checked_div(sum[3]) {
                    out[o + c] = value.min(255) as u8;
                }
            }
            out[o + 3] = ((sum[3] + count / 2) / count).min(255) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A 64x32 image whose left half is red and right half blue.
    fn halves() -> (u32, u32, Vec<u8>) {
        let mut px = Vec::with_capacity(64 * 32 * 4);
        for _ in 0..32 {
            for x in 0..64 {
                px.extend_from_slice(if x < 32 {
                    &[255, 0, 0, 255]
                } else {
                    &[0, 0, 255, 255]
                });
            }
        }
        (64, 32, px)
    }

    // Each test that counts decodes has a decoder and a counter of its own: tests run in
    // parallel.
    static RELEASE_DECODES: AtomicUsize = AtomicUsize::new(0);
    static RESIZE_DECODES: AtomicUsize = AtomicUsize::new(0);

    fn decode_halves(bytes: &[u8], _: &ResourceLimits) -> Result<DecodedPixels, LumenError> {
        assert_eq!(bytes, b"img");
        Ok(halves().into())
    }

    fn decode_for_release(_: &[u8], _: &ResourceLimits) -> Result<DecodedPixels, LumenError> {
        RELEASE_DECODES.fetch_add(1, Ordering::Relaxed);
        Ok(halves().into())
    }

    fn decode_for_resize(_: &[u8], _: &ResourceLimits) -> Result<DecodedPixels, LumenError> {
        RESIZE_DECODES.fetch_add(1, Ordering::Relaxed);
        Ok(halves().into())
    }

    fn photo_with(decode: ImageDecoder) -> LayoutImage {
        LayoutImage::encoded(
            64,
            32,
            Arc::from(&b"img"[..]),
            decode,
            &ResourceLimits::default(),
            None,
        )
    }

    fn photo() -> LayoutImage {
        photo_with(decode_halves)
    }

    #[test]
    fn reductions_halve_while_they_still_cover_what_is_drawn() {
        assert_eq!(reduced_size(64, 32, 64, 32), (64, 32));
        assert_eq!(reduced_size(64, 32, 33, 10), (64, 32));
        assert_eq!(reduced_size(64, 32, 32, 16), (32, 16));
        assert_eq!(reduced_size(64, 32, 10, 5), (16, 8));
        assert_eq!(reduced_size(64, 32, 1, 1), (2, 1));
        assert_eq!(reduced_size(64, 32, 0, 0), (2, 1));
        // Drawn larger than natural: the natural size.
        assert_eq!(reduced_size(64, 32, 500, 500), (64, 32));
    }

    #[test]
    fn encoded_images_decode_when_drawn_at_the_size_drawn() {
        let image = photo();
        assert_eq!(image.kept_pixel_bytes(), 0);
        let (w, h, px) = image.pixels_for(16, 8).expect("decodes");
        assert_eq!((w, h), (16, 8));
        assert_eq!(px.len(), 16 * 8 * 4);
        // The halves stay apart after averaging.
        assert_eq!(&px[..4], &[255, 0, 0, 255]);
        assert_eq!(&px[(16 - 1) * 4..16 * 4], &[0, 0, 255, 255]);
        assert_eq!(image.kept_pixel_bytes(), 16 * 8 * 4);
        // Layout keeps the natural size.
        assert_eq!((image.width, image.height), (64, 32));
    }

    #[test]
    fn frames_that_do_not_draw_an_image_release_its_pixels() {
        let image = photo_with(decode_for_release);
        let _ = image.pixels_for(64, 32);
        image.end_frame();
        assert_eq!(image.kept_pixel_bytes(), 64 * 32 * 4, "drawn: kept");
        image.end_frame();
        assert_eq!(image.kept_pixel_bytes(), 0, "not drawn: released");
        // Drawn again: decoded again.
        assert!(image.pixels_for(8, 4).is_some());
        assert_eq!(RELEASE_DECODES.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn kept_pixels_shrink_without_decoding_and_grow_by_decoding_again() {
        let image = photo_with(decode_for_resize);
        let _ = image.pixels_for(64, 32);
        let (w, _, _) = image.pixels_for(8, 4).unwrap();
        assert_eq!(w, 8);
        assert_eq!(
            RESIZE_DECODES.load(Ordering::Relaxed),
            1,
            "reduced from what it kept"
        );
        let (w, _, _) = image.pixels_for(40, 20).unwrap();
        assert_eq!(w, 64);
        assert_eq!(
            RESIZE_DECODES.load(Ordering::Relaxed),
            2,
            "decoded again to grow"
        );
        assert_eq!(image.rgba_pixels().map(|p| p.len()), Some(64 * 32 * 4));
    }

    #[test]
    fn images_given_as_pixels_keep_them() {
        let image = LayoutImage::new(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        let (w, h, _) = image.pixels_for(1, 1).unwrap();
        assert_eq!((w, h), (2, 1));
        image.end_frame();
        image.end_frame();
        assert_eq!(image.kept_pixel_bytes(), 8);
        assert_eq!(image.clone(), image);
    }

    #[test]
    fn transparent_pixels_do_not_darken_averages() {
        // One opaque white pixel next to a transparent black one.
        let src = [255, 255, 255, 255, 0, 0, 0, 0];
        let out = downscale(&src, 2, 1, 1, 1);
        assert_eq!(&out[..3], &[255, 255, 255]);
        assert_eq!(out[3], 128);
    }

    #[test]
    fn background_decodes_are_bounded_by_count_and_bytes() {
        const MIB: usize = 1024 * 1024;
        assert!(admits(0, 0, 10 * MIB));
        assert!(
            !admits(1, 10 * MIB, 10 * MIB),
            "two photos exceed the bytes"
        );
        assert!(admits(1, 10 * MIB, 6 * MIB));
        assert!(!admits(MAX_BACKGROUND_DECODES, 0, 1), "too many at once");
        // An image larger than the budget decodes alone.
        assert!(admits(0, 0, 64 * MIB));
        assert!(!admits(1, 64 * MIB, 1));
        assert!(!admits(1, 1, usize::MAX));
    }

    static PREFETCH_DECODES: AtomicUsize = AtomicUsize::new(0);
    static PREFETCH_THREAD: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);

    fn decode_for_prefetch(_: &[u8], _: &ResourceLimits) -> Result<DecodedPixels, LumenError> {
        PREFETCH_DECODES.fetch_add(1, Ordering::Relaxed);
        *PREFETCH_THREAD.lock().unwrap() = Some(std::thread::current().id());
        Ok(halves().into())
    }

    #[test]
    fn images_decoded_ahead_are_drawn_without_decoding_again() {
        let image = photo_with(decode_for_prefetch);
        image.prefetch(16, 8);
        image.prefetch(16, 8);
        image.end_frame();
        let (w, h, px) = image.pixels_for(16, 8).expect("decoded ahead");
        assert_eq!((w, h), (16, 8));
        assert_eq!(&px[..4], &[255, 0, 0, 255]);
        // A decode slot may be busy with another test: then the frame decodes it itself.
        let decoder = PREFETCH_THREAD.lock().unwrap().take();
        if decoder != Some(std::thread::current().id()) {
            assert_eq!(PREFETCH_DECODES.load(Ordering::Relaxed), 1, "decoded once");
        }
        assert!(image.pixels_for(16, 8).is_some());
        assert_eq!(PREFETCH_DECODES.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn images_decoded_ahead_and_not_drawn_are_released() {
        let image = photo();
        image.prefetch(64, 32);
        image.end_frame();
        image.end_frame();
        assert_eq!(image.kept_pixel_bytes(), 0);
        assert!(image.pixels.lock().pending.is_none());
    }

    #[test]
    fn a_decoder_that_panics_ahead_draws_nothing() {
        fn panics(_: &[u8], _: &ResourceLimits) -> Result<DecodedPixels, LumenError> {
            if std::thread::current().name() == Some("lumen-image-decode") {
                panic!("broken image");
            }
            Err(LumenError::new(
                lumen_error::ErrorTier::Medium,
                lumen_error::Subsystem::Layout,
                "TEST",
                "broken image",
            ))
        }
        let image = photo_with(panics);
        image.prefetch(64, 32);
        assert!(image.pixels_for(64, 32).is_none());
    }

    #[test]
    fn images_past_the_side_limits_keep_reduced_pixels() {
        let limits = ResourceLimits {
            max_image_width: 40,
            ..ResourceLimits::default()
        };
        let image =
            LayoutImage::encoded(64, 32, Arc::from(&b"img"[..]), decode_halves, &limits, None);
        assert_eq!((image.width, image.height), (64, 32));
        assert_eq!(image.pixel_size(), (32, 16));
        let (w, h, pixels) = image.pixels_for(64, 32).unwrap();
        assert_eq!((w, h, pixels.len()), (32, 16, 32 * 16 * 4));
        assert_eq!(image.full_pixels().unwrap().len(), 32 * 16 * 4);
    }

    #[test]
    fn failed_or_mismatched_decodes_draw_nothing() {
        fn broken(_: &[u8], _: &ResourceLimits) -> Result<DecodedPixels, LumenError> {
            Ok((3, 3, vec![0; 36]).into())
        }
        let image = LayoutImage::encoded(
            64,
            32,
            Arc::from(&b"x"[..]),
            broken,
            &ResourceLimits::default(),
            None,
        );
        assert!(image.pixels_for(10, 10).is_none());
        assert!(image.rgba_pixels().is_none());
    }
}
