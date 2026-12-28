#![forbid(unsafe_code)]

//! Safe pure-Rust PNG decoder (color types `0, 2, 3, 4, 6`, 8-bit depth, filters `0..=4`,
//! `PLTE`, `tRNS`, CRC-32 IEEE 802.3) and test encoders for fixed and dynamic Huffman DEFLATE.

use std::borrow::Cow;

use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::{
    image_error, limit_to_image_error, DecodeMemory, DecodedImage, ImageFormat, PNG_SIGNATURE,
};
use lumen_compress::deflate::{
    compress_zlib_dynamic_huffman, compress_zlib_fixed_huffman, decompress_zlib_sized,
};

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0usize;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            if (c & 1) != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

#[derive(Debug, Clone, Copy)]
struct Ihdr {
    width: u32,
    height: u32,
    color_type: u8,
    bit_depth: u8,
    interlaced: bool,
    expected_raw_len: usize,
    rgba_byte_len: usize,
}

impl Ihdr {
    fn channels(&self) -> usize {
        match self.color_type {
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 1,
        }
    }

    fn bits_per_pixel(&self) -> usize {
        self.channels() * usize::from(self.bit_depth)
    }

    /// Bytes per complete pixel for the filters (at least 1).
    fn filter_bpp(&self) -> usize {
        self.bits_per_pixel().div_ceil(8)
    }

    fn row_bytes(&self, width: usize) -> Option<usize> {
        width
            .checked_mul(self.bits_per_pixel())
            .map(|bits| bits.div_ceil(8))
    }
}

/// Adam7 passes: (x0, y0, dx, dy).
const ADAM7: [(usize, usize, usize, usize); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

fn pass_size(size: usize, start: usize, step: usize) -> usize {
    if size > start {
        (size - start).div_ceil(step)
    } else {
        0
    }
}

#[derive(Debug, Clone, Copy)]
enum TrnsData {
    Gray(u16),
    Rgb(u16, u16, u16),
}

/// Decodes a PNG byte stream into top-down RGBA8 pixels while enforcing `limits`.
pub(crate) fn decode_png(
    bytes: &[u8],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
) -> Result<DecodedImage, LumenError> {
    if !bytes.starts_with(&PNG_SIGNATURE) {
        return Err(image_error("PNG_BAD_SIGNATURE", "invalid PNG signature"));
    }

    let mut pos = PNG_SIGNATURE.len();
    let mut ihdr: Option<Ihdr> = None;
    let mut palette: Option<Vec<[u8; 4]>> = None;
    let mut trns_data: Option<TrnsData> = None;
    let mut seen_trns = false;
    let mut first_idat: Option<&[u8]> = None;
    let mut idat_owned: Option<Vec<u8>> = None;
    let mut prev_was_idat = false;
    let mut seen_idat = false;
    let mut seen_iend = false;

    while pos < bytes.len() {
        let Some(header_end) = pos.checked_add(8) else {
            return Err(image_error("PNG_TRUNCATED", "PNG chunk offset overflow"));
        };
        let Some(header) = bytes.get(pos..header_end) else {
            return Err(image_error("PNG_TRUNCATED", "truncated PNG chunk header"));
        };
        let chunk_len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let chunk_type = [header[4], header[5], header[6], header[7]];

        let Some(data_end) = header_end.checked_add(chunk_len) else {
            return Err(image_error("PNG_TRUNCATED", "PNG chunk length overflow"));
        };
        let Some(crc_end) = data_end.checked_add(4) else {
            return Err(image_error(
                "PNG_TRUNCATED",
                "PNG chunk CRC offset overflow",
            ));
        };
        if crc_end > bytes.len() {
            return Err(image_error("PNG_TRUNCATED", "truncated PNG chunk payload"));
        }

        let data = &bytes[header_end..data_end];
        let crc_slice = &bytes[data_end..crc_end];
        let expected_crc =
            u32::from_be_bytes([crc_slice[0], crc_slice[1], crc_slice[2], crc_slice[3]]);
        let actual_crc = crc32_chunk(&chunk_type, data);
        if actual_crc != expected_crc {
            return Err(image_error(
                "PNG_BAD_CRC",
                format!(
                    "CRC mismatch in PNG chunk {:?}: expected 0x{expected_crc:08x}, got 0x{actual_crc:08x}",
                    String::from_utf8_lossy(&chunk_type)
                ),
            ));
        }
        pos = crc_end;

        let Some(info) = ihdr else {
            if chunk_type != *b"IHDR" || data.len() != 13 {
                return Err(image_error(
                    "PNG_INVALID_IHDR",
                    "PNG stream must begin with a 13-byte IHDR chunk",
                ));
            }
            let info = parse_ihdr(data, limits)?;
            // The scanlines, with the joined chunks while they are unpacked and the pixels
            // after that.
            memory.reserve(
                info.expected_raw_len
                    .saturating_add(info.rgba_byte_len.max(bytes.len())),
            );
            ihdr = Some(info);
            continue;
        };

        match &chunk_type {
            b"IHDR" => {
                return Err(image_error("PNG_INVALID_IHDR", "duplicate IHDR chunk"));
            }
            b"PLTE" => {
                prev_was_idat = false;
                if seen_idat {
                    return Err(image_error(
                        "PNG_INVALID_PLTE",
                        "PLTE chunk must appear before IDAT",
                    ));
                }
                if palette.is_some() {
                    return Err(image_error("PNG_INVALID_PLTE", "duplicate PLTE chunk"));
                }
                if info.color_type == 0 || info.color_type == 4 {
                    return Err(image_error(
                        "PNG_INVALID_PLTE",
                        "PLTE chunk is forbidden for grayscale PNG color types",
                    ));
                }
                if data.is_empty() || !data.len().is_multiple_of(3) || data.len() > 256 * 3 {
                    return Err(image_error(
                        "PNG_INVALID_PLTE",
                        format!("invalid PLTE chunk length {}", data.len()),
                    ));
                }
                let mut entries = Vec::with_capacity(data.len() / 3);
                for rgb in data.as_chunks::<3>().0 {
                    entries.push([rgb[0], rgb[1], rgb[2], 255]);
                }
                palette = Some(entries);
            }
            b"tRNS" => {
                prev_was_idat = false;
                if seen_idat {
                    return Err(image_error(
                        "PNG_INVALID_TRNS",
                        "tRNS chunk must appear before IDAT",
                    ));
                }
                if seen_trns {
                    return Err(image_error("PNG_INVALID_TRNS", "duplicate tRNS chunk"));
                }
                seen_trns = true;
                match info.color_type {
                    0 => {
                        if data.len() != 2 {
                            return Err(image_error(
                                "PNG_INVALID_TRNS",
                                "grayscale tRNS chunk must be 2 bytes",
                            ));
                        }
                        trns_data = Some(TrnsData::Gray(u16::from_be_bytes([data[0], data[1]])));
                    }
                    2 => {
                        if data.len() != 6 {
                            return Err(image_error(
                                "PNG_INVALID_TRNS",
                                "RGB tRNS chunk must be 6 bytes",
                            ));
                        }
                        trns_data = Some(TrnsData::Rgb(
                            u16::from_be_bytes([data[0], data[1]]),
                            u16::from_be_bytes([data[2], data[3]]),
                            u16::from_be_bytes([data[4], data[5]]),
                        ));
                    }
                    3 => {
                        let Some(entries) = palette.as_mut() else {
                            return Err(image_error(
                                "PNG_INVALID_TRNS",
                                "tRNS chunk must follow PLTE for indexed PNGs",
                            ));
                        };
                        if data.len() > entries.len() {
                            return Err(image_error(
                                "PNG_INVALID_TRNS",
                                "tRNS chunk exceeds PLTE entry count",
                            ));
                        }
                        for (entry, &alpha) in entries.iter_mut().zip(data.iter()) {
                            entry[3] = alpha;
                        }
                    }
                    _ => {
                        return Err(image_error(
                            "PNG_INVALID_TRNS",
                            "tRNS chunk is forbidden for PNG color types with an alpha channel",
                        ));
                    }
                }
            }
            b"IDAT" => {
                if seen_idat && !prev_was_idat {
                    return Err(image_error(
                        "PNG_NON_CONSECUTIVE_IDAT",
                        "PNG IDAT chunks must be consecutive",
                    ));
                }
                seen_idat = true;
                prev_was_idat = true;

                let max_idat = info
                    .expected_raw_len
                    .saturating_mul(2)
                    .saturating_add(65_536);
                if let Some(buf) = idat_owned.as_mut() {
                    if buf.len().saturating_add(data.len()) > max_idat {
                        return Err(image_error(
                            "PNG_IDAT_TOO_LARGE",
                            "PNG IDAT stream exceeds bounded compressed budget",
                        ));
                    }
                    buf.extend_from_slice(data);
                } else if let Some(first) = first_idat {
                    let combined_len = first.len().saturating_add(data.len());
                    if combined_len > max_idat {
                        return Err(image_error(
                            "PNG_IDAT_TOO_LARGE",
                            "PNG IDAT stream exceeds bounded compressed budget",
                        ));
                    }
                    // Room for every chunk that may follow, so that it never grows.
                    let mut buf = Vec::with_capacity(max_idat.min(bytes.len()).max(combined_len));
                    buf.extend_from_slice(first);
                    buf.extend_from_slice(data);
                    idat_owned = Some(buf);
                } else {
                    if data.len() > max_idat {
                        return Err(image_error(
                            "PNG_IDAT_TOO_LARGE",
                            "PNG IDAT chunk exceeds bounded compressed budget",
                        ));
                    }
                    first_idat = Some(data);
                }
            }
            b"IEND" => {
                if !data.is_empty() {
                    return Err(image_error("PNG_CORRUPT_IEND", "IEND chunk must be empty"));
                }
                seen_iend = true;
                break;
            }
            other => {
                prev_was_idat = false;
                if (other[0] & 0x20) == 0 {
                    return Err(image_error(
                        "PNG_UNSUPPORTED_CRITICAL_CHUNK",
                        format!(
                            "unsupported critical PNG chunk {:?}",
                            String::from_utf8_lossy(other)
                        ),
                    ));
                }
            }
        }
    }

    let Some(info) = ihdr else {
        return Err(image_error(
            "PNG_TRUNCATED",
            "PNG stream missing IHDR chunk",
        ));
    };
    if !seen_iend || !seen_idat {
        return Err(image_error(
            "PNG_TRUNCATED",
            "PNG stream missing IDAT or IEND chunk",
        ));
    }
    if info.color_type == 3 && palette.is_none() {
        return Err(image_error(
            "PNG_MISSING_PLTE",
            "indexed-color PNG requires a PLTE chunk",
        ));
    }

    let idat_bytes: Cow<'_, [u8]> = match idat_owned {
        Some(buf) => Cow::Owned(buf),
        None => Cow::Borrowed(first_idat.unwrap_or(&[])),
    };

    let mut raw = decompress_zlib_sized(&idat_bytes, info.expected_raw_len)?;
    drop(idat_bytes);
    if raw.len() != info.expected_raw_len {
        return Err(image_error(
            "PNG_SIZE_MISMATCH",
            format!(
                "decompressed PNG scanline byte size mismatch: expected {}, got {}",
                info.expected_raw_len,
                raw.len()
            ),
        ));
    }

    let rgba_pixels = unfilter_and_expand_rgba(&mut raw, info, palette.as_deref(), trns_data)?;

    Ok(DecodedImage {
        width: info.width,
        height: info.height,
        format: ImageFormat::Png,
        rgba_pixels,
    })
}

fn parse_ihdr(data: &[u8], limits: &ResourceLimits) -> Result<Ihdr, LumenError> {
    let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let bit_depth = data[8];
    let color_type = data[9];
    let compression = data[10];
    let filter_method = data[11];
    let interlace = data[12];

    if compression != 0 || filter_method != 0 || interlace > 1 {
        return Err(image_error(
            "PNG_UNSUPPORTED_FORMAT",
            format!(
                "unsupported PNG IHDR parameters: compression={compression}, filter={filter_method}, interlace={interlace}"
            ),
        ));
    }
    let depth_ok = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(bit_depth, 8 | 16),
        other => {
            return Err(image_error(
                "PNG_UNSUPPORTED_COLOR_TYPE",
                format!("unsupported PNG color type {other}"),
            ));
        }
    };
    if !depth_ok {
        return Err(image_error(
            "PNG_UNSUPPORTED_FORMAT",
            format!("invalid PNG bit depth {bit_depth} for color type {color_type}"),
        ));
    }

    let rgba_byte_len = limits
        .validate_image_dimensions(width, height)
        .map_err(limit_to_image_error)?;

    let mut info = Ihdr {
        width,
        height,
        color_type,
        bit_depth,
        interlaced: interlace == 1,
        expected_raw_len: 0,
        rgba_byte_len,
    };
    let overflow = || image_error("PNG_INVALID_DIMENSIONS", "PNG raw byte size overflow");
    let sub_image_len = |w: usize, h: usize| -> Result<usize, LumenError> {
        if w == 0 || h == 0 {
            return Ok(0);
        }
        info.row_bytes(w)
            .and_then(|row| row.checked_add(1))
            .and_then(|stride| stride.checked_mul(h))
            .ok_or_else(overflow)
    };
    let (w, h) = (width as usize, height as usize);
    info.expected_raw_len = if info.interlaced {
        let mut total = 0usize;
        for (x0, y0, dx, dy) in ADAM7 {
            total = total
                .checked_add(sub_image_len(pass_size(w, x0, dx), pass_size(h, y0, dy))?)
                .ok_or_else(overflow)?;
        }
        total
    } else {
        sub_image_len(w, h)?
    };
    Ok(info)
}

/// Undoes, in place, the scanline filters of the rows of `raw`, each of `row_bytes` bytes after
/// the byte that names its filter.
fn unfilter(raw: &mut [u8], bpp: usize, row_bytes: usize) -> Result<(), LumenError> {
    let stride = row_bytes + 1;
    for y in 0..raw.len() / stride {
        let (done, rest) = raw.split_at_mut(y * stride);
        let prev = (y > 0).then(|| &done[(y - 1) * stride + 1..]);
        let (filter_type, curr) = (rest[0], &mut rest[1..stride]);
        for i in 0..row_bytes {
            let a = if i >= bpp { curr[i - bpp] } else { 0 };
            let b = prev.map_or(0, |row| row[i]);
            let c = match prev {
                Some(row) if i >= bpp => row[i - bpp],
                _ => 0,
            };
            let predicted = match filter_type {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                4 => paeth_predictor(a, b, c),
                other => {
                    return Err(image_error(
                        "PNG_INVALID_FILTER",
                        format!("unsupported PNG scanline filter {other}"),
                    ));
                }
            };
            curr[i] = curr[i].wrapping_add(predicted);
        }
    }
    Ok(())
}

/// Reads sample `index` (in units of `bit_depth`) of an unfiltered row.
fn sample(row: &[u8], index: usize, bit_depth: u8) -> u16 {
    match bit_depth {
        16 => u16::from_be_bytes([row[index * 2], row[index * 2 + 1]]),
        8 => u16::from(row[index]),
        depth => {
            let depth = usize::from(depth);
            let bit = index * depth;
            let shift = 8 - depth - bit % 8;
            u16::from((row[bit / 8] >> shift) & ((1u8 << depth) - 1))
        }
    }
}

/// Scales a sample of `bit_depth` bits to 8 bits.
fn to_8bit(value: u16, bit_depth: u8) -> u8 {
    match bit_depth {
        16 => (value >> 8) as u8,
        8 => value as u8,
        depth => (u32::from(value) * 255 / ((1u32 << depth) - 1)) as u8,
    }
}

/// Converts pixel `x` of an unfiltered row to RGBA8.
fn pixel_rgba(
    row: &[u8],
    x: usize,
    info: &Ihdr,
    palette: Option<&[[u8; 4]]>,
    trns: Option<TrnsData>,
) -> Result<[u8; 4], LumenError> {
    let depth = info.bit_depth;
    let channels = info.channels();
    let s = |c: usize| sample(row, x * channels + c, depth);
    Ok(match info.color_type {
        0 => {
            let gray = s(0);
            let alpha = if matches!(trns, Some(TrnsData::Gray(t)) if t == gray) {
                0
            } else {
                255
            };
            let g = to_8bit(gray, depth);
            [g, g, g, alpha]
        }
        2 => {
            let (r, g, b) = (s(0), s(1), s(2));
            let alpha = if matches!(trns, Some(TrnsData::Rgb(tr, tg, tb)) if (tr, tg, tb) == (r, g, b))
            {
                0
            } else {
                255
            };
            [
                to_8bit(r, depth),
                to_8bit(g, depth),
                to_8bit(b, depth),
                alpha,
            ]
        }
        3 => {
            let entries = palette.ok_or_else(|| {
                image_error("PNG_MISSING_PLTE", "indexed PNG missing PLTE palette")
            })?;
            let index = s(0);
            *entries.get(usize::from(index)).ok_or_else(|| {
                image_error(
                    "PNG_PALETTE_OUT_OF_RANGE",
                    format!(
                        "PNG palette index {index} exceeds palette length {}",
                        entries.len()
                    ),
                )
            })?
        }
        4 => {
            let g = to_8bit(s(0), depth);
            [g, g, g, to_8bit(s(1), depth)]
        }
        _ => [
            to_8bit(s(0), depth),
            to_8bit(s(1), depth),
            to_8bit(s(2), depth),
            to_8bit(s(3), depth),
        ],
    })
}

fn unfilter_and_expand_rgba(
    raw: &mut [u8],
    info: Ihdr,
    palette: Option<&[[u8; 4]]>,
    trns: Option<TrnsData>,
) -> Result<Vec<u8>, LumenError> {
    let width = info.width as usize;
    let height = info.height as usize;
    let mut rgba = vec![0u8; info.rgba_byte_len];
    let passes: &[(usize, usize, usize, usize)] = if info.interlaced {
        &ADAM7
    } else {
        &[(0, 0, 1, 1)]
    };
    let mut offset = 0usize;
    for &(x0, y0, dx, dy) in passes {
        let (pw, ph) = (pass_size(width, x0, dx), pass_size(height, y0, dy));
        if pw == 0 || ph == 0 {
            continue;
        }
        let row_bytes = info.row_bytes(pw).unwrap_or(0);
        let len = (row_bytes + 1) * ph;
        let rows = &mut raw[offset..offset + len];
        unfilter(rows, info.filter_bpp(), row_bytes)?;
        offset += len;
        for py in 0..ph {
            let row = &rows[py * (row_bytes + 1) + 1..(py + 1) * (row_bytes + 1)];
            let y = y0 + py * dy;
            for px in 0..pw {
                let x = x0 + px * dx;
                let pixel = pixel_rgba(row, px, &info, palette, trns)?;
                rgba[(y * width + x) * 4..(y * width + x) * 4 + 4].copy_from_slice(&pixel);
            }
        }
    }
    Ok(rgba)
}

#[inline]
fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a_i = i32::from(a);
    let b_i = i32::from(b);
    let c_i = i32::from(c);
    let p = a_i + b_i - c_i;
    let pa = (p - a_i).abs();
    let pb = (p - b_i).abs();
    let pc = (p - c_i).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn crc32_chunk(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in chunk_type {
        crc = CRC32_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    for &b in data {
        crc = CRC32_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).expect("PNG test chunk length fits u32");
    let crc = crc32_chunk(&chunk_type, data);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn encode_test_png_with_zlib(width: u32, height: u32, rgba: &[u8], use_dynamic: bool) -> Vec<u8> {
    assert!(
        width > 0 && height > 0,
        "PNG test encoder requires non-zero dimensions"
    );
    let row_bytes = (width as usize).checked_mul(4).expect("row_bytes overflow");
    let expected_len = row_bytes
        .checked_mul(height as usize)
        .expect("rgba length overflow");
    assert_eq!(
        rgba.len(),
        expected_len,
        "rgba buffer length must match width * height * 4"
    );

    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for row in rgba.chunks_exact(row_bytes) {
        raw.push(0);
        raw.extend_from_slice(row);
    }

    let zlib = if use_dynamic {
        compress_zlib_dynamic_huffman(&raw)
    } else {
        compress_zlib_fixed_huffman(&raw)
    };

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;

    let mut out = Vec::with_capacity(PNG_SIGNATURE.len() + 25 + 12 + zlib.len() + 12);
    out.extend_from_slice(&PNG_SIGNATURE);
    write_png_chunk(&mut out, *b"IHDR", &ihdr);
    write_png_chunk(&mut out, *b"IDAT", &zlib);
    write_png_chunk(&mut out, *b"IEND", &[]);
    out
}

/// Encodes an RGBA8 image into a valid PNG using DEFLATE fixed Huffman blocks (`BTYPE=01`).
pub(crate) fn encode_test_png_fixed_huffman(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    encode_test_png_with_zlib(width, height, rgba, false)
}

/// Encodes an RGBA8 image into a valid PNG using DEFLATE dynamic Huffman blocks (`BTYPE=10`).
pub(crate) fn encode_test_png_dynamic_huffman(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    encode_test_png_with_zlib(width, height, rgba, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_png;
    use lumen_compress::deflate::adler32;
    use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};

    fn build_custom_png(
        width: u32,
        height: u32,
        bit_depth: u8,
        color_type: u8,
        interlace: u8,
        extra_chunks: &[([u8; 4], &[u8])],
        raw_scanlines: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&PNG_SIGNATURE);

        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = bit_depth;
        ihdr[9] = color_type;
        ihdr[10] = 0;
        ihdr[11] = 0;
        ihdr[12] = interlace;
        write_png_chunk(&mut out, *b"IHDR", &ihdr);

        for &(ctype, cdata) in extra_chunks {
            write_png_chunk(&mut out, ctype, cdata);
        }

        let zlib = compress_zlib_dynamic_huffman(raw_scanlines);
        write_png_chunk(&mut out, *b"IDAT", &zlib);
        write_png_chunk(&mut out, *b"IEND", &[]);
        out
    }

    fn build_stored_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let row_bytes = (width as usize) * 4;
        let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
        for row in rgba.chunks_exact(row_bytes) {
            raw.push(0);
            raw.extend_from_slice(row);
        }
        assert!(raw.len() <= 65_535);
        let mut zlib = Vec::new();
        zlib.push(0x78);
        zlib.push(0x01);
        zlib.push(0x01);
        let len = raw.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw);
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;
        let mut out = Vec::new();
        out.extend_from_slice(&PNG_SIGNATURE);
        write_png_chunk(&mut out, *b"IHDR", &ihdr);
        write_png_chunk(&mut out, *b"IDAT", &zlib);
        write_png_chunk(&mut out, *b"IEND", &[]);
        out
    }

    #[test]
    fn roundtrip_stored_fixed_and_dynamic_huffman_pngs() {
        let limits = ResourceLimits::strict_for_tests();
        let width = 17u32;
        let height = 11u32;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 15) & 0xFF) as u8;
                let g = ((y * 23) & 0xFF) as u8;
                let b = (((x + y) * 11) & 0xFF) as u8;
                let a = if (x + y) % 5 == 0 { 128 } else { 255 };
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }

        let stored = build_stored_png(width, height, &rgba);
        let fixed = encode_test_png_fixed_huffman(width, height, &rgba);
        let dynamic = encode_test_png_dynamic_huffman(width, height, &rgba);

        for encoded in [stored, fixed, dynamic] {
            let decoded = decode_png(&encoded, &limits).expect("png decode must succeed");
            assert_eq!(decoded.width, width);
            assert_eq!(decoded.height, height);
            assert_eq!(decoded.format, ImageFormat::Png);
            assert_eq!(decoded.rgba_pixels, rgba);
        }
    }

    #[test]
    fn supports_all_png_color_types_and_trns() {
        let limits = ResourceLimits::strict_for_tests();

        // Color type 0: Grayscale + tRNS
        let gray_raw = [0, 10, 50, 0, 200, 50];
        let trns_gray = [0, 50];
        let png_gray = build_custom_png(2, 2, 8, 0, 0, &[(*b"tRNS", &trns_gray)], &gray_raw);
        let dec_gray = decode_png(&png_gray, &limits).expect("grayscale png");
        assert_eq!(
            dec_gray.rgba_pixels,
            vec![10, 10, 10, 255, 50, 50, 50, 0, 200, 200, 200, 255, 50, 50, 50, 0]
        );

        // Color type 2: RGB + tRNS
        let rgb_raw = [0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 1, 2, 3];
        let trns_rgb = [0, 1, 0, 2, 0, 3];
        let png_rgb = build_custom_png(2, 2, 8, 2, 0, &[(*b"tRNS", &trns_rgb)], &rgb_raw);
        let dec_rgb = decode_png(&png_rgb, &limits).expect("rgb png");
        assert_eq!(
            dec_rgb.rgba_pixels,
            vec![1, 2, 3, 0, 4, 5, 6, 255, 7, 8, 9, 255, 1, 2, 3, 0]
        );

        // Color type 3: Indexed Palette + tRNS
        let plte = [255, 0, 0, 0, 255, 0, 0, 0, 255];
        let trns_idx = [100, 200];
        let idx_raw = [0, 0, 1, 0, 2, 1];
        let png_idx = build_custom_png(
            2,
            2,
            8,
            3,
            0,
            &[(*b"PLTE", &plte), (*b"tRNS", &trns_idx)],
            &idx_raw,
        );
        let dec_idx = decode_png(&png_idx, &limits).expect("indexed png");
        assert_eq!(
            dec_idx.rgba_pixels,
            vec![255, 0, 0, 100, 0, 255, 0, 200, 0, 0, 255, 255, 0, 255, 0, 200]
        );

        // Color type 4: Grayscale + Alpha
        let ga_raw = [0, 12, 34, 56, 78, 0, 90, 255, 250, 128];
        let png_ga = build_custom_png(2, 2, 8, 4, 0, &[], &ga_raw);
        let dec_ga = decode_png(&png_ga, &limits).expect("gray+alpha png");
        assert_eq!(
            dec_ga.rgba_pixels,
            vec![12, 12, 12, 34, 56, 56, 56, 78, 90, 90, 90, 255, 250, 250, 250, 128]
        );
    }

    #[test]
    fn supports_all_five_png_filters_with_variable_bpp() {
        let limits = ResourceLimits::strict_for_tests();
        // 4x5 RGB image (bpp = 3) exercising filters 0, 1, 2, 3, 4 on rows 0..=4.
        let width = 4usize;
        let height = 5usize;
        let bpp = 3usize;
        let row_bytes = width * bpp;
        let mut pixels_rgb = Vec::with_capacity(height * row_bytes);
        for y in 0..height {
            for x in 0..width {
                pixels_rgb.push(((x * 41 + y * 29 + 13) & 0xFF) as u8);
                pixels_rgb.push(((x * 17 + y * 53 + 71) & 0xFF) as u8);
                pixels_rgb.push(((x * 67 + y * 19 + 111) & 0xFF) as u8);
            }
        }

        let mut raw = Vec::with_capacity(height * (row_bytes + 1));
        for y in 0..height {
            let filter = y as u8; // 0..=4
            raw.push(filter);
            let curr = &pixels_rgb[y * row_bytes..(y + 1) * row_bytes];
            let prev = if y > 0 {
                &pixels_rgb[(y - 1) * row_bytes..y * row_bytes]
            } else {
                &[]
            };
            for i in 0..row_bytes {
                let a = if i >= bpp { curr[i - bpp] } else { 0 };
                let b = if y > 0 { prev[i] } else { 0 };
                let c = if y > 0 && i >= bpp { prev[i - bpp] } else { 0 };
                let pred = match filter {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                    4 => paeth_predictor(a, b, c),
                    _ => unreachable!(),
                };
                raw.push(curr[i].wrapping_sub(pred));
            }
        }

        let png = build_custom_png(width as u32, height as u32, 8, 2, 0, &[], &raw);
        let decoded = decode_png(&png, &limits).expect("filtered rgb png");
        let expected_rgba: Vec<u8> = pixels_rgb
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
            .collect();
        assert_eq!(decoded.rgba_pixels, expected_rgba);
    }

    #[test]
    fn rejects_decompression_bombs_and_oversized_ihdr_before_allocation() {
        let _log_scope = ScopedThreadLogDir::new_temp("png_bombs");
        let limits = ResourceLimits::strict_for_tests();

        // 1) Oversized IHDR 50000x50000 with empty/fake IDAT: rejected immediately in IHDR.
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&50_000u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&50_000u32.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;
        let mut oversized_png = Vec::new();
        oversized_png.extend_from_slice(&PNG_SIGNATURE);
        write_png_chunk(&mut oversized_png, *b"IHDR", &ihdr);
        write_png_chunk(
            &mut oversized_png,
            *b"IDAT",
            &[0x78, 0x9C, 0x03, 0, 0, 0, 0, 1],
        );
        write_png_chunk(&mut oversized_png, *b"IEND", &[]);

        let err_dim = decode_png(&oversized_png, &limits).expect_err("must reject 50000x50000");
        assert_eq!(err_dim.tier, ErrorTier::Medium);
        assert_eq!(err_dim.subsystem, Subsystem::Image);
        assert_eq!(err_dim.code, "IMAGE_WIDTH");

        // 2) Small IHDR (4x4 -> expected raw = 68 bytes) + compressed zlib expanding to 128 KiB.
        let bomb_raw = vec![0u8; 128 * 1024];
        let bomb_png = build_custom_png(4, 4, 8, 6, 0, &[], &bomb_raw);
        let err_bomb = decode_png(&bomb_png, &limits).expect_err("must stop zlib bomb");
        assert_eq!(err_bomb.tier, ErrorTier::Medium);
        // The bound is enforced by the shared decompressor, which reports it.
        assert_eq!(err_bomb.subsystem, Subsystem::Compress);
        assert_eq!(err_bomb.code, "DEFLATE_BOMB_GUARD");

        let log_text = std::fs::read_to_string(_log_scope.path().join("medium.jsonl"))
            .expect("medium.jsonl must be written");
        assert!(log_text.contains("IMAGE_WIDTH"));
        assert!(log_text.contains("DEFLATE_BOMB_GUARD"));
    }

    #[test]
    fn rejects_corrupt_crc_truncated_interlaced_and_bad_palette_without_panic() {
        let _log_scope = ScopedThreadLogDir::new_temp("png_malformed");
        let limits = ResourceLimits::strict_for_tests();

        let valid = encode_test_png_fixed_huffman(4, 4, &[255; 4 * 4 * 4]);

        // Truncated at every prefix
        for cut in 0..valid.len() {
            assert!(decode_png(&valid[..cut], &limits).is_err());
        }

        // Bad CRC in IHDR
        let mut bad_crc = valid.clone();
        bad_crc[29] ^= 0xFF;
        assert_eq!(
            decode_png(&bad_crc, &limits).unwrap_err().code,
            "PNG_BAD_CRC"
        );

        // Unknown interlace methods and invalid bit depths are rejected
        let bad_interlace = build_custom_png(1, 1, 8, 6, 2, &[], &[0, 1, 2, 3, 4]);
        assert_eq!(
            decode_png(&bad_interlace, &limits).unwrap_err().code,
            "PNG_UNSUPPORTED_FORMAT"
        );
        let bad_depth = build_custom_png(1, 1, 4, 2, 0, &[], &[0, 1, 2]);
        assert_eq!(
            decode_png(&bad_depth, &limits).unwrap_err().code,
            "PNG_UNSUPPORTED_FORMAT"
        );

        // Out-of-range palette index rejected
        let plte = [10, 20, 30];
        let bad_idx_png = build_custom_png(1, 1, 8, 3, 0, &[(*b"PLTE", &plte)], &[0, 5]);
        assert_eq!(
            decode_png(&bad_idx_png, &limits).unwrap_err().code,
            "PNG_PALETTE_OUT_OF_RANGE"
        );
    }

    #[test]
    fn reassembles_multiple_idat_chunks_and_rejects_non_consecutive_idat() {
        let _log_scope = ScopedThreadLogDir::new_temp("png_multi_idat");
        let limits = ResourceLimits::strict_for_tests();
        let rgba = [
            10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 1, 2, 3, 255,
        ];
        let raw = [
            0, 10, 20, 30, 255, 40, 50, 60, 255, 0, 70, 80, 90, 255, 1, 2, 3, 255,
        ];
        let zlib = compress_zlib_fixed_huffman(&raw);
        let mid = zlib.len() / 2;

        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&2u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&2u32.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;

        let mut multi_idat = Vec::new();
        multi_idat.extend_from_slice(&PNG_SIGNATURE);
        write_png_chunk(&mut multi_idat, *b"IHDR", &ihdr);
        write_png_chunk(&mut multi_idat, *b"IDAT", &zlib[..mid]);
        write_png_chunk(&mut multi_idat, *b"IDAT", &zlib[mid..]);
        write_png_chunk(&mut multi_idat, *b"IEND", &[]);
        let dec = decode_png(&multi_idat, &limits).expect("split IDAT chunks must decode");
        assert_eq!(dec.rgba_pixels, rgba);

        let mut non_consec = Vec::new();
        non_consec.extend_from_slice(&PNG_SIGNATURE);
        write_png_chunk(&mut non_consec, *b"IHDR", &ihdr);
        write_png_chunk(&mut non_consec, *b"IDAT", &zlib[..mid]);
        write_png_chunk(&mut non_consec, *b"tEXt", b"k\0v");
        write_png_chunk(&mut non_consec, *b"IDAT", &zlib[mid..]);
        write_png_chunk(&mut non_consec, *b"IEND", &[]);
        assert_eq!(
            decode_png(&non_consec, &limits).unwrap_err().code,
            "PNG_NON_CONSECUTIVE_IDAT"
        );
    }

    #[test]
    fn decodes_sub_byte_depths_with_palette_and_gray_transparency() {
        let limits = ResourceLimits::default();
        // 1-bit palette, 10x2: row 0 alternates indices 0/1, row 1 is all 1.
        let palette: &[u8] = &[255, 0, 0, 0, 0, 255];
        let raw = [0, 0b0101_0101, 0b0100_0000, 0, 0xFF, 0xC0];
        let png = build_custom_png(10, 2, 1, 3, 0, &[(*b"PLTE", palette)], &raw);
        let image = decode_png(&png, &limits).expect("1-bit palette PNG");
        let px = |x: usize, y: usize| &image.rgba_pixels[(y * 10 + x) * 4..(y * 10 + x) * 4 + 4];
        assert_eq!(px(0, 0), &[255, 0, 0, 255]);
        assert_eq!(px(1, 0), &[0, 0, 255, 255]);
        assert_eq!(px(9, 0), &[0, 0, 255, 255]);
        assert_eq!(px(5, 1), &[0, 0, 255, 255]);

        // 2-bit gray scaled to 8 bits, with value 2 transparent through tRNS.
        let raw = [0, 0b0001_1011];
        let trns: &[u8] = &[0, 2];
        let png = build_custom_png(4, 1, 2, 0, 0, &[(*b"tRNS", trns)], &raw);
        let image = decode_png(&png, &limits).expect("2-bit gray PNG");
        assert_eq!(
            image.rgba_pixels,
            [0, 0, 0, 255, 85, 85, 85, 255, 170, 170, 170, 0, 255, 255, 255, 255]
        );

        // 4-bit palette with a filter that works on whole bytes.
        let palette: &[u8] = &[0, 0, 0, 10, 20, 30, 40, 50, 60];
        let raw = [1, 0x12, 0x00];
        let png = build_custom_png(3, 1, 4, 3, 0, &[(*b"PLTE", palette)], &raw);
        let image = decode_png(&png, &limits).expect("4-bit palette PNG");
        // Sub filter: byte 1 = 0x00 + 0x12 = 0x12, so the pixels are 1, 2, 1.
        assert_eq!(
            image.rgba_pixels,
            [10, 20, 30, 255, 40, 50, 60, 255, 10, 20, 30, 255]
        );
    }

    #[test]
    fn decodes_sixteen_bit_samples() {
        let limits = ResourceLimits::default();
        let raw = [0, 0x12, 0x34, 0xAB, 0xCD, 0x00, 0x01, 0xFF, 0xFF];
        let png = build_custom_png(1, 1, 16, 6, 0, &[], &raw);
        let image = decode_png(&png, &limits).expect("16-bit RGBA PNG");
        assert_eq!(image.rgba_pixels, [0x12, 0xAB, 0x00, 0xFF]);
    }

    #[test]
    fn decodes_adam7_interlaced_images() {
        let limits = ResourceLimits::default();
        // 3x3 gray: pixel value = 10 * (y * 3 + x). Adam7 passes for 3x3 cover
        // (0,0) | - | (2,0) | (0,2),(2,2) | (1,0),(1,2) | (0,1),(1,1),(2,1).
        let value = |x: u8, y: u8| 10 * (y * 3 + x);
        let raw = [
            0,
            value(0, 0), // pass 1
            0,
            value(2, 0), // pass 4
            0,
            value(0, 2), // pass 5 (row y=2)
            value(2, 2),
            0,
            value(1, 0), // pass 6 (row y=0)
            0,
            value(1, 2), // pass 6 (row y=2)
            0,
            value(0, 1), // pass 7 (row y=1)
            value(1, 1),
            value(2, 1),
        ];
        let png = build_custom_png(3, 3, 8, 0, 1, &[], &raw);
        let image = decode_png(&png, &limits).expect("interlaced PNG");
        for y in 0..3u8 {
            for x in 0..3u8 {
                let at = (usize::from(y) * 3 + usize::from(x)) * 4;
                assert_eq!(image.rgba_pixels[at], value(x, y), "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn decodes_valid_png_with_trailing_bytes_after_iend() {
        let limits = ResourceLimits::default();
        let mut png = build_custom_png(1, 1, 8, 2, 0, &[], &[0, 0x12, 0x34, 0x56]);
        png.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05]);
        let image = decode_png(&png, &limits).expect("PNG with trailing bytes after IEND");
        assert_eq!(image.width, 1);
        assert_eq!(image.height, 1);
        assert_eq!(&image.rgba_pixels, &[0x12, 0x34, 0x56, 0xFF]);
    }
}
