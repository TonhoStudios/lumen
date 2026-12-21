//! Color glyphs: layered outlines (`COLR` version 0 with a `CPAL` palette) and embedded PNG
//! bitmaps (`CBLC`/`CBDT`), as used by emoji fonts.
//!
//! The tables are kept compactly (only the parts that drawing reads) and every lookup at draw
//! time is bounds-checked against untrusted offsets: a broken record makes the glyph fall back
//! to its plain outline, never a panic.

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::ttf::font_error;

/// Most layers one `COLR` glyph may stack.
pub(crate) const MAX_COLOR_LAYERS: usize = 512;
/// Largest PNG, in bytes, one embedded bitmap glyph may hold.
const MAX_BITMAP_GLYPH_BYTES: usize = 1 << 20;
/// Largest side, in pixels, of an embedded bitmap glyph.
const MAX_BITMAP_GLYPH_SIDE: u32 = 1024;
/// Palette index that stands for the text's own color.
const FOREGROUND: u16 = 0xFFFF;

/// The color data of one font face.
#[derive(Debug, Clone)]
pub(crate) struct ColorTables {
    layers: Option<ColorLayers>,
    bitmaps: Option<ColorBitmaps>,
}

impl ColorTables {
    /// Reads whichever color tables the face has; `None` when it has none that can be used.
    /// A malformed table is reported and left out, so the face still draws plain outlines.
    pub(crate) fn parse(
        colr: Option<&[u8]>,
        cpal: Option<&[u8]>,
        cblc: Option<&[u8]>,
        cbdt: Option<&[u8]>,
        num_glyphs: u16,
    ) -> Option<Box<Self>> {
        let layers = match (colr, cpal) {
            (Some(colr), Some(cpal)) => ColorLayers::parse(colr, cpal, num_glyphs).ok(),
            _ => None,
        };
        let bitmaps = match (cblc, cbdt) {
            (Some(cblc), Some(cbdt)) => ColorBitmaps::parse(cblc, cbdt).ok(),
            _ => None,
        };
        if layers.is_none() && bitmaps.is_none() {
            return None;
        }
        Some(Box::new(Self { layers, bitmaps }))
    }

    /// Whether `glyph` has a color form.
    pub(crate) fn has(&self, glyph: u16) -> bool {
        self.layers
            .as_ref()
            .is_some_and(|layers| layers.base_record(glyph).is_some())
            || self
                .bitmaps
                .as_ref()
                .is_some_and(|bitmaps| bitmaps.locate(glyph).is_some())
    }

    /// The layers of `glyph`, bottom first, each as `(glyph, RGBA color)`, with `foreground`
    /// standing in for the text color. `None` when the glyph has no valid layered form.
    pub(crate) fn layers_of(&self, glyph: u16, foreground: [u8; 4]) -> Option<Vec<(u16, [u8; 4])>> {
        self.layers.as_ref()?.layers_of(glyph, foreground)
    }

    /// The embedded bitmap of `glyph`, if it has a valid one.
    pub(crate) fn bitmap_of(&self, glyph: u16, limits: &ResourceLimits) -> Option<EmbeddedBitmap> {
        self.bitmaps.as_ref()?.bitmap_of(glyph, limits)
    }
}

/// `COLR` version 0 records and the first `CPAL` palette.
#[derive(Debug, Clone)]
struct ColorLayers {
    /// Base glyph records, 6 bytes each, sorted by glyph.
    bases: Box<[u8]>,
    /// Layer records, 4 bytes each.
    layers: Box<[u8]>,
    /// Palette 0, as RGBA.
    palette: Box<[[u8; 4]]>,
    num_glyphs: u16,
}

impl ColorLayers {
    fn parse(colr: &[u8], cpal: &[u8], num_glyphs: u16) -> Result<Self, LumenError> {
        let invalid = |what: &str| font_error("COLR_INVALID", what);
        let num_bases = usize::from(be16(colr, 2).ok_or_else(|| invalid("truncated header"))?);
        let bases_at = be32(colr, 4).ok_or_else(|| invalid("truncated header"))? as usize;
        let layers_at = be32(colr, 8).ok_or_else(|| invalid("truncated header"))? as usize;
        let num_layers = usize::from(be16(colr, 12).ok_or_else(|| invalid("truncated header"))?);
        let bases = slice(colr, bases_at, num_bases * 6)
            .ok_or_else(|| invalid("base glyph records out of bounds"))?;
        let layers = slice(colr, layers_at, num_layers * 4)
            .ok_or_else(|| invalid("layer records out of bounds"))?;
        let sorted = bases
            .as_chunks::<6>()
            .0
            .iter()
            .map(|record| u16::from_be_bytes([record[0], record[1]]))
            .is_sorted_by(|a, b| a < b);
        if !sorted {
            return Err(invalid("base glyph records are not sorted"));
        }

        let invalid = |what: &str| font_error("CPAL_INVALID", what);
        let entries = usize::from(be16(cpal, 2).ok_or_else(|| invalid("truncated header"))?);
        let palettes = be16(cpal, 4).ok_or_else(|| invalid("truncated header"))?;
        let records = usize::from(be16(cpal, 6).ok_or_else(|| invalid("truncated header"))?);
        let records_at = be32(cpal, 8).ok_or_else(|| invalid("truncated header"))? as usize;
        if palettes == 0 {
            return Err(invalid("no palettes"));
        }
        let first = usize::from(be16(cpal, 12).ok_or_else(|| invalid("truncated header"))?);
        if first.saturating_add(entries) > records {
            return Err(invalid("palette 0 runs past the color records"));
        }
        let colors = slice(cpal, records_at + first * 4, entries * 4)
            .ok_or_else(|| invalid("color records out of bounds"))?;
        let palette = colors
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bgra| [bgra[2], bgra[1], bgra[0], bgra[3]])
            .collect();

        Ok(Self {
            bases: bases.into(),
            layers: layers.into(),
            palette,
            num_glyphs,
        })
    }

    /// `(first layer, layer count)` of `glyph`.
    fn base_record(&self, glyph: u16) -> Option<(usize, usize)> {
        let records = self.bases.as_chunks::<6>().0;
        let found = records
            .binary_search_by_key(&glyph, |record| u16::from_be_bytes([record[0], record[1]]))
            .ok()?;
        let record = records[found];
        let first = usize::from(u16::from_be_bytes([record[2], record[3]]));
        let count = usize::from(u16::from_be_bytes([record[4], record[5]]));
        (count > 0).then_some((first, count))
    }

    fn layers_of(&self, glyph: u16, foreground: [u8; 4]) -> Option<Vec<(u16, [u8; 4])>> {
        let (first, count) = self.base_record(glyph)?;
        if count > MAX_COLOR_LAYERS {
            return None;
        }
        let records = self
            .layers
            .as_chunks::<4>()
            .0
            .get(first..first.checked_add(count)?)?;
        records
            .iter()
            .map(|record| {
                let layer = u16::from_be_bytes([record[0], record[1]]);
                let index = u16::from_be_bytes([record[2], record[3]]);
                if layer >= self.num_glyphs {
                    return None;
                }
                let color = if index == FOREGROUND {
                    foreground
                } else {
                    *self.palette.get(usize::from(index))?
                };
                Some((layer, color))
            })
            .collect()
    }
}

/// A PNG glyph image and where it sits, in pixels of its strike.
#[derive(Debug, Clone)]
pub(crate) struct EmbeddedBitmap {
    /// Pixels per em the image was made for.
    pub ppem: u8,
    pub bearing_x: i32,
    pub bearing_y: i32,
    pub width: u32,
    pub height: u32,
    /// Straight RGBA.
    pub rgba: Vec<u8>,
}

/// `CBLC` strikes and the `CBDT` data they point into.
#[derive(Debug, Clone)]
struct ColorBitmaps {
    /// The strike used: the one with the most pixels per em.
    strike: Strike,
    cblc: Box<[u8]>,
    cbdt: Box<[u8]>,
}

#[derive(Debug, Clone, Copy)]
struct Strike {
    subtables_at: usize,
    subtable_count: usize,
    ppem: u8,
}

impl ColorBitmaps {
    fn parse(cblc: &[u8], cbdt: &[u8]) -> Result<Self, LumenError> {
        let invalid = |what: &str| font_error("CBLC_INVALID", what);
        let major = be16(cblc, 0).ok_or_else(|| invalid("truncated header"))?;
        if major != 2 && major != 3 {
            return Err(invalid("unsupported version"));
        }
        let sizes = be32(cblc, 4).ok_or_else(|| invalid("truncated header"))? as usize;
        let mut best: Option<Strike> = None;
        for index in 0..sizes.min(256) {
            let at = 8 + index * 48;
            let record = slice(cblc, at, 48).ok_or_else(|| invalid("strike out of bounds"))?;
            let strike = Strike {
                subtables_at: be32(record, 0).unwrap_or(0) as usize,
                subtable_count: be32(record, 8).unwrap_or(0) as usize,
                ppem: record[44],
            };
            let has_room = slice(cblc, strike.subtables_at, strike.subtable_count * 8).is_some();
            if strike.ppem > 0 && has_room && best.is_none_or(|current| strike.ppem > current.ppem)
            {
                best = Some(strike);
            }
        }
        let strike = best.ok_or_else(|| invalid("no usable strike"))?;
        Ok(Self {
            strike,
            cblc: cblc.into(),
            cbdt: cbdt.into(),
        })
    }

    /// The image format and `CBDT` byte range of `glyph`, with metrics the index gives for
    /// every glyph of the subtable (image format 19).
    fn locate(&self, glyph: u16) -> Option<(u16, usize, usize, Option<[u8; 8]>)> {
        let table = &*self.cblc;
        let array = slice(
            table,
            self.strike.subtables_at,
            self.strike.subtable_count * 8,
        )?;
        let entry = array.as_chunks::<8>().0.iter().find(|entry| {
            let first = u16::from_be_bytes([entry[0], entry[1]]);
            let last = u16::from_be_bytes([entry[2], entry[3]]);
            (first..=last).contains(&glyph)
        })?;
        let first = u16::from_be_bytes([entry[0], entry[1]]);
        let last = u16::from_be_bytes([entry[2], entry[3]]);
        let at = self
            .strike
            .subtables_at
            .checked_add(be32(entry, 4)? as usize)?;
        let index_format = be16(table, at)?;
        let image_format = be16(table, at + 2)?;
        let data_at = be32(table, at + 4)? as usize;
        let body = at + 8;
        let nth = usize::from(glyph - first);
        let (start, end, metrics) = match index_format {
            1 => {
                let start = be32(table, body + nth * 4)? as usize;
                let end = be32(table, body + nth * 4 + 4)? as usize;
                (start, end, None)
            }
            3 => {
                let start = usize::from(be16(table, body + nth * 2)?);
                let end = usize::from(be16(table, body + nth * 2 + 2)?);
                (start, end, None)
            }
            2 => {
                let size = be32(table, body)? as usize;
                let metrics: [u8; 8] = slice(table, body + 4, 8)?.try_into().ok()?;
                let start = nth.checked_mul(size)?;
                (start, start.checked_add(size)?, Some(metrics))
            }
            4 => {
                let count = be32(table, body)? as usize;
                let pairs = slice(table, body + 4, count.checked_add(1)?.checked_mul(4)?)?;
                let pairs = pairs.as_chunks::<4>().0;
                let found = pairs[..count]
                    .iter()
                    .position(|pair| u16::from_be_bytes([pair[0], pair[1]]) == glyph)?;
                let start = usize::from(u16::from_be_bytes([pairs[found][2], pairs[found][3]]));
                let next = pairs[found + 1];
                (
                    start,
                    usize::from(u16::from_be_bytes([next[2], next[3]])),
                    None,
                )
            }
            5 => {
                let size = be32(table, body)? as usize;
                let metrics: [u8; 8] = slice(table, body + 4, 8)?.try_into().ok()?;
                let count = be32(table, body + 12)? as usize;
                let ids = slice(table, body + 16, count.checked_mul(2)?)?;
                let position = ids
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .position(|id| u16::from_be_bytes([id[0], id[1]]) == glyph)?;
                let start = position.checked_mul(size)?;
                (start, start.checked_add(size)?, Some(metrics))
            }
            _ => return None,
        };
        if glyph > last || start >= end {
            return None;
        }
        let start = data_at.checked_add(start)?;
        let end = data_at.checked_add(end)?;
        (end <= self.cbdt.len()).then_some((image_format, start, end, metrics))
    }

    fn bitmap_of(&self, glyph: u16, limits: &ResourceLimits) -> Option<EmbeddedBitmap> {
        let (format, start, end, index_metrics) = self.locate(glyph)?;
        let data = self.cbdt.get(start..end)?;
        // Small (5 bytes) and big (8 bytes) metrics both start with height, width, bearing x
        // and bearing y; the PNG length follows them.
        let rest = match format {
            17 => 5,
            18 => 8,
            19 => {
                let metrics = index_metrics?;
                let png = png_after(data, 0)?;
                return decode(png, (metrics[2], metrics[3]), self.strike.ppem, limits);
            }
            _ => return None,
        };
        let bearings = (*data.get(2)?, *data.get(3)?);
        decode(png_after(data, rest)?, bearings, self.strike.ppem, limits)
    }
}

/// The PNG whose 32-bit length is at `at` in `data`.
fn png_after(data: &[u8], at: usize) -> Option<&[u8]> {
    let len = be32(data, at)? as usize;
    if len > MAX_BITMAP_GLYPH_BYTES {
        return None;
    }
    slice(data, at + 4, len)
}

/// Decodes a glyph PNG; `bearings` are the signed bytes stored for it. The stored size is only
/// a hint: the PNG says how big the image really is.
fn decode(
    png: &[u8],
    bearings: (u8, u8),
    ppem: u8,
    limits: &ResourceLimits,
) -> Option<EmbeddedBitmap> {
    let image = match lumen_image::decode_png(png, limits) {
        Ok(image) => image,
        Err(_) => {
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Font,
                "CBDT_INVALID",
                "embedded glyph image could not be decoded",
            );
            return None;
        }
    };
    if image.width == 0
        || image.height == 0
        || image.width > MAX_BITMAP_GLYPH_SIDE
        || image.height > MAX_BITMAP_GLYPH_SIDE
    {
        return None;
    }
    Some(EmbeddedBitmap {
        ppem,
        bearing_x: i32::from(bearings.0.cast_signed()),
        bearing_y: i32::from(bearings.1.cast_signed()),
        width: image.width,
        height: image.height,
        rgba: image.rgba_pixels,
    })
}

fn slice(bytes: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    bytes.get(at..at.checked_add(len)?)
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = slice(bytes, at, 2)?;
    Some(u16::from_be_bytes([pair[0], pair[1]]))
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    let quad = slice(bytes, at, 4)?;
    Some(u32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]))
}

/// Paints coverage `mask` (placed at `(x, y)` in `canvas`) in `color`, source over, onto a
/// premultiplied RGBA canvas `canvas_w` pixels wide.
pub(crate) fn paint_layer(
    canvas: &mut [f32],
    canvas_w: usize,
    mask: &crate::RasterizedGlyph,
    x: usize,
    y: usize,
    color: [u8; 4],
) {
    let alpha = f32::from(color[3]) / 255.0;
    let rgb = [
        f32::from(color[0]) / 255.0 * alpha,
        f32::from(color[1]) / 255.0 * alpha,
        f32::from(color[2]) / 255.0 * alpha,
        alpha,
    ];
    let mask_w = mask.width as usize;
    for (row, line) in mask.coverage.chunks_exact(mask_w.max(1)).enumerate() {
        for (column, &coverage) in line.iter().enumerate() {
            if coverage == 0 {
                continue;
            }
            let k = f32::from(coverage) / 255.0;
            let at = ((y + row) * canvas_w + x + column) * 4;
            let Some(pixel) = canvas.get_mut(at..at + 4) else {
                continue;
            };
            let keep = 1.0 - rgb[3] * k;
            for (channel, source) in pixel.iter_mut().zip(rgb) {
                *channel = source * k + *channel * keep;
            }
        }
    }
}

/// Turns a premultiplied float canvas into straight RGBA bytes, scaling alpha by `opacity`.
pub(crate) fn to_straight_rgba(canvas: &[f32], opacity: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(canvas.len());
    for pixel in canvas.as_chunks::<4>().0 {
        let alpha = pixel[3].clamp(0.0, 1.0);
        if alpha <= 0.0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        for channel in &pixel[..3] {
            out.push(unit_to_byte(channel / alpha));
        }
        out.push(unit_to_byte(alpha * opacity));
    }
    out
}

/// Scales straight RGBA `src` (`src_w`×`src_h`) to `dst_w`×`dst_h` by averaging the source
/// pixels each destination pixel covers (weighted by alpha), then scales alpha by `opacity`.
pub(crate) fn resample(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    opacity: f32,
) -> Vec<u8> {
    let (sw, sh) = (src_w as usize, src_h as usize);
    let mut out = Vec::with_capacity(dst_w as usize * dst_h as usize * 4);
    let fx = src_w as f32 / dst_w as f32;
    let fy = src_h as f32 / dst_h as f32;
    for dy in 0..dst_h as usize {
        let y0 = dy as f32 * fy;
        let y1 = y0 + fy;
        for dx in 0..dst_w as usize {
            let x0 = dx as f32 * fx;
            let x1 = x0 + fx;
            let mut sum = [0.0_f32; 4];
            let mut area = 0.0_f32;
            let mut sy = y0.floor() as usize;
            while (sy as f32) < y1 && sy < sh {
                let wy = (y1.min(sy as f32 + 1.0) - y0.max(sy as f32)).max(0.0);
                let mut sx = x0.floor() as usize;
                while (sx as f32) < x1 && sx < sw {
                    let wx = (x1.min(sx as f32 + 1.0) - x0.max(sx as f32)).max(0.0);
                    let weight = wx * wy;
                    let at = (sy * sw + sx) * 4;
                    if let Some(pixel) = src.get(at..at + 4) {
                        let alpha = f32::from(pixel[3]) / 255.0;
                        for channel in 0..3 {
                            sum[channel] += f32::from(pixel[channel]) / 255.0 * alpha * weight;
                        }
                        sum[3] += alpha * weight;
                    }
                    area += weight;
                    sx += 1;
                }
                sy += 1;
            }
            if area <= 0.0 || sum[3] <= 0.0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            for channel in &sum[..3] {
                out.push(unit_to_byte(channel / sum[3]));
            }
            out.push(unit_to_byte(sum[3] / area * opacity));
        }
    }
    out
}

fn unit_to_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod color_tests;
