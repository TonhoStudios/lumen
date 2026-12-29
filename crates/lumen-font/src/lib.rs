#![forbid(unsafe_code)]

//! Safe TrueType/OpenType font reader, authorial `LumenTestSans` typeface,
//! and deterministic analytical/supersampled glyph rasterizer for Lumen.

mod builtin_font;
mod cff;
#[cfg(test)]
mod cff_tests;
mod color;
mod deferred;
mod outline;
mod rasterizer;
mod registry;
mod system_fallback;
#[cfg(any(test, feature = "test-fonts"))]
#[doc(hidden)]
pub mod test_fonts;
mod ttf;
mod variations;
mod woff;

use std::collections::{HashMap, VecDeque};
use std::ops::{Deref, RangeInclusive};
use std::sync::{Arc, Mutex};

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::builtin_font::lumen_test_sans_bytes;
pub use crate::deferred::{FontDecodeCache, FontSource};
use crate::rasterizer::{embolden, rasterize_contours};
pub use crate::registry::{normalize_font_family_key, FaceDescriptors, FontRegistry, FontRequest};
pub use crate::system_fallback::{
    enable_system_fallback_fonts, enable_system_fallback_fonts_from, system_fallback_font_bytes,
    system_fallback_fonts_enabled, SystemFontReader,
};

use crate::ttf::{font_error, parse_ttf, ParsedFontData, ParsedGlyph};
use crate::variations::{Instance, VariedGlyph, WGHT};

const MAX_RASTER_CACHE_ENTRIES: usize = 4096;
/// Most variation instances one font keeps for reuse.
const MAX_INSTANCES: usize = 16;
/// Most color glyphs one font keeps drawn, and the most bytes their pixels may take.
const MAX_COLOR_CACHE_ENTRIES: usize = 256;
const MAX_COLOR_CACHE_BYTES: usize = 8 << 20;
/// Horizontal shift per unit of height of text slanted for want of an italic face (14°).
const OBLIQUE_SLANT: f32 = 0.25;
/// Width, in ems, added to the strokes of text thickened for want of a bold face.
const BOLD_STROKE: f32 = 0.04;

/// Scaled horizontal metrics and unscaled TrueType bounding box for a single glyph.
///
/// `advance_width` and `left_side_bearing` are expressed in CSS/device pixels for
/// the requested `font_size_px`. `bounds_xmin`, `bounds_ymin`, `bounds_xmax`, and
/// `bounds_ymax` are the unscaled `glyf` header bounds in TrueType font units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphMetrics {
    pub glyph_id: u16,
    pub advance_width: f32,
    pub left_side_bearing: f32,
    pub bounds_xmin: i16,
    pub bounds_ymin: i16,
    pub bounds_xmax: i16,
    pub bounds_ymax: i16,
}

/// Anti-aliased 8-bit grayscale glyph bitmap positioned relative to the pen origin
/// and baseline.
///
/// When blitting onto a top-down framebuffer at `(pen_x, baseline_y)`:
/// - `dst_x = pen_x + bearing_x`
/// - `dst_y = baseline_y - bearing_y`
///
/// `coverage` has length `width * height` in row-major top-to-bottom order, with
/// `0` representing transparent background and `255` representing full coverage.
#[derive(Debug, Clone, PartialEq)]
pub struct RasterizedGlyph {
    pub width: u32,
    pub height: u32,
    pub bearing_x: i32,
    pub bearing_y: i32,
    pub advance_x: f32,
    pub coverage: Vec<u8>,
}

/// A glyph drawn in its own colors (emoji), as a straight RGBA bitmap positioned like a
/// [`RasterizedGlyph`]: its top-left pixel goes at `(pen_x + bearing_x, baseline_y -
/// bearing_y)`.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorGlyph {
    pub width: u32,
    pub height: u32,
    pub bearing_x: i32,
    pub bearing_y: i32,
    pub advance_x: f32,
    /// `width * height` straight RGBA pixels, top row first.
    pub rgba: Arc<[u8]>,
}

/// Glyph, size bits, and the text color.
type ColorKey = (u16, u32, [u8; 4]);

/// Color glyphs already drawn, oldest first; `None` records a glyph that has no valid color
/// form at that size.
#[derive(Debug, Default)]
struct ColorCache {
    entries: HashMap<ColorKey, Option<ColorGlyph>>,
    order: VecDeque<ColorKey>,
    bytes: usize,
}

impl ColorCache {
    fn insert(&mut self, key: ColorKey, value: Option<ColorGlyph>) {
        let size = value.as_ref().map_or(0, |glyph| glyph.rgba.len());
        if size > MAX_COLOR_CACHE_BYTES || self.entries.contains_key(&key) {
            return;
        }
        while !self.order.is_empty()
            && (self.entries.len() >= MAX_COLOR_CACHE_ENTRIES
                || self.bytes + size > MAX_COLOR_CACHE_BYTES)
        {
            if let Some(evicted) = self.order.pop_front() {
                if let Some(Some(glyph)) = self.entries.remove(&evicted) {
                    self.bytes -= glyph.rgba.len();
                }
            }
        }
        self.entries.insert(key, value);
        self.order.push_back(key);
        self.bytes += size;
    }
}

/// Glyph, size bits, whether it is drawn bolder or slanted, and the variation instance
/// (0 for the default).
type RasterKey = (u16, u32, bool, bool, u64);

#[derive(Debug, Default)]
struct RasterCache {
    entries: HashMap<RasterKey, RasterizedGlyph>,
    order: VecDeque<RasterKey>,
}

impl RasterCache {
    fn get(&self, key: RasterKey) -> Option<RasterizedGlyph> {
        self.entries.get(&key).cloned()
    }

    fn insert(&mut self, key: RasterKey, value: RasterizedGlyph) {
        if self.entries.contains_key(&key) {
            return;
        }
        while self.entries.len() >= MAX_RASTER_CACHE_ENTRIES {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                self.entries.clear();
                break;
            }
        }
        self.order.push_back(key);
        self.entries.insert(key, value);
    }
}

#[derive(Debug)]
struct FontInner {
    data: ParsedFontData,
    limits: ResourceLimits,
    cache: Mutex<RasterCache>,
    color_cache: Mutex<ColorCache>,
    /// Recently used variation instances, oldest first.
    instances: Mutex<Vec<Arc<Instance>>>,
}

impl FontInner {
    fn new(data: ParsedFontData, limits: ResourceLimits) -> Self {
        Self {
            data,
            limits,
            cache: Mutex::new(RasterCache::default()),
            color_cache: Mutex::new(ColorCache::default()),
            instances: Mutex::default(),
        }
    }

    /// The instance at the user-space axis values `settings`; `None` for the default one,
    /// which is also what a font that does not vary has.
    fn instance(&self, settings: &[([u8; 4], f32)]) -> Option<Arc<Instance>> {
        let tables = self.data.variations.as_deref()?;
        let coords = tables.normalize(settings);
        if coords.iter().all(|&coord| coord == 0) {
            return None;
        }
        let mut instances = self.instances.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = instances.iter().find(|i| *i.coords == *coords) {
            return Some(Arc::clone(found));
        }
        if instances.len() >= MAX_INSTANCES {
            instances.remove(0);
        }
        let instance = Arc::new(Instance::new(tables, coords));
        instances.push(Arc::clone(&instance));
        Some(instance)
    }

    /// The `wght` value the font draws when `weight` is asked for; `None` without the axis.
    fn weight_value(&self, weight: u16) -> Option<f32> {
        let axis = self.data.variations.as_deref()?.axis(WGHT)?;
        Some(f32::from(weight).clamp(axis.min, axis.max))
    }
}

/// A glyph outline of the default instance, or of a varied one.
enum Outline<'a> {
    Default(&'a ParsedGlyph),
    Varied(Arc<VariedGlyph>),
}

impl Deref for Outline<'_> {
    type Target = ParsedGlyph;

    fn deref(&self) -> &ParsedGlyph {
        match self {
            Self::Default(glyph) => glyph,
            Self::Varied(varied) => &varied.outline,
        }
    }
}

/// One font file in a [`Font`], with the characters it may draw and how its outlines are
/// changed to stand in for a missing bold or italic face.
#[derive(Debug, Clone)]
struct FontLink {
    inner: Arc<FontInner>,
    /// Code points the file may draw; empty for all of them.
    ranges: Arc<[RangeInclusive<u32>]>,
    bold: bool,
    oblique: bool,
    /// Point of the variation space to draw; `None` for the default instance.
    instance: Option<Arc<Instance>>,
}

impl FontLink {
    fn allows(&self, ch: char) -> bool {
        self.ranges.is_empty() || self.ranges.iter().any(|range| range.contains(&(ch as u32)))
    }

    fn glyph_id(&self, ch: char) -> u16 {
        let data = &self.inner.data;
        data.cmap.lookup(ch, data.glyphs.len() as u16)
    }

    fn scale_for(&self, font_size_px: f32) -> f32 {
        if !font_size_px.is_finite() || font_size_px <= 0.0 {
            return 0.0;
        }
        font_size_px / f32::from(self.inner.data.units_per_em)
    }

    fn advance(&self, glyph_id: u16, font_size_px: f32) -> f32 {
        self.advance_units(glyph_id) * self.scale_for(font_size_px)
    }

    /// The advance of `glyph_id` in font units, 0 for a glyph the font does not have.
    fn advance_units(&self, glyph_id: u16) -> f32 {
        let data = &self.inner.data;
        let Some(metrics) = data.hmetrics.get(usize::from(glyph_id)) else {
            return 0.0;
        };
        let default = f32::from(metrics.advance_width);
        let (Some(instance), Some(tables)) = (&self.instance, data.variations.as_deref()) else {
            return default;
        };
        let delta = instance
            .hvar_advance_delta(tables, glyph_id)
            .or_else(|| self.varied(glyph_id).map(|glyph| glyph.advance_delta))
            .unwrap_or(0.0);
        (default + delta.round()).max(0.0)
    }

    fn varied(&self, glyph_id: u16) -> Option<Arc<VariedGlyph>> {
        let instance = self.instance.as_ref()?;
        let data = &self.inner.data;
        let tables = data.variations.as_deref()?;
        instance.glyph(glyph_id, |coords| {
            // A failure is kept as the default outline, so it is found and logged once.
            data.glyphs.vary(glyph_id, tables, coords).or_else(|| {
                Some(VariedGlyph {
                    outline: data.glyphs.get(usize::from(glyph_id))?.clone(),
                    advance_delta: 0.0,
                })
            })
        })
    }

    /// The outline to draw for `glyph_id`. A glyph whose variation data is unusable keeps its
    /// default outline.
    fn outline(&self, glyph_id: u16) -> Option<Outline<'_>> {
        if let Some(varied) = self.varied(glyph_id) {
            return Some(Outline::Varied(varied));
        }
        let glyph = self.inner.data.glyphs.get(usize::from(glyph_id))?;
        Some(Outline::Default(glyph))
    }
}

/// Thread-safe (`Send + Sync`), cheaply cloneable font with an internal bounded glyph
/// rasterization cache: one parsed TrueType file, or a list of them tried in order for each
/// character (see [`FontRegistry::resolve`]).
#[derive(Debug, Clone)]
pub struct Font {
    chain: Arc<[FontLink]>,
    /// Fallback families decoded on demand after `chain`.
    tail: Option<Arc<deferred::LazyTail>>,
}

/// Fonts are equal when they are clones of the same one.
impl PartialEq for Font {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.chain, &other.chain)
    }
}

impl Eq for Font {}

impl Font {
    /// Parses a TrueType font (`.ttf`, or one packed as `.woff`/`.woff2`) while enforcing
    /// `limits`.
    ///
    /// Corrupt tables, truncated streams, cycles in composite glyphs, or
    /// resource limit violations are recorded via `lumen-error` at
    /// `ErrorTier::Medium` under `Subsystem::Font`.
    pub fn from_ttf_bytes(bytes: &[u8], limits: &ResourceLimits) -> Result<Self, LumenError> {
        let data = parse_ttf(bytes, limits)?;
        Ok(Self::from_chain(vec![FontLink {
            inner: Arc::new(FontInner::new(data, *limits)),
            ranges: Arc::from([]),
            bold: false,
            oblique: false,
            instance: None,
        }]))
    }

    /// `chain` must not be empty.
    fn from_chain(chain: Vec<FontLink>) -> Self {
        Self {
            chain: chain.into(),
            tail: None,
        }
    }

    /// `chain` must not be empty.
    fn from_chain_with_tail(chain: Vec<FontLink>, tail: deferred::LazyTail) -> Self {
        Self {
            chain: chain.into(),
            tail: Some(Arc::new(tail)),
        }
    }

    /// This font at the variation axis values `settings` (`(*b"wght", 600.0)`, say), in user
    /// units and clamped to each axis. Files without variations are unchanged.
    #[must_use]
    pub fn with_variations(&self, settings: &[([u8; 4], f32)]) -> Self {
        Self::from_chain(
            self.chain
                .iter()
                .chain(self.tail.iter().flat_map(|tail| tail.links()))
                .map(|link| FontLink {
                    instance: link.inner.instance(settings),
                    ..link.clone()
                })
                .collect(),
        )
    }

    /// The file that gives line metrics: the first one that may draw a space.
    fn primary(&self) -> &FontLink {
        let spacing = self.chain.iter().find(|link| link.allows(' '));
        if spacing.is_none() {
            if let Some(tail) = &self.tail {
                if let Some(link) = tail.links().find(|link| link.allows(' ')) {
                    return link;
                }
            }
        }
        spacing.unwrap_or(&self.chain[0])
    }

    /// The file that draws `ch`, with its glyph there: the first one that may draw it and has
    /// a glyph for it, then a system fallback font that has one (when they are on), or else
    /// `.notdef` of the last.
    fn pick(&self, ch: char) -> (&FontLink, u16) {
        let drawable = self.chain.iter().filter(|link| link.allows(ch));
        let mut last = None;
        for link in drawable {
            let glyph_id = link.glyph_id(ch);
            if glyph_id != 0 {
                return (link, glyph_id);
            }
            last = Some((link, 0));
        }
        if let Some(tail) = &self.tail {
            for link in tail.links().filter(|link| link.allows(ch)) {
                let glyph_id = link.glyph_id(ch);
                if glyph_id != 0 {
                    return (link, glyph_id);
                }
                last = Some((link, 0));
            }
        }
        if !ch.is_whitespace() && !ch.is_control() {
            if let Some(found) = system_fallback::active_glyph_for(ch) {
                return found;
            }
        }
        last.unwrap_or((&self.chain[0], 0))
    }

    /// A number that tells this font from every other one alive.
    #[must_use]
    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.chain).cast::<u8>() as usize
    }

    #[cfg(test)]
    fn chain_len(&self) -> usize {
        self.chain.len()
    }

    #[cfg(test)]
    fn link_index(&self, ch: char) -> usize {
        let picked = self.pick(ch).0;
        self.chain
            .iter()
            .position(|link| std::ptr::eq(link, picked))
            .unwrap()
    }

    /// Loads the built-in authorial `LumenTestSans` geometric sans-serif font
    /// (Apache-2.0) through the standard `from_ttf_bytes` parser.
    #[must_use]
    pub fn builtin_test_font() -> Self {
        let bytes = Self::builtin_test_font_bytes();
        Self::from_ttf_bytes(&bytes, &ResourceLimits::default())
            .expect("built-in LumenTestSans TTF must always be valid")
    }

    /// Returns valid TrueType (`.ttf`) binary bytes for `LumenTestSans`
    /// containing `head`, `hhea`, `maxp`, `cmap` (format 4), `hmtx`, `loca`,
    /// `glyf`, and `name` tables for printable ASCII (`0x20..=0x7E`) and
    /// common Latin-1 accented characters (`áéíóúãõçÁÉÍÓÚÃÕÇ`, etc.).
    #[must_use]
    pub fn builtin_test_font_bytes() -> Vec<u8> {
        lumen_test_sans_bytes()
    }

    /// Returns the font's `unitsPerEm` value from the `head` table.
    #[must_use]
    pub fn units_per_em(&self) -> u16 {
        self.primary().inner.data.units_per_em
    }

    /// Returns the scaled typographic ascender in pixels (positive above baseline).
    #[must_use]
    pub fn ascender(&self, font_size_px: f32) -> f32 {
        (self.primary().inner.data.ascender as f32) * self.primary().scale_for(font_size_px)
    }

    /// Returns the scaled typographic descender in pixels (typically negative below baseline).
    #[must_use]
    pub fn descender(&self, font_size_px: f32) -> f32 {
        (self.primary().inner.data.descender as f32) * self.primary().scale_for(font_size_px)
    }

    /// Returns the scaled recommended line gap in pixels.
    #[must_use]
    pub fn line_gap(&self, font_size_px: f32) -> f32 {
        (self.primary().inner.data.line_gap as f32) * self.primary().scale_for(font_size_px)
    }

    /// Resolves a Unicode character to its TrueType glyph ID (`0` = `.notdef` if unmapped).
    #[must_use]
    pub fn glyph_id_for_char(&self, ch: char) -> u16 {
        self.pick(ch).1
    }

    /// Returns the scaled horizontal advance width in pixels for `ch`.
    #[must_use]
    pub fn glyph_advance(&self, ch: char, font_size_px: f32) -> f32 {
        let (link, glyph_id) = self.pick(ch);
        link.advance(glyph_id, font_size_px)
    }

    /// Returns scaled horizontal metrics and unscaled glyph bounds for `glyph_id`.
    #[must_use]
    pub fn glyph_metrics(&self, glyph_id: u16, font_size_px: f32) -> Option<GlyphMetrics> {
        let idx = glyph_id as usize;
        let link = self.primary();
        let glyph = link.outline(glyph_id)?;
        let hm = link.inner.data.hmetrics.get(idx)?;
        let scale = link.scale_for(font_size_px);

        Some(GlyphMetrics {
            glyph_id,
            advance_width: link.advance_units(glyph_id) * scale,
            left_side_bearing: (hm.left_side_bearing as f32) * scale,
            bounds_xmin: glyph.bounds.xmin,
            bounds_ymin: glyph.bounds.ymin,
            bounds_xmax: glyph.bounds.xmax,
            bounds_ymax: glyph.bounds.ymax,
        })
    }

    /// Sums the horizontal pixel advance across all characters in `text`.
    #[must_use]
    pub fn measure_text(&self, text: &str, font_size_px: f32) -> f32 {
        text.chars()
            .map(|ch| self.glyph_advance(ch, font_size_px))
            .sum()
    }

    /// Rasterizes `glyph_id` at `font_size_px` using deterministic 8x8 supersampling,
    /// caching the result inside the font's internal thread-safe cache.
    pub fn rasterize_glyph(
        &self,
        glyph_id: u16,
        font_size_px: f32,
    ) -> Result<RasterizedGlyph, LumenError> {
        self.primary().rasterize(glyph_id, font_size_px)
    }

    /// Resolves `ch` to its glyph ID and rasterizes it at `font_size_px`.
    pub fn rasterize_char(
        &self,
        ch: char,
        font_size_px: f32,
    ) -> Result<RasterizedGlyph, LumenError> {
        let (link, glyph_id) = self.pick(ch);
        link.rasterize(glyph_id, font_size_px)
    }

    /// Whether the glyph that draws `ch` has a color form (an emoji, say).
    #[must_use]
    pub fn has_color_glyph(&self, ch: char) -> bool {
        let (link, glyph_id) = self.pick(ch);
        link.inner
            .data
            .color
            .as_ref()
            .is_some_and(|color| color.has(glyph_id))
    }

    /// Draws `ch` in its own colors at `font_size_px`, or `None` when the glyph that draws it
    /// has no valid color form (then it is drawn as a plain glyph). `foreground` (RGBA) is the
    /// text color: layers that ask for it use it, and its alpha fades the whole glyph.
    #[must_use]
    pub fn color_glyph_for_char(
        &self,
        ch: char,
        font_size_px: f32,
        foreground: [u8; 4],
    ) -> Option<ColorGlyph> {
        let (link, glyph_id) = self.pick(ch);
        link.color_glyph(glyph_id, font_size_px, foreground)
    }
}

impl FontLink {
    fn rasterize(&self, glyph_id: u16, font_size_px: f32) -> Result<RasterizedGlyph, LumenError> {
        if !font_size_px.is_finite() || font_size_px < 0.0 {
            return Err(font_error(
                "INVALID_FONT_SIZE",
                format!("font_size_px must be finite and non-negative, got {font_size_px}"),
            ));
        }

        let glyph = self.outline(glyph_id).ok_or_else(|| {
            lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Font,
                "INVALID_GLYPH_ID",
                format!(
                    "glyph_id {glyph_id} out of range (numGlyphs = {})",
                    self.inner.data.glyphs.len()
                ),
            )
        })?;

        if font_size_px == 0.0 {
            return Ok(RasterizedGlyph {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
                advance_x: 0.0,
                coverage: Vec::new(),
            });
        }

        let cache_key = (
            glyph_id,
            canonical_px_bits(font_size_px),
            self.bold,
            self.oblique,
            self.instance.as_ref().map_or(0, |instance| instance.id),
        );
        {
            let guard = self.inner.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.get(cache_key) {
                return Ok(cached);
            }
        }

        let scale = font_size_px / (self.inner.data.units_per_em as f32);
        let advance_x = self.advance(glyph_id, font_size_px);
        let slant = if self.oblique { OBLIQUE_SLANT } else { 0.0 };
        let mut rasterized =
            rasterize_contours(&glyph.contours, scale, slant, advance_x, &self.inner.limits)?;
        if self.bold {
            embolden(&mut rasterized, font_size_px * BOLD_STROKE);
        }

        {
            let mut guard = self.inner.cache.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(cache_key, rasterized.clone());
        }

        Ok(rasterized)
    }
}

impl FontLink {
    fn color_glyph(
        &self,
        glyph_id: u16,
        font_size_px: f32,
        foreground: [u8; 4],
    ) -> Option<ColorGlyph> {
        let tables = self.inner.data.color.as_deref()?;
        if !font_size_px.is_finite() || font_size_px <= 0.0 || !tables.has(glyph_id) {
            return None;
        }
        let key = (glyph_id, canonical_px_bits(font_size_px), foreground);
        {
            let guard = self
                .inner
                .color_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.entries.get(&key) {
                return cached.clone().map(|glyph| ColorGlyph {
                    advance_x: self.advance(glyph_id, font_size_px),
                    ..glyph
                });
            }
        }
        let drawn = self
            .layered_glyph(tables, glyph_id, font_size_px, foreground)
            .or_else(|| self.bitmap_glyph(tables, glyph_id, font_size_px, foreground));
        let mut guard = self
            .inner
            .color_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(key, drawn.clone());
        drawn
    }

    /// A `COLR` glyph: its layers drawn bottom first, each in its palette color.
    fn layered_glyph(
        &self,
        tables: &color::ColorTables,
        glyph_id: u16,
        font_size_px: f32,
        foreground: [u8; 4],
    ) -> Option<ColorGlyph> {
        let opaque = [foreground[0], foreground[1], foreground[2], 255];
        let layers = tables.layers_of(glyph_id, opaque)?;
        let data = &self.inner.data;
        let scale = font_size_px / f32::from(data.units_per_em);
        let advance_x = self.advance(glyph_id, font_size_px);
        let slant = if self.oblique { OBLIQUE_SLANT } else { 0.0 };
        let mut masks = Vec::with_capacity(layers.len());
        for (layer, paint) in layers {
            let outline = data.glyphs.get(usize::from(layer))?;
            let mut mask = rasterize_contours(
                &outline.contours,
                scale,
                slant,
                advance_x,
                &self.inner.limits,
            )
            .ok()?;
            if self.bold {
                embolden(&mut mask, font_size_px * BOLD_STROKE);
            }
            if mask.width > 0 && mask.height > 0 {
                masks.push((mask, paint));
            }
        }
        let left = masks.iter().map(|(m, _)| m.bearing_x).min()?;
        let top = masks.iter().map(|(m, _)| m.bearing_y).max()?;
        let right = masks
            .iter()
            .map(|(m, _)| i64::from(m.bearing_x) + i64::from(m.width))
            .max()?;
        let bottom = masks
            .iter()
            .map(|(m, _)| i64::from(m.bearing_y) - i64::from(m.height))
            .min()?;
        let width = u32::try_from(right - i64::from(left)).ok()?;
        let height = u32::try_from(i64::from(top) - bottom).ok()?;
        if self
            .inner
            .limits
            .validate_framebuffer_dimensions(width, height)
            .is_err()
        {
            return None;
        }
        let canvas_w = width as usize;
        let mut canvas = vec![0.0_f32; canvas_w * height as usize * 4];
        for (mask, paint) in &masks {
            let x = usize::try_from(mask.bearing_x - left).ok()?;
            let y = usize::try_from(top - mask.bearing_y).ok()?;
            color::paint_layer(&mut canvas, canvas_w, mask, x, y, *paint);
        }
        Some(ColorGlyph {
            width,
            height,
            bearing_x: left,
            bearing_y: top,
            advance_x,
            rgba: color::to_straight_rgba(&canvas, f32::from(foreground[3]) / 255.0).into(),
        })
    }

    /// A `CBDT` glyph: its PNG scaled from the strike's size to `font_size_px`.
    fn bitmap_glyph(
        &self,
        tables: &color::ColorTables,
        glyph_id: u16,
        font_size_px: f32,
        foreground: [u8; 4],
    ) -> Option<ColorGlyph> {
        let bitmap = tables.bitmap_of(glyph_id, &self.inner.limits)?;
        let scale = font_size_px / f32::from(bitmap.ppem);
        let width = ((bitmap.width as f32 * scale).round() as u32).max(1);
        let height = ((bitmap.height as f32 * scale).round() as u32).max(1);
        if self
            .inner
            .limits
            .validate_framebuffer_dimensions(width, height)
            .is_err()
        {
            return None;
        }
        let rgba = color::resample(
            &bitmap.rgba,
            bitmap.width,
            bitmap.height,
            width,
            height,
            f32::from(foreground[3]) / 255.0,
        );
        Some(ColorGlyph {
            width,
            height,
            bearing_x: (bitmap.bearing_x as f32 * scale).round() as i32,
            bearing_y: (bitmap.bearing_y as f32 * scale).round() as i32,
            advance_x: self.advance(glyph_id, font_size_px),
            rgba: rgba.into(),
        })
    }
}

fn canonical_px_bits(px: f32) -> u32 {
    if px == 0.0 {
        0.0_f32.to_bits()
    } else {
        px.to_bits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    pub(crate) use crate::test_fonts::{
        assemble_sfnt, encode_simple_square_glyph, make_head, make_hhea, make_maxp, write_i16,
        write_u16, write_u32,
    };

    fn read_medium_logs(dir: &Path) -> String {
        let path = dir.join("medium.jsonl");
        fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn font_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Font>();
    }

    #[test]
    fn fonts_keep_only_the_outlines_pages_use() {
        let bytes = Font::builtin_test_font_bytes();
        let font = Font::from_ttf_bytes(&bytes, &ResourceLimits::default()).unwrap();
        let glyphs = &font.primary().inner.data.glyphs;
        assert!(glyphs.len() > 100);
        assert_eq!(
            glyphs.parsed_count(),
            0,
            "loading checks glyphs but keeps none"
        );
        // 'Á' is a composite of 'A' and an accent: only the glyph drawn is kept.
        let a = font.rasterize_char('A', 16.0).unwrap();
        font.rasterize_char('Á', 16.0).unwrap();
        assert_eq!(glyphs.parsed_count(), 2);
        // Outlines parsed later are the ones parsed at load.
        let fresh = Font::from_ttf_bytes(&bytes, &ResourceLimits::default()).unwrap();
        assert_eq!(fresh.rasterize_char('A', 16.0).unwrap(), a);
        let id = font.primary().glyph_id('A');
        assert_eq!(font.glyph_metrics(id, 16.0), fresh.glyph_metrics(id, 16.0));
    }

    #[test]
    fn builtin_test_font_parses_under_default_and_strict_limits() {
        let bytes = Font::builtin_test_font_bytes();
        assert!(bytes.len() > 1000);

        let default_font = Font::from_ttf_bytes(&bytes, &ResourceLimits::default())
            .expect("must parse with default limits");
        let strict_font = Font::from_ttf_bytes(&bytes, &ResourceLimits::strict_for_tests())
            .expect("must parse with strict test limits");

        assert_eq!(default_font.units_per_em(), 1000);
        assert_eq!(strict_font.units_per_em(), 1000);
        assert!((default_font.ascender(20.0) - 16.0).abs() < 1e-5);
        assert!((default_font.descender(20.0) - (-4.0)).abs() < 1e-5);
        assert!((default_font.line_gap(20.0) - 4.0).abs() < 1e-5);
    }

    #[test]
    fn builtin_font_maps_ascii_and_latin1_characters() {
        let font = Font::builtin_test_font();

        for code in 0x20u8..=0x7Eu8 {
            let ch = code as char;
            let gid = font.glyph_id_for_char(ch);
            assert_ne!(gid, 0, "ASCII char {ch:?} (0x{code:02X}) mapped to .notdef");
            assert!(font.glyph_advance(ch, 16.0) > 0.0);
        }

        for ch in "áéíóúãõçÁÉÍÓÚÃÕÇàâêôüñÀÂÊÔÜÑ".chars() {
            let gid = font.glyph_id_for_char(ch);
            assert_ne!(gid, 0, "Latin-1 char {ch:?} mapped to .notdef");
            let glyph = font
                .rasterize_char(ch, 24.0)
                .expect("accented char must rasterize");
            assert!(glyph.width > 0 && glyph.height > 0);
            assert!(glyph.coverage.iter().any(|&v| v > 200));
        }

        for ch in "\u{2018}\u{2019}\u{201C}\u{201D}\u{2013}\u{2014}\u{2026}\u{2022}\u{00B7}".chars()
        {
            let gid = font.glyph_id_for_char(ch);
            assert_ne!(gid, 0, "typographic char {ch:?} mapped to .notdef");
            let glyph = font
                .rasterize_char(ch, 24.0)
                .expect("typographic char must rasterize");
            assert!(glyph.coverage.iter().any(|&v| v > 200));
        }
        assert_eq!(
            font.glyph_id_for_char('\u{00A0}'),
            font.glyph_id_for_char(' '),
            "no-break space shares the space glyph"
        );
        for ch in ['\u{2009}', '\u{202F}'] {
            assert_eq!(font.glyph_id_for_char(ch), font.glyph_id_for_char(' '));
        }
        let zwsp = font.glyph_id_for_char('\u{200B}');
        assert_ne!(zwsp, 0, "zero-width space is not .notdef");
        assert!(font.glyph_advance('\u{200B}', 16.0).abs() < f32::EPSILON);

        // Unmapped non-Latin character falls back cleanly to .notdef (gid 0)
        assert_eq!(font.glyph_id_for_char('漢'), 0);
    }

    #[test]
    fn metrics_and_measure_text_behave_accurately() {
        let font = Font::builtin_test_font();
        let px = 20.0;

        let gid_h = font.glyph_id_for_char('H');
        let metrics_h = font
            .glyph_metrics(gid_h, px)
            .expect("metrics for H must exist");
        assert_eq!(metrics_h.glyph_id, gid_h);
        assert!((metrics_h.advance_width - font.glyph_advance('H', px)).abs() < 1e-5);
        assert!(metrics_h.bounds_ymax > 650);
        assert!(font.glyph_metrics(u16::MAX, px).is_none());

        let w_hello = font.measure_text("Hello World", px);
        let w_sum: f32 = "Hello World"
            .chars()
            .map(|c| font.glyph_advance(c, px))
            .sum();
        assert!((w_hello - w_sum).abs() < 1e-4);
        assert!(w_hello > 0.0);

        // Edge font sizes for metrics
        assert_eq!(font.ascender(0.0), 0.0);
        assert_eq!(font.descender(-10.0), 0.0);
        assert_eq!(font.measure_text("Hello", f32::NAN), 0.0);
    }

    #[test]
    fn rasterizer_produces_clean_holes_and_baseline_bearings() {
        let font = Font::builtin_test_font();
        let px = 48.0;

        // Space is empty with positive advance_x
        let space = font.rasterize_char(' ', px).expect("space rasterizes");
        assert_eq!(space.width, 0);
        assert_eq!(space.height, 0);
        assert!(space.coverage.is_empty());
        assert!(space.advance_x > 0.0);

        // 'O': outer clockwise ring + inner counter-clockwise hole
        let glyph_o = font.rasterize_char('O', px).expect("O rasterizes");
        assert!(glyph_o.width >= 20 && glyph_o.height >= 28);
        assert!(glyph_o.bearing_x > 0);
        assert!(glyph_o.bearing_y > 30);
        let cx = (glyph_o.width / 2) as usize;
        let cy = (glyph_o.height / 2) as usize;
        let w = glyph_o.width as usize;
        // Center of 'O' must be completely empty (0 coverage)
        assert_eq!(glyph_o.coverage[cy * w + cx], 0);
        // Top, bottom, left, right walls of 'O' must be solidly filled
        assert!(glyph_o.coverage[2 * w + cx] > 200);
        assert!(glyph_o.coverage[(glyph_o.height as usize - 3) * w + cx] > 200);
        assert!(glyph_o.coverage[cy * w + 2] > 200);
        assert!(glyph_o.coverage[cy * w + (w - 3)] > 200);

        // '8': two holes (upper & lower) separated by filled center waist
        let glyph_8 = font.rasterize_char('8', px).expect("8 rasterizes");
        let w8 = glyph_8.width as usize;
        let cx8 = w8 / 2;
        let h8 = glyph_8.height as usize;
        assert_eq!(glyph_8.coverage[(h8 / 4) * w8 + cx8], 0);
        assert_eq!(glyph_8.coverage[((3 * h8) / 4) * w8 + cx8], 0);
        assert!(glyph_8.coverage[(h8 / 2) * w8 + cx8] > 200);

        // 'A': open counter triangle + solid crossbar
        let glyph_a = font.rasterize_char('A', px).expect("A rasterizes");
        assert!(glyph_a.coverage.iter().any(|&v| v > 220));
        let wa = glyph_a.width as usize;
        let ha = glyph_a.height as usize;
        assert_eq!(glyph_a.coverage[(ha / 2) * wa + (wa / 2)], 0);

        // 'g': descender extends below baseline => height > bearing_y
        let glyph_g = font.rasterize_char('g', px).expect("g rasterizes");
        assert!((glyph_g.height as i32) > glyph_g.bearing_y);
        assert!(glyph_g.coverage.iter().any(|&v| v > 200));

        // 'H' and 'l': sit on baseline => bearing_y roughly matches height
        let glyph_h = font.rasterize_char('H', px).expect("H rasterizes");
        let glyph_l = font.rasterize_char('l', px).expect("l rasterizes");
        assert!((glyph_h.height as i32 - glyph_h.bearing_y).abs() <= 1);
        assert!((glyph_l.height as i32 - glyph_l.bearing_y).abs() <= 1);
        assert!(glyph_h.coverage.contains(&255));
        assert!(glyph_l.coverage.contains(&255));

        // Check every printable ASCII glyph renders non-empty (except space)
        for code in 0x21u8..=0x7Eu8 {
            let ch = code as char;
            let g = font.rasterize_char(ch, 32.0).expect("must rasterize");
            assert!(
                g.width > 0 && g.height > 0 && g.coverage.iter().any(|&c| c > 150),
                "glyph {ch:?} produced insufficient pixels"
            );
        }
    }

    #[test]
    fn raster_cache_returns_identical_results_and_handles_eviction() {
        let font = Font::builtin_test_font();
        let g1 = font.rasterize_char('R', 24.0).expect("first rasterize");
        let g2 = font.rasterize_char('R', 24.0).expect("cached rasterize");
        assert_eq!(g1, g2);

        // Negative zero canonicalizes cleanly with +0.0
        let z1 = font.rasterize_char('A', 0.0).expect("zero size");
        let z2 = font.rasterize_char('A', -0.0).expect("neg zero size");
        assert_eq!(z1, z2);
        assert_eq!(z1.width, 0);

        // Clone shares cache across threads
        let font_clone = font.clone();
        let handle = std::thread::spawn(move || {
            font_clone
                .rasterize_char('O', 30.0)
                .expect("cross-thread rasterize")
        });
        let thread_o = handle.join().expect("thread join");
        let main_o = font.rasterize_char('O', 30.0).expect("main rasterize");
        assert_eq!(thread_o, main_o);
    }

    #[test]
    fn parses_cmap_format0_short_loca_and_shared_hmtx_advance() {
        // Build minimal font with:
        // - cmap format 0 (Mac Roman) mapping 'A' (0x41) -> gid 1, 'B' (0x42) -> gid 2
        // - indexToLocFormat = 0 (short u16*2)
        // - numberOfHMetrics = 1 (gid 1 and gid 2 inherit advance from gid 0!)
        let mut cmap = Vec::new();
        write_u16(&mut cmap, 0); // version
        write_u16(&mut cmap, 1); // numTables
        write_u16(&mut cmap, 1); // Mac
        write_u16(&mut cmap, 0); // Roman
        write_u32(&mut cmap, 12); // offset
        write_u16(&mut cmap, 0); // format 0
        write_u16(&mut cmap, 262); // length
        write_u16(&mut cmap, 0); // language
        let mut map = [0u8; 256];
        map[0x41] = 1;
        map[0x42] = 2;
        cmap.extend_from_slice(&map);

        let g1 = encode_simple_square_glyph(100, 0, 500, 700);
        let g2 = encode_simple_square_glyph(50, 0, 450, 700);
        let mut glyf = Vec::new();
        let off0 = 0u16;
        let off1 = (glyf.len() / 2) as u16;
        glyf.extend_from_slice(&g1);
        let off2 = (glyf.len() / 2) as u16;
        glyf.extend_from_slice(&g2);
        let off3 = (glyf.len() / 2) as u16;

        let mut loca = Vec::new();
        write_u16(&mut loca, off0); // gid 0 empty (0..0)
        write_u16(&mut loca, off1);
        write_u16(&mut loca, off2);
        write_u16(&mut loca, off3);

        let mut hmtx = Vec::new();
        write_u16(&mut hmtx, 600); // gid 0 advance
        write_i16(&mut hmtx, 0); // gid 0 lsb
        write_i16(&mut hmtx, 100); // gid 1 lsb (inherits advance 600)
        write_i16(&mut hmtx, 50); // gid 2 lsb (inherits advance 600)

        let bytes = assemble_sfnt(vec![
            (*b"head", make_head(1000, 0)),
            (*b"hhea", make_hhea(800, -200, 0, 1)),
            (*b"maxp", make_maxp(3)),
            (*b"cmap", cmap),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"glyf", glyf),
        ]);

        let font = Font::from_ttf_bytes(&bytes, &ResourceLimits::default())
            .expect("format 0 + short loca font must parse");
        assert_eq!(font.glyph_id_for_char('A'), 1);
        assert_eq!(font.glyph_id_for_char('B'), 2);
        assert_eq!(font.glyph_id_for_char('𝄞'), 0);
        assert!((font.glyph_advance('A', 20.0) - 12.0).abs() < 1e-5);
        assert!((font.glyph_advance('B', 20.0) - 12.0).abs() < 1e-5);
        let m2 = font.glyph_metrics(2, 20.0).expect("gid 2 metrics");
        assert!((m2.left_side_bearing - 1.0).abs() < 1e-5);

        let rast = font
            .rasterize_char('A', 20.0)
            .expect("square glyph rasterizes");
        assert_eq!(rast.width, 8);
        assert_eq!(rast.height, 14);
        assert!(rast.coverage.iter().all(|&c| c == 255));
    }

    #[test]
    fn parses_cmap_format12_and_all_off_curve_contour() {
        // cmap format 12 mapping U+1F680 ('🚀') -> gid 1 (4-point all-off-curve diamond/circle)
        let mut cmap = Vec::new();
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 1);
        write_u16(&mut cmap, 3);
        write_u16(&mut cmap, 10);
        write_u32(&mut cmap, 12);
        // Format 12 subtable:
        write_u16(&mut cmap, 12);
        write_u16(&mut cmap, 0);
        write_u32(&mut cmap, 28); // length = 16 + 1*12
        write_u32(&mut cmap, 0);
        write_u32(&mut cmap, 1); // numGroups
        write_u32(&mut cmap, 0x1F680);
        write_u32(&mut cmap, 0x1F680);
        write_u32(&mut cmap, 1);

        // Glyph 1: 4 off-curve points forming a smooth blob
        let mut g1 = Vec::new();
        write_i16(&mut g1, 1);
        write_i16(&mut g1, 100);
        write_i16(&mut g1, 100);
        write_i16(&mut g1, 700);
        write_i16(&mut g1, 700);
        write_u16(&mut g1, 3);
        write_u16(&mut g1, 0);
        g1.extend_from_slice(&[0, 0, 0, 0]); // all off-curve!
        write_i16(&mut g1, 100);
        write_i16(&mut g1, 0);
        write_i16(&mut g1, 600);
        write_i16(&mut g1, 0);
        write_i16(&mut g1, 100);
        write_i16(&mut g1, 600);
        write_i16(&mut g1, 0);
        write_i16(&mut g1, -600);

        let mut loca = Vec::new();
        write_u32(&mut loca, 0);
        write_u32(&mut loca, 0);
        write_u32(&mut loca, g1.len() as u32);

        let mut hmtx = Vec::new();
        write_u16(&mut hmtx, 800);
        write_i16(&mut hmtx, 0);
        write_u16(&mut hmtx, 800);
        write_i16(&mut hmtx, 100);

        let bytes = assemble_sfnt(vec![
            (*b"head", make_head(1000, 1)),
            (*b"hhea", make_hhea(800, -200, 0, 2)),
            (*b"maxp", make_maxp(2)),
            (*b"cmap", cmap),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"glyf", g1),
        ]);

        let font = Font::from_ttf_bytes(&bytes, &ResourceLimits::default())
            .expect("format 12 font must parse");
        assert_eq!(font.glyph_id_for_char('🚀'), 1);
        let rast = font
            .rasterize_char('🚀', 32.0)
            .expect("all-off-curve contour must rasterize");
        assert!(rast.width > 8 && rast.height > 8);
        assert!(rast.coverage.contains(&255));
    }

    #[test]
    fn parses_cmap_format4_with_id_range_offset_table() {
        let mut cmap = Vec::new();
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 1);
        write_u16(&mut cmap, 3);
        write_u16(&mut cmap, 1);
        write_u32(&mut cmap, 12);

        // 2 segments: [0x41..=0x42] using idRangeOffset, plus sentinel 0xFFFF
        // Subtable header (16) + 2*8 (16) + glyphIdArray (4) = 36 bytes
        write_u16(&mut cmap, 4); // format
        write_u16(&mut cmap, 36); // length
        write_u16(&mut cmap, 0); // language
        write_u16(&mut cmap, 4); // segCountX2
        write_u16(&mut cmap, 4); // searchRange
        write_u16(&mut cmap, 1); // entrySelector
        write_u16(&mut cmap, 0); // rangeShift
                                 // endCode
        write_u16(&mut cmap, 0x0042);
        write_u16(&mut cmap, 0xFFFF);
        write_u16(&mut cmap, 0); // reservedPad
                                 // startCode
        write_u16(&mut cmap, 0x0041);
        write_u16(&mut cmap, 0xFFFF);
        // idDelta
        write_i16(&mut cmap, 0);
        write_i16(&mut cmap, 1);
        // idRangeOffset: at seg 0, distance to glyphIdArray[0] is 2 entries = 4 bytes
        write_u16(&mut cmap, 4);
        write_u16(&mut cmap, 0);
        // glyphIdArray: 'A' -> 1, 'B' -> 0 (missing!)
        write_u16(&mut cmap, 1);
        write_u16(&mut cmap, 0);

        let g1 = encode_simple_square_glyph(0, 0, 400, 400);
        let mut loca = Vec::new();
        write_u32(&mut loca, 0);
        write_u32(&mut loca, 0);
        write_u32(&mut loca, g1.len() as u32);

        let mut hmtx = Vec::new();
        write_u16(&mut hmtx, 500);
        write_i16(&mut hmtx, 0);
        write_u16(&mut hmtx, 500);
        write_i16(&mut hmtx, 0);

        let bytes = assemble_sfnt(vec![
            (*b"head", make_head(1000, 1)),
            (*b"hhea", make_hhea(800, -200, 0, 2)),
            (*b"maxp", make_maxp(2)),
            (*b"cmap", cmap),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"glyf", g1),
        ]);

        let font = Font::from_ttf_bytes(&bytes, &ResourceLimits::default())
            .expect("format 4 idRangeOffset font must parse");
        assert_eq!(font.glyph_id_for_char('A'), 1);
        assert_eq!(font.glyph_id_for_char('B'), 0);
    }

    #[test]
    fn rejects_corrupted_truncated_and_limit_violating_fonts_and_logs_medium_tier() {
        let log_scope = lumen_error::ScopedThreadLogDir::new_temp("font_errors");
        let valid = Font::builtin_test_font_bytes();

        // 1. Truncated prefixes
        for len in [0usize, 4, 12, 32, 64, 128, valid.len() / 2] {
            let err = Font::from_ttf_bytes(&valid[..len], &ResourceLimits::default())
                .expect_err("truncated TTF must fail");
            assert_eq!(err.tier, ErrorTier::Medium);
            assert_eq!(err.subsystem, Subsystem::Font);
        }

        // 2. Arbitrary non-TTF garbage
        let garbage = b"<html><body>not a font</body></html>";
        let err = Font::from_ttf_bytes(garbage, &ResourceLimits::default())
            .expect_err("garbage must fail");
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Font);

        // 3. Exceeded max_font_bytes
        let tiny_byte_limit = ResourceLimits {
            max_font_bytes: 512,
            ..ResourceLimits::default()
        };
        let err = Font::from_ttf_bytes(&valid, &tiny_byte_limit)
            .expect_err("must enforce max_font_bytes");
        assert_eq!(err.code, "FONT_BYTES");

        // 4. Exceeded max_font_glyphs
        let tiny_glyph_limit = ResourceLimits {
            max_font_glyphs: 10,
            ..ResourceLimits::default()
        };
        let err = Font::from_ttf_bytes(&valid, &tiny_glyph_limit)
            .expect_err("must enforce max_font_glyphs");
        assert_eq!(err.code, "FONT_GLYPHS");

        // 5. Exceeded max_glyph_contours & max_glyph_points
        let tiny_contour_limit = ResourceLimits {
            max_glyph_contours: 1,
            ..ResourceLimits::default()
        };
        let err = Font::from_ttf_bytes(&valid, &tiny_contour_limit)
            .expect_err("must enforce max_glyph_contours");
        assert_eq!(err.code, "GLYPH_CONTOURS");

        let tiny_point_limit = ResourceLimits {
            max_glyph_points: 5,
            ..ResourceLimits::default()
        };
        let err = Font::from_ttf_bytes(&valid, &tiny_point_limit)
            .expect_err("must enforce max_glyph_points");
        assert_eq!(err.code, "GLYPH_POINTS");

        // 6. Zero unitsPerEm
        let mut zero_upem = valid.clone();
        // Find 'head' table offset in directory and zero unitsPerEm
        let mut idx = 12usize;
        let num_tables = u16::from_be_bytes([zero_upem[4], zero_upem[5]]) as usize;
        for _ in 0..num_tables {
            if &zero_upem[idx..idx + 4] == b"head" {
                let off = u32::from_be_bytes([
                    zero_upem[idx + 8],
                    zero_upem[idx + 9],
                    zero_upem[idx + 10],
                    zero_upem[idx + 11],
                ]) as usize;
                zero_upem[off + 18] = 0;
                zero_upem[off + 19] = 0;
                break;
            }
            idx += 16;
        }
        let err = Font::from_ttf_bytes(&zero_upem, &ResourceLimits::default())
            .expect_err("zero unitsPerEm must fail");
        assert_eq!(err.code, "TTF_ZERO_UNITS_PER_EM");

        // 7. Giant table offset
        let mut giant_off = valid.clone();
        giant_off[12 + 8..12 + 12].copy_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
        let err = Font::from_ttf_bytes(&giant_off, &ResourceLimits::default())
            .expect_err("giant table offset must fail");
        assert_eq!(err.code, "TTF_TABLE_OUT_OF_BOUNDS");

        // Verify medium.jsonl actually recorded these errors
        let logs = read_medium_logs(log_scope.path());
        assert!(logs.contains("TTF_ZERO_UNITS_PER_EM"));
        assert!(logs.contains("FONT_BYTES"));
        assert!(logs.contains("\"subsystem\":\"font\""));
    }

    #[test]
    fn rejects_composite_glyph_cycles_and_excessive_depth() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("composite_cycle");

        // Build a synthetic font with 3 glyphs:
        // gid 0: empty, gid 1 -> composite pointing to gid 2, gid 2 -> composite pointing to gid 1
        let mut cmap = Vec::new();
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 1);
        write_u16(&mut cmap, 1);
        write_u16(&mut cmap, 0);
        write_u32(&mut cmap, 12);
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 262);
        write_u16(&mut cmap, 0);
        cmap.extend_from_slice(&[0u8; 256]);

        let make_comp = |target_gid: u16| -> Vec<u8> {
            let mut g = Vec::new();
            write_i16(&mut g, -1); // composite
            write_i16(&mut g, 0);
            write_i16(&mut g, 0);
            write_i16(&mut g, 100);
            write_i16(&mut g, 100);
            write_u16(&mut g, 0x0001 | 0x0002); // words + xy, no MORE_COMPONENTS
            write_u16(&mut g, target_gid);
            write_i16(&mut g, 0);
            write_i16(&mut g, 0);
            g
        };

        let c1 = make_comp(2);
        let c2 = make_comp(1);
        let mut glyf = Vec::new();
        let off1 = 0u32;
        glyf.extend_from_slice(&c1);
        let off2 = glyf.len() as u32;
        glyf.extend_from_slice(&c2);
        let off3 = glyf.len() as u32;

        let mut loca = Vec::new();
        write_u32(&mut loca, 0);
        write_u32(&mut loca, off1);
        write_u32(&mut loca, off2);
        write_u32(&mut loca, off3);

        let mut hmtx = Vec::new();
        for _ in 0..3 {
            write_u16(&mut hmtx, 500);
            write_i16(&mut hmtx, 0);
        }

        let cycle_ttf = assemble_sfnt(vec![
            (*b"head", make_head(1000, 1)),
            (*b"hhea", make_hhea(800, -200, 0, 3)),
            (*b"maxp", make_maxp(3)),
            (*b"cmap", cmap.clone()),
            (*b"hmtx", hmtx.clone()),
            (*b"loca", loca),
            (*b"glyf", glyf),
        ]);

        let err = Font::from_ttf_bytes(&cycle_ttf, &ResourceLimits::default())
            .expect_err("composite cycle must fail");
        assert_eq!(err.code, "TTF_COMPOSITE_CYCLE");

        // Now test valid depth chain: gid 1 -> gid 2 -> gid 3 (simple square), depth 2
        let sq = encode_simple_square_glyph(0, 0, 200, 200);
        let c_to_2 = make_comp(2);
        let c_to_3 = make_comp(3);
        let mut glyf2 = Vec::new();
        let o1 = 0u32;
        glyf2.extend_from_slice(&c_to_2);
        let o2 = glyf2.len() as u32;
        glyf2.extend_from_slice(&c_to_3);
        let o3 = glyf2.len() as u32;
        glyf2.extend_from_slice(&sq);
        let o4 = glyf2.len() as u32;

        let mut loca2 = Vec::new();
        write_u32(&mut loca2, 0);
        write_u32(&mut loca2, o1);
        write_u32(&mut loca2, o2);
        write_u32(&mut loca2, o3);
        write_u32(&mut loca2, o4);

        let mut hmtx2 = Vec::new();
        for _ in 0..4 {
            write_u16(&mut hmtx2, 500);
            write_i16(&mut hmtx2, 0);
        }

        let deep_ttf = assemble_sfnt(vec![
            (*b"head", make_head(1000, 1)),
            (*b"hhea", make_hhea(800, -200, 0, 4)),
            (*b"maxp", make_maxp(4)),
            (*b"cmap", cmap),
            (*b"hmtx", hmtx2),
            (*b"loca", loca2),
            (*b"glyf", glyf2),
        ]);

        assert!(Font::from_ttf_bytes(&deep_ttf, &ResourceLimits::default()).is_ok());

        let depth_1_limit = ResourceLimits {
            max_composite_glyph_depth: 1,
            ..ResourceLimits::default()
        };
        let err = Font::from_ttf_bytes(&deep_ttf, &depth_1_limit)
            .expect_err("depth 2 must fail when limit is 1");
        assert_eq!(err.code, "COMPOSITE_GLYPH_DEPTH");
    }

    #[test]
    fn rejects_invalid_rasterization_arguments_safely() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("raster_errors");
        let font = Font::builtin_test_font();

        let err = font
            .rasterize_glyph(u16::MAX, 16.0)
            .expect_err("invalid glyph id must fail");
        assert_eq!(err.code, "INVALID_GLYPH_ID");

        let err = font
            .rasterize_char('A', -5.0)
            .expect_err("negative font size must fail");
        assert_eq!(err.code, "INVALID_FONT_SIZE");

        let err = font
            .rasterize_char('A', f32::NAN)
            .expect_err("NaN font size must fail");
        assert_eq!(err.code, "INVALID_FONT_SIZE");

        // Enormous font size bounded by framebuffer limit instead of OOM
        let err = font
            .rasterize_char('M', 50_000.0)
            .expect_err("oversized glyph bitmap must fail");
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Font);
    }

    #[test]
    fn all_counter_hole_glyphs_have_hollow_interiors() {
        let font = Font::builtin_test_font();
        let px = 48.0;

        // Single-hole glyphs centered or horizontally centered in their counter
        for (ch, frac_x, frac_y) in [
            ('O', 0.50, 0.50),
            ('D', 0.50, 0.50),
            ('P', 0.50, 0.28),
            ('R', 0.50, 0.28),
            ('Q', 0.50, 0.48),
            ('A', 0.50, 0.55),
            ('a', 0.48, 0.50),
            ('b', 0.52, 0.68),
            ('d', 0.48, 0.68),
            ('e', 0.50, 0.30),
            ('g', 0.48, 0.35),
            ('o', 0.50, 0.50),
            ('p', 0.52, 0.35),
            ('q', 0.48, 0.35),
            ('0', 0.50, 0.50),
            ('4', 0.55, 0.52),
            ('6', 0.50, 0.68),
            ('9', 0.50, 0.32),
        ] {
            let g = font.rasterize_char(ch, px).expect("rasterize hole glyph");
            let x = ((g.width as f32) * frac_x) as usize;
            let y = ((g.height as f32) * frac_y) as usize;
            let cov = g.coverage[y * (g.width as usize) + x];
            assert_eq!(
                cov, 0,
                "expected hollow counter at ({x},{y}) for glyph '{ch}' ({}x{})",
                g.width, g.height
            );
        }

        // 'B' has upper and lower bowl holes
        let gb = font.rasterize_char('B', px).expect("rasterize B");
        let wb = gb.width as usize;
        let hb = gb.height as usize;
        assert_eq!(gb.coverage[(hb / 4) * wb + (wb / 2)], 0);
        assert_eq!(gb.coverage[((3 * hb) / 4) * wb + (wb / 2)], 0);
    }

    #[test]
    fn parses_composite_glyph_transforms_and_point_matching() {
        let mut cmap = Vec::new();
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 1);
        write_u16(&mut cmap, 3);
        write_u16(&mut cmap, 1);
        write_u32(&mut cmap, 12);
        // Format 4 mapping 'A'->1 (base), 'B'->2 (scaled composite), 'C'->3 (point-matched composite)
        write_u16(&mut cmap, 4);
        write_u16(&mut cmap, 32);
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 4);
        write_u16(&mut cmap, 4);
        write_u16(&mut cmap, 1);
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 0x0043);
        write_u16(&mut cmap, 0xFFFF);
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 0x0041);
        write_u16(&mut cmap, 0xFFFF);
        write_i16(&mut cmap, 1 - 0x0041);
        write_i16(&mut cmap, 1);
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 0);

        let g1 = encode_simple_square_glyph(0, 0, 200, 200);

        // gid 2: composite referencing gid 1 with WE_HAVE_AN_X_AND_Y_SCALE (2.0x, 1.5x) + offset (100, 50)
        // Note: F2Dot14 max < 2.0, so use 0.5x (8192) and 1.0x (16384)
        let mut g2 = Vec::new();
        write_i16(&mut g2, -1);
        write_i16(&mut g2, 100);
        write_i16(&mut g2, 50);
        write_i16(&mut g2, 200);
        write_i16(&mut g2, 250);
        // ARG_1_AND_2_ARE_WORDS (1) | ARGS_ARE_XY_VALUES (2) | WE_HAVE_AN_X_AND_Y_SCALE (0x40)
        write_u16(&mut g2, 0x0001 | 0x0002 | 0x0040);
        write_u16(&mut g2, 1);
        write_i16(&mut g2, 100);
        write_i16(&mut g2, 50);
        write_i16(&mut g2, 8192); // xscale = 0.5 => width 100
        write_i16(&mut g2, 16384); // yscale = 1.0 => height 200
        while g2.len() % 4 != 0 {
            g2.push(0);
        }

        // gid 3: composite with two components, second anchored by point matching + 2x2 matrix
        let mut g3 = Vec::new();
        write_i16(&mut g3, -1);
        write_i16(&mut g3, 0);
        write_i16(&mut g3, 0);
        write_i16(&mut g3, 400);
        write_i16(&mut g3, 400);
        // Comp 1: MORE_COMPONENTS | WORDS | XY
        write_u16(&mut g3, 0x0001 | 0x0002 | 0x0020);
        write_u16(&mut g3, 1);
        write_i16(&mut g3, 0);
        write_i16(&mut g3, 0);
        // Comp 2: point matching (no ARGS_ARE_XY_VALUES) + WE_HAVE_A_TWO_BY_TWO (0x80)
        // Match parent point 2 (200, 200) to component point 0 (0, 0) => shifts comp 2 by (+200, +200)
        write_u16(&mut g3, 0x0080);
        write_u16(&mut g3, 1);
        g3.push(2); // arg1: parent point index 2
        g3.push(0); // arg2: component point index 0
        write_i16(&mut g3, 16384); // xscale = 1.0
        write_i16(&mut g3, 0);
        write_i16(&mut g3, 0);
        write_i16(&mut g3, 16384); // yscale = 1.0
        while g3.len() % 4 != 0 {
            g3.push(0);
        }

        let mut glyf = Vec::new();
        let o1 = 0u32;
        glyf.extend_from_slice(&g1);
        let o2 = glyf.len() as u32;
        glyf.extend_from_slice(&g2);
        let o3 = glyf.len() as u32;
        glyf.extend_from_slice(&g3);
        let o4 = glyf.len() as u32;

        let mut loca = Vec::new();
        write_u32(&mut loca, 0);
        write_u32(&mut loca, o1);
        write_u32(&mut loca, o2);
        write_u32(&mut loca, o3);
        write_u32(&mut loca, o4);

        let mut hmtx = Vec::new();
        for _ in 0..4 {
            write_u16(&mut hmtx, 500);
            write_i16(&mut hmtx, 0);
        }

        let bytes = assemble_sfnt(vec![
            (*b"head", make_head(1000, 1)),
            (*b"hhea", make_hhea(800, -200, 0, 4)),
            (*b"maxp", make_maxp(4)),
            (*b"cmap", cmap),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"glyf", glyf),
        ]);

        let font = Font::from_ttf_bytes(&bytes, &ResourceLimits::default())
            .expect("composite transforms font must parse");
        // At 100px (scale 0.1): gid 2 has x: 100..200 (10px..20px), y: 50..250 (5px..25px)
        let r2 = font
            .rasterize_char('B', 100.0)
            .expect("rasterize scaled composite");
        assert_eq!(r2.width, 10);
        assert_eq!(r2.height, 20);
        assert_eq!(r2.bearing_x, 10);
        assert_eq!(r2.bearing_y, 25);

        // gid 3 spans (0..400) at 50px (scale 0.05) => 20x20 bounding box
        let r3 = font
            .rasterize_char('C', 50.0)
            .expect("rasterize point-matched composite");
        assert_eq!(r3.width, 20);
        assert_eq!(r3.height, 20);
        assert_eq!(r3.coverage[0], 0); // top-left corner belongs to empty upper-left quadrant
        assert_eq!(r3.coverage[19 * 20], 255); // bottom-left quadrant is comp 1
        assert_eq!(r3.coverage[19], 255); // top-right quadrant is comp 2
    }

    #[test]
    fn validates_bad_tables_and_cache_eviction_deterministically() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("table_validation");

        // An 'OTTO' font without its CFF table is rejected cleanly
        let mut otto = Font::builtin_test_font_bytes();
        otto[0..4].copy_from_slice(b"OTTO");
        let err = Font::from_ttf_bytes(&otto, &ResourceLimits::default())
            .expect_err("OTTO without CFF must be rejected");
        assert_eq!(err.code, "TTF_MISSING_TABLE");

        // Decreasing loca offsets rejected
        let mut loca_bad = Vec::new();
        write_u32(&mut loca_bad, 16);
        write_u32(&mut loca_bad, 8);
        let bad_ttf = assemble_sfnt(vec![
            (*b"head", make_head(1000, 1)),
            (*b"hhea", make_hhea(800, -200, 0, 1)),
            (*b"maxp", make_maxp(1)),
            (*b"cmap", vec![0, 0, 0, 0]),
            (*b"hmtx", vec![0, 100, 0, 0]),
            (*b"loca", loca_bad),
            (*b"glyf", vec![0; 32]),
        ]);
        let err = Font::from_ttf_bytes(&bad_ttf, &ResourceLimits::default())
            .expect_err("empty cmap or bad loca must fail");
        assert_eq!(err.tier, ErrorTier::Medium);

        // Cache eviction past MAX_RASTER_CACHE_ENTRIES + determinism check
        let font = Font::builtin_test_font();
        let gid_a = font.glyph_id_for_char('A');
        let baseline = font.rasterize_glyph(gid_a, 24.0).expect("baseline raster");
        for i in 1..=(MAX_RASTER_CACHE_ENTRIES + 32) {
            let size = 10.0 + (i as f32) * 0.001;
            let _ = font.rasterize_glyph(gid_a, size).expect("eviction raster");
        }
        let after_evict = font
            .rasterize_glyph(gid_a, 24.0)
            .expect("re-raster after evict");
        assert_eq!(baseline, after_evict);
    }

    #[test]
    fn font_registry_resolves_families_falls_back_and_enforces_web_font_limit() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("font_registry");
        let limits = ResourceLimits::strict_for_tests();
        let fallback = Font::builtin_test_font();
        let mut reg = FontRegistry::new(fallback.clone());
        assert!(reg.is_empty());

        let ttf_bytes = Font::builtin_test_font_bytes();
        reg.register_ttf_bytes("CustomOne", &ttf_bytes, &limits)
            .expect("register first web font");
        reg.register_ttf_bytes("CustomTwo", &ttf_bytes, &limits)
            .expect("register second web font");
        assert_eq!(reg.len(), 2);

        // Comma-separated quoted font-family resolves case-insensitively.
        let resolved = reg.resolve(&FontRequest::regular(Some(
            "'MissingFont', \"customone\", sans-serif",
        )));
        assert_eq!(resolved.units_per_em(), fallback.units_per_em());

        // Unknown font falls back cleanly.
        let fb = reg.resolve(&FontRequest::regular(Some("NonExistent")));
        assert_eq!(fb.units_per_em(), fallback.units_per_em());

        // Exceeding max_web_fonts (2 in strict_for_tests) fails closed with WEB_FONTS.
        let err = reg
            .register_ttf_bytes("CustomThree", &ttf_bytes, &limits)
            .expect_err("3rd web font must fail");
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Font);
        assert_eq!(err.code, "WEB_FONTS");
    }
}
