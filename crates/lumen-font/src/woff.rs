//! WOFF 1.0 and WOFF 2.0 web font containers, unpacked into a plain sfnt (TrueType/OpenType)
//! byte stream that `ttf::parse_ttf` then parses as usual.
//!
//! * WOFF 1.0 (W3C Recommendation): each table is stored raw or Zlib-compressed.
//! * WOFF 2.0 (W3C Recommendation): all tables share one Brotli stream; `glyf`/`loca` and
//!   optionally `hmtx` are stored in transformed form and are reconstructed here.
//!
//! Every size is bounded by `ResourceLimits::max_font_bytes`, every read is checked, and a
//! malformed container fails with a `WOFF_*`/`WOFF2_*` error instead of panicking.

use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::ttf::font_error;

const WOFF_SIGNATURE: u32 = 0x774F_4646; // 'wOFF'
const WOFF2_SIGNATURE: u32 = 0x774F_4632; // 'wOF2'
const COLLECTION_FLAVOR: u32 = 0x7474_6366; // 'ttcf'

type WoffResult<T> = Result<T, LumenError>;

/// The container a font byte stream uses, judged by its signature.
pub(crate) fn is_woff(bytes: &[u8]) -> bool {
    matches!(
        bytes
            .get(..4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        Some(WOFF_SIGNATURE | WOFF2_SIGNATURE)
    )
}

/// Unpacks a WOFF or WOFF2 font into an sfnt byte stream.
pub(crate) fn to_sfnt(bytes: &[u8], limits: &ResourceLimits) -> WoffResult<Vec<u8>> {
    let mut r = Cursor::new(bytes, "WOFF_INVALID");
    match r.u32()? {
        WOFF_SIGNATURE => woff1_to_sfnt(bytes, limits),
        WOFF2_SIGNATURE => woff2_to_sfnt(bytes, limits),
        _ => Err(font_error("WOFF_INVALID", "not a WOFF or WOFF2 font")),
    }
}

/// A bounds-checked big-endian reader over one byte range.
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
    code: &'static str,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8], code: &'static str) -> Self {
        Self { data, pos: 0, code }
    }

    fn bytes(&mut self, len: usize) -> WoffResult<&'a [u8]> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&end| end <= self.data.len());
        let Some(end) = end else {
            return Err(font_error(self.code, "font data is truncated"));
        };
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> WoffResult<u8> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> WoffResult<u16> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn i16(&mut self) -> WoffResult<i16> {
        Ok(self.u16()? as i16)
    }

    fn u32(&mut self) -> WoffResult<u32> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// WOFF2 `UIntBase128`: 1–5 bytes, 7 bits each, no leading zero byte, fits in 32 bits.
    fn base128(&mut self) -> WoffResult<u32> {
        let mut value: u32 = 0;
        for i in 0..5 {
            let byte = self.u8()?;
            if i == 0 && byte == 0x80 {
                return Err(font_error(self.code, "UIntBase128 has a leading zero"));
            }
            if value & 0xFE00_0000 != 0 {
                return Err(font_error(self.code, "UIntBase128 overflows 32 bits"));
            }
            value = (value << 7) | u32::from(byte & 0x7F);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(font_error(self.code, "UIntBase128 is longer than 5 bytes"))
    }

    /// WOFF2 `255UInt16`.
    fn u255(&mut self) -> WoffResult<u16> {
        Ok(match self.u8()? {
            253 => self.u16()?,
            254 => u16::from(self.u8()?) + 506,
            255 => u16::from(self.u8()?) + 253,
            code => u16::from(code),
        })
    }
}

/// One table of the sfnt being assembled.
struct SfntTable {
    tag: [u8; 4],
    data: Vec<u8>,
}

/// Lays out `tables` as an sfnt with the given flavor (table checksums are computed; the
/// `head` checksum adjustment is left as stored, which no consumer in Lumen relies on).
fn build_sfnt(
    flavor: u32,
    mut tables: Vec<SfntTable>,
    limits: &ResourceLimits,
) -> WoffResult<Vec<u8>> {
    tables.sort_by_key(|table| table.tag);
    if tables.windows(2).any(|pair| pair[0].tag == pair[1].tag) {
        return Err(font_error(
            "WOFF_INVALID",
            "font has two tables with the same tag",
        ));
    }
    let count = tables.len();
    let num_tables =
        u16::try_from(count).map_err(|_| font_error("WOFF_INVALID", "font has too many tables"))?;
    let header_len = 12 + 16 * count;
    let total = tables
        .iter()
        .fold(header_len, |acc, table| acc + ((table.data.len() + 3) & !3));
    if total > limits.max_font_bytes {
        return Err(font_error(
            "WOFF_TOO_LARGE",
            format!(
                "unpacked font of {total} bytes exceeds the limit of {} bytes",
                limits.max_font_bytes
            ),
        ));
    }
    let mut entry_selector = 0u16;
    while (2usize << entry_selector) <= count {
        entry_selector += 1;
    }
    let search_range = (1u16 << entry_selector) * 16;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&(num_tables * 16 - search_range).to_be_bytes());
    let mut offset = header_len;
    for table in &tables {
        out.extend_from_slice(&table.tag);
        out.extend_from_slice(&table_checksum(&table.data).to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(table.data.len() as u32).to_be_bytes());
        offset += (table.data.len() + 3) & !3;
    }
    for table in &tables {
        out.extend_from_slice(&table.data);
        out.resize((out.len() + 3) & !3, 0);
    }
    Ok(out)
}

fn table_checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

// ---------------------------------------------------------------------------------------------
// WOFF 1.0
// ---------------------------------------------------------------------------------------------

fn woff1_to_sfnt(bytes: &[u8], limits: &ResourceLimits) -> WoffResult<Vec<u8>> {
    let mut r = Cursor::new(bytes, "WOFF_INVALID");
    r.u32()?; // signature
    let flavor = r.u32()?;
    if flavor == COLLECTION_FLAVOR {
        return Err(font_error(
            "WOFF_INVALID",
            "WOFF font collections are not supported",
        ));
    }
    let _length = r.u32()?;
    let num_tables = usize::from(r.u16()?);
    r.u16()?; // reserved
    let total_sfnt_size = r.u32()? as usize;
    if total_sfnt_size > limits.max_font_bytes {
        return Err(font_error(
            "WOFF_TOO_LARGE",
            format!(
                "unpacked font of {total_sfnt_size} bytes exceeds the limit of {} bytes",
                limits.max_font_bytes
            ),
        ));
    }
    r.bytes(24)?; // versions, metadata and private block locations
    let mut tables = Vec::with_capacity(num_tables);
    let mut unpacked = 0usize;
    for _ in 0..num_tables {
        let tag: [u8; 4] = r.bytes(4)?.try_into().unwrap_or([0; 4]);
        let offset = r.u32()? as usize;
        let comp_length = r.u32()? as usize;
        let orig_length = r.u32()? as usize;
        r.u32()?; // original checksum
        unpacked = unpacked.saturating_add(orig_length);
        if unpacked > limits.max_font_bytes {
            return Err(font_error(
                "WOFF_TOO_LARGE",
                "WOFF tables exceed the font size limit",
            ));
        }
        let stored = offset
            .checked_add(comp_length)
            .and_then(|end| bytes.get(offset..end))
            .ok_or_else(|| font_error("WOFF_INVALID", "WOFF table lies outside the file"))?;
        let data = match comp_length.cmp(&orig_length) {
            std::cmp::Ordering::Equal => stored.to_vec(),
            std::cmp::Ordering::Less => {
                let data = lumen_compress::deflate::decompress_zlib(stored, orig_length).map_err(
                    |err| font_error("WOFF_INVALID", format!("WOFF table: {}", err.message)),
                )?;
                if data.len() != orig_length {
                    return Err(font_error(
                        "WOFF_INVALID",
                        "WOFF table has the wrong length",
                    ));
                }
                data
            }
            std::cmp::Ordering::Greater => {
                return Err(font_error(
                    "WOFF_INVALID",
                    "WOFF table is stored larger than its original",
                ))
            }
        };
        tables.push(SfntTable { tag, data });
    }
    build_sfnt(flavor, tables, limits)
}

// ---------------------------------------------------------------------------------------------
// WOFF 2.0
// ---------------------------------------------------------------------------------------------

const KNOWN_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm",
    b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
    b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC",
    b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty",
    b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
    b"Gloc", b"Feat", b"Sill",
];

struct Woff2Entry {
    tag: [u8; 4],
    transformed: bool,
    orig_length: usize,
    /// Bytes this table occupies in the decompressed stream.
    stream_length: usize,
}

fn woff2_to_sfnt(bytes: &[u8], limits: &ResourceLimits) -> WoffResult<Vec<u8>> {
    const CODE: &str = "WOFF2_INVALID";
    let mut r = Cursor::new(bytes, CODE);
    r.u32()?; // signature
    let flavor = r.u32()?;
    if flavor == COLLECTION_FLAVOR {
        return Err(font_error(CODE, "WOFF2 font collections are not supported"));
    }
    let _length = r.u32()?;
    let num_tables = usize::from(r.u16()?);
    r.u16()?; // reserved
    let total_sfnt_size = r.u32()? as usize;
    let total_compressed = r.u32()? as usize;
    r.bytes(24)?; // versions, metadata and private block locations
    if num_tables == 0 {
        return Err(font_error(CODE, "WOFF2 font has no tables"));
    }

    let mut entries = Vec::with_capacity(num_tables);
    let mut stream_total = 0usize;
    for _ in 0..num_tables {
        let flags = r.u8()?;
        let tag = match flags & 0x3F {
            63 => r.bytes(4)?.try_into().unwrap_or([0; 4]),
            index => *KNOWN_TAGS[usize::from(index)],
        };
        let version = flags >> 6;
        let orig_length = r.base128()? as usize;
        let transformed = if &tag == b"glyf" || &tag == b"loca" {
            version == 0
        } else {
            version != 0
        };
        if transformed && &tag != b"glyf" && &tag != b"loca" && &tag != b"hmtx" {
            return Err(font_error(
                CODE,
                format!(
                    "unknown transform of table '{}'",
                    String::from_utf8_lossy(&tag)
                ),
            ));
        }
        let stream_length = if transformed {
            r.base128()? as usize
        } else {
            orig_length
        };
        if &tag == b"loca" && transformed && stream_length != 0 {
            return Err(font_error(CODE, "transformed 'loca' table must be empty"));
        }
        stream_total = stream_total.saturating_add(stream_length);
        entries.push(Woff2Entry {
            tag,
            transformed,
            orig_length,
            stream_length,
        });
    }
    let budget = limits.max_font_bytes;
    if total_sfnt_size > budget || stream_total > budget {
        return Err(font_error(
            "WOFF_TOO_LARGE",
            format!("unpacked WOFF2 font exceeds the limit of {budget} bytes"),
        ));
    }

    let compressed = r.bytes(total_compressed)?;
    let stream = lumen_compress::brotli::decompress(compressed, stream_total)
        .map_err(|err| font_error(CODE, format!("WOFF2 Brotli stream: {}", err.message)))?;
    if stream.len() != stream_total {
        return Err(font_error(CODE, "WOFF2 table data has the wrong length"));
    }

    let mut raw: Vec<(&Woff2Entry, &[u8])> = Vec::with_capacity(entries.len());
    let mut offset = 0;
    for entry in &entries {
        raw.push((entry, &stream[offset..offset + entry.stream_length]));
        offset += entry.stream_length;
    }
    let find = |tag: &[u8; 4]| raw.iter().find(|(entry, _)| &entry.tag == tag).copied();

    let mut tables = Vec::with_capacity(entries.len());
    let mut glyph_x_mins: Option<Vec<i16>> = None;
    let mut upgraded_to_long_loca = false;
    if let Some((glyf_entry, glyf_data)) = find(b"glyf") {
        let Some((loca_entry, _)) = find(b"loca") else {
            return Err(font_error(CODE, "'glyf' table without 'loca'"));
        };
        if glyf_entry.transformed != loca_entry.transformed {
            return Err(font_error(
                CODE,
                "'glyf' and 'loca' must both be transformed or not",
            ));
        }
        if glyf_entry.transformed {
            let rebuilt = reconstruct_glyf(glyf_data, budget)?;
            if !rebuilt.upgraded_to_long_loca && rebuilt.loca.len() != loca_entry.orig_length {
                return Err(font_error(
                    CODE,
                    "reconstructed 'loca' has the wrong length",
                ));
            }
            upgraded_to_long_loca = rebuilt.upgraded_to_long_loca;
            glyph_x_mins = Some(rebuilt.x_mins);
            tables.push(SfntTable {
                tag: *b"glyf",
                data: rebuilt.glyf,
            });
            tables.push(SfntTable {
                tag: *b"loca",
                data: rebuilt.loca,
            });
        }
    }
    for (entry, data) in &raw {
        if entry.transformed && (&entry.tag == b"glyf" || &entry.tag == b"loca") {
            continue;
        }
        let mut data = if entry.transformed {
            // Only 'hmtx' remains.
            let Some(x_mins) = &glyph_x_mins else {
                return Err(font_error(
                    CODE,
                    "transformed 'hmtx' needs a transformed 'glyf'",
                ));
            };
            let hhea = find(b"hhea").map(|(_, data)| data);
            let num_h_metrics = hhea
                .and_then(|data| data.get(34..36))
                .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                .ok_or_else(|| font_error(CODE, "transformed 'hmtx' needs 'hhea'"))?;
            reconstruct_hmtx(data, num_h_metrics, x_mins)?
        } else {
            data.to_vec()
        };
        if upgraded_to_long_loca && &entry.tag == b"head" && data.len() >= 52 {
            // Reconstructed `glyf` exceeded the 16-bit short `loca` range, so `loca` was
            // emitted as 32-bit offsets; update `head.indexToLocFormat` (offset 50) to 1.
            data[50..52].copy_from_slice(&1i16.to_be_bytes());
        }
        tables.push(SfntTable {
            tag: entry.tag,
            data,
        });
    }
    build_sfnt(flavor, tables, limits)
}

struct RebuiltGlyf {
    glyf: Vec<u8>,
    loca: Vec<u8>,
    x_mins: Vec<i16>,
    upgraded_to_long_loca: bool,
}

/// Rebuilds `glyf` and `loca` from the WOFF2 transformed `glyf` table (section 5.1).
fn reconstruct_glyf(data: &[u8], budget: usize) -> WoffResult<RebuiltGlyf> {
    const CODE: &str = "WOFF2_INVALID_GLYF";
    let mut header = Cursor::new(data, CODE);
    header.u16()?; // reserved
    let option_flags = header.u16()?;
    let num_glyphs = usize::from(header.u16()?);
    let index_format = header.u16()?;
    let mut sizes = [0usize; 7];
    for size in &mut sizes {
        *size = header.u32()? as usize;
    }
    let mut streams: Vec<Cursor<'_>> = Vec::with_capacity(7);
    for size in sizes {
        streams.push(Cursor::new(header.bytes(size)?, CODE));
    }
    let overlap_bitmap = if option_flags & 1 != 0 {
        Some(header.bytes(num_glyphs.div_ceil(8))?)
    } else {
        None
    };
    let mut streams = streams.into_iter();
    let (
        Some(mut n_contours),
        Some(mut n_points),
        Some(mut flags),
        Some(mut glyphs),
        Some(mut composites),
        Some(bbox_stream),
        Some(mut instructions),
    ) = (
        streams.next(),
        streams.next(),
        streams.next(),
        streams.next(),
        streams.next(),
        streams.next(),
        streams.next(),
    )
    else {
        return Err(font_error(CODE, "missing glyph streams"));
    };
    let mut bbox = bbox_stream;
    let bbox_bitmap = bbox.bytes(4 * num_glyphs.div_ceil(32))?;

    let mut glyf = Vec::new();
    let mut offsets = Vec::with_capacity(num_glyphs + 1);
    let mut x_mins = Vec::with_capacity(num_glyphs);
    let mut points: Vec<(i32, i32, bool)> = Vec::new();
    for glyph in 0..num_glyphs {
        offsets.push(glyf.len());
        let has_bbox = bbox_bitmap[glyph >> 3] & (0x80 >> (glyph & 7)) != 0;
        let contours = n_contours.i16()?;
        if contours == 0 {
            if has_bbox {
                return Err(font_error(CODE, "empty glyph with a bounding box"));
            }
            x_mins.push(0);
            continue;
        }
        if contours < 0 {
            if contours != -1 {
                return Err(font_error(CODE, "invalid contour count"));
            }
            if !has_bbox {
                return Err(font_error(CODE, "composite glyph without a bounding box"));
            }
            let rect = bbox.bytes(8)?;
            let start = composites.pos;
            let mut have_instructions = false;
            loop {
                let flag = composites.u16()?;
                composites.u16()?; // glyph index
                let mut skip = if flag & 0x0001 != 0 { 4 } else { 2 };
                if flag & 0x0008 != 0 {
                    skip += 2;
                } else if flag & 0x0040 != 0 {
                    skip += 4;
                } else if flag & 0x0080 != 0 {
                    skip += 8;
                }
                composites.bytes(skip)?;
                have_instructions |= flag & 0x0100 != 0;
                if flag & 0x0020 == 0 {
                    break;
                }
            }
            let component_data = &composites.data[start..composites.pos];
            glyf.extend_from_slice(&(-1i16).to_be_bytes());
            glyf.extend_from_slice(rect);
            glyf.extend_from_slice(component_data);
            if have_instructions {
                let len = glyphs.u255()?;
                glyf.extend_from_slice(&len.to_be_bytes());
                glyf.extend_from_slice(instructions.bytes(usize::from(len))?);
            }
            x_mins.push(i16::from_be_bytes([rect[0], rect[1]]));
        } else {
            let contours = contours as usize;
            let mut end_points = Vec::with_capacity(contours);
            let mut total = 0usize;
            for _ in 0..contours {
                total += usize::from(n_points.u255()?);
                if total > 0xFFFF {
                    return Err(font_error(CODE, "glyph has too many points"));
                }
                end_points.push(total.wrapping_sub(1) as u16);
            }
            if total == 0 {
                return Err(font_error(CODE, "glyph contour without points"));
            }
            let point_flags = flags.bytes(total)?;
            points.clear();
            let (mut x, mut y) = (0i32, 0i32);
            for &flag in point_flags {
                let (dx, dy) = decode_triplet(flag, &mut glyphs)?;
                x += dx;
                y += dy;
                points.push((x, y, flag & 0x80 == 0));
            }
            let instruction_len = glyphs.u255()?;
            let instruction_bytes = instructions.bytes(usize::from(instruction_len))?;
            let (x_min, y_min, x_max, y_max) = if has_bbox {
                let mut rect = Cursor::new(bbox.bytes(8)?, CODE);
                (rect.i16()?, rect.i16()?, rect.i16()?, rect.i16()?)
            } else {
                let clamp = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                let xs = points.iter().map(|p| p.0);
                let ys = points.iter().map(|p| p.1);
                (
                    clamp(xs.clone().min().unwrap_or(0)),
                    clamp(ys.clone().min().unwrap_or(0)),
                    clamp(xs.max().unwrap_or(0)),
                    clamp(ys.max().unwrap_or(0)),
                )
            };
            x_mins.push(x_min);
            glyf.extend_from_slice(&(contours as i16).to_be_bytes());
            for value in [x_min, y_min, x_max, y_max] {
                glyf.extend_from_slice(&value.to_be_bytes());
            }
            for end in &end_points {
                glyf.extend_from_slice(&end.to_be_bytes());
            }
            glyf.extend_from_slice(&instruction_len.to_be_bytes());
            glyf.extend_from_slice(instruction_bytes);
            let overlap =
                overlap_bitmap.is_some_and(|bits| bits[glyph >> 3] & (0x80 >> (glyph & 7)) != 0);
            encode_simple_points(&points, overlap, &mut glyf);
        }
        // Short `loca` only requires 2-byte alignment (offsets are stored divided by 2);
        // long `loca` uses 4-byte alignment.
        let align_mask = if index_format == 0 { 1 } else { 3 };
        glyf.resize((glyf.len() + align_mask) & !align_mask, 0);
        if glyf.len() > budget {
            return Err(font_error(
                "WOFF_TOO_LARGE",
                "reconstructed 'glyf' exceeds the font size limit",
            ));
        }
    }
    offsets.push(glyf.len());

    // Re-encoding simple glyphs without repeat-flag compression can push a borderline
    // `glyf` past 131,070 bytes (u16::MAX * 2). Upgrade to 32-bit long `loca` instead of
    // rejecting a valid font; the caller updates `head.indexToLocFormat` to 1.
    let use_long_loca = index_format != 0 || glyf.len() > usize::from(u16::MAX) * 2;
    let upgraded_to_long_loca = index_format == 0 && use_long_loca;
    let mut loca = Vec::with_capacity(offsets.len() * if use_long_loca { 4 } else { 2 });
    for offset in offsets {
        if !use_long_loca {
            let half = u16::try_from(offset / 2)
                .map_err(|_| font_error(CODE, "'glyf' too large for a short 'loca'"))?;
            loca.extend_from_slice(&half.to_be_bytes());
        } else {
            let off32 = u32::try_from(offset)
                .map_err(|_| font_error(CODE, "'glyf' too large for a long 'loca'"))?;
            loca.extend_from_slice(&off32.to_be_bytes());
        }
    }
    Ok(RebuiltGlyf {
        glyf,
        loca,
        x_mins,
        upgraded_to_long_loca,
    })
}

/// Decodes one WOFF2 point triplet (section 5.2); returns the (dx, dy) delta.
fn decode_triplet(flag: u8, glyphs: &mut Cursor<'_>) -> WoffResult<(i32, i32)> {
    let flag = i32::from(flag & 0x7F);
    let with_sign = |flag: i32, base: i32| if flag & 1 != 0 { base } else { -base };
    let byte = |glyphs: &mut Cursor<'_>| glyphs.u8().map(i32::from);
    Ok(if flag < 10 {
        (0, with_sign(flag, ((flag & 14) << 7) + byte(glyphs)?))
    } else if flag < 20 {
        (
            with_sign(flag, (((flag - 10) & 14) << 7) + byte(glyphs)?),
            0,
        )
    } else if flag < 84 {
        let b0 = flag - 20;
        let b1 = byte(glyphs)?;
        (
            with_sign(flag, 1 + (b0 & 0x30) + (b1 >> 4)),
            with_sign(flag >> 1, 1 + ((b0 & 0x0C) << 2) + (b1 & 0x0F)),
        )
    } else if flag < 120 {
        let b0 = flag - 84;
        let (b1, b2) = (byte(glyphs)?, byte(glyphs)?);
        (
            with_sign(flag, 1 + ((b0 / 12) << 8) + b1),
            with_sign(flag >> 1, 1 + (((b0 % 12) >> 2) << 8) + b2),
        )
    } else if flag < 124 {
        let (b1, b2, b3) = (byte(glyphs)?, byte(glyphs)?, byte(glyphs)?);
        (
            with_sign(flag, (b1 << 4) + (b2 >> 4)),
            with_sign(flag >> 1, ((b2 & 0x0F) << 8) + b3),
        )
    } else {
        let (b1, b2, b3, b4) = (byte(glyphs)?, byte(glyphs)?, byte(glyphs)?, byte(glyphs)?);
        (
            with_sign(flag, (b1 << 8) + b2),
            with_sign(flag >> 1, (b3 << 8) + b4),
        )
    })
}

/// Writes TrueType simple-glyph flags and coordinates for absolute `points`.
fn encode_simple_points(points: &[(i32, i32, bool)], overlap: bool, out: &mut Vec<u8>) {
    const ON_CURVE: u8 = 0x01;
    const X_SHORT: u8 = 0x02;
    const Y_SHORT: u8 = 0x04;
    const X_SAME_OR_POSITIVE: u8 = 0x10;
    const Y_SAME_OR_POSITIVE: u8 = 0x20;
    const OVERLAP_SIMPLE: u8 = 0x40;
    let mut flags = Vec::with_capacity(points.len());
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    let (mut last_x, mut last_y) = (0i32, 0i32);
    for (index, &(x, y, on_curve)) in points.iter().enumerate() {
        let mut flag = if on_curve { ON_CURVE } else { 0 };
        if index == 0 && overlap {
            flag |= OVERLAP_SIMPLE;
        }
        for (delta, short, same, bytes) in [
            (x - last_x, X_SHORT, X_SAME_OR_POSITIVE, &mut xs),
            (y - last_y, Y_SHORT, Y_SAME_OR_POSITIVE, &mut ys),
        ] {
            if delta == 0 {
                flag |= same;
            } else if delta.abs() < 256 {
                flag |= short;
                if delta > 0 {
                    flag |= same;
                }
                bytes.push(delta.unsigned_abs() as u8);
            } else {
                bytes.extend_from_slice(&(delta as i16).to_be_bytes());
            }
        }
        flags.push(flag);
        last_x = x;
        last_y = y;
    }
    out.extend_from_slice(&flags);
    out.extend_from_slice(&xs);
    out.extend_from_slice(&ys);
}

/// Rebuilds `hmtx` from its WOFF2 transformed form (section 5.4).
fn reconstruct_hmtx(data: &[u8], num_h_metrics: usize, x_mins: &[i16]) -> WoffResult<Vec<u8>> {
    const CODE: &str = "WOFF2_INVALID_HMTX";
    let num_glyphs = x_mins.len();
    if num_h_metrics == 0 || num_h_metrics > num_glyphs {
        return Err(font_error(CODE, "invalid numberOfHMetrics"));
    }
    let mut r = Cursor::new(data, CODE);
    let flags = r.u8()?;
    if flags & 0x03 == 0 || flags & 0xFC != 0 {
        return Err(font_error(CODE, "invalid 'hmtx' transform flags"));
    }
    let advances = (0..num_h_metrics)
        .map(|_| r.u16())
        .collect::<WoffResult<Vec<_>>>()?;
    let mut lsbs = Vec::with_capacity(num_glyphs);
    for (glyph, &x_min) in x_mins.iter().enumerate() {
        let omitted = if glyph < num_h_metrics {
            flags & 1 != 0
        } else {
            flags & 2 != 0
        };
        lsbs.push(if omitted { x_min } else { r.i16()? });
    }
    let mut out = Vec::with_capacity(num_h_metrics * 4 + (num_glyphs - num_h_metrics) * 2);
    for (glyph, lsb) in lsbs.iter().enumerate() {
        if glyph < num_h_metrics {
            out.extend_from_slice(&advances[glyph].to_be_bytes());
        }
        out.extend_from_slice(&lsb.to_be_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
