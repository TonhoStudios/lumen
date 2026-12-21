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
//! Layout always uses the natural size. Images given as pixels ([`LayoutImage::new`]: SVG
//! rasterizations, canvases, tests) keep them as they are.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lumen_display::SharedPixels;
use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

/// Decodes encoded image bytes into `(width, height, RGBA8 pixels)`.
pub type ImageDecoder = fn(&[u8], &ResourceLimits) -> Result<(u32, u32, Vec<u8>), LumenError>;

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
    /// Whether the frame being painted drew the image.
    used: bool,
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
                    used: false,
                }),
            }),
        }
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
        let (target_w, target_h) = reduced_size(self.width, self.height, need_width, need_height);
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
        let (w, h, full) = (source.decode)(&source.bytes, &source.limits).ok()?;
        if (w, h) != (self.width, self.height) {
            return None;
        }
        let pixels = if (target_w, target_h) == (w, h) {
            full
        } else {
            downscale(&full, w, h, target_w, target_h)
        };
        let next = Kept {
            width: target_w,
            height: target_h,
            pixels: pixels.into(),
        };
        let out = (next.width, next.height, next.pixels.clone());
        state.kept = Some(next);
        Some(out)
    }

    /// Ends a frame: an image made from encoded bytes that the frame did not draw gives its
    /// pixels back.
    pub fn end_frame(&self) {
        let mut state = self.pixels.lock();
        if !state.used && self.pixels.source.is_some() {
            state.kept = None;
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

    fn decode_halves(bytes: &[u8], _: &ResourceLimits) -> Result<(u32, u32, Vec<u8>), LumenError> {
        assert_eq!(bytes, b"img");
        Ok(halves())
    }

    fn decode_for_release(_: &[u8], _: &ResourceLimits) -> Result<(u32, u32, Vec<u8>), LumenError> {
        RELEASE_DECODES.fetch_add(1, Ordering::Relaxed);
        Ok(halves())
    }

    fn decode_for_resize(_: &[u8], _: &ResourceLimits) -> Result<(u32, u32, Vec<u8>), LumenError> {
        RESIZE_DECODES.fetch_add(1, Ordering::Relaxed);
        Ok(halves())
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
    fn failed_or_mismatched_decodes_draw_nothing() {
        fn broken(_: &[u8], _: &ResourceLimits) -> Result<(u32, u32, Vec<u8>), LumenError> {
            Ok((3, 3, vec![0; 36]))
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
