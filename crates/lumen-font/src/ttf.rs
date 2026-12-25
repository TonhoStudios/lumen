#![forbid(unsafe_code)]

//! Safe, zero-dependency TrueType/OpenType (`sfnt`) binary parser.
//!
//! Validates all table directory bounds, integer arithmetic, and `ResourceLimits`
//! ceilings before decoding outline contours and composite glyph hierarchies.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::variations::{VariationTables, VariedGlyph};

/// A single point along a TrueType glyph contour in unscaled font units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct OutlinePoint {
    pub x: f32,
    pub y: f32,
    pub on_curve: bool,
}

/// A closed TrueType outline contour.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Contour {
    pub points: Vec<OutlinePoint>,
}

/// Unscaled glyph bounding box (`FWord` / `i16`) from the `glyf` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct GlyphBounds {
    pub xmin: i16,
    pub ymin: i16,
    pub xmax: i16,
    pub ymax: i16,
}

/// Decoded glyph outline (with composite hierarchies already flattened).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedGlyph {
    pub bounds: GlyphBounds,
    pub contours: Vec<Contour>,
}

/// Horizontal metric entry from `hmtx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HMetric {
    pub advance_width: u16,
    pub left_side_bearing: i16,
}

/// Decoded `cmap` subtable used to map Unicode scalar values to glyph IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CmapSubtable {
    Format0 {
        glyph_ids: [u8; 256],
    },
    Format4 {
        segments: Vec<CmapFormat4Segment>,
        glyph_id_bytes: Vec<u8>,
        id_range_offset_base: usize,
    },
    Format12 {
        groups: Vec<CmapFormat12Group>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CmapFormat4Segment {
    pub start_code: u16,
    pub end_code: u16,
    pub id_delta: i16,
    pub id_range_offset: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CmapFormat12Group {
    pub start_char_code: u32,
    pub end_char_code: u32,
    pub start_glyph_id: u32,
}

impl CmapSubtable {
    /// Looks up the glyph ID for `ch`, returning `0` (`.notdef`) when unmapped.
    pub(crate) fn lookup(&self, ch: char, num_glyphs: u16) -> u16 {
        let gid = match self {
            Self::Format0 { glyph_ids } => {
                let cp = ch as u32;
                if cp < 256 {
                    glyph_ids.get(cp as usize).copied().unwrap_or(0) as u16
                } else {
                    0
                }
            }
            Self::Format4 {
                segments,
                glyph_id_bytes,
                id_range_offset_base,
            } => lookup_format4(ch, segments, glyph_id_bytes, *id_range_offset_base),
            Self::Format12 { groups } => lookup_format12(ch, groups),
        };

        if gid < num_glyphs {
            gid
        } else {
            0
        }
    }
}

/// Complete parsed representation of a TrueType font ready for layout and rasterization.
#[derive(Debug, Clone)]
pub(crate) struct ParsedFontData {
    pub units_per_em: u16,
    pub ascender: i16,
    pub descender: i16,
    pub line_gap: i16,
    pub cmap: CmapSubtable,
    pub hmetrics: Vec<HMetric>,
    pub glyphs: GlyphTable,
    /// Color forms of glyphs (emoji), when the face has any.
    pub color: Option<Box<crate::color::ColorTables>>,
    /// Variation tables of a variable face with `glyf` outlines.
    pub variations: Option<Box<VariationTables>>,
}

/// Records a medium-tier font error via `lumen-error`.
pub(crate) fn font_error(code: &'static str, msg: impl AsRef<str>) -> LumenError {
    lumen_error::record(ErrorTier::Medium, Subsystem::Font, code, msg)
}

fn font_limit_error(violation: lumen_limits::LimitViolation) -> LumenError {
    lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Font,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

/// Safe big-endian binary reader over an immutable byte slice.
#[derive(Debug, Clone, Copy)]
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn set_pos(&mut self, pos: usize) -> Result<(), LumenError> {
        if pos > self.data.len() {
            return Err(font_error(
                "TTF_UNEXPECTED_EOF",
                format!("seek offset {pos} exceeds slice length {}", self.data.len()),
            ));
        }
        self.pos = pos;
        Ok(())
    }

    fn skip(&mut self, len: usize) -> Result<(), LumenError> {
        let next = self.pos.checked_add(len).ok_or_else(|| {
            font_error(
                "TTF_OFFSET_OVERFLOW",
                "integer overflow while skipping bytes",
            )
        })?;
        self.set_pos(next)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], LumenError> {
        let end = self.pos.checked_add(len).ok_or_else(|| {
            font_error(
                "TTF_OFFSET_OVERFLOW",
                "integer overflow while reading slice",
            )
        })?;
        let slice = self.data.get(self.pos..end).ok_or_else(|| {
            font_error(
                "TTF_UNEXPECTED_EOF",
                format!(
                    "unexpected EOF at offset {} (needed {len} bytes, slice len {})",
                    self.pos,
                    self.data.len()
                ),
            )
        })?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, LumenError> {
        let b = self.read_bytes(1)?;
        b.first()
            .copied()
            .ok_or_else(|| font_error("TTF_UNEXPECTED_EOF", "missing u8 byte"))
    }

    fn read_i8(&mut self) -> Result<i8, LumenError> {
        Ok(self.read_u8()? as i8)
    }

    fn read_u16(&mut self) -> Result<u16, LumenError> {
        let b = self.read_bytes(2)?;
        let arr: [u8; 2] = b
            .try_into()
            .map_err(|_| font_error("TTF_UNEXPECTED_EOF", "truncated u16"))?;
        Ok(u16::from_be_bytes(arr))
    }

    fn read_i16(&mut self) -> Result<i16, LumenError> {
        let b = self.read_bytes(2)?;
        let arr: [u8; 2] = b
            .try_into()
            .map_err(|_| font_error("TTF_UNEXPECTED_EOF", "truncated i16"))?;
        Ok(i16::from_be_bytes(arr))
    }

    fn read_u32(&mut self) -> Result<u32, LumenError> {
        let b = self.read_bytes(4)?;
        let arr: [u8; 4] = b
            .try_into()
            .map_err(|_| font_error("TTF_UNEXPECTED_EOF", "truncated u32"))?;
        Ok(u32::from_be_bytes(arr))
    }
}

fn read_u16_at(data: &[u8], offset: usize) -> Result<u16, LumenError> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| font_error("TTF_OFFSET_OVERFLOW", "u16 offset overflow"))?;
    let slice = data.get(offset..end).ok_or_else(|| {
        font_error(
            "TTF_UNEXPECTED_EOF",
            format!("out-of-bounds u16 read at offset {offset}"),
        )
    })?;
    let arr: [u8; 2] = slice
        .try_into()
        .map_err(|_| font_error("TTF_UNEXPECTED_EOF", "truncated u16"))?;
    Ok(u16::from_be_bytes(arr))
}

fn read_i16_at(data: &[u8], offset: usize) -> Result<i16, LumenError> {
    Ok(read_u16_at(data, offset)? as i16)
}

/// Parses and validates a TrueType font byte stream (bare, or in a WOFF/WOFF2 container)
/// against `limits`.
pub(crate) fn parse_ttf(
    bytes: &[u8],
    limits: &ResourceLimits,
) -> Result<ParsedFontData, LumenError> {
    check_limit(LimitKind::FontBytes, bytes.len(), limits.max_font_bytes)
        .map_err(font_limit_error)?;
    parse_face_at(bytes, 0, limits)
}

/// Parses the face whose table directory starts at `directory` (`0` for a plain font, or a
/// face of a TrueType collection). Table offsets count from the start of `bytes`.
fn parse_face_at(
    bytes: &[u8],
    directory: usize,
    limits: &ResourceLimits,
) -> Result<ParsedFontData, LumenError> {
    let mut r = Reader::new(bytes);
    r.set_pos(directory)?;
    let sfnt_version = r.read_u32()?;
    // Accept TrueType 1.0 (0x00010000), the 'true' signature (0x74727565) and OpenType
    // with PostScript outlines ('OTTO'); reject other payloads cleanly.
    let cff_outlines = sfnt_version == 0x4F54_544F;
    match sfnt_version {
        0x0001_0000 | 0x7472_7565 | 0x4F54_544F => {}
        // A TrueType collection ('ttcf'): the first face, which the collection's own name
        // stands for.
        0x7474_6366 if directory == 0 => {
            let _version = r.read_u32()?;
            let faces = r.read_u32()?;
            if faces == 0 {
                return Err(font_error(
                    "TTF_EMPTY_COLLECTION",
                    "font collection has no faces",
                ));
            }
            let first = r.read_u32()? as usize;
            if first == 0 {
                return Err(font_error(
                    "TTF_INVALID_COLLECTION",
                    "font collection face points at the collection header",
                ));
            }
            return parse_face_at(bytes, first, limits);
        }
        0x774F_4646 | 0x774F_4632 if directory == 0 => {
            // WOFF/WOFF2 container: unpack into a plain sfnt and parse that.
            let sfnt = crate::woff::to_sfnt(bytes, limits)?;
            if crate::woff::is_woff(&sfnt) {
                return Err(font_error(
                    "WOFF_INVALID",
                    "WOFF font wraps another WOFF font",
                ));
            }
            return parse_ttf(&sfnt, limits);
        }
        other => {
            return Err(font_error(
                "TTF_INVALID_MAGIC",
                format!("unrecognized sfnt version 0x{other:08X}"),
            ));
        }
    }

    let num_tables = r.read_u16()? as usize;
    let _search_range = r.read_u16()?;
    let _entry_selector = r.read_u16()?;
    let _range_shift = r.read_u16()?;

    if num_tables == 0 {
        return Err(font_error(
            "TTF_NO_TABLES",
            "font contains zero sfnt tables",
        ));
    }
    let dir_bytes = num_tables
        .checked_mul(16)
        .ok_or_else(|| font_error("TTF_OFFSET_OVERFLOW", "table directory size overflow"))?;
    if r.remaining() < dir_bytes {
        return Err(font_error(
            "TTF_TRUNCATED_DIRECTORY",
            format!(
                "table directory claims {num_tables} tables ({dir_bytes} bytes), only {} bytes remain",
                r.remaining()
            ),
        ));
    }

    let mut tables: BTreeMap<[u8; 4], &[u8]> = BTreeMap::new();
    for _ in 0..num_tables {
        let tag_bytes = r.read_bytes(4)?;
        let tag: [u8; 4] = tag_bytes
            .try_into()
            .map_err(|_| font_error("TTF_TRUNCATED_DIRECTORY", "truncated table tag"))?;
        let _checksum = r.read_u32()?;
        let offset = r.read_u32()? as usize;
        let length = r.read_u32()? as usize;

        let end = offset
            .checked_add(length)
            .ok_or_else(|| font_error("TTF_OFFSET_OVERFLOW", "table offset + length overflows"))?;
        let slice = bytes.get(offset..end).ok_or_else(|| {
            font_error(
                "TTF_TABLE_OUT_OF_BOUNDS",
                format!(
                    "table '{}' range {offset}..{end} exceeds font byte length {}",
                    String::from_utf8_lossy(&tag),
                    bytes.len()
                ),
            )
        })?;
        tables.entry(tag).or_insert(slice);
    }

    let head = require_table(&tables, *b"head")?;
    let hhea = require_table(&tables, *b"hhea")?;
    let maxp = require_table(&tables, *b"maxp")?;
    let cmap_bytes = require_table(&tables, *b"cmap")?;
    let hmtx_bytes = require_table(&tables, *b"hmtx")?;

    let (units_per_em, index_to_loc_format) = parse_head(head)?;
    let num_glyphs = parse_maxp(maxp, limits)?;
    let (ascender, descender, line_gap, number_of_h_metrics) = parse_hhea(hhea)?;
    let hmetrics = parse_hmtx(hmtx_bytes, number_of_h_metrics, num_glyphs)?;
    let cmap = parse_cmap(cmap_bytes)?;
    let color = crate::color::ColorTables::parse(
        tables.get(b"COLR").copied(),
        tables.get(b"CPAL").copied(),
        tables.get(b"CBLC").copied(),
        tables.get(b"CBDT").copied(),
        num_glyphs,
    );
    // A bitmap-only emoji face has no outlines at all; its glyphs draw from the bitmaps.
    let bitmap_only = !cff_outlines
        && color.is_some()
        && !tables.contains_key(b"glyf")
        && !tables.contains_key(b"loca");
    let glyphs = if bitmap_only {
        let empty = vec![0; usize::from(num_glyphs) + 1];
        parse_all_glyphs(&[], &empty, num_glyphs, limits)?
    } else if cff_outlines {
        let cff = match tables.get(b"CFF ") {
            Some(table) => crate::cff::CffOutlines::parse(table, num_glyphs)?,
            None => {
                crate::cff::CffOutlines::parse_cff2(require_table(&tables, *b"CFF2")?, num_glyphs)?
            }
        };
        parse_all_cff_glyphs(cff, num_glyphs, limits)?
    } else {
        let loca_bytes = require_table(&tables, *b"loca")?;
        let glyf_bytes = require_table(&tables, *b"glyf")?;
        let loca_offsets = parse_loca(
            loca_bytes,
            num_glyphs,
            index_to_loc_format,
            glyf_bytes.len(),
        )?;
        parse_all_glyphs(glyf_bytes, &loca_offsets, num_glyphs, limits)?
    };

    let variations = if cff_outlines || bitmap_only {
        None
    } else {
        VariationTables::parse(
            tables.get(b"fvar").copied(),
            tables.get(b"avar").copied(),
            tables.get(b"gvar").copied(),
            tables.get(b"HVAR").copied(),
            num_glyphs,
        )
    };

    Ok(ParsedFontData {
        units_per_em,
        ascender,
        descender,
        line_gap,
        cmap,
        hmetrics,
        glyphs,
        color,
        variations,
    })
}

fn require_table<'a>(
    tables: &BTreeMap<[u8; 4], &'a [u8]>,
    tag: [u8; 4],
) -> Result<&'a [u8], LumenError> {
    tables.get(&tag).copied().ok_or_else(|| {
        font_error(
            "TTF_MISSING_TABLE",
            format!(
                "required table '{}' is missing",
                String::from_utf8_lossy(&tag)
            ),
        )
    })
}

fn parse_head(head: &[u8]) -> Result<(u16, i16), LumenError> {
    if head.len() < 54 {
        return Err(font_error(
            "TTF_INVALID_HEAD",
            format!("'head' table length {} < 54", head.len()),
        ));
    }
    let units_per_em = read_u16_at(head, 18)?;
    if units_per_em == 0 {
        return Err(font_error(
            "TTF_ZERO_UNITS_PER_EM",
            "'head' table unitsPerEm must be non-zero",
        ));
    }
    let index_to_loc_format = read_i16_at(head, 50)?;
    if index_to_loc_format != 0 && index_to_loc_format != 1 {
        return Err(font_error(
            "TTF_INVALID_LOCA_FORMAT",
            format!("unsupported indexToLocFormat {index_to_loc_format}"),
        ));
    }
    Ok((units_per_em, index_to_loc_format))
}

fn parse_maxp(maxp: &[u8], limits: &ResourceLimits) -> Result<u16, LumenError> {
    if maxp.len() < 6 {
        return Err(font_error(
            "TTF_INVALID_MAXP",
            format!("'maxp' table length {} < 6", maxp.len()),
        ));
    }
    let num_glyphs = read_u16_at(maxp, 4)?;
    if num_glyphs == 0 {
        return Err(font_error(
            "TTF_ZERO_GLYPHS",
            "'maxp' numGlyphs must be at least 1",
        ));
    }
    check_limit(
        LimitKind::FontGlyphs,
        num_glyphs as usize,
        limits.max_font_glyphs,
    )
    .map_err(font_limit_error)?;
    Ok(num_glyphs)
}

fn parse_hhea(hhea: &[u8]) -> Result<(i16, i16, i16, u16), LumenError> {
    if hhea.len() < 36 {
        return Err(font_error(
            "TTF_INVALID_HHEA",
            format!("'hhea' table length {} < 36", hhea.len()),
        ));
    }
    let ascender = read_i16_at(hhea, 4)?;
    let descender = read_i16_at(hhea, 6)?;
    let line_gap = read_i16_at(hhea, 8)?;
    let number_of_h_metrics = read_u16_at(hhea, 34)?;
    if number_of_h_metrics == 0 {
        return Err(font_error(
            "TTF_INVALID_HHEA",
            "'hhea' numberOfHMetrics must be at least 1",
        ));
    }
    Ok((ascender, descender, line_gap, number_of_h_metrics))
}

fn parse_hmtx(
    hmtx: &[u8],
    number_of_h_metrics: u16,
    num_glyphs: u16,
) -> Result<Vec<HMetric>, LumenError> {
    let metric_count = number_of_h_metrics as usize;
    let total_glyphs = num_glyphs as usize;
    let extra_lsb_count = total_glyphs.saturating_sub(metric_count);
    let required_bytes = metric_count
        .checked_mul(4)
        .and_then(|b| {
            extra_lsb_count
                .checked_mul(2)
                .and_then(|e| b.checked_add(e))
        })
        .ok_or_else(|| font_error("TTF_OFFSET_OVERFLOW", "'hmtx' byte size overflow"))?;

    if hmtx.len() < required_bytes {
        return Err(font_error(
            "TTF_INVALID_HMTX",
            format!(
                "'hmtx' table length {} < required {required_bytes}",
                hmtx.len()
            ),
        ));
    }

    let mut r = Reader::new(hmtx);
    let mut metrics = Vec::with_capacity(total_glyphs);
    let mut last_advance = 0u16;

    for _ in 0..metric_count {
        let advance_width = r.read_u16()?;
        let left_side_bearing = r.read_i16()?;
        last_advance = advance_width;
        if metrics.len() < total_glyphs {
            metrics.push(HMetric {
                advance_width,
                left_side_bearing,
            });
        }
    }

    for _ in 0..extra_lsb_count {
        let left_side_bearing = r.read_i16()?;
        metrics.push(HMetric {
            advance_width: last_advance,
            left_side_bearing,
        });
    }

    Ok(metrics)
}

fn parse_cmap(cmap: &[u8]) -> Result<CmapSubtable, LumenError> {
    let mut r = Reader::new(cmap);
    let _version = r.read_u16()?;
    let num_tables = r.read_u16()? as usize;
    if num_tables == 0 {
        return Err(font_error(
            "TTF_EMPTY_CMAP",
            "'cmap' has zero encoding records",
        ));
    }
    let records_bytes = num_tables
        .checked_mul(8)
        .ok_or_else(|| font_error("TTF_OFFSET_OVERFLOW", "'cmap' directory overflow"))?;
    if r.remaining() < records_bytes {
        return Err(font_error(
            "TTF_TRUNCATED_CMAP",
            "truncated 'cmap' encoding records",
        ));
    }

    let mut best_score = 0u8;
    let mut best_offset = None;

    for _ in 0..num_tables {
        let platform_id = r.read_u16()?;
        let encoding_id = r.read_u16()?;
        let subtable_offset = r.read_u32()? as usize;
        if subtable_offset
            .checked_add(2)
            .is_none_or(|end| end > cmap.len())
        {
            continue;
        }
        let format = read_u16_at(cmap, subtable_offset)?;
        let score = cmap_priority(platform_id, encoding_id, format);
        if score > best_score {
            best_score = score;
            best_offset = Some((subtable_offset, format));
        }
    }

    let Some((offset, format)) = best_offset else {
        return Err(font_error(
            "TTF_UNSUPPORTED_CMAP",
            "no supported 'cmap' subtable (format 0, 4, or 12) found",
        ));
    };

    let subtable_slice = cmap
        .get(offset..)
        .ok_or_else(|| font_error("TTF_TRUNCATED_CMAP", "'cmap' subtable offset out of bounds"))?;

    match format {
        0 => parse_cmap_format0(subtable_slice),
        4 => parse_cmap_format4(subtable_slice),
        12 => parse_cmap_format12(subtable_slice),
        _ => Err(font_error(
            "TTF_UNSUPPORTED_CMAP",
            format!("unsupported 'cmap' subtable format {format}"),
        )),
    }
}

const fn cmap_priority(platform_id: u16, encoding_id: u16, format: u16) -> u8 {
    match format {
        12 => match (platform_id, encoding_id) {
            (3, 10) => 100,
            (0, 4) | (0, 6) => 95,
            (0, _) => 85,
            _ => 20,
        },
        4 => match (platform_id, encoding_id) {
            (3, 1) => 90,
            (0, 3) => 85,
            (0, _) => 80,
            (3, 0) => 70,
            (1, 0) => 55,
            _ => 15,
        },
        0 => match (platform_id, encoding_id) {
            (1, 0) => 50,
            _ => 10,
        },
        _ => 0,
    }
}

fn parse_cmap_format0(data: &[u8]) -> Result<CmapSubtable, LumenError> {
    let mut r = Reader::new(data);
    let _format = r.read_u16()?;
    let length = r.read_u16()? as usize;
    let _language = r.read_u16()?;
    if length < 262 || data.len() < 262 {
        return Err(font_error(
            "TTF_INVALID_CMAP_F0",
            "truncated 'cmap' format 0 subtable",
        ));
    }
    let bytes = r.read_bytes(256)?;
    let glyph_ids: [u8; 256] = bytes
        .try_into()
        .map_err(|_| font_error("TTF_INVALID_CMAP_F0", "invalid format 0 glyph array"))?;
    Ok(CmapSubtable::Format0 { glyph_ids })
}

fn parse_cmap_format4(data: &[u8]) -> Result<CmapSubtable, LumenError> {
    let mut r = Reader::new(data);
    let _format = r.read_u16()?;
    let length = r.read_u16()? as usize;
    let _language = r.read_u16()?;
    let seg_count_x2 = r.read_u16()? as usize;
    let _search_range = r.read_u16()?;
    let _entry_selector = r.read_u16()?;
    let _range_shift = r.read_u16()?;

    if length < 16 || data.len() < length {
        return Err(font_error(
            "TTF_INVALID_CMAP_F4",
            format!(
                "'cmap' format 4 length {length} invalid for subtable slice {}",
                data.len()
            ),
        ));
    }
    if seg_count_x2 < 2 || !seg_count_x2.is_multiple_of(2) {
        return Err(font_error(
            "TTF_INVALID_CMAP_F4",
            format!("invalid segCountX2 {seg_count_x2} in 'cmap' format 4"),
        ));
    }
    let seg_count = seg_count_x2 / 2;
    let arrays_bytes = seg_count
        .checked_mul(8)
        .and_then(|b| b.checked_add(16))
        .ok_or_else(|| font_error("TTF_OFFSET_OVERFLOW", "'cmap' format 4 size overflow"))?;
    if arrays_bytes > length {
        return Err(font_error(
            "TTF_INVALID_CMAP_F4",
            "'cmap' format 4 segment arrays exceed declared length",
        ));
    }

    let subtable = data.get(..length).ok_or_else(|| {
        font_error(
            "TTF_INVALID_CMAP_F4",
            "'cmap' format 4 length out of bounds",
        )
    })?;
    let mut sr = Reader::new(subtable);
    sr.set_pos(14)?;

    let mut end_codes = Vec::with_capacity(seg_count);
    for _ in 0..seg_count {
        end_codes.push(sr.read_u16()?);
    }
    let _reserved_pad = sr.read_u16()?;
    let mut start_codes = Vec::with_capacity(seg_count);
    for _ in 0..seg_count {
        start_codes.push(sr.read_u16()?);
    }
    let mut id_deltas = Vec::with_capacity(seg_count);
    for _ in 0..seg_count {
        id_deltas.push(sr.read_i16()?);
    }
    let id_range_offset_base = sr.pos;
    let mut id_range_offsets = Vec::with_capacity(seg_count);
    for _ in 0..seg_count {
        id_range_offsets.push(sr.read_u16()?);
    }

    let mut segments = Vec::with_capacity(seg_count);
    for idx in 0..seg_count {
        let start_code = *start_codes.get(idx).unwrap_or(&0);
        let end_code = *end_codes.get(idx).unwrap_or(&0);
        if start_code > end_code {
            return Err(font_error(
                "TTF_INVALID_CMAP_F4",
                format!("'cmap' format 4 segment {idx} has startCode > endCode"),
            ));
        }
        segments.push(CmapFormat4Segment {
            start_code,
            end_code,
            id_delta: *id_deltas.get(idx).unwrap_or(&0),
            id_range_offset: *id_range_offsets.get(idx).unwrap_or(&0),
        });
    }

    Ok(CmapSubtable::Format4 {
        segments,
        glyph_id_bytes: subtable.to_vec(),
        id_range_offset_base,
    })
}

fn lookup_format4(
    ch: char,
    segments: &[CmapFormat4Segment],
    subtable_bytes: &[u8],
    id_range_offset_base: usize,
) -> u16 {
    let cp = ch as u32;
    if cp > 0xFFFF {
        return 0;
    }
    let c = cp as u16;
    let idx = segments.partition_point(|seg| seg.end_code < c);
    let Some(seg) = segments.get(idx) else {
        return 0;
    };
    if c < seg.start_code {
        return 0;
    }
    if seg.id_range_offset == 0 {
        return (c as i32).wrapping_add(seg.id_delta as i32) as u16;
    }

    let Some(entry_pos) = id_range_offset_base.checked_add(idx.saturating_mul(2)) else {
        return 0;
    };
    let delta_chars = (c - seg.start_code) as usize;
    let Some(byte_pos) = entry_pos
        .checked_add(seg.id_range_offset as usize)
        .and_then(|p| p.checked_add(delta_chars.saturating_mul(2)))
    else {
        return 0;
    };
    let Ok(raw_gid) = read_u16_at(subtable_bytes, byte_pos) else {
        return 0;
    };
    if raw_gid == 0 {
        0
    } else {
        (raw_gid as i32).wrapping_add(seg.id_delta as i32) as u16
    }
}

fn parse_cmap_format12(data: &[u8]) -> Result<CmapSubtable, LumenError> {
    let mut r = Reader::new(data);
    let _format = r.read_u16()?;
    let _reserved = r.read_u16()?;
    let length = r.read_u32()? as usize;
    let _language = r.read_u32()?;
    let num_groups = r.read_u32()? as usize;

    if length < 16 || data.len() < length {
        return Err(font_error(
            "TTF_INVALID_CMAP_F12",
            format!(
                "'cmap' format 12 length {length} invalid for slice len {}",
                data.len()
            ),
        ));
    }
    let needed = num_groups
        .checked_mul(12)
        .and_then(|b| b.checked_add(16))
        .ok_or_else(|| font_error("TTF_OFFSET_OVERFLOW", "'cmap' format 12 size overflow"))?;
    if needed > length {
        return Err(font_error(
            "TTF_INVALID_CMAP_F12",
            "'cmap' format 12 groups exceed declared length",
        ));
    }

    let mut groups = Vec::with_capacity(num_groups);
    for _ in 0..num_groups {
        let start_char_code = r.read_u32()?;
        let end_char_code = r.read_u32()?;
        let start_glyph_id = r.read_u32()?;
        if start_char_code > end_char_code {
            return Err(font_error(
                "TTF_INVALID_CMAP_F12",
                "'cmap' format 12 group has startCharCode > endCharCode",
            ));
        }
        groups.push(CmapFormat12Group {
            start_char_code,
            end_char_code,
            start_glyph_id,
        });
    }
    Ok(CmapSubtable::Format12 { groups })
}

fn lookup_format12(ch: char, groups: &[CmapFormat12Group]) -> u16 {
    let cp = ch as u32;
    let idx = groups.partition_point(|g| g.end_char_code < cp);
    let Some(group) = groups.get(idx) else {
        return 0;
    };
    if cp < group.start_char_code {
        return 0;
    }
    let gid = group
        .start_glyph_id
        .saturating_add(cp - group.start_char_code);
    u16::try_from(gid).unwrap_or(0)
}

fn parse_loca(
    loca: &[u8],
    num_glyphs: u16,
    index_to_loc_format: i16,
    glyf_len: usize,
) -> Result<Vec<usize>, LumenError> {
    let entries = (num_glyphs as usize) + 1;
    let entry_size = if index_to_loc_format == 0 {
        2usize
    } else {
        4usize
    };
    let required = entries
        .checked_mul(entry_size)
        .ok_or_else(|| font_error("TTF_OFFSET_OVERFLOW", "'loca' table size overflow"))?;
    if loca.len() < required {
        return Err(font_error(
            "TTF_INVALID_LOCA",
            format!("'loca' table length {} < required {required}", loca.len()),
        ));
    }

    let mut r = Reader::new(loca);
    let mut offsets = Vec::with_capacity(entries);
    for _ in 0..entries {
        let offset = if index_to_loc_format == 0 {
            (r.read_u16()? as usize) * 2
        } else {
            r.read_u32()? as usize
        };
        if offset > glyf_len {
            return Err(font_error(
                "TTF_LOCA_OUT_OF_BOUNDS",
                format!("'loca' offset {offset} exceeds 'glyf' length {glyf_len}"),
            ));
        }
        if let Some(&prev) = offsets.last() {
            if offset < prev {
                return Err(font_error(
                    "TTF_LOCA_DECREASING",
                    format!("'loca' offset {offset} precedes previous offset {prev}"),
                ));
            }
        }
        offsets.push(offset);
    }

    Ok(offsets)
}

#[derive(Clone)]
enum RawGlyph {
    Empty,
    Simple(ParsedGlyph),
    Composite {
        bounds: GlyphBounds,
        slice_start: usize,
        slice_end: usize,
    },
}

/// Glyph outlines of a font, parsed when first used.
///
/// Every glyph is checked when the font loads, so a corrupt font is still rejected as a whole;
/// what the font keeps afterwards is its outline table (`glyf` or `CFF `) and the outlines of
/// the glyphs pages have used, not every outline of every face (icon and CJK fonts hold
/// thousands).
#[derive(Debug, Clone)]
pub(crate) struct GlyphTable {
    outlines: Outlines,
    limits: ResourceLimits,
    slots: Box<[OnceLock<Option<ParsedGlyph>>]>,
}

/// Where a font's outlines come from.
#[derive(Debug, Clone)]
enum Outlines {
    /// TrueType quadratic outlines.
    Glyf { glyf: Box<[u8]>, loca: Box<[usize]> },
    /// PostScript cubic outlines, drawn as quadratics.
    Cff(Box<crate::cff::CffOutlines>),
}

impl GlyphTable {
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    /// The outline of glyph `idx`, parsed on first use.
    pub(crate) fn get(&self, idx: usize) -> Option<&ParsedGlyph> {
        self.slots
            .get(idx)?
            .get_or_init(|| match &self.outlines {
                Outlines::Glyf { glyf, loca } => {
                    let source = LazyRawGlyphs {
                        glyf,
                        loca,
                        limits: &self.limits,
                        count: self.slots.len(),
                    };
                    let gid = u16::try_from(idx).ok()?;
                    resolve_glyph(
                        gid,
                        glyf,
                        &source,
                        &mut HashMap::new(),
                        &mut Vec::new(),
                        0,
                        &self.limits,
                    )
                    .ok()
                }
                Outlines::Cff(cff) => cff.glyph(idx, &self.limits).ok(),
            })
            .as_ref()
    }

    /// The outline of glyph `idx` at the variation `coords`, not cached here. `None` when the
    /// glyph or its variation data is unusable.
    pub(crate) fn vary(
        &self,
        idx: u16,
        variations: &VariationTables,
        coords: &[i16],
    ) -> Option<VariedGlyph> {
        let Outlines::Glyf { glyf, loca } = &self.outlines else {
            return None;
        };
        if usize::from(idx) >= self.slots.len() {
            return None;
        }
        let source = VariedRawGlyphs {
            base: LazyRawGlyphs {
                glyf,
                loca,
                limits: &self.limits,
                count: self.slots.len(),
            },
            variations,
            coords,
            top: idx,
            phantoms: Cell::new((0.0, 0.0)),
        };
        let mut outline = resolve_glyph(
            idx,
            glyf,
            &source,
            &mut HashMap::new(),
            &mut Vec::new(),
            0,
            &self.limits,
        )
        .ok()?;
        // The phantom points are the glyph's origin and advance: keep the origin at 0.
        let (origin, end) = source.phantoms.get();
        if origin != 0.0 {
            for point in outline.contours.iter_mut().flat_map(|c| &mut c.points) {
                point.x -= origin;
            }
        }
        if let Some(bounds) = bounds_of(&outline.contours) {
            outline.bounds = bounds;
        }
        Some(VariedGlyph {
            outline,
            advance_delta: end - origin,
        })
    }

    /// How many outlines have been parsed so far.
    #[cfg(test)]
    pub(crate) fn parsed_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.get().is_some())
            .count()
    }
}

/// Where glyph resolution reads the glyphs of a font from.
trait RawGlyphSource {
    fn count(&self) -> usize;
    fn raw(&self, gid: u16) -> Result<Cow<'_, RawGlyph>, LumenError>;

    /// Moves the points of the simple (or empty) glyph `gid` to the instance being drawn.
    fn vary_simple(&self, _gid: u16, _glyph: &mut ParsedGlyph) -> Result<(), LumenError> {
        Ok(())
    }

    /// How far each component of the composite glyph `gid` moves in the instance being
    /// drawn; empty when none does.
    fn component_deltas(&self, _gid: u16, _slice: &[u8]) -> Result<Vec<(f32, f32)>, LumenError> {
        Ok(Vec::new())
    }
}

/// The glyphs of a font at one point of its variation space.
struct VariedRawGlyphs<'a> {
    base: LazyRawGlyphs<'a>,
    variations: &'a VariationTables,
    coords: &'a [i16],
    /// The glyph being drawn, and the x deltas of its first two phantom points.
    top: u16,
    phantoms: Cell<(f32, f32)>,
}

impl VariedRawGlyphs<'_> {
    /// Deltas of `points` followed by the four phantom points, which are dropped from the
    /// result after those of the glyph being drawn are noted.
    fn deltas(
        &self,
        gid: u16,
        mut points: Vec<(f32, f32)>,
        contour_ends: &[usize],
    ) -> Result<Vec<(f32, f32)>, LumenError> {
        let count = points.len();
        points.resize(count + 4, (0.0, 0.0));
        let mut deltas = self.variations.gvar.deltas(
            gid,
            self.coords,
            &points,
            contour_ends,
            self.base.limits,
        )?;
        if gid == self.top {
            let x = |i: usize| deltas.get(i).map_or(0.0, |d| d.0);
            self.phantoms.set((x(count), x(count + 1)));
        }
        deltas.truncate(count);
        Ok(deltas)
    }
}

impl RawGlyphSource for VariedRawGlyphs<'_> {
    fn count(&self) -> usize {
        self.base.count()
    }

    fn raw(&self, gid: u16) -> Result<Cow<'_, RawGlyph>, LumenError> {
        self.base.raw(gid)
    }

    fn vary_simple(&self, gid: u16, glyph: &mut ParsedGlyph) -> Result<(), LumenError> {
        let mut points = Vec::new();
        let mut ends = Vec::with_capacity(glyph.contours.len());
        for contour in &glyph.contours {
            points.extend(contour.points.iter().map(|p| (p.x, p.y)));
            ends.push(points.len());
        }
        let deltas = self.deltas(gid, points, &ends)?;
        let all = glyph.contours.iter_mut().flat_map(|c| &mut c.points);
        for (point, (dx, dy)) in all.zip(deltas) {
            point.x += dx;
            point.y += dy;
        }
        Ok(())
    }

    fn component_deltas(&self, gid: u16, slice: &[u8]) -> Result<Vec<(f32, f32)>, LumenError> {
        let count = count_components(slice, self.base.limits)?;
        // Components are not on contours, so those left out do not move.
        self.deltas(gid, vec![(0.0, 0.0); count], &[])
    }
}

/// Number of components of a composite glyph.
fn count_components(slice: &[u8], limits: &ResourceLimits) -> Result<usize, LumenError> {
    let mut r = Reader::new(slice);
    let mut count = 0usize;
    loop {
        let flags = r.read_u16()?;
        let args = if (flags & 0x0001) != 0 { 4 } else { 2 };
        let transform = if (flags & 0x0008) != 0 {
            2
        } else if (flags & 0x0040) != 0 {
            4
        } else if (flags & 0x0080) != 0 {
            8
        } else {
            0
        };
        r.skip(2 + args + transform)?;
        count += 1;
        check_limit(LimitKind::GlyphPoints, count, limits.max_glyph_points)
            .map_err(font_limit_error)?;
        if (flags & 0x0020) == 0 {
            return Ok(count);
        }
    }
}

fn bounds_of(contours: &[Contour]) -> Option<GlyphBounds> {
    let mut points = contours.iter().flat_map(|c| &c.points);
    let first = points.next()?;
    let (mut min, mut max) = ((first.x, first.y), (first.x, first.y));
    for p in points {
        min = (min.0.min(p.x), min.1.min(p.y));
        max = (max.0.max(p.x), max.1.max(p.y));
    }
    // Float to integer casts saturate.
    Some(GlyphBounds {
        xmin: min.0.floor() as i16,
        ymin: min.1.floor() as i16,
        xmax: max.0.ceil() as i16,
        ymax: max.1.ceil() as i16,
    })
}

impl RawGlyphSource for [RawGlyph] {
    fn count(&self) -> usize {
        self.len()
    }

    fn raw(&self, gid: u16) -> Result<Cow<'_, RawGlyph>, LumenError> {
        self.get(gid as usize).map(Cow::Borrowed).ok_or_else(|| {
            font_error(
                "TTF_INVALID_COMPONENT_GLYPH",
                format!("component glyph id {gid} out of range"),
            )
        })
    }
}

/// Glyphs read from the `glyf` table as resolution needs them.
struct LazyRawGlyphs<'a> {
    glyf: &'a [u8],
    loca: &'a [usize],
    limits: &'a ResourceLimits,
    count: usize,
}

impl RawGlyphSource for LazyRawGlyphs<'_> {
    fn count(&self) -> usize {
        self.count
    }

    fn raw(&self, gid: u16) -> Result<Cow<'_, RawGlyph>, LumenError> {
        if gid as usize >= self.count {
            return Err(font_error(
                "TTF_INVALID_COMPONENT_GLYPH",
                format!("component glyph id {gid} out of range"),
            ));
        }
        parse_raw_glyph(self.glyf, self.loca, gid as usize, self.limits).map(Cow::Owned)
    }
}

fn parse_all_glyphs(
    glyf: &[u8],
    loca_offsets: &[usize],
    num_glyphs: u16,
    limits: &ResourceLimits,
) -> Result<GlyphTable, LumenError> {
    let count = num_glyphs as usize;
    // Resolve every glyph once so a corrupt font fails now, as a whole. One glyph (with its
    // components) is held at a time: the outlines are parsed again when used, and keeping
    // them all would cost a CJK face over a hundred megabytes while it loads.
    let source = LazyRawGlyphs {
        glyf,
        loca: loca_offsets,
        limits,
        count,
    };
    let mut cache = HashMap::new();
    let mut visiting = Vec::new();
    for gid in 0..count {
        let gid = u16::try_from(gid)
            .map_err(|_| font_error("TTF_TOO_MANY_GLYPHS", "glyph id exceeds 65535"))?;
        resolve_glyph(gid, glyf, &source, &mut cache, &mut visiting, 0, limits)?;
        cache.clear();
    }
    Ok(GlyphTable {
        outlines: Outlines::Glyf {
            glyf: glyf.into(),
            loca: loca_offsets.get(..=count).unwrap_or(loca_offsets).into(),
        },
        limits: *limits,
        slots: (0..count).map(|_| OnceLock::new()).collect(),
    })
}

/// The glyph table of a font with CFF outlines; every glyph is interpreted once now, so a
/// corrupt font fails as a whole, and again when used.
fn parse_all_cff_glyphs(
    cff: crate::cff::CffOutlines,
    num_glyphs: u16,
    limits: &ResourceLimits,
) -> Result<GlyphTable, LumenError> {
    let count = num_glyphs as usize;
    for gid in 0..count {
        cff.glyph(gid, limits)?;
    }
    Ok(GlyphTable {
        outlines: Outlines::Cff(Box::new(cff)),
        limits: *limits,
        slots: (0..count).map(|_| OnceLock::new()).collect(),
    })
}

/// Glyph `gid` as the `glyf` table stores it: simple outlines parsed, composites by reference.
fn parse_raw_glyph(
    glyf: &[u8],
    loca_offsets: &[usize],
    gid: usize,
    limits: &ResourceLimits,
) -> Result<RawGlyph, LumenError> {
    let start = *loca_offsets
        .get(gid)
        .ok_or_else(|| font_error("TTF_INVALID_LOCA", "missing start offset in 'loca'"))?;
    let end = *loca_offsets
        .get(gid + 1)
        .ok_or_else(|| font_error("TTF_INVALID_LOCA", "missing end offset in 'loca'"))?;
    if start == end {
        return Ok(RawGlyph::Empty);
    }
    let glyph_slice = glyf.get(start..end).ok_or_else(|| {
        font_error(
            "TTF_GLYF_OUT_OF_BOUNDS",
            format!("glyph {gid} range {start}..{end} out of bounds"),
        )
    })?;
    let mut r = Reader::new(glyph_slice);
    let num_contours = r.read_i16()?;
    let bounds = GlyphBounds {
        xmin: r.read_i16()?,
        ymin: r.read_i16()?,
        xmax: r.read_i16()?,
        ymax: r.read_i16()?,
    };
    if num_contours == 0 {
        Ok(RawGlyph::Simple(ParsedGlyph {
            bounds,
            contours: Vec::new(),
        }))
    } else if num_contours > 0 {
        let contours = parse_simple_contours(&mut r, num_contours as usize, limits)?;
        Ok(RawGlyph::Simple(ParsedGlyph { bounds, contours }))
    } else if num_contours == -1 {
        Ok(RawGlyph::Composite {
            bounds,
            slice_start: start + 10,
            slice_end: end,
        })
    } else {
        Err(font_error(
            "TTF_INVALID_CONTOUR_COUNT",
            format!("glyph {gid} has invalid numberOfContours {num_contours}"),
        ))
    }
}

fn parse_simple_contours(
    r: &mut Reader<'_>,
    num_contours: usize,
    limits: &ResourceLimits,
) -> Result<Vec<Contour>, LumenError> {
    check_limit(
        LimitKind::GlyphContours,
        num_contours,
        limits.max_glyph_contours,
    )
    .map_err(font_limit_error)?;

    let mut end_pts = Vec::with_capacity(num_contours);
    let mut prev_end: Option<u16> = None;
    for _ in 0..num_contours {
        let end_pt = r.read_u16()?;
        if let Some(prev) = prev_end {
            if end_pt <= prev {
                return Err(font_error(
                    "TTF_INVALID_CONTOUR_ENDPTS",
                    format!("contour endPt {end_pt} does not advance past {prev}"),
                ));
            }
        }
        prev_end = Some(end_pt);
        end_pts.push(end_pt as usize);
    }

    let total_points = end_pts
        .last()
        .copied()
        .and_then(|v| v.checked_add(1))
        .unwrap_or(0);
    check_limit(
        LimitKind::GlyphPoints,
        total_points,
        limits.max_glyph_points,
    )
    .map_err(font_limit_error)?;

    let instruction_len = r.read_u16()? as usize;
    r.skip(instruction_len)?;

    let mut flags = Vec::with_capacity(total_points);
    while flags.len() < total_points {
        let flag = r.read_u8()?;
        flags.push(flag);
        if (flag & 0x08) != 0 {
            let repeat = r.read_u8()? as usize;
            let next_len = flags.len().checked_add(repeat).ok_or_else(|| {
                font_error("TTF_OFFSET_OVERFLOW", "glyph flag repeat count overflow")
            })?;
            if next_len > total_points {
                return Err(font_error(
                    "TTF_INVALID_GLYPH_FLAGS",
                    "glyph flag repeat exceeds total point count",
                ));
            }
            flags.resize(next_len, flag);
        }
    }

    let mut xs = Vec::with_capacity(total_points);
    let mut cur_x: i32 = 0;
    for &flag in &flags {
        let dx = if (flag & 0x02) != 0 {
            let mag = r.read_u8()? as i32;
            if (flag & 0x10) != 0 {
                mag
            } else {
                -mag
            }
        } else if (flag & 0x10) != 0 {
            0
        } else {
            r.read_i16()? as i32
        };
        cur_x = cur_x.saturating_add(dx);
        xs.push(cur_x as f32);
    }

    let mut ys = Vec::with_capacity(total_points);
    let mut cur_y: i32 = 0;
    for &flag in &flags {
        let dy = if (flag & 0x04) != 0 {
            let mag = r.read_u8()? as i32;
            if (flag & 0x20) != 0 {
                mag
            } else {
                -mag
            }
        } else if (flag & 0x20) != 0 {
            0
        } else {
            r.read_i16()? as i32
        };
        cur_y = cur_y.saturating_add(dy);
        ys.push(cur_y as f32);
    }

    let mut contours = Vec::with_capacity(num_contours);
    let mut start = 0usize;
    for end in end_pts {
        let mut points = Vec::with_capacity((end - start) + 1);
        for idx in start..=end {
            let x = xs.get(idx).copied().unwrap_or(0.0);
            let y = ys.get(idx).copied().unwrap_or(0.0);
            let on_curve = (flags.get(idx).copied().unwrap_or(0) & 0x01) != 0;
            points.push(OutlinePoint { x, y, on_curve });
        }
        contours.push(Contour { points });
        start = end + 1;
    }

    Ok(contours)
}

fn resolve_glyph<S: RawGlyphSource + ?Sized>(
    gid: u16,
    glyf: &[u8],
    raw_glyphs: &S,
    cache: &mut HashMap<u16, ParsedGlyph>,
    visiting: &mut Vec<u16>,
    depth: usize,
    limits: &ResourceLimits,
) -> Result<ParsedGlyph, LumenError> {
    if let Some(cached) = cache.get(&gid) {
        return Ok(cached.clone());
    }
    if visiting.contains(&gid) {
        return Err(font_error(
            "TTF_COMPOSITE_CYCLE",
            format!("cycle detected while resolving composite glyph {gid}"),
        ));
    }
    let raw = raw_glyphs.raw(gid)?;

    let glyph = match raw.as_ref() {
        RawGlyph::Empty => {
            let mut empty = ParsedGlyph {
                bounds: GlyphBounds::default(),
                contours: Vec::new(),
            };
            raw_glyphs.vary_simple(gid, &mut empty)?;
            empty
        }
        RawGlyph::Simple(simple) => {
            let mut simple = simple.clone();
            raw_glyphs.vary_simple(gid, &mut simple)?;
            simple
        }
        RawGlyph::Composite {
            bounds,
            slice_start,
            slice_end,
        } => {
            let slice = glyf.get(*slice_start..*slice_end).ok_or_else(|| {
                font_error("TTF_GLYF_OUT_OF_BOUNDS", "composite glyph slice invalid")
            })?;
            let deltas = raw_glyphs.component_deltas(gid, slice)?;
            visiting.push(gid);
            let comp_res = resolve_composite_glyph(
                *bounds, slice, &deltas, glyf, raw_glyphs, cache, visiting, depth, limits,
            );
            visiting.pop();
            comp_res?
        }
    };

    cache.insert(gid, glyph.clone());
    Ok(glyph)
}

#[allow(clippy::too_many_arguments)]
fn resolve_composite_glyph<S: RawGlyphSource + ?Sized>(
    bounds: GlyphBounds,
    comp_slice: &[u8],
    deltas: &[(f32, f32)],
    glyf: &[u8],
    raw_glyphs: &S,
    cache: &mut HashMap<u16, ParsedGlyph>,
    visiting: &mut Vec<u16>,
    depth: usize,
    limits: &ResourceLimits,
) -> Result<ParsedGlyph, LumenError> {
    const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
    const ARGS_ARE_XY_VALUES: u16 = 0x0002;
    const WE_HAVE_A_SCALE: u16 = 0x0008;
    const MORE_COMPONENTS: u16 = 0x0020;
    const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
    const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
    const WE_HAVE_INSTRUCTIONS: u16 = 0x0100;
    const SCALED_COMPONENT_OFFSET: u16 = 0x0800;
    const UNSCALED_COMPONENT_OFFSET: u16 = 0x1000;

    let next_depth = depth + 1;
    check_limit(
        LimitKind::CompositeGlyphDepth,
        next_depth,
        limits.max_composite_glyph_depth,
    )
    .map_err(font_limit_error)?;

    let mut r = Reader::new(comp_slice);
    let mut contours = Vec::new();
    let mut total_points = 0usize;
    let mut component_index = 0usize;

    let last_flags = loop {
        let flags = r.read_u16()?;
        let component_gid = r.read_u16()?;
        if (component_gid as usize) >= raw_glyphs.count() {
            return Err(font_error(
                "TTF_INVALID_COMPONENT_GLYPH",
                format!("composite references invalid glyph id {component_gid}"),
            ));
        }

        let (arg1, arg2) = if (flags & ARG_1_AND_2_ARE_WORDS) != 0 {
            if (flags & ARGS_ARE_XY_VALUES) != 0 {
                (r.read_i16()? as i32, r.read_i16()? as i32)
            } else {
                (r.read_u16()? as i32, r.read_u16()? as i32)
            }
        } else if (flags & ARGS_ARE_XY_VALUES) != 0 {
            (r.read_i8()? as i32, r.read_i8()? as i32)
        } else {
            (r.read_u8()? as i32, r.read_u8()? as i32)
        };

        // TrueType 2x2 matrix: [a b; c d] applied to row vector [x y]:
        // x' = a * x + c * y + dx
        // y' = b * x + d * y + dy
        let (a, b, c, d) = if (flags & WE_HAVE_A_SCALE) != 0 {
            let s = f2dot14_to_f32(r.read_i16()?);
            (s, 0.0, 0.0, s)
        } else if (flags & WE_HAVE_AN_X_AND_Y_SCALE) != 0 {
            let xscale = f2dot14_to_f32(r.read_i16()?);
            let yscale = f2dot14_to_f32(r.read_i16()?);
            (xscale, 0.0, 0.0, yscale)
        } else if (flags & WE_HAVE_A_TWO_BY_TWO) != 0 {
            let xscale = f2dot14_to_f32(r.read_i16()?);
            let scale01 = f2dot14_to_f32(r.read_i16()?);
            let scale10 = f2dot14_to_f32(r.read_i16()?);
            let yscale = f2dot14_to_f32(r.read_i16()?);
            (xscale, scale01, scale10, yscale)
        } else {
            (1.0, 0.0, 0.0, 1.0)
        };

        let component = resolve_glyph(
            component_gid,
            glyf,
            raw_glyphs,
            cache,
            visiting,
            next_depth,
            limits,
        )?;

        let delta = deltas.get(component_index).copied().unwrap_or_default();
        component_index += 1;
        let (dx, dy) = if (flags & ARGS_ARE_XY_VALUES) != 0 {
            let raw_dx = arg1 as f32 + delta.0;
            let raw_dy = arg2 as f32 + delta.1;
            if (flags & SCALED_COMPONENT_OFFSET) != 0 && (flags & UNSCALED_COMPONENT_OFFSET) == 0 {
                (a * raw_dx + c * raw_dy, b * raw_dx + d * raw_dy)
            } else {
                (raw_dx, raw_dy)
            }
        } else {
            let parent_pt = find_nth_point(&contours, arg1 as usize);
            let comp_pt = find_nth_point(&component.contours, arg2 as usize);
            match (parent_pt, comp_pt) {
                (Some(pp), Some(cp)) => {
                    let tx = a * cp.x + c * cp.y;
                    let ty = b * cp.x + d * cp.y;
                    (pp.x - tx, pp.y - ty)
                }
                _ => (0.0, 0.0),
            }
        };

        for src_contour in component.contours {
            check_limit(
                LimitKind::GlyphContours,
                contours.len() + 1,
                limits.max_glyph_contours,
            )
            .map_err(font_limit_error)?;

            total_points = total_points.saturating_add(src_contour.points.len());
            check_limit(
                LimitKind::GlyphPoints,
                total_points,
                limits.max_glyph_points,
            )
            .map_err(font_limit_error)?;

            let transformed_pts = src_contour
                .points
                .into_iter()
                .map(|pt| OutlinePoint {
                    x: a * pt.x + c * pt.y + dx,
                    y: b * pt.x + d * pt.y + dy,
                    on_curve: pt.on_curve,
                })
                .collect();
            contours.push(Contour {
                points: transformed_pts,
            });
        }

        if (flags & MORE_COMPONENTS) == 0 {
            break flags;
        }
    };

    if (last_flags & WE_HAVE_INSTRUCTIONS) != 0 {
        let instr_len = r.read_u16()? as usize;
        r.skip(instr_len)?;
    }

    Ok(ParsedGlyph { bounds, contours })
}

fn find_nth_point(contours: &[Contour], mut index: usize) -> Option<OutlinePoint> {
    for contour in contours {
        if index < contour.points.len() {
            return contour.points.get(index).copied();
        }
        index -= contour.points.len();
    }
    None
}

fn f2dot14_to_f32(raw: i16) -> f32 {
    (raw as f32) / 16384.0
}
