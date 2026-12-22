#![forbid(unsafe_code)]

//! Glyph outlines of OpenType fonts with PostScript (`CFF `) outlines, the fonts whose
//! sfnt version is `OTTO`.
//!
//! The parser reads the parts of a CFF table (Adobe Technical Note #5176) that outlines need:
//! the header, the Top DICT, the CharStrings, global and local subroutines and, for
//! CID-keyed fonts, the FDArray and FDSelect. Type 2 charstrings (Adobe Technical Note #5177)
//! are interpreted into cubic Bézier contours, which become the quadratic contours the
//! rasterizer draws, within a quarter of a font unit. Hints are skipped.
//!
//! `CFF2` tables (OpenType 1.8, the outlines of variable PostScript fonts) share the
//! charstring interpreter. They draw the font's default instance: `blend` keeps the default
//! values and drops the deltas of each variation region, whose count comes from the
//! table's item variation store.
//!
//! Everything comes from page content, so every offset is checked, the operand stack,
//! subroutine nesting and operator count are bounded, and outlines stay within the glyph
//! contour and point limits.

use lumen_error::LumenError;
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::ttf::{font_error, Contour, GlyphBounds, OutlinePoint, ParsedGlyph};

/// The deepest subroutine nesting Type 2 charstrings allow.
const MAX_SUBR_DEPTH: usize = 10;
/// The operand stack size of Type 2 charstrings.
const MAX_STACK: usize = 48;
/// The operand stack size of CFF2 charstrings and DICTs.
const MAX_STACK_CFF2: usize = 513;
/// Operators one glyph may run, subroutines included: real glyphs run a few hundred.
const MAX_OPERATORS: usize = 20_000;
/// How far, in font units, a quadratic piece may stray from the cubic it replaces.
const CUBIC_TOLERANCE: f32 = 0.25;
/// At most this many quadratic pieces replace one cubic.
const MAX_QUADS_PER_CUBIC: usize = 8;

/// The outlines of a CFF font: the table itself and where its parts are.
#[derive(Debug, Clone)]
pub(crate) struct CffOutlines {
    data: Box<[u8]>,
    charstrings: Index,
    global_subrs: Index,
    /// Local subroutines of the font, or of each Font DICT of a CID-keyed font.
    local_subrs: Box<[Index]>,
    /// For CID-keyed fonts, the Font DICT of each glyph; otherwise empty.
    fd_select: Box<[u8]>,
    /// For `CFF2`: the variation data each Font DICT starts with (its `vsindex`).
    fd_vsindex: Box<[u16]>,
    /// For `CFF2`: the count of variation regions of each item variation data.
    regions: Box<[u16]>,
    cff2: bool,
}

/// The item boundaries of a CFF INDEX, as absolute offsets into the table.
#[derive(Debug, Clone, Default)]
struct Index {
    bounds: Box<[u32]>,
}

impl Index {
    fn len(&self) -> usize {
        self.bounds.len().saturating_sub(1)
    }

    fn item<'a>(&self, data: &'a [u8], idx: usize) -> Option<&'a [u8]> {
        let start = *self.bounds.get(idx)? as usize;
        let end = *self.bounds.get(idx.checked_add(1)?)? as usize;
        data.get(start..end)
    }

    /// The bias added to subroutine numbers in charstrings.
    fn bias(&self) -> i32 {
        match self.len() {
            0..1240 => 107,
            1240..33900 => 1131,
            _ => 32768,
        }
    }
}

impl CffOutlines {
    /// Parses the `CFF ` table of a font with `num_glyphs` glyphs.
    pub(crate) fn parse(table: &[u8], num_glyphs: u16) -> Result<Self, LumenError> {
        let major = *table.first().ok_or_else(|| cff_error("empty CFF table"))?;
        if major != 1 {
            return Err(cff_error(format!("unsupported CFF major version {major}")));
        }
        let header_size = *table
            .get(2)
            .ok_or_else(|| cff_error("truncated CFF header"))? as usize;
        let (_names, after_names) = parse_index(table, header_size, false)?;
        let (top_dicts, after_top) = parse_index(table, after_names, false)?;
        let (_strings, after_strings) = parse_index(table, after_top, false)?;
        let (global_subrs, _) = parse_index(table, after_strings, false)?;

        let top = top_dicts
            .item(table, 0)
            .ok_or_else(|| cff_error("CFF table has no Top DICT"))?;
        let top = parse_dict(top, false)?;
        if let Some(kind) = top.number(op2(6)) {
            if kind != 2.0 {
                return Err(cff_error(format!("unsupported charstring type {kind}")));
            }
        }
        let charstrings_at = top
            .offset(17)
            .ok_or_else(|| cff_error("CFF Top DICT has no CharStrings"))?;
        let (charstrings, _) = parse_index(table, charstrings_at, false)?;
        if charstrings.len() != num_glyphs as usize {
            return Err(cff_error(format!(
                "CFF has {} charstrings for {num_glyphs} glyphs",
                charstrings.len()
            )));
        }

        let (local_subrs, fd_select) = if top.has(op2(30)) {
            // CID-keyed: each glyph picks a Font DICT, with its own Private DICT.
            let fd_array_at = top
                .offset(op2(36))
                .ok_or_else(|| cff_error("CID-keyed CFF has no FDArray"))?;
            let fd_select_at = top
                .offset(op2(37))
                .ok_or_else(|| cff_error("CID-keyed CFF has no FDSelect"))?;
            let (fd_array, _) = parse_index(table, fd_array_at, false)?;
            let mut locals = Vec::with_capacity(fd_array.len());
            for fd in 0..fd_array.len() {
                let dict = fd_array
                    .item(table, fd)
                    .ok_or_else(|| cff_error("FDArray item out of bounds"))?;
                locals.push(private_dict(table, &parse_dict(dict, false)?, false)?.0);
            }
            let select = parse_fd_select(table, fd_select_at, num_glyphs, locals.len())?;
            (locals.into_boxed_slice(), select)
        } else {
            (
                vec![private_dict(table, &top, false)?.0].into_boxed_slice(),
                Box::default(),
            )
        };

        Ok(Self {
            data: table.into(),
            charstrings,
            global_subrs,
            local_subrs,
            fd_select,
            fd_vsindex: Box::default(),
            regions: Box::default(),
            cff2: false,
        })
    }

    /// Parses the `CFF2` table of a font with `num_glyphs` glyphs.
    pub(crate) fn parse_cff2(table: &[u8], num_glyphs: u16) -> Result<Self, LumenError> {
        let major = *table.first().ok_or_else(|| cff_error("empty CFF2 table"))?;
        if major != 2 {
            return Err(cff_error(format!("unsupported CFF2 major version {major}")));
        }
        let header_size = *table
            .get(2)
            .ok_or_else(|| cff_error("truncated CFF2 header"))? as usize;
        let top_length = read_u16(table, 3)? as usize;
        let top_end = header_size
            .checked_add(top_length)
            .ok_or_else(|| cff_error("CFF2 Top DICT overflows"))?;
        let top = table
            .get(header_size..top_end)
            .ok_or_else(|| cff_error("CFF2 Top DICT out of bounds"))?;
        let top = parse_dict(top, true)?;
        let (global_subrs, _) = parse_index(table, top_end, true)?;

        let charstrings_at = top
            .offset(17)
            .ok_or_else(|| cff_error("CFF2 Top DICT has no CharStrings"))?;
        let (charstrings, _) = parse_index(table, charstrings_at, true)?;
        if charstrings.len() != num_glyphs as usize {
            return Err(cff_error(format!(
                "CFF2 has {} charstrings for {num_glyphs} glyphs",
                charstrings.len()
            )));
        }
        let regions = match top.offset(24) {
            Some(at) => variation_regions(table, at)?,
            None => Box::default(),
        };

        let fd_array_at = top
            .offset(op2(36))
            .ok_or_else(|| cff_error("CFF2 has no FDArray"))?;
        let (fd_array, _) = parse_index(table, fd_array_at, true)?;
        let mut locals = Vec::with_capacity(fd_array.len());
        let mut vsindexes = Vec::with_capacity(fd_array.len());
        for fd in 0..fd_array.len() {
            let dict = fd_array
                .item(table, fd)
                .ok_or_else(|| cff_error("FDArray item out of bounds"))?;
            let (subrs, vsindex) = private_dict(table, &parse_dict(dict, true)?, true)?;
            locals.push(subrs);
            vsindexes.push(vsindex);
        }
        if locals.is_empty() {
            return Err(cff_error("CFF2 FDArray is empty"));
        }
        let fd_select = match top.offset(op2(37)) {
            Some(at) => parse_fd_select(table, at, num_glyphs, locals.len())?,
            None if locals.len() == 1 => Box::default(),
            None => return Err(cff_error("CFF2 with several Font DICTs has no FDSelect")),
        };

        Ok(Self {
            data: table.into(),
            charstrings,
            global_subrs,
            local_subrs: locals.into_boxed_slice(),
            fd_select,
            fd_vsindex: vsindexes.into_boxed_slice(),
            regions,
            cff2: true,
        })
    }

    /// The outline of glyph `gid`.
    pub(crate) fn glyph(
        &self,
        gid: usize,
        limits: &ResourceLimits,
    ) -> Result<ParsedGlyph, LumenError> {
        let charstring = self
            .charstrings
            .item(&self.data, gid)
            .ok_or_else(|| cff_error(format!("glyph {gid} has no charstring")))?;
        let fd = if self.fd_select.is_empty() {
            0
        } else {
            *self
                .fd_select
                .get(gid)
                .ok_or_else(|| cff_error("glyph outside FDSelect"))? as usize
        };
        let local = self
            .local_subrs
            .get(fd)
            .ok_or_else(|| cff_error("glyph refers to a missing Font DICT"))?;
        let mut run = CharstringRun {
            data: &self.data,
            global: &self.global_subrs,
            local,
            limits,
            stack: Vec::with_capacity(MAX_STACK),
            max_stack: if self.cff2 { MAX_STACK_CFF2 } else { MAX_STACK },
            stems: 0,
            // CFF2 charstrings carry no advance width.
            width_seen: self.cff2,
            operators: 0,
            outline: Outline::default(),
            done: false,
            cff2: self.cff2,
            regions: &self.regions,
            vsindex: self.fd_vsindex.get(fd).copied().unwrap_or(0),
        };
        run.execute(charstring, 0)?;
        run.outline.finish(limits)
    }
}

/// The local subroutines a Private DICT points to, or none, and its `vsindex` (`CFF2`).
fn private_dict(table: &[u8], dict: &Dict, cff2: bool) -> Result<(Index, u16), LumenError> {
    let Some(private) = dict.operands(18) else {
        return Ok((Index::default(), 0));
    };
    let (Some(&size), Some(&offset)) = (private.first(), private.get(1)) else {
        return Err(cff_error("malformed Private DICT operands"));
    };
    let size = to_offset(size)?;
    let offset = to_offset(offset)?;
    let end = offset
        .checked_add(size)
        .ok_or_else(|| cff_error("Private DICT range overflows"))?;
    let bytes = table
        .get(offset..end)
        .ok_or_else(|| cff_error("Private DICT out of bounds"))?;
    let private = parse_dict(bytes, cff2)?;
    let vsindex = match private.number(22) {
        Some(value) if cff2 => u16::try_from(to_offset(value)?)
            .map_err(|_| cff_error("Private DICT vsindex out of range"))?,
        _ => 0,
    };
    let subrs = match private.offset(19) {
        Some(subrs) => {
            let at = offset
                .checked_add(subrs)
                .ok_or_else(|| cff_error("local subroutine offset overflows"))?;
            parse_index(table, at, cff2)?.0
        }
        None => Index::default(),
    };
    Ok((subrs, vsindex))
}

/// The count of regions of each item variation data in the variation store at `at`
/// (a 16-bit length, then an OpenType `ItemVariationStore`).
fn variation_regions(table: &[u8], at: usize) -> Result<Box<[u16]>, LumenError> {
    let store = at
        .checked_add(2)
        .ok_or_else(|| cff_error("variation store offset overflows"))?;
    let count = read_u16(table, store + 6)? as usize;
    let mut regions = Vec::with_capacity(count);
    for item in 0..count {
        let offset = read_u32(table, store + 8 + item * 4)? as usize;
        let data = store
            .checked_add(offset)
            .ok_or_else(|| cff_error("variation data offset overflows"))?;
        regions.push(read_u16(table, data + 4)?);
    }
    Ok(regions.into_boxed_slice())
}

/// The Font DICT of every glyph, from an FDSelect in format 0 or 3.
fn parse_fd_select(
    table: &[u8],
    at: usize,
    num_glyphs: u16,
    fd_count: usize,
) -> Result<Box<[u8]>, LumenError> {
    let glyphs = num_glyphs as usize;
    let format = *table
        .get(at)
        .ok_or_else(|| cff_error("FDSelect out of bounds"))?;
    let select: Vec<u8> = match format {
        0 => table
            .get(at + 1..at + 1 + glyphs)
            .ok_or_else(|| cff_error("FDSelect format 0 truncated"))?
            .to_vec(),
        3 => {
            let ranges = read_u16(table, at + 1)? as usize;
            let mut select = vec![0u8; glyphs];
            for range in 0..ranges {
                let entry = at + 3 + range * 3;
                let first = read_u16(table, entry)? as usize;
                let fd = *table
                    .get(entry + 2)
                    .ok_or_else(|| cff_error("FDSelect truncated"))?;
                let next = read_u16(table, entry + 3)? as usize;
                if first > next || next > glyphs {
                    return Err(cff_error("FDSelect ranges out of order"));
                }
                select
                    .get_mut(first..next)
                    .ok_or_else(|| cff_error("FDSelect range out of bounds"))?
                    .fill(fd);
            }
            select
        }
        4 => {
            // CFF2: 32-bit glyph ids and 16-bit Font DICT numbers.
            let ranges = read_u32(table, at + 1)? as usize;
            let mut select = vec![0u8; glyphs];
            for range in 0..ranges {
                let entry = range
                    .checked_mul(6)
                    .and_then(|r| r.checked_add(at + 5))
                    .ok_or_else(|| cff_error("FDSelect overflows"))?;
                let first = read_u32(table, entry)? as usize;
                let fd = u8::try_from(read_u16(table, entry + 4)?)
                    .map_err(|_| cff_error("FDSelect refers to a missing Font DICT"))?;
                let next = read_u32(table, entry + 6)? as usize;
                if first > next || next > glyphs {
                    return Err(cff_error("FDSelect ranges out of order"));
                }
                select
                    .get_mut(first..next)
                    .ok_or_else(|| cff_error("FDSelect range out of bounds"))?
                    .fill(fd);
            }
            select
        }
        other => return Err(cff_error(format!("unsupported FDSelect format {other}"))),
    };
    if select.iter().any(|&fd| fd as usize >= fd_count) {
        return Err(cff_error("FDSelect refers to a missing Font DICT"));
    }
    Ok(select.into_boxed_slice())
}

/// Reads the INDEX at `at` (with a 32-bit count in `CFF2`); returns it and the offset just
/// past it.
fn parse_index(table: &[u8], at: usize, cff2: bool) -> Result<(Index, usize), LumenError> {
    let (count, count_size) = if cff2 {
        (read_u32(table, at)? as usize, 4)
    } else {
        (read_u16(table, at)? as usize, 2)
    };
    if count == 0 {
        return Ok((Index::default(), at + count_size));
    }
    // Every item takes at least one offset byte: a count past the table is malformed.
    if count >= table.len() {
        return Err(cff_error("INDEX count out of bounds"));
    }
    let off_size = *table
        .get(at + count_size)
        .ok_or_else(|| cff_error("INDEX truncated"))? as usize;
    if !(1..=4).contains(&off_size) {
        return Err(cff_error(format!("INDEX offset size {off_size}")));
    }
    let offsets_at = at + count_size + 1;
    let offsets_len = (count + 1)
        .checked_mul(off_size)
        .ok_or_else(|| cff_error("INDEX size overflows"))?;
    let offsets = offsets_at
        .checked_add(offsets_len)
        .and_then(|end| table.get(offsets_at..end))
        .ok_or_else(|| cff_error("INDEX offsets out of bounds"))?;
    // Offsets count from the byte before the item data.
    let base = offsets_at + offsets_len - 1;
    let mut bounds = Vec::with_capacity(count + 1);
    for raw in offsets.chunks_exact(off_size) {
        let relative = raw.iter().fold(0usize, |acc, &b| (acc << 8) | b as usize);
        let absolute = base
            .checked_add(relative)
            .filter(|&pos| relative >= 1 && pos <= table.len())
            .ok_or_else(|| cff_error("INDEX offset out of bounds"))?;
        if bounds
            .last()
            .is_some_and(|&prev: &u32| absolute < prev as usize)
        {
            return Err(cff_error("INDEX offsets decrease"));
        }
        bounds.push(u32::try_from(absolute).map_err(|_| cff_error("CFF table too large"))?);
    }
    let end = *bounds.last().unwrap_or(&0) as usize;
    Ok((
        Index {
            bounds: bounds.into_boxed_slice(),
        },
        end,
    ))
}

/// Two-byte DICT operator `12 n`.
const fn op2(n: u16) -> u16 {
    1200 + n
}

/// The operators of a DICT with their operands.
struct Dict {
    entries: Vec<(u16, Vec<f64>)>,
}

impl Dict {
    fn operands(&self, op: u16) -> Option<&[f64]> {
        self.entries
            .iter()
            .find(|(key, _)| *key == op)
            .map(|(_, values)| values.as_slice())
    }

    fn has(&self, op: u16) -> bool {
        self.operands(op).is_some()
    }

    fn number(&self, op: u16) -> Option<f64> {
        self.operands(op)?.first().copied()
    }

    fn offset(&self, op: u16) -> Option<usize> {
        to_offset(self.number(op)?).ok()
    }
}

fn parse_dict(bytes: &[u8], cff2: bool) -> Result<Dict, LumenError> {
    let max_stack = if cff2 { MAX_STACK_CFF2 } else { MAX_STACK };
    let mut entries = Vec::new();
    let mut operands = Vec::new();
    let mut pos = 0usize;
    while let Some(&b0) = bytes.get(pos) {
        pos += 1;
        match b0 {
            // 22 to 24 are the CFF2 operators vsindex, blend and VariationStore; the rest up
            // to 27 are reserved operators, kept and ignored.
            0..=27 => {
                let op = if b0 == 12 {
                    let b1 = *bytes
                        .get(pos)
                        .ok_or_else(|| cff_error("DICT operator truncated"))?;
                    pos += 1;
                    op2(u16::from(b1))
                } else {
                    u16::from(b0)
                };
                if cff2 && op == 23 {
                    // blend: only hint values are blended, and outlines need none of them, so
                    // the operands just shrink to the `n` values the entry goes on with.
                    let n = operands.pop().map_or(Ok(0), to_offset)?;
                    if n > operands.len() {
                        return Err(cff_error("DICT blend underflows"));
                    }
                    operands.truncate(n);
                    continue;
                }
                entries.push((op, std::mem::take(&mut operands)));
            }
            28 => {
                operands.push(f64::from(read_u16(bytes, pos)? as i16));
                pos += 2;
            }
            29 => {
                let raw = bytes
                    .get(pos..pos + 4)
                    .ok_or_else(|| cff_error("DICT integer truncated"))?;
                operands.push(f64::from(i32::from_be_bytes([
                    raw[0], raw[1], raw[2], raw[3],
                ])));
                pos += 4;
            }
            30 => {
                let (value, used) = parse_real(bytes.get(pos..).unwrap_or_default())?;
                operands.push(value);
                pos += used;
            }
            32..=246 => operands.push(f64::from(i32::from(b0) - 139)),
            247..=254 => {
                let b1 = i32::from(
                    *bytes
                        .get(pos)
                        .ok_or_else(|| cff_error("DICT number truncated"))?,
                );
                pos += 1;
                operands.push(f64::from(if b0 < 251 {
                    (i32::from(b0) - 247) * 256 + b1 + 108
                } else {
                    -(i32::from(b0) - 251) * 256 - b1 - 108
                }));
            }
            _ => return Err(cff_error(format!("reserved DICT byte {b0}"))),
        }
        if operands.len() > max_stack {
            return Err(cff_error("DICT has too many operands"));
        }
    }
    Ok(Dict { entries })
}

/// A DICT real number (nibble-encoded); returns it and the bytes it used.
fn parse_real(bytes: &[u8]) -> Result<(f64, usize), LumenError> {
    let mut text = String::new();
    for (idx, &byte) in bytes.iter().enumerate() {
        for nibble in [byte >> 4, byte & 0x0F] {
            match nibble {
                0..=9 => text.push(char::from(b'0' + nibble)),
                0xA => text.push('.'),
                0xB => text.push('E'),
                0xC => text.push_str("E-"),
                0xE => text.push('-'),
                0xF => {
                    let value = text.parse().unwrap_or(0.0);
                    return Ok((value, idx + 1));
                }
                _ => return Err(cff_error("reserved nibble in DICT real")),
            }
        }
        if text.len() > 64 {
            return Err(cff_error("DICT real too long"));
        }
    }
    Err(cff_error("DICT real truncated"))
}

fn to_offset(value: f64) -> Result<usize, LumenError> {
    if value.is_finite() && value >= 0.0 && value <= f64::from(u32::MAX) && value.fract() == 0.0 {
        Ok(value as usize)
    } else {
        Err(cff_error(format!("invalid CFF offset {value}")))
    }
}

fn read_u32(data: &[u8], at: usize) -> Result<u32, LumenError> {
    let raw = at
        .checked_add(4)
        .and_then(|end| data.get(at..end))
        .ok_or_else(|| cff_error("CFF data truncated"))?;
    Ok(u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn read_u16(data: &[u8], at: usize) -> Result<u16, LumenError> {
    let raw = data
        .get(
            at..at
                .checked_add(2)
                .ok_or_else(|| cff_error("offset overflows"))?,
        )
        .ok_or_else(|| cff_error("CFF data truncated"))?;
    Ok(u16::from_be_bytes([raw[0], raw[1]]))
}

fn cff_error(message: impl AsRef<str>) -> LumenError {
    font_error("CFF_INVALID", message)
}

/// Contours being built from charstring path operators.
#[derive(Default)]
struct Outline {
    contours: Vec<Contour>,
    current: Vec<OutlinePoint>,
    x: f32,
    y: f32,
    points: usize,
}

impl Outline {
    fn move_to(&mut self, dx: f32, dy: f32, limits: &ResourceLimits) -> Result<(), LumenError> {
        self.close(limits)?;
        self.x += dx;
        self.y += dy;
        self.push(self.x, self.y, true, limits)
    }

    fn line_to(&mut self, dx: f32, dy: f32, limits: &ResourceLimits) -> Result<(), LumenError> {
        self.start_if_needed(limits)?;
        self.x += dx;
        self.y += dy;
        self.push(self.x, self.y, true, limits)
    }

    /// A cubic Bézier from the current point through relative control points.
    #[allow(clippy::too_many_arguments)]
    fn curve_to(
        &mut self,
        dx1: f32,
        dy1: f32,
        dx2: f32,
        dy2: f32,
        dx3: f32,
        dy3: f32,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        self.start_if_needed(limits)?;
        let p0 = (self.x, self.y);
        let c1 = (p0.0 + dx1, p0.1 + dy1);
        let c2 = (c1.0 + dx2, c1.1 + dy2);
        let p3 = (c2.0 + dx3, c2.1 + dy3);
        // The distance a single quadratic would stray from the cubic, then the pieces that
        // bring it within the tolerance (the error falls with the cube of their number).
        let ex = p3.0 - 3.0 * c2.0 + 3.0 * c1.0 - p0.0;
        let ey = p3.1 - 3.0 * c2.1 + 3.0 * c1.1 - p0.1;
        let error = (ex * ex + ey * ey).sqrt() * (3f32.sqrt() / 36.0);
        let pieces = if error.is_finite() && error > CUBIC_TOLERANCE {
            ((error / CUBIC_TOLERANCE).cbrt().ceil() as usize).clamp(1, MAX_QUADS_PER_CUBIC)
        } else {
            1
        };
        let at = |t: f32| -> (f32, f32) {
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            (
                a * p0.0 + b * c1.0 + c * c2.0 + d * p3.0,
                a * p0.1 + b * c1.1 + c * c2.1 + d * p3.1,
            )
        };
        let tangent = |t: f32| -> (f32, f32) {
            let u = 1.0 - t;
            (
                3.0 * (u * u * (c1.0 - p0.0) + 2.0 * u * t * (c2.0 - c1.0) + t * t * (p3.0 - c2.0)),
                3.0 * (u * u * (c1.1 - p0.1) + 2.0 * u * t * (c2.1 - c1.1) + t * t * (p3.1 - c2.1)),
            )
        };
        for piece in 0..pieces {
            let t0 = piece as f32 / pieces as f32;
            let t1 = (piece + 1) as f32 / pieces as f32;
            let (a, b) = (at(t0), at(t1));
            let (da, db) = (tangent(t0), tangent(t1));
            let h = (t1 - t0) / 2.0;
            // The control point of a quadratic matching the cubic's ends and end tangents,
            // averaged from both ends.
            let control = (
                ((a.0 + da.0 * h) + (b.0 - db.0 * h)) / 2.0,
                ((a.1 + da.1 * h) + (b.1 - db.1 * h)) / 2.0,
            );
            self.push(control.0, control.1, false, limits)?;
            if piece + 1 == pieces {
                self.push(p3.0, p3.1, true, limits)?;
            } else {
                self.push(b.0, b.1, true, limits)?;
            }
        }
        self.x = p3.0;
        self.y = p3.1;
        Ok(())
    }

    /// A path operator without a moveto first starts at the current point (0, 0).
    fn start_if_needed(&mut self, limits: &ResourceLimits) -> Result<(), LumenError> {
        if self.current.is_empty() {
            self.push(self.x, self.y, true, limits)?;
        }
        Ok(())
    }

    fn push(
        &mut self,
        x: f32,
        y: f32,
        on_curve: bool,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        if !x.is_finite() || !y.is_finite() {
            return Err(cff_error("charstring point is not finite"));
        }
        self.points += 1;
        check_limit(LimitKind::GlyphPoints, self.points, limits.max_glyph_points)
            .map_err(limit_error)?;
        self.current.push(OutlinePoint { x, y, on_curve });
        Ok(())
    }

    fn close(&mut self, limits: &ResourceLimits) -> Result<(), LumenError> {
        if self.current.len() > 1 {
            check_limit(
                LimitKind::GlyphContours,
                self.contours.len() + 1,
                limits.max_glyph_contours,
            )
            .map_err(limit_error)?;
            let mut points = std::mem::take(&mut self.current);
            // The path closes back to its start; a repeated start point adds nothing.
            if points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            self.contours.push(Contour { points });
        } else {
            self.current.clear();
        }
        Ok(())
    }

    fn finish(mut self, limits: &ResourceLimits) -> Result<ParsedGlyph, LumenError> {
        self.close(limits)?;
        let mut bounds: Option<(f32, f32, f32, f32)> = None;
        for point in self.contours.iter().flat_map(|c| &c.points) {
            let b = bounds.get_or_insert((point.x, point.y, point.x, point.y));
            b.0 = b.0.min(point.x);
            b.1 = b.1.min(point.y);
            b.2 = b.2.max(point.x);
            b.3 = b.3.max(point.y);
        }
        let to_i16 = |v: f32| v.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        let bounds = bounds.map_or_else(GlyphBounds::default, |(x0, y0, x1, y1)| GlyphBounds {
            xmin: to_i16(x0.floor()),
            ymin: to_i16(y0.floor()),
            xmax: to_i16(x1.ceil()),
            ymax: to_i16(y1.ceil()),
        });
        Ok(ParsedGlyph {
            bounds,
            contours: self.contours,
        })
    }
}

fn limit_error(violation: lumen_limits::LimitViolation) -> LumenError {
    font_error(violation.kind.as_str(), violation.to_string())
}

/// One run of the Type 2 charstring interpreter over a glyph.
struct CharstringRun<'a> {
    data: &'a [u8],
    global: &'a Index,
    local: &'a Index,
    limits: &'a ResourceLimits,
    stack: Vec<f32>,
    max_stack: usize,
    stems: usize,
    /// Whether the optional advance width before the first stack-clearing operator is past.
    width_seen: bool,
    operators: usize,
    outline: Outline,
    done: bool,
    cff2: bool,
    /// The count of variation regions of each item variation data (`CFF2`).
    regions: &'a [u16],
    /// The item variation data `blend` uses (`CFF2`).
    vsindex: u16,
}

impl CharstringRun<'_> {
    fn execute(&mut self, code: &[u8], depth: usize) -> Result<(), LumenError> {
        if depth > MAX_SUBR_DEPTH {
            return Err(cff_error("charstring subroutines nest too deeply"));
        }
        let mut pos = 0usize;
        while let Some(&b0) = code.get(pos) {
            pos += 1;
            if self.done {
                return Ok(());
            }
            match b0 {
                28 => {
                    let value = read_u16(code, pos)? as i16;
                    pos += 2;
                    self.push(f32::from(value))?;
                }
                32..=246 => self.push(f32::from(i16::from(b0) - 139))?,
                247..=250 => {
                    let b1 =
                        i16::from(*code.get(pos).ok_or_else(|| cff_error("number truncated"))?);
                    pos += 1;
                    self.push(f32::from((i16::from(b0) - 247) * 256 + b1 + 108))?;
                }
                251..=254 => {
                    let b1 =
                        i16::from(*code.get(pos).ok_or_else(|| cff_error("number truncated"))?);
                    pos += 1;
                    self.push(f32::from(-(i16::from(b0) - 251) * 256 - b1 - 108))?;
                }
                255 => {
                    let raw = code
                        .get(pos..pos + 4)
                        .ok_or_else(|| cff_error("fixed number truncated"))?;
                    pos += 4;
                    let fixed = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
                    self.push(fixed as f32 / 65536.0)?;
                }
                _ => {
                    self.operators += 1;
                    if self.operators > MAX_OPERATORS {
                        return Err(cff_error("charstring runs too many operators"));
                    }
                    let escape = if b0 == 12 {
                        let b1 = *code
                            .get(pos)
                            .ok_or_else(|| cff_error("operator truncated"))?;
                        pos += 1;
                        Some(b1)
                    } else {
                        None
                    };
                    match (b0, escape) {
                        (10 | 29, _) => {
                            let index = self.pop()? as i32;
                            let subrs = if b0 == 10 { self.local } else { self.global };
                            let number = index
                                .checked_add(subrs.bias())
                                .and_then(|n| usize::try_from(n).ok())
                                .ok_or_else(|| cff_error("subroutine number out of range"))?;
                            let body = subrs
                                .item(self.data, number)
                                .ok_or_else(|| cff_error("missing subroutine"))?;
                            self.execute(body, depth + 1)?;
                        }
                        (11, _) => return Ok(()),
                        (15, None) if self.cff2 => {
                            // vsindex
                            let index = self.pop()?;
                            self.vsindex = u16::try_from(to_offset(f64::from(index))?)
                                .map_err(|_| cff_error("vsindex out of range"))?;
                            self.stack.clear();
                        }
                        (16, None) if self.cff2 => self.blend()?,
                        (19 | 20, _) => {
                            // hintmask / cntrmask: stems given just before count as vstems.
                            self.stem_hints();
                            let mask_bytes = self.stems.div_ceil(8);
                            pos = pos
                                .checked_add(mask_bytes)
                                .filter(|&p| p <= code.len())
                                .ok_or_else(|| cff_error("hint mask truncated"))?;
                        }
                        _ => self.operator(b0, escape)?,
                    }
                }
            }
        }
        Ok(())
    }

    /// `blend` at the default instance: of the `n` values and their deltas for every region,
    /// keeps the values.
    fn blend(&mut self) -> Result<(), LumenError> {
        let n = to_offset(f64::from(self.pop()?))?;
        let regions = *self
            .regions
            .get(usize::from(self.vsindex))
            .ok_or_else(|| cff_error("blend refers to missing variation data"))?;
        let total = n
            .checked_mul(usize::from(regions) + 1)
            .filter(|&total| total <= self.stack.len())
            .ok_or_else(|| cff_error("blend underflows the operand stack"))?;
        let base = self.stack.len() - total;
        self.stack.truncate(base + n);
        Ok(())
    }

    fn push(&mut self, value: f32) -> Result<(), LumenError> {
        if self.stack.len() >= self.max_stack {
            return Err(cff_error("charstring operand stack overflows"));
        }
        self.stack.push(value);
        Ok(())
    }

    fn pop(&mut self) -> Result<f32, LumenError> {
        self.stack
            .pop()
            .ok_or_else(|| cff_error("charstring operand stack underflows"))
    }

    /// Drops the advance width that may lead the first stack-clearing operator, when the
    /// operand count says it is there (`extra` is how many operands are left over).
    fn take_width(&mut self, extra: bool) {
        if !self.width_seen {
            self.width_seen = true;
            if extra && !self.stack.is_empty() {
                self.stack.remove(0);
            }
        }
    }

    fn stem_hints(&mut self) {
        let odd = self.stack.len() % 2 == 1;
        self.take_width(odd);
        self.stems += self.stack.len() / 2;
        self.stack.clear();
    }

    fn operator(&mut self, op: u8, escape: Option<u8>) -> Result<(), LumenError> {
        let limits = self.limits;
        let mut args = std::mem::take(&mut self.stack);
        let a = |args: &[f32], i: usize| args.get(i).copied().unwrap_or(0.0);
        match (op, escape) {
            // hstem, vstem, hstemhm, vstemhm
            (1 | 3 | 18 | 23, None) => {
                self.stack = args;
                self.stem_hints();
            }
            (21, None) => {
                self.stack = args;
                let extra = self.stack.len() > 2;
                self.take_width(extra);
                let args = std::mem::take(&mut self.stack);
                self.outline.move_to(a(&args, 0), a(&args, 1), limits)?;
            }
            (22 | 4, None) => {
                self.stack = args;
                let extra = self.stack.len() > 1;
                self.take_width(extra);
                let args = std::mem::take(&mut self.stack);
                let d = a(&args, 0);
                if op == 22 {
                    self.outline.move_to(d, 0.0, limits)?;
                } else {
                    self.outline.move_to(0.0, d, limits)?;
                }
            }
            (5, None) => {
                for pair in args.as_chunks::<2>().0 {
                    self.outline.line_to(pair[0], pair[1], limits)?;
                }
            }
            (6 | 7, None) => {
                let mut horizontal = op == 6;
                for &d in &args {
                    if horizontal {
                        self.outline.line_to(d, 0.0, limits)?;
                    } else {
                        self.outline.line_to(0.0, d, limits)?;
                    }
                    horizontal = !horizontal;
                }
            }
            (8, None) => {
                for c in args.as_chunks::<6>().0 {
                    self.outline
                        .curve_to(c[0], c[1], c[2], c[3], c[4], c[5], limits)?;
                }
            }
            (24, None) => {
                // rcurveline: curves, then one line.
                let curves = args.len().saturating_sub(2) / 6;
                for c in args.as_chunks::<6>().0.iter().take(curves) {
                    self.outline
                        .curve_to(c[0], c[1], c[2], c[3], c[4], c[5], limits)?;
                }
                let rest = &args[curves * 6..];
                if rest.len() >= 2 {
                    self.outline.line_to(rest[0], rest[1], limits)?;
                }
            }
            (25, None) => {
                // rlinecurve: lines, then one curve.
                let lines = args.len().saturating_sub(6) / 2;
                for pair in args.as_chunks::<2>().0.iter().take(lines) {
                    self.outline.line_to(pair[0], pair[1], limits)?;
                }
                let c = &args[lines * 2..];
                if c.len() >= 6 {
                    self.outline
                        .curve_to(c[0], c[1], c[2], c[3], c[4], c[5], limits)?;
                }
            }
            (26, None) => {
                // vvcurveto: [dx1] {dya dxb dyb dyc}+
                let mut dx1 = 0.0;
                if args.len() % 4 == 1 {
                    dx1 = args.remove(0);
                }
                for c in args.as_chunks::<4>().0 {
                    self.outline
                        .curve_to(dx1, c[0], c[1], c[2], 0.0, c[3], limits)?;
                    dx1 = 0.0;
                }
            }
            (27, None) => {
                // hhcurveto: [dy1] {dxa dxb dyb dxc}+
                let mut dy1 = 0.0;
                if args.len() % 4 == 1 {
                    dy1 = args.remove(0);
                }
                for c in args.as_chunks::<4>().0 {
                    self.outline
                        .curve_to(c[0], dy1, c[1], c[2], c[3], 0.0, limits)?;
                    dy1 = 0.0;
                }
            }
            (30 | 31, None) => {
                // vhcurveto / hvcurveto: curves that alternate their start tangent, the last
                // of which may take one more operand.
                let mut horizontal = op == 31;
                let curves = args.len() / 4;
                let extra = if args.len() % 4 == 1 {
                    args.last().copied()
                } else {
                    None
                };
                for (i, c) in args.as_chunks::<4>().0.iter().enumerate() {
                    let last = if i + 1 == curves {
                        extra.unwrap_or(0.0)
                    } else {
                        0.0
                    };
                    if horizontal {
                        self.outline
                            .curve_to(c[0], 0.0, c[1], c[2], last, c[3], limits)?;
                    } else {
                        self.outline
                            .curve_to(0.0, c[0], c[1], c[2], c[3], last, limits)?;
                    }
                    horizontal = !horizontal;
                }
            }
            (14, None) => {
                self.stack = args;
                let extra = self.stack.len() == 1 || self.stack.len() == 5;
                self.take_width(extra);
                self.stack.clear();
                self.done = true;
            }
            (12, Some(35)) => {
                // flex: two curves.
                if args.len() >= 12 {
                    self.outline
                        .curve_to(args[0], args[1], args[2], args[3], args[4], args[5], limits)?;
                    self.outline.curve_to(
                        args[6], args[7], args[8], args[9], args[10], args[11], limits,
                    )?;
                }
            }
            (12, Some(34)) => {
                // hflex: dx1 dx2 dy2 dx3 dx4 dx5 dx6
                if args.len() >= 7 {
                    let dy2 = args[2];
                    self.outline
                        .curve_to(args[0], 0.0, args[1], dy2, args[3], 0.0, limits)?;
                    self.outline
                        .curve_to(args[4], 0.0, args[5], -dy2, args[6], 0.0, limits)?;
                }
            }
            (12, Some(36)) => {
                // hflex1: dx1 dy1 dx2 dy2 dx3 dx4 dx5 dy5 dx6
                if args.len() >= 9 {
                    let dy = args[1] + args[3] + args[7];
                    self.outline
                        .curve_to(args[0], args[1], args[2], args[3], args[4], 0.0, limits)?;
                    self.outline
                        .curve_to(args[5], 0.0, args[6], args[7], args[8], -dy, limits)?;
                }
            }
            (12, Some(37)) => {
                // flex1: five delta pairs and one last delta along the longer direction.
                if args.len() >= 11 {
                    let dx: f32 = args[0..10].iter().step_by(2).sum();
                    let dy: f32 = args[1..10].iter().step_by(2).sum();
                    let (dx6, dy6) = if dx.abs() > dy.abs() {
                        (args[10], -dy)
                    } else {
                        (-dx, args[10])
                    };
                    self.outline
                        .curve_to(args[0], args[1], args[2], args[3], args[4], args[5], limits)?;
                    self.outline
                        .curve_to(args[6], args[7], args[8], args[9], dx6, dy6, limits)?;
                }
            }
            // Arithmetic and storage operators are deprecated and absent from web fonts; the
            // reserved ones are invalid.
            (op, escape) => {
                return Err(cff_error(match escape {
                    Some(e) => format!("unsupported charstring operator 12 {e}"),
                    None => format!("unsupported charstring operator {op}"),
                }));
            }
        }
        Ok(())
    }
}
