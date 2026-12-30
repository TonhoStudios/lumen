//! `fvar` (axes) and `avar` (their non-linear mapping).

use lumen_error::LumenError;

use super::{i16_at, invalid, u16_at, u32_at, MAX_AXES};

/// Smallest `fvar` axis record.
const AXIS_RECORD: usize = 20;

/// One axis of variation, in user units (`wght` 200..900, say).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Axis {
    pub(crate) tag: [u8; 4],
    pub(crate) min: f32,
    pub(crate) default: f32,
    pub(crate) max: f32,
}

impl Axis {
    /// `value`, clamped to the axis, as F2Dot14 in `[-1, 1]` with the default at 0.
    pub(super) fn normalize(&self, value: f32) -> i16 {
        let value = value.clamp(self.min, self.max);
        let normalized = if value < self.default {
            -(self.default - value) / (self.default - self.min)
        } else if value > self.default {
            (value - self.default) / (self.max - self.default)
        } else {
            0.0
        };
        (normalized * 16384.0).round() as i16
    }
}

fn fixed_at(data: &[u8], offset: usize) -> Option<f32> {
    u32_at(data, offset).map(|v| (f64::from(v as i32) / 65536.0) as f32)
}

pub(super) fn parse_fvar(table: &[u8]) -> Result<Vec<Axis>, LumenError> {
    read_axes(table).ok_or_else(|| invalid("fvar"))
}

fn read_axes(table: &[u8]) -> Option<Vec<Axis>> {
    if u16_at(table, 0)? != 1 {
        return None;
    }
    let first = usize::from(u16_at(table, 4)?);
    let count = usize::from(u16_at(table, 8)?);
    let size = usize::from(u16_at(table, 10)?);
    if count == 0 || count > MAX_AXES || size < AXIS_RECORD {
        return None;
    }
    let end = first.checked_add(count.checked_mul(size)?)?;
    let records = table.get(first..end)?;
    records
        .chunks_exact(size)
        .map(|record| {
            let axis = Axis {
                tag: record.get(0..4)?.try_into().ok()?,
                min: fixed_at(record, 4)?,
                default: fixed_at(record, 8)?,
                max: fixed_at(record, 12)?,
            };
            (axis.min <= axis.default && axis.default <= axis.max).then_some(axis)
        })
        .collect()
}

/// The `(from, to)` F2Dot14 pairs of one axis.
pub(super) type SegmentMap = Vec<(i16, i16)>;

pub(super) fn parse_avar(table: &[u8], axis_count: usize) -> Result<Vec<SegmentMap>, LumenError> {
    read_segment_maps(table, axis_count).ok_or_else(|| invalid("avar"))
}

fn read_segment_maps(table: &[u8], axis_count: usize) -> Option<Vec<SegmentMap>> {
    // Version 2 adds deltas after the same segment maps; only the maps are applied.
    if !matches!(u16_at(table, 0)?, 1 | 2) || usize::from(u16_at(table, 6)?) != axis_count {
        return None;
    }
    let mut offset = 8usize;
    let mut maps = Vec::with_capacity(axis_count);
    for _ in 0..axis_count {
        let count = usize::from(u16_at(table, offset)?);
        offset = offset.checked_add(2)?;
        let end = offset.checked_add(count.checked_mul(4)?)?;
        let map: SegmentMap = table
            .get(offset..end)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pair| Some((i16_at(pair, 0)?, i16_at(pair, 2)?)))
            .collect::<Option<_>>()?;
        // Piecewise-linear interpolation only requires strictly increasing `fromCoordinate`.
        // Some real-world variable fonts (e.g. AdelleSansClarin-VF) contain non-monotonic
        // `toCoordinate` entries on unused axis segments; HarfBuzz, FreeType and skrifa
        // accept them and clamp mapped coordinates to [-1.0, 1.0].
        if map.windows(2).any(|w| w[1].0 <= w[0].0) {
            return None;
        }
        offset = end;
        maps.push(map);
    }
    Some(maps)
}

pub(super) fn apply_avar(map: &[(i16, i16)], coord: i16) -> i16 {
    let after = map.partition_point(|&(from, _)| from < coord);
    let mapped = match (
        after.checked_sub(1).and_then(|i| map.get(i)),
        map.get(after),
    ) {
        (_, Some(&(from, to))) if from == coord => to,
        (Some(&(from0, to0)), Some(&(from1, to1))) => {
            let t = f32::from(coord) - f32::from(from0);
            let span = f32::from(from1) - f32::from(from0);
            let rise = f32::from(to1) - f32::from(to0);
            (f32::from(to0) + rise * t / span).round() as i16
        }
        _ => coord,
    };
    mapped.clamp(-16384, 16384)
}
