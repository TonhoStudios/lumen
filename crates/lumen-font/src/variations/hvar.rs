//! `HVAR`: advance width deltas from an item variation store.

use lumen_error::LumenError;

use super::{axis_scalar, i16_at, invalid, u16_at, u32_at};

const LONG_WORDS: u16 = 0x8000;

/// The `HVAR` table with its region list checked; rows are read per glyph.
#[derive(Debug, Clone)]
pub(super) struct Hvar {
    data: Box<[u8]>,
    axis_count: usize,
    store: usize,
    /// Start of the region records, and their number.
    regions: usize,
    region_count: usize,
    /// Advance width `DeltaSetIndexMap`, 0 when glyph ids index the first data set.
    advance_map: usize,
}

impl Hvar {
    pub(super) fn parse(table: &[u8], axis_count: usize) -> Result<Self, LumenError> {
        Self::read_header(table, axis_count).ok_or_else(|| invalid("HVAR"))
    }

    fn read_header(table: &[u8], axis_count: usize) -> Option<Self> {
        if u16_at(table, 0)? != 1 {
            return None;
        }
        let store = u32_at(table, 4)? as usize;
        let advance_map = u32_at(table, 8)? as usize;
        if u16_at(table, store)? != 1 || advance_map >= table.len() {
            return None;
        }
        let list = store.checked_add(u32_at(table, store.checked_add(2)?)? as usize)?;
        if usize::from(u16_at(table, list)?) != axis_count {
            return None;
        }
        let region_count = usize::from(u16_at(table, list.checked_add(2)?)?);
        let regions = list.checked_add(4)?;
        let end = region_count
            .checked_mul(axis_count)?
            .checked_mul(6)?
            .checked_add(regions)?;
        if end > table.len() {
            return None;
        }
        Some(Self {
            data: table.into(),
            axis_count,
            store,
            regions,
            region_count,
            advance_map,
        })
    }

    /// How much each region applies at `coords`.
    pub(super) fn region_scalars(&self, coords: &[i16]) -> Vec<f32> {
        (0..self.region_count)
            .map(|region| {
                coords
                    .iter()
                    .enumerate()
                    .take(self.axis_count)
                    .map(|(axis, &coord)| {
                        let at = self.regions + (region * self.axis_count + axis) * 6;
                        let read = |i| i16_at(&self.data, at + i);
                        match (read(0), read(2), read(4)) {
                            (Some(start), Some(peak), Some(end)) => {
                                axis_scalar(coord, peak, Some((start, end)))
                            }
                            _ => 0.0,
                        }
                    })
                    .product()
            })
            .collect()
    }

    /// The outer and inner delta set indices of `gid`.
    fn indices(&self, gid: u16) -> Option<(usize, usize)> {
        if self.advance_map == 0 {
            return Some((0, usize::from(gid)));
        }
        let map = self.data.get(self.advance_map..)?;
        let format = *map.first()?;
        let entry_format = *map.get(1)?;
        let (count, first) = match format {
            0 => (usize::from(u16_at(map, 2)?), 4),
            1 => (u32_at(map, 2)? as usize, 6),
            _ => return None,
        };
        let size = usize::from((entry_format >> 4) & 0x3) + 1;
        let inner_bits = u32::from(entry_format & 0x0F) + 1;
        // Glyphs past the end of the map use its last entry.
        let index = usize::from(gid).min(count.checked_sub(1)?);
        let at = index.checked_mul(size)?.checked_add(first)?;
        let entry = map
            .get(at..at.checked_add(size)?)?
            .iter()
            .fold(0u32, |value, &byte| (value << 8) | u32::from(byte));
        Some((
            (entry >> inner_bits) as usize,
            (entry & ((1 << inner_bits) - 1)) as usize,
        ))
    }

    /// The advance change of `gid`, or `None` when the table cannot tell it.
    pub(super) fn advance_delta(&self, gid: u16, scalars: &[f32]) -> Option<f32> {
        let (outer, inner) = self.indices(gid)?;
        // "No variation data" for this item.
        if outer == 0xFFFF && inner == 0xFFFF {
            return Some(0.0);
        }
        let data = &self.data;
        if outer >= usize::from(u16_at(data, self.store.checked_add(6)?)?) {
            return None;
        }
        let offset = u32_at(data, self.store.checked_add(8 + outer * 4)?)? as usize;
        let set = self.store.checked_add(offset)?;
        let item_count = usize::from(u16_at(data, set)?);
        let word_field = u16_at(data, set.checked_add(2)?)?;
        let region_count = usize::from(u16_at(data, set.checked_add(4)?)?);
        let words = usize::from(word_field & !LONG_WORDS);
        let (wide, narrow) = if word_field & LONG_WORDS != 0 {
            (4, 2)
        } else {
            (2, 1)
        };
        if inner >= item_count || words > region_count {
            return None;
        }
        let indices = set.checked_add(6)?;
        let row_size = words * wide + (region_count - words) * narrow;
        let mut at = indices
            .checked_add(region_count * 2)?
            .checked_add(inner.checked_mul(row_size)?)?;
        let mut total = 0.0;
        for column in 0..region_count {
            let size = if column < words { wide } else { narrow };
            let bytes = data.get(at..at.checked_add(size)?)?;
            at += size;
            let negative = bytes.first()? & 0x80 != 0;
            let delta = bytes
                .iter()
                .fold(if negative { -1i32 } else { 0 }, |value, &byte| {
                    (value << 8) | i32::from(byte)
                });
            let region = usize::from(u16_at(data, indices + column * 2)?);
            total += delta as f32 * scalars.get(region)?;
        }
        Some(total)
    }
}
