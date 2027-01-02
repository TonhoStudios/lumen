//! Pixels painting computes (SVG drawings, gradients, soft shadows, tiled image layers), kept
//! from one frame to the next.
//!
//! A frame that draws the same thing again takes the same buffer again. Besides the work saved,
//! the buffer keeps its digest, so the compositor and the display list transfer see at once
//! that nothing changed. Only what the last frame drew is kept, so the cache never holds more
//! than one frame does.

use std::collections::HashMap;

use lumen_display::SharedPixels;

/// What a buffer was computed from: its kind, then every input as bits.
pub(super) type RasterKey = Box<[u32]>;

/// The kinds of buffers, the first number of each [`RasterKey`].
#[derive(Clone, Copy)]
pub(super) enum RasterKind {
    Svg,
    LinearGradient,
    RadialGradient,
    Shadow,
    BlurredFill,
    Tiles,
}

#[derive(Debug)]
struct Entry {
    pixels: SharedPixels,
    used: bool,
}

/// Computed pixels kept between the frames of one page (see
/// [`layout_page`](crate::layout_page)).
#[derive(Debug, Default)]
pub struct PaintCache {
    entries: HashMap<RasterKey, Entry>,
}

impl PaintCache {
    /// The pixels kept for `key`, or those `compute` gives. `None` from `compute` is not kept.
    pub(super) fn get_or_compute(
        &mut self,
        key: RasterKey,
        compute: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<SharedPixels> {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.used = true;
            return Some(entry.pixels.clone());
        }
        let pixels = SharedPixels::new(compute()?);
        self.entries.insert(
            key,
            Entry {
                pixels: pixels.clone(),
                used: true,
            },
        );
        Some(pixels)
    }

    /// Forgets the SVG drawings: they depend on the document and its styles, which their keys
    /// do not describe.
    pub(crate) fn forget_drawings(&mut self) {
        self.entries
            .retain(|key, _| key.first() != Some(&(RasterKind::Svg as u32)));
    }

    /// Ends a frame: what it did not draw is released.
    pub(super) fn end_frame(&mut self) {
        self.entries
            .retain(|_, entry| std::mem::take(&mut entry.used));
    }

    /// Bytes of pixels kept now.
    #[must_use]
    pub fn kept_pixel_bytes(&self) -> usize {
        self.entries.values().map(|e| e.pixels.len()).sum()
    }
}

/// Builds a [`RasterKey`].
pub(super) struct KeyBuilder(Vec<u32>);

impl KeyBuilder {
    pub(super) fn new(kind: RasterKind) -> Self {
        Self(vec![kind as u32])
    }

    pub(super) fn ints(mut self, values: &[u32]) -> Self {
        self.0.extend_from_slice(values);
        self
    }

    pub(super) fn floats(mut self, values: &[f32]) -> Self {
        self.0.extend(values.iter().map(|v| v.to_bits()));
        self
    }

    pub(super) fn long(self, value: u64) -> Self {
        self.ints(&[value as u32, (value >> 32) as u32])
    }

    pub(super) fn color(self, c: [u8; 4]) -> Self {
        self.ints(&[u32::from_le_bytes(c)])
    }

    pub(super) fn stops(mut self, stops: &[lumen_css::GradientStop]) -> Self {
        for stop in stops {
            let c = stop.color;
            self = self.color([c.r, c.g, c.b, c.a]).floats(&[stop.position]);
        }
        self
    }

    pub(super) fn build(self) -> RasterKey {
        self.0.into_boxed_slice()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_keeps_only_what_it_drew() {
        let mut cache = PaintCache::default();
        let key = |n| KeyBuilder::new(RasterKind::Tiles).ints(&[n]).build();
        let first = cache.get_or_compute(key(1), || Some(vec![1; 4])).unwrap();
        let _ = cache.get_or_compute(key(2), || Some(vec![2; 4]));
        cache.end_frame();
        assert_eq!(cache.kept_pixel_bytes(), 8);

        let again = cache
            .get_or_compute(key(1), || unreachable!("kept from the last frame"))
            .unwrap();
        assert_eq!(first.id(), again.id());
        cache.end_frame();
        assert_eq!(cache.kept_pixel_bytes(), 4, "the other one was released");
        cache.end_frame();
        assert_eq!(cache.kept_pixel_bytes(), 0);
    }

    #[test]
    fn forgetting_drawings_leaves_the_rest() {
        let mut cache = PaintCache::default();
        for kind in [RasterKind::Svg, RasterKind::Shadow] {
            let _ = cache.get_or_compute(KeyBuilder::new(kind).build(), || Some(vec![0; 4]));
        }
        cache.forget_drawings();
        assert_eq!(cache.kept_pixel_bytes(), 4);
    }

    #[test]
    fn nothing_computed_is_not_kept() {
        let mut cache = PaintCache::default();
        let key = || KeyBuilder::new(RasterKind::Shadow).build();
        assert!(cache.get_or_compute(key(), || None).is_none());
        assert!(cache.get_or_compute(key(), || Some(vec![0; 4])).is_some());
    }
}
