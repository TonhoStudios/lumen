#![forbid(unsafe_code)]

//! Pure-Rust RGBA8 PNG encoder and basic decoder (Zlib stored DEFLATE + filters 0..=4).

use lumen_display::Framebuffer;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
const MAX_DEFLATE_STORED_BLOCK: usize = 65_535;
const MOD_ADLER: u32 = 65_521;

const CRC32_SLICE8: [[u32; 256]; 8] = {
    let mut tables = [[0u32; 256]; 8];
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
        tables[0][n] = c;
        n += 1;
    }
    let mut t = 1usize;
    while t < 8 {
        let mut i = 0usize;
        while i < 256 {
            let prev = tables[t - 1][i];
            tables[t][i] = tables[0][(prev & 0xFF) as usize] ^ (prev >> 8);
            i += 1;
        }
        t += 1;
    }
    tables
};

/// Encodes an RGBA8 [`Framebuffer`] into a standard PNG byte stream using
/// Zlib (`0x78 0x01`) + stored DEFLATE blocks, Adler-32, and IEEE 802.3 CRC-32.
pub fn encode_png(fb: &Framebuffer) -> Result<Vec<u8>, LumenError> {
    if fb.width == 0 || fb.height == 0 {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::RasterCpu,
            "PNG_INVALID_DIMENSIONS",
            format!(
                "PNG requires positive non-zero dimensions, got {}x{}",
                fb.width, fb.height
            ),
        ));
    }

    let row_bytes = (fb.width as usize)
        .checked_mul(4)
        .ok_or_else(|| png_error("PNG_INVALID_BUFFER", "PNG row byte size overflow"))?;
    let expected_pixels = row_bytes
        .checked_mul(fb.height as usize)
        .ok_or_else(|| png_error("PNG_INVALID_BUFFER", "PNG pixel buffer size overflow"))?;
    if fb.pixels.len() != expected_pixels {
        return Err(png_error(
            "PNG_INVALID_BUFFER",
            format!(
                "framebuffer length {} does not match {}x{} RGBA",
                fb.pixels.len(),
                fb.width,
                fb.height
            ),
        ));
    }

    let scanline_stride = row_bytes
        .checked_add(1)
        .ok_or_else(|| png_error("PNG_INVALID_BUFFER", "PNG scanline stride overflow"))?;
    let raw_len = scanline_stride
        .checked_mul(fb.height as usize)
        .ok_or_else(|| png_error("PNG_INVALID_BUFFER", "PNG scanline buffer overflow"))?;

    let block_count = raw_len.div_ceil(MAX_DEFLATE_STORED_BLOCK).max(1);
    let block_headers_len = block_count
        .checked_mul(5)
        .ok_or_else(|| png_error("PNG_CHUNK_TOO_LARGE", "PNG deflate block count overflow"))?;
    let zlib_len = 2usize
        .checked_add(raw_len)
        .and_then(|v| v.checked_add(block_headers_len))
        .and_then(|v| v.checked_add(4))
        .ok_or_else(|| png_error("PNG_CHUNK_TOO_LARGE", "PNG zlib stream size overflow"))?;
    let idat_len = u32::try_from(zlib_len)
        .map_err(|_| png_error("PNG_CHUNK_TOO_LARGE", "PNG chunk exceeds u32 length"))?;

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&fb.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&fb.height.to_be_bytes());
    ihdr[8] = 8; // bit depth: 8
    ihdr[9] = 6; // color type: RGBA
    ihdr[10] = 0; // compression: DEFLATE
    ihdr[11] = 0; // filter method: standard
    ihdr[12] = 0; // interlace: none

    let mut out = Vec::with_capacity(PNG_SIGNATURE.len() + (12 + 13) + (12 + zlib_len) + 12);
    out.extend_from_slice(&PNG_SIGNATURE);
    write_chunk(&mut out, *b"IHDR", &ihdr)?;

    // Stream scanlines directly into the IDAT chunk's stored DEFLATE blocks.
    out.extend_from_slice(&idat_len.to_be_bytes());
    let idat_type_pos = out.len();
    out.extend_from_slice(b"IDAT");
    out.push(0x78); // CMF: DEFLATE, 32K window
    out.push(0x01); // FLG: FLEVEL=0, FDICT=0, FCHECK valid ((0x78*256+0x01) % 31 == 0)

    let mut adler = Adler32::new();
    let mut raw_remaining = raw_len;
    let mut block_remaining = 0usize;
    for row in fb.pixels.chunks_exact(row_bytes) {
        adler.update_byte(0); // PNG filter type 0 (None)
        write_stored_deflate_slice(&mut out, &[0u8], &mut raw_remaining, &mut block_remaining);
        adler.update(row);
        write_stored_deflate_slice(&mut out, row, &mut raw_remaining, &mut block_remaining);
    }
    out.extend_from_slice(&adler.finish().to_be_bytes());
    let idat_crc = crc32_slice(&out[idat_type_pos..]);
    out.extend_from_slice(&idat_crc.to_be_bytes());

    write_chunk(&mut out, *b"IEND", &[])?;
    Ok(out)
}

/// Decodes a standard 8-bit RGBA PNG byte stream (stored DEFLATE blocks and PNG filters `0..=4`),
/// validating chunk CRC-32, Zlib Adler-32, and [`ResourceLimits`].
pub fn decode_png_basic(bytes: &[u8], limits: &ResourceLimits) -> Result<Framebuffer, LumenError> {
    if !bytes.starts_with(&PNG_SIGNATURE) {
        return Err(png_error("PNG_BAD_SIGNATURE", "invalid PNG signature"));
    }

    let mut pos = PNG_SIGNATURE.len();
    let mut width = 0u32;
    let mut height = 0u32;
    let mut row_bytes = 0usize;
    let mut expected_raw_len = 0usize;
    let mut seen_ihdr = false;
    let mut seen_iend = false;
    let mut idat_bytes: Vec<u8> = Vec::new();

    while pos < bytes.len() {
        let Some(header_end) = pos.checked_add(8) else {
            return Err(png_error("PNG_TRUNCATED", "PNG chunk offset overflow"));
        };
        let Some(header) = bytes.get(pos..header_end) else {
            return Err(png_error("PNG_TRUNCATED", "truncated PNG chunk header"));
        };
        let chunk_len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let chunk_type = [header[4], header[5], header[6], header[7]];

        let Some(data_end) = header_end.checked_add(chunk_len) else {
            return Err(png_error("PNG_TRUNCATED", "PNG chunk length overflow"));
        };
        let Some(crc_end) = data_end.checked_add(4) else {
            return Err(png_error("PNG_TRUNCATED", "PNG chunk CRC offset overflow"));
        };
        if crc_end > bytes.len() {
            return Err(png_error("PNG_TRUNCATED", "truncated PNG chunk payload"));
        }

        let data = &bytes[header_end..data_end];
        let crc_slice = &bytes[data_end..crc_end];
        let expected_crc =
            u32::from_be_bytes([crc_slice[0], crc_slice[1], crc_slice[2], crc_slice[3]]);
        let actual_crc = crc32_chunk(&chunk_type, data);
        if actual_crc != expected_crc {
            return Err(png_error(
                "PNG_BAD_CRC",
                format!(
                    "CRC mismatch in PNG chunk {:?}: expected 0x{expected_crc:08x}, got 0x{actual_crc:08x}",
                    String::from_utf8_lossy(&chunk_type)
                ),
            ));
        }
        pos = crc_end;

        if !seen_ihdr {
            if chunk_type != *b"IHDR" || data.len() != 13 {
                return Err(png_error(
                    "PNG_INVALID_IHDR",
                    "PNG must begin with a 13-byte IHDR chunk",
                ));
            }
            width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
            if width == 0 || height == 0 {
                return Err(png_error(
                    "PNG_INVALID_DIMENSIONS",
                    format!("PNG dimensions must be non-zero, got {width}x{height}"),
                ));
            }
            if let Err(violation) = limits.validate_framebuffer_dimensions(width, height) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::RasterCpu,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }

            let bit_depth = data[8];
            let color_type = data[9];
            let compression = data[10];
            let filter_method = data[11];
            let interlace = data[12];
            if bit_depth != 8
                || color_type != 6
                || compression != 0
                || filter_method != 0
                || interlace != 0
            {
                return Err(png_error(
                    "PNG_UNSUPPORTED_FORMAT",
                    format!(
                        "unsupported PNG format bit_depth={bit_depth}, color_type={color_type}, compression={compression}, filter={filter_method}, interlace={interlace}"
                    ),
                ));
            }

            row_bytes = (width as usize)
                .checked_mul(4)
                .ok_or_else(|| png_error("PNG_INVALID_DIMENSIONS", "row byte size overflow"))?;
            let stride = row_bytes
                .checked_add(1)
                .ok_or_else(|| png_error("PNG_INVALID_DIMENSIONS", "scanline stride overflow"))?;
            expected_raw_len = stride.checked_mul(height as usize).ok_or_else(|| {
                png_error("PNG_INVALID_DIMENSIONS", "scanline byte size overflow")
            })?;

            seen_ihdr = true;
            continue;
        }

        if seen_iend {
            return Err(png_error(
                "PNG_TRAILING_DATA",
                "unexpected PNG chunk after IEND",
            ));
        }

        match &chunk_type {
            b"IHDR" => {
                return Err(png_error("PNG_INVALID_IHDR", "duplicate IHDR chunk"));
            }
            b"IDAT" => {
                let max_idat = expected_raw_len.saturating_mul(2).saturating_add(65_536);
                if idat_bytes.len().saturating_add(data.len()) > max_idat {
                    return Err(png_error(
                        "PNG_IDAT_TOO_LARGE",
                        "PNG IDAT stream exceeds bounded decoded size",
                    ));
                }
                idat_bytes.extend_from_slice(data);
            }
            b"IEND" => {
                if !data.is_empty() {
                    return Err(png_error("PNG_CORRUPT_IEND", "IEND chunk must be empty"));
                }
                seen_iend = true;
            }
            other => {
                // Bit 5 of first byte is 0 for critical chunks and 1 for ancillary chunks.
                if (other[0] & 0x20) == 0 {
                    return Err(png_error(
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

    if !seen_ihdr || !seen_iend || idat_bytes.is_empty() {
        return Err(png_error(
            "PNG_TRUNCATED",
            "PNG stream missing IHDR, IDAT, or IEND",
        ));
    }

    let raw = decode_zlib_stored(&idat_bytes, expected_raw_len)?;
    let pixels = unfilter_scanlines(&raw, height as usize, row_bytes)?;

    Ok(Framebuffer {
        width,
        height,
        pixels,
    })
}

fn decode_zlib_stored(zlib: &[u8], expected_raw_len: usize) -> Result<Vec<u8>, LumenError> {
    if zlib.len() < 6 {
        return Err(png_error("PNG_CORRUPT_ZLIB", "zlib stream truncated"));
    }

    let cmf = zlib[0];
    let flg = zlib[1];
    if !(u16::from(cmf) * 256 + u16::from(flg)).is_multiple_of(31) {
        return Err(png_error("PNG_CORRUPT_ZLIB", "invalid zlib header check"));
    }
    if (cmf & 0x0F) != 8 || (cmf >> 4) > 7 {
        return Err(png_error(
            "PNG_CORRUPT_ZLIB",
            "unsupported zlib compression method or window",
        ));
    }
    if (flg & 0x20) != 0 {
        return Err(png_error(
            "PNG_UNSUPPORTED_COMPRESSION",
            "zlib preset dictionary is not supported",
        ));
    }

    let trailer_pos = zlib.len() - 4;
    let mut zpos = 2usize;
    let mut raw = Vec::with_capacity(expected_raw_len.min(1024 * 1024));
    let mut reached_final = false;

    while zpos < trailer_pos {
        let header = zlib[zpos];
        zpos += 1;
        let is_final = (header & 0x01) != 0;
        let btype = (header >> 1) & 0x03;
        if btype != 0 {
            return Err(png_error(
                "PNG_UNSUPPORTED_COMPRESSION",
                format!("unsupported DEFLATE block type {btype}; expected stored (0)"),
            ));
        }

        if zpos + 4 > trailer_pos {
            return Err(png_error(
                "PNG_CORRUPT_DEFLATE",
                "truncated stored DEFLATE block header",
            ));
        }
        let len = u16::from_le_bytes([zlib[zpos], zlib[zpos + 1]]);
        let nlen = u16::from_le_bytes([zlib[zpos + 2], zlib[zpos + 3]]);
        zpos += 4;
        if len != !nlen {
            return Err(png_error(
                "PNG_CORRUPT_DEFLATE",
                "stored DEFLATE LEN/NLEN mismatch",
            ));
        }

        let block_len = len as usize;
        if raw.len().saturating_add(block_len) > expected_raw_len {
            return Err(png_error(
                "PNG_SIZE_MISMATCH",
                "decompressed PNG scanline stream exceeds expected dimensions",
            ));
        }
        let Some(block_end) = zpos.checked_add(block_len) else {
            return Err(png_error(
                "PNG_CORRUPT_DEFLATE",
                "DEFLATE block offset overflow",
            ));
        };
        if block_end > trailer_pos {
            return Err(png_error(
                "PNG_CORRUPT_DEFLATE",
                "truncated stored DEFLATE block payload",
            ));
        }

        raw.extend_from_slice(&zlib[zpos..block_end]);
        zpos = block_end;

        if is_final {
            reached_final = true;
            break;
        }
    }

    if !reached_final || zpos != trailer_pos {
        return Err(png_error(
            "PNG_CORRUPT_DEFLATE",
            "zlib stream missing final block or has trailing compressed data",
        ));
    }

    let expected_adler = u32::from_be_bytes([
        zlib[trailer_pos],
        zlib[trailer_pos + 1],
        zlib[trailer_pos + 2],
        zlib[trailer_pos + 3],
    ]);
    let actual_adler = adler32(&raw);
    if actual_adler != expected_adler {
        return Err(png_error(
            "PNG_BAD_ADLER32",
            format!(
                "zlib Adler-32 mismatch: expected 0x{expected_adler:08x}, got 0x{actual_adler:08x}"
            ),
        ));
    }

    if raw.len() != expected_raw_len {
        return Err(png_error(
            "PNG_SIZE_MISMATCH",
            format!(
                "decompressed PNG size mismatch: expected {expected_raw_len}, got {}",
                raw.len()
            ),
        ));
    }

    Ok(raw)
}

fn unfilter_scanlines(raw: &[u8], height: usize, row_bytes: usize) -> Result<Vec<u8>, LumenError> {
    let total_pixels = height
        .checked_mul(row_bytes)
        .ok_or_else(|| png_error("PNG_SIZE_MISMATCH", "output pixel buffer overflow"))?;
    let mut pixels = vec![0u8; total_pixels];
    let stride = row_bytes + 1;
    let bpp = 4usize;

    for y in 0..height {
        let src_start = y * stride;
        let filter_type = raw[src_start];
        let src_row = &raw[src_start + 1..src_start + stride];

        let (prev_rows, rest) = pixels.split_at_mut(y * row_bytes);
        let prev_row: &[u8] = if y > 0 {
            &prev_rows[(y - 1) * row_bytes..]
        } else {
            &[]
        };
        let curr_row = &mut rest[..row_bytes];

        match filter_type {
            0 => curr_row.copy_from_slice(src_row),
            1 => {
                for (i, &x) in src_row.iter().enumerate() {
                    let a = if i >= bpp { curr_row[i - bpp] } else { 0 };
                    curr_row[i] = x.wrapping_add(a);
                }
            }
            2 => {
                for (i, &x) in src_row.iter().enumerate() {
                    let b = if y > 0 { prev_row[i] } else { 0 };
                    curr_row[i] = x.wrapping_add(b);
                }
            }
            3 => {
                for (i, &x) in src_row.iter().enumerate() {
                    let a = if i >= bpp { curr_row[i - bpp] } else { 0 };
                    let b = if y > 0 { prev_row[i] } else { 0 };
                    let avg = ((u16::from(a) + u16::from(b)) / 2) as u8;
                    curr_row[i] = x.wrapping_add(avg);
                }
            }
            4 => {
                for (i, &x) in src_row.iter().enumerate() {
                    let a = if i >= bpp { curr_row[i - bpp] } else { 0 };
                    let b = if y > 0 { prev_row[i] } else { 0 };
                    let c = if y > 0 && i >= bpp {
                        prev_row[i - bpp]
                    } else {
                        0
                    };
                    curr_row[i] = x.wrapping_add(paeth_predictor(a, b, c));
                }
            }
            other => {
                return Err(png_error(
                    "PNG_INVALID_FILTER",
                    format!("unsupported PNG scanline filter {other}"),
                ));
            }
        }
    }

    Ok(pixels)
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

fn write_stored_deflate_slice(
    out: &mut Vec<u8>,
    mut data: &[u8],
    raw_remaining: &mut usize,
    block_remaining: &mut usize,
) {
    while !data.is_empty() {
        if *block_remaining == 0 {
            let chunk_len = (*raw_remaining).min(MAX_DEFLATE_STORED_BLOCK);
            let is_final = chunk_len == *raw_remaining;
            out.push(u8::from(is_final));
            let len_u16 = chunk_len as u16;
            out.extend_from_slice(&len_u16.to_le_bytes());
            out.extend_from_slice(&(!len_u16).to_le_bytes());
            *block_remaining = chunk_len;
        }
        let take = data.len().min(*block_remaining);
        out.extend_from_slice(&data[..take]);
        data = &data[take..];
        *raw_remaining -= take;
        *block_remaining -= take;
    }
}

fn write_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) -> Result<(), LumenError> {
    let len = u32::try_from(data.len())
        .map_err(|_| png_error("PNG_CHUNK_TOO_LARGE", "PNG chunk exceeds u32 length"))?;
    let crc = crc32_chunk(&chunk_type, data);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(())
}

fn crc32_slice(data: &[u8]) -> u32 {
    !crc32_update(!0u32, data)
}

fn crc32_chunk(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let crc = crc32_update(!0u32, chunk_type);
    !crc32_update(crc, data)
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    let mut chunks = data.chunks_exact(8);
    for chunk in &mut chunks {
        let c = crc ^ u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        crc = CRC32_SLICE8[7][(c & 0xFF) as usize]
            ^ CRC32_SLICE8[6][((c >> 8) & 0xFF) as usize]
            ^ CRC32_SLICE8[5][((c >> 16) & 0xFF) as usize]
            ^ CRC32_SLICE8[4][(c >> 24) as usize]
            ^ CRC32_SLICE8[3][usize::from(chunk[4])]
            ^ CRC32_SLICE8[2][usize::from(chunk[5])]
            ^ CRC32_SLICE8[1][usize::from(chunk[6])]
            ^ CRC32_SLICE8[0][usize::from(chunk[7])];
    }
    for &b in chunks.remainder() {
        crc = CRC32_SLICE8[0][((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

struct Adler32 {
    s1: u32,
    s2: u32,
}

impl Adler32 {
    fn new() -> Self {
        Self { s1: 1, s2: 0 }
    }

    #[inline]
    fn update_byte(&mut self, b: u8) {
        self.s1 += u32::from(b);
        if self.s1 >= MOD_ADLER {
            self.s1 -= MOD_ADLER;
        }
        self.s2 += self.s1;
        if self.s2 >= MOD_ADLER {
            self.s2 -= MOD_ADLER;
        }
    }

    fn update(&mut self, data: &[u8]) {
        for chunk in data.chunks(4096) {
            for &b in chunk {
                self.s1 += u32::from(b);
                self.s2 += self.s1;
            }
            self.s1 %= MOD_ADLER;
            self.s2 %= MOD_ADLER;
        }
    }

    fn finish(self) -> u32 {
        (self.s2 << 16) | self.s1
    }
}

fn adler32(data: &[u8]) -> u32 {
    let mut adler = Adler32::new();
    adler.update(data);
    adler.finish()
}

fn png_error(code: &'static str, detail: impl AsRef<str>) -> LumenError {
    record(ErrorTier::Medium, Subsystem::RasterCpu, code, detail)
}
