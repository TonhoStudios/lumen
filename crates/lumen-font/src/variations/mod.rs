//! OpenType font variations: `fvar`/`avar` axes, `gvar` outline deltas and `HVAR` advances.
//!
//! All tables are untrusted. A malformed table leaves the font (or the one glyph concerned)
//! drawn as its default instance, and the failure is recorded through `lumen-error`.

mod fvar;
mod gvar;
mod hvar;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use lumen_error::LumenError;

pub(crate) use self::fvar::Axis;
use self::fvar::{apply_avar, parse_avar, parse_fvar, SegmentMap};
pub(crate) use self::gvar::Gvar;
use self::hvar::Hvar;
use crate::ttf::{font_error, ParsedGlyph};

/// Axis tag of `font-weight`.
pub(crate) const WGHT: [u8; 4] = *b"wght";
/// Most axes a font may vary along; released families use fewer than twenty.
const MAX_AXES: usize = 64;
/// Most varied outlines one instance keeps.
const MAX_CACHED_GLYPHS: usize = 2048;

fn invalid(table: &str) -> LumenError {
    font_error(
        "FONT_VARIATIONS_INVALID",
        format!("malformed or unsupported '{table}' table"),
    )
}

fn u16_at(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

fn i16_at(data: &[u8], offset: usize) -> Option<i16> {
    u16_at(data, offset).map(|v| v as i16)
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// How much one axis of a variation region applies at `coord`; all values are F2Dot14.
/// `intermediate` is the region's start and end when the table gives them.
fn axis_scalar(coord: i16, peak: i16, intermediate: Option<(i16, i16)>) -> f32 {
    if peak == 0 || coord == peak {
        return 1.0;
    }
    let (start, end) = match intermediate {
        Some((start, end)) => {
            // Invalid regions are ignored, as the specification asks.
            if start > peak || peak > end || (start < 0 && end > 0) {
                return 1.0;
            }
            (start, end)
        }
        None => (peak.min(0), peak.max(0)),
    };
    if coord <= start || coord >= end {
        return 0.0;
    }
    let (coord, peak) = (f32::from(coord), f32::from(peak));
    if coord < peak {
        (coord - f32::from(start)) / (peak - f32::from(start))
    } else {
        (f32::from(end) - coord) / (f32::from(end) - peak)
    }
}

/// The variation tables of one face with `glyf` outlines.
#[derive(Debug, Clone)]
pub(crate) struct VariationTables {
    axes: Vec<Axis>,
    avar: Vec<SegmentMap>,
    pub(crate) gvar: Gvar,
    hvar: Option<Hvar>,
}

impl VariationTables {
    /// `None` when the face does not vary, or its `fvar` or `gvar` header is unusable.
    pub(crate) fn parse(
        fvar: Option<&[u8]>,
        avar: Option<&[u8]>,
        gvar: Option<&[u8]>,
        hvar: Option<&[u8]>,
        num_glyphs: u16,
    ) -> Option<Box<Self>> {
        let (fvar, gvar) = (fvar?, gvar?);
        // Each parser failure is recorded where it happens.
        let axes = parse_fvar(fvar).ok()?;
        let gvar = Gvar::parse(gvar, axes.len(), num_glyphs).ok()?;
        let avar = avar
            .and_then(|table| parse_avar(table, axes.len()).ok())
            .unwrap_or_default();
        let hvar = hvar.and_then(|table| Hvar::parse(table, axes.len()).ok());
        Some(Box::new(Self {
            axes,
            avar,
            gvar,
            hvar,
        }))
    }

    pub(crate) fn axis(&self, tag: [u8; 4]) -> Option<&Axis> {
        self.axes.iter().find(|axis| axis.tag == tag)
    }

    /// The normalized F2Dot14 coordinates of the user-space `settings`; axes not named stay
    /// at their default, unknown tags and non-finite values are ignored.
    pub(crate) fn normalize(&self, settings: &[([u8; 4], f32)]) -> Vec<i16> {
        self.axes
            .iter()
            .enumerate()
            .map(|(index, axis)| {
                let value = settings
                    .iter()
                    .rev()
                    .find(|(tag, value)| *tag == axis.tag && value.is_finite())
                    .map_or(axis.default, |&(_, value)| value);
                let coord = axis.normalize(value);
                self.avar
                    .get(index)
                    .map_or(coord, |map| apply_avar(map, coord))
            })
            .collect()
    }
}

/// A varied outline and the change of its advance that its phantom points give.
#[derive(Debug)]
pub(crate) struct VariedGlyph {
    pub(crate) outline: ParsedGlyph,
    pub(crate) advance_delta: f32,
}

#[derive(Debug, Default)]
struct GlyphCache {
    entries: HashMap<u16, Arc<VariedGlyph>>,
    order: VecDeque<u16>,
}

/// One point of a face's variation space, with what has been computed for it.
#[derive(Debug)]
pub(crate) struct Instance {
    /// Tells this instance's bitmaps from those of others of the same face; never 0.
    pub(crate) id: u64,
    pub(crate) coords: Box<[i16]>,
    /// Weight of each `HVAR` region here.
    hvar_scalars: Vec<f32>,
    glyphs: Mutex<GlyphCache>,
}

impl Instance {
    pub(crate) fn new(tables: &VariationTables, coords: Vec<i16>) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let hvar_scalars = tables
            .hvar
            .as_ref()
            .map_or_else(Vec::new, |hvar| hvar.region_scalars(&coords));
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            coords: coords.into(),
            hvar_scalars,
            glyphs: Mutex::default(),
        }
    }

    /// The advance change of `gid` from `HVAR`; `None` when the outline has to tell it.
    pub(crate) fn hvar_advance_delta(&self, tables: &VariationTables, gid: u16) -> Option<f32> {
        tables.hvar.as_ref()?.advance_delta(gid, &self.hvar_scalars)
    }

    /// The outline of `gid` here, made by `vary` when it is not cached.
    pub(crate) fn glyph(
        &self,
        gid: u16,
        vary: impl FnOnce(&[i16]) -> Option<VariedGlyph>,
    ) -> Option<Arc<VariedGlyph>> {
        let lock = || self.glyphs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(glyph) = lock().entries.get(&gid) {
            return Some(Arc::clone(glyph));
        }
        let glyph = Arc::new(vary(&self.coords)?);
        let mut cache = lock();
        if !cache.entries.contains_key(&gid) {
            while cache.entries.len() >= MAX_CACHED_GLYPHS {
                let Some(oldest) = cache.order.pop_front() else {
                    break;
                };
                cache.entries.remove(&oldest);
            }
            cache.order.push_back(gid);
            cache.entries.insert(gid, Arc::clone(&glyph));
        }
        Some(glyph)
    }
}
