//! `gvar`: per-glyph point deltas, with inference of the points a tuple leaves out (IUP).

use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use super::{axis_scalar, i16_at, invalid, u16_at, u32_at};

const SHARED_POINT_NUMBERS: u16 = 0x8000;
const TUPLE_COUNT_MASK: u16 = 0x0FFF;
const EMBEDDED_PEAK_TUPLE: u16 = 0x8000;
const INTERMEDIATE_REGION: u16 = 0x4000;
const PRIVATE_POINT_NUMBERS: u16 = 0x2000;
const TUPLE_INDEX_MASK: u16 = 0x0FFF;
/// Most point updates one glyph may ask for, in multiples of `max_glyph_points`: bounds the
/// work of a glyph that claims thousands of tuples.
const WORK_PER_POINT_LIMIT: usize = 32;

/// The `gvar` table with its header checked; glyph data is decoded when a glyph is drawn.
#[derive(Debug, Clone)]
pub(crate) struct Gvar {
    data: Box<[u8]>,
    axis_count: usize,
    glyph_count: usize,
    shared_tuple_count: usize,
    shared_tuples: usize,
    long_offsets: bool,
    array: usize,
}

impl Gvar {
    pub(super) fn parse(
        table: &[u8],
        axis_count: usize,
        num_glyphs: u16,
    ) -> Result<Self, LumenError> {
        Self::read_header(table, axis_count, num_glyphs).ok_or_else(|| invalid("gvar"))
    }

    fn read_header(table: &[u8], axis_count: usize, num_glyphs: u16) -> Option<Self> {
        if u16_at(table, 0)? != 1 || usize::from(u16_at(table, 4)?) != axis_count {
            return None;
        }
        let shared_tuple_count = usize::from(u16_at(table, 6)?);
        let shared_tuples = u32_at(table, 8)? as usize;
        let glyph_count = usize::from(u16_at(table, 12)?);
        let long_offsets = u16_at(table, 14)? & 1 != 0;
        let array = u32_at(table, 16)? as usize;
        if glyph_count != usize::from(num_glyphs) || array > table.len() {
            return None;
        }
        let offset_size = if long_offsets { 4 } else { 2 };
        let offsets_end = glyph_count
            .checked_add(1)?
            .checked_mul(offset_size)?
            .checked_add(20)?;
        let tuples_end = shared_tuple_count
            .checked_mul(axis_count)?
            .checked_mul(2)?
            .checked_add(shared_tuples)?;
        if offsets_end > table.len() || tuples_end > table.len() {
            return None;
        }
        Some(Self {
            data: table.into(),
            axis_count,
            glyph_count,
            shared_tuple_count,
            shared_tuples,
            long_offsets,
            array,
        })
    }

    fn glyph_data(&self, gid: u16) -> Option<&[u8]> {
        let index = usize::from(gid);
        if index >= self.glyph_count {
            return None;
        }
        let offset = |i: usize| -> Option<usize> {
            if self.long_offsets {
                u32_at(&self.data, 20 + i * 4).map(|v| v as usize)
            } else {
                u16_at(&self.data, 20 + i * 2).map(|v| usize::from(v) * 2)
            }
        };
        let start = self.array.checked_add(offset(index)?)?;
        let end = self.array.checked_add(offset(index + 1)?)?;
        self.data.get(start..end)
    }

    /// The deltas of the points of `gid` at `coords`, one per entry of `points`.
    ///
    /// `points` are the default positions: the outline points (or component offsets of a
    /// composite) followed by the four phantom points. `contour_ends` holds the exclusive end
    /// of each contour; points outside contours that a tuple leaves out do not move.
    pub(crate) fn deltas(
        &self,
        gid: u16,
        coords: &[i16],
        points: &[(f32, f32)],
        contour_ends: &[usize],
        limits: &ResourceLimits,
    ) -> Result<Vec<(f32, f32)>, LumenError> {
        self.read_deltas(gid, coords, points, contour_ends, limits)
            .ok_or_else(|| invalid("gvar"))
    }

    fn read_deltas(
        &self,
        gid: u16,
        coords: &[i16],
        points: &[(f32, f32)],
        contour_ends: &[usize],
        limits: &ResourceLimits,
    ) -> Option<Vec<(f32, f32)>> {
        let mut total = vec![(0.0_f32, 0.0_f32); points.len()];
        let data = self.glyph_data(gid)?;
        if data.is_empty() {
            return Some(total);
        }
        let count_field = u16_at(data, 0)?;
        let tuple_count = usize::from(count_field & TUPLE_COUNT_MASK);
        let mut header = 4usize;
        let mut serialized = Cursor {
            data,
            pos: usize::from(u16_at(data, 2)?),
        };
        let shared_points = if count_field & SHARED_POINT_NUMBERS != 0 {
            serialized.point_numbers()?
        } else {
            None
        };
        let mut block = serialized.pos;
        let mut work_left = limits.max_glyph_points.saturating_mul(WORK_PER_POINT_LIMIT);

        for _ in 0..tuple_count {
            let size = usize::from(u16_at(data, header)?);
            let tuple_index = u16_at(data, header + 2)?;
            header += 4;
            let tuple_bytes = self.axis_count * 2;
            let peak = if tuple_index & EMBEDDED_PEAK_TUPLE != 0 {
                let peak = data.get(header..header.checked_add(tuple_bytes)?)?;
                header += tuple_bytes;
                peak
            } else {
                let index = usize::from(tuple_index & TUPLE_INDEX_MASK);
                if index >= self.shared_tuple_count {
                    return None;
                }
                let start = self.shared_tuples + index * tuple_bytes;
                self.data.get(start..start.checked_add(tuple_bytes)?)?
            };
            let region = if tuple_index & INTERMEDIATE_REGION != 0 {
                let region = data.get(header..header.checked_add(tuple_bytes * 2)?)?;
                header += tuple_bytes * 2;
                Some(region.split_at(tuple_bytes))
            } else {
                None
            };
            let tuple_data = data.get(block..block.checked_add(size)?)?;
            block += size;

            let mut scalar = 1.0_f32;
            for (axis, &coord) in coords.iter().enumerate().take(self.axis_count) {
                let intermediate = match region {
                    Some((start, end)) => Some((i16_at(start, axis * 2)?, i16_at(end, axis * 2)?)),
                    None => None,
                };
                scalar *= axis_scalar(coord, i16_at(peak, axis * 2)?, intermediate);
                if scalar == 0.0 {
                    break;
                }
            }
            if scalar == 0.0 {
                continue;
            }
            work_left = work_left.checked_sub(points.len())?;

            let mut cursor = Cursor {
                data: tuple_data,
                pos: 0,
            };
            let private_points;
            let numbers = if tuple_index & PRIVATE_POINT_NUMBERS != 0 {
                private_points = cursor.point_numbers()?;
                private_points.as_deref()
            } else {
                shared_points.as_deref()
            };
            let delta_count = numbers.map_or(points.len(), <[u16]>::len);
            let xs = cursor.packed_deltas(delta_count)?;
            let ys = cursor.packed_deltas(delta_count)?;

            match numbers {
                None => {
                    for ((sum, &x), &y) in total.iter_mut().zip(&xs).zip(&ys) {
                        sum.0 += x as f32 * scalar;
                        sum.1 += y as f32 * scalar;
                    }
                }
                Some(numbers) => {
                    let mut touched = vec![None; points.len()];
                    for ((&number, &x), &y) in numbers.iter().zip(&xs).zip(&ys) {
                        // Numbers past the last point are ignored.
                        if let Some(slot) = touched.get_mut(usize::from(number)) {
                            *slot = Some((x as f32, y as f32));
                        }
                    }
                    let inferred = interpolate_untouched(points, contour_ends, &touched);
                    for (sum, delta) in total.iter_mut().zip(inferred) {
                        sum.0 += delta.0 * scalar;
                        sum.1 += delta.1 * scalar;
                    }
                }
            }
        }
        Some(total)
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn u8(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(byte)
    }

    fn be(&mut self, len: usize) -> Option<u32> {
        (0..len).try_fold(0u32, |value, _| Some((value << 8) | u32::from(self.u8()?)))
    }

    /// Packed point numbers; the inner `None` stands for every point of the glyph.
    fn point_numbers(&mut self) -> Option<Option<Vec<u16>>> {
        let first = self.u8()?;
        if first == 0 {
            return Some(None);
        }
        let count = if first & 0x80 != 0 {
            (usize::from(first & 0x7F) << 8) | usize::from(self.u8()?)
        } else {
            usize::from(first)
        };
        // `count` is at most 0x7FFF, which bounds the allocation.
        let mut numbers = Vec::with_capacity(count);
        let mut last = 0u16;
        while numbers.len() < count {
            let control = self.u8()?;
            let run = usize::from(control & 0x7F) + 1;
            if run > count - numbers.len() {
                return None;
            }
            let width = if control & 0x80 != 0 { 2 } else { 1 };
            for _ in 0..run {
                last = last.checked_add(u16::try_from(self.be(width)?).ok()?)?;
                numbers.push(last);
            }
        }
        Some(Some(numbers))
    }

    /// Exactly `count` packed deltas; a run that overshoots is malformed.
    fn packed_deltas(&mut self, count: usize) -> Option<Vec<i32>> {
        let mut deltas = Vec::with_capacity(count);
        while deltas.len() < count {
            let control = self.u8()?;
            let run = usize::from(control & 0x3F) + 1;
            if run > count - deltas.len() {
                return None;
            }
            for _ in 0..run {
                deltas.push(match control & 0xC0 {
                    0x80 => 0,
                    0x00 => i32::from(self.u8()? as i8),
                    0x40 => i32::from(self.be(2)? as u16 as i16),
                    _ => self.be(4)? as i32,
                });
            }
        }
        Some(deltas)
    }
}

/// Fills in the deltas of untouched points, contour by contour and axis by axis.
fn interpolate_untouched(
    points: &[(f32, f32)],
    contour_ends: &[usize],
    touched: &[Option<(f32, f32)>],
) -> Vec<(f32, f32)> {
    let mut deltas: Vec<(f32, f32)> = touched.iter().map(|d| d.unwrap_or_default()).collect();
    let mut start = 0;
    for &end in contour_ends {
        let (Some(points), Some(touched), Some(out)) = (
            points.get(start..end),
            touched.get(start..end),
            deltas.get_mut(start..end),
        ) else {
            break;
        };
        start = end;
        let anchors: Vec<(usize, (f32, f32))> = touched
            .iter()
            .enumerate()
            .filter_map(|(i, d)| d.map(|d| (i, d)))
            .collect();
        for (n, &(from, from_delta)) in anchors.iter().enumerate() {
            let (to, to_delta) = anchors[(n + 1) % anchors.len()];
            let mut i = (from + 1) % points.len();
            while i != to && i != from {
                out[i] = (
                    infer(
                        points[i].0,
                        (points[from].0, from_delta.0),
                        (points[to].0, to_delta.0),
                    ),
                    infer(
                        points[i].1,
                        (points[from].1, from_delta.1),
                        (points[to].1, to_delta.1),
                    ),
                );
                i = (i + 1) % points.len();
            }
        }
    }
    deltas
}

/// The delta along one axis of a point at `at` between two touched `(position, delta)` points.
fn infer(at: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    if a.0 == b.0 {
        return if a.1 == b.1 { a.1 } else { 0.0 };
    }
    let (low, high) = if a.0 < b.0 { (a, b) } else { (b, a) };
    if at <= low.0 {
        low.1
    } else if at >= high.0 {
        high.1
    } else {
        low.1 + (at - low.0) / (high.0 - low.0) * (high.1 - low.1)
    }
}
