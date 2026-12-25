#![forbid(unsafe_code)]

//! Pure-Rust, bounded GIF87a / GIF89a first-frame decoder.

use lumen_error::LumenError;
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::{image_error, limit_to_image_error, DecodeMemory, DecodedImage, ImageFormat};

const MAX_LZW_TABLE: usize = 4096;
const INTERLACE_PASSES: [(usize, usize); 4] = [(0, 8), (4, 8), (2, 4), (1, 2)];

/// Decodes the first image frame of a GIF87a/GIF89a byte stream into RGBA8 while enforcing `limits`.
pub(crate) fn decode_gif(
    bytes: &[u8],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
) -> Result<DecodedImage, LumenError> {
    if bytes.len() < 13 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return Err(image_error("IMAGE_INVALID_GIF", "invalid GIF header"));
    }

    let screen_w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let screen_h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    let rgba_byte_len = limits
        .validate_image_dimensions(screen_w, screen_h)
        .map_err(limit_to_image_error)?;

    let packed = bytes[10];
    let has_gct = (packed & 0x80) != 0;
    let gct_len = if has_gct {
        1usize << ((packed & 0x07) + 1)
    } else {
        0
    };
    let mut pos = 13usize;
    let gct = if has_gct {
        let end = pos
            .checked_add(gct_len * 3)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| image_error("IMAGE_INVALID_GIF", "truncated GIF global color table"))?;
        let slice = &bytes[pos..end];
        pos = end;
        Some(slice)
    } else {
        None
    };

    let mut transparent_index: Option<u8> = None;

    while pos < bytes.len() {
        let block_id = bytes[pos];
        pos += 1;
        match block_id {
            // Trailer
            0x3B => break,
            // Extension block
            0x21 => {
                if pos >= bytes.len() {
                    return Err(image_error("IMAGE_INVALID_GIF", "truncated GIF extension"));
                }
                let label = bytes[pos];
                pos += 1;
                if label == 0xF9 {
                    // Graphic Control Extension
                    let sub = read_sub_blocks(bytes, &mut pos)?;
                    if sub.len() >= 4 {
                        let gce_packed = sub[0];
                        if (gce_packed & 0x01) != 0 {
                            transparent_index = Some(sub[3]);
                        } else {
                            transparent_index = None;
                        }
                    }
                } else {
                    let _ = read_sub_blocks(bytes, &mut pos)?;
                }
            }
            // Image Descriptor
            0x2C => {
                if pos + 9 > bytes.len() {
                    return Err(image_error(
                        "IMAGE_INVALID_GIF",
                        "truncated GIF image descriptor",
                    ));
                }
                let left = u32::from(u16::from_le_bytes([bytes[pos], bytes[pos + 1]]));
                let top = u32::from(u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]));
                let img_w = u32::from(u16::from_le_bytes([bytes[pos + 4], bytes[pos + 5]]));
                let img_h = u32::from(u16::from_le_bytes([bytes[pos + 6], bytes[pos + 7]]));
                let img_packed = bytes[pos + 8];
                pos += 9;

                let has_lct = (img_packed & 0x80) != 0;
                let interlaced = (img_packed & 0x40) != 0;
                let lct_len = if has_lct {
                    1usize << ((img_packed & 0x07) + 1)
                } else {
                    0
                };
                let lct = if has_lct {
                    let end = pos
                        .checked_add(lct_len * 3)
                        .filter(|&e| e <= bytes.len())
                        .ok_or_else(|| {
                            image_error("IMAGE_INVALID_GIF", "truncated GIF local color table")
                        })?;
                    let slice = &bytes[pos..end];
                    pos = end;
                    Some(slice)
                } else {
                    None
                };

                // Per GIF89a, a frame without a local or global color table is valid (commonly
                // used for 1x1 transparent spacer GIFs); fall back to a 2-entry monochrome table.
                const DEFAULT_PALETTE: &[u8] = &[0, 0, 0, 255, 255, 255];
                let palette = lct.or(gct).unwrap_or(DEFAULT_PALETTE);

                if pos >= bytes.len() {
                    return Err(image_error("IMAGE_INVALID_GIF", "missing GIF LZW min code"));
                }
                let min_code_size = bytes[pos];
                pos += 1;
                if !(2..=8).contains(&min_code_size) {
                    return Err(image_error(
                        "IMAGE_INVALID_GIF",
                        format!("invalid GIF LZW minimum code size {min_code_size}"),
                    ));
                }

                let compressed = read_sub_blocks(bytes, &mut pos)?;
                let pixel_count = (img_w as usize)
                    .checked_mul(img_h as usize)
                    .ok_or_else(|| image_error("IMAGE_INVALID_GIF", "GIF frame size overflow"))?;
                // A frame may be larger than the screen that clips it; it is bounded like one.
                check_limit(
                    LimitKind::ImageBytes,
                    pixel_count.saturating_mul(4),
                    limits.max_image_bytes,
                )
                .map_err(limit_to_image_error)?;
                memory.reserve(
                    rgba_byte_len
                        .saturating_add(pixel_count)
                        .saturating_add(compressed.len()),
                );
                let indices = lzw_decompress(&compressed, min_code_size, pixel_count)?;

                let mut rgba = vec![0u8; rgba_byte_len];
                write_frame_rgba(
                    &mut rgba,
                    screen_w,
                    screen_h,
                    left,
                    top,
                    img_w,
                    img_h,
                    interlaced,
                    &indices,
                    palette,
                    transparent_index,
                );

                return Ok(DecodedImage {
                    width: screen_w,
                    height: screen_h,
                    format: ImageFormat::Gif,
                    rgba_pixels: rgba,
                });
            }
            _ => {
                return Err(image_error(
                    "IMAGE_INVALID_GIF",
                    format!("unexpected GIF block marker 0x{block_id:02X}"),
                ));
            }
        }
    }

    Err(image_error(
        "IMAGE_INVALID_GIF",
        "GIF contains no image frames",
    ))
}

fn read_sub_blocks(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>, LumenError> {
    let mut out = Vec::new();
    loop {
        if *pos >= bytes.len() {
            return Err(image_error(
                "IMAGE_INVALID_GIF",
                "unterminated GIF sub-block",
            ));
        }
        let len = usize::from(bytes[*pos]);
        *pos += 1;
        if len == 0 {
            break;
        }
        let end = pos
            .checked_add(len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| image_error("IMAGE_INVALID_GIF", "truncated GIF sub-block"))?;
        out.extend_from_slice(&bytes[*pos..end]);
        *pos = end;
    }
    Ok(out)
}

fn lzw_decompress(
    data: &[u8],
    min_code_size: u8,
    expected_pixels: usize,
) -> Result<Vec<u8>, LumenError> {
    let clear_code = 1usize << min_code_size;
    let eoi_code = clear_code + 1;

    let mut prefix: Vec<u16> = vec![0; MAX_LZW_TABLE];
    let mut suffix: Vec<u8> = vec![0; MAX_LZW_TABLE];
    let mut length: Vec<u16> = vec![0; MAX_LZW_TABLE];

    let reset_table = |prefix: &mut [u16], suffix: &mut [u8], length: &mut [u16]| {
        for i in 0..clear_code {
            prefix[i] = u16::MAX;
            suffix[i] = i as u8;
            length[i] = 1;
        }
    };
    reset_table(&mut prefix, &mut suffix, &mut length);

    let mut code_size = usize::from(min_code_size) + 1;
    let mut next_code = eoi_code + 1;
    let mut prev_code: Option<usize> = None;
    let mut out = Vec::with_capacity(expected_pixels);
    let mut scratch = Vec::with_capacity(64);

    let mut bit_buf: u32 = 0;
    let mut bit_count: u8 = 0;
    let mut byte_idx = 0usize;

    loop {
        while usize::from(bit_count) < code_size {
            if byte_idx >= data.len() {
                break;
            }
            bit_buf |= u32::from(data[byte_idx]) << bit_count;
            bit_count += 8;
            byte_idx += 1;
        }
        if usize::from(bit_count) < code_size {
            break;
        }
        let code = (bit_buf & ((1u32 << code_size) - 1)) as usize;
        bit_buf >>= code_size;
        bit_count -= code_size as u8;

        if code == clear_code {
            code_size = usize::from(min_code_size) + 1;
            next_code = eoi_code + 1;
            prev_code = None;
            continue;
        }
        if code == eoi_code {
            break;
        }

        let first_char: u8;
        if code < next_code {
            first_char = emit_lzw_sequence(
                code,
                &prefix,
                &suffix,
                &length,
                &mut scratch,
                &mut out,
                expected_pixels,
            )?;
        } else if code == next_code {
            let Some(prev) = prev_code else {
                return Err(image_error("IMAGE_INVALID_GIF", "invalid initial LZW code"));
            };
            first_char = emit_lzw_sequence(
                prev,
                &prefix,
                &suffix,
                &length,
                &mut scratch,
                &mut out,
                expected_pixels,
            )?;
            if out.len() < expected_pixels {
                out.push(first_char);
            }
        } else {
            return Err(image_error("IMAGE_INVALID_GIF", "corrupt GIF LZW code"));
        }

        if let Some(prev) = prev_code {
            if next_code < MAX_LZW_TABLE {
                prefix[next_code] = prev as u16;
                suffix[next_code] = first_char;
                length[next_code] = length[prev].saturating_add(1);
                next_code += 1;
                if next_code == (1usize << code_size) && code_size < 12 {
                    code_size += 1;
                }
            }
        }
        prev_code = Some(code);
        if out.len() >= expected_pixels {
            break;
        }
    }

    if out.len() < expected_pixels {
        out.resize(expected_pixels, 0);
    }
    Ok(out)
}

fn emit_lzw_sequence(
    mut code: usize,
    prefix: &[u16],
    suffix: &[u8],
    length: &[u16],
    scratch: &mut Vec<u8>,
    out: &mut Vec<u8>,
    max_pixels: usize,
) -> Result<u8, LumenError> {
    scratch.clear();
    let expected_len = usize::from(length[code]).max(1);
    if expected_len > MAX_LZW_TABLE {
        return Err(image_error(
            "IMAGE_INVALID_GIF",
            "GIF LZW sequence too long",
        ));
    }
    while code < MAX_LZW_TABLE {
        scratch.push(suffix[code]);
        let p = prefix[code];
        if p == u16::MAX {
            break;
        }
        code = usize::from(p);
        if scratch.len() > MAX_LZW_TABLE {
            return Err(image_error("IMAGE_INVALID_GIF", "GIF LZW cycle detected"));
        }
    }
    let first = *scratch.last().unwrap_or(&0);
    let remaining = max_pixels.saturating_sub(out.len());
    for &b in scratch.iter().rev().take(remaining) {
        out.push(b);
    }
    Ok(first)
}

#[allow(clippy::too_many_arguments)]
fn write_frame_rgba(
    rgba: &mut [u8],
    screen_w: u32,
    screen_h: u32,
    left: u32,
    top: u32,
    img_w: u32,
    img_h: u32,
    interlaced: bool,
    indices: &[u8],
    palette: &[u8],
    transparent_index: Option<u8>,
) {
    let palette_entries = palette.len() / 3;
    let mut row_map: Vec<u32> = Vec::with_capacity(img_h as usize);
    if interlaced {
        for &(start, step) in &INTERLACE_PASSES {
            let mut y = start as u32;
            while y < img_h {
                row_map.push(y);
                y += step as u32;
            }
        }
    } else {
        row_map.extend(0..img_h);
    }

    for (src_row, &dst_rel_y) in row_map.iter().enumerate() {
        let dst_y = top.saturating_add(dst_rel_y);
        if dst_y >= screen_h {
            continue;
        }
        for x in 0..img_w {
            let dst_x = left.saturating_add(x);
            if dst_x >= screen_w {
                continue;
            }
            let src_idx = src_row * (img_w as usize) + (x as usize);
            let color_idx = indices.get(src_idx).copied().unwrap_or(0);
            if transparent_index == Some(color_idx) {
                continue;
            }
            let pal_i = usize::from(color_idx);
            if pal_i >= palette_entries {
                continue;
            }
            let dst_off = ((dst_y as usize) * (screen_w as usize) + (dst_x as usize)) * 4;
            if dst_off + 4 <= rgba.len() {
                rgba[dst_off] = palette[pal_i * 3];
                rgba[dst_off + 1] = palette[pal_i * 3 + 1];
                rgba[dst_off + 2] = palette[pal_i * 3 + 2];
                rgba[dst_off + 3] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DecodeMemory;
    use lumen_error::ScopedThreadLogDir;

    fn decode_gif(bytes: &[u8], limits: &ResourceLimits) -> Result<DecodedImage, LumenError> {
        super::decode_gif(bytes, limits, &mut DecodeMemory::default())
    }

    #[test]
    fn decodes_1x1_transparent_gif89a() {
        let _logs = ScopedThreadLogDir::new_temp("gif_1x1");
        let limits = ResourceLimits::strict_for_tests();
        // Standard 1x1 transparent GIF89a
        let gif: &[u8] = &[
            0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00,
            0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x21, 0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2C,
            0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00,
            0x3B,
        ];
        let decoded = decode_gif(gif, &limits).expect("1x1 transparent GIF must decode");
        assert_eq!(decoded.format, ImageFormat::Gif);
        assert_eq!(decoded.width, 1);
        assert_eq!(decoded.height, 1);
        assert_eq!(decoded.rgba_pixels, vec![0, 0, 0, 0]);
    }

    #[test]
    fn decodes_opaque_2x1_gif87a() {
        let _logs = ScopedThreadLogDir::new_temp("gif_2x1");
        let limits = ResourceLimits::strict_for_tests();
        // 2x1 GIF87a with red (idx 0) and blue (idx 1)
        let gif: &[u8] = &[
            0x47, 0x49, 0x46, 0x38, 0x37, 0x61, 0x02, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0xFF,
            0x00, 0x00, 0x00, 0x00, 0xFF, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0x00,
            0x00, 0x02, 0x02, 0x44, 0x0A, 0x00, 0x3B,
        ];
        let decoded = decode_gif(gif, &limits).expect("2x1 GIF87a must decode");
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 1);
        assert_eq!(decoded.rgba_pixels, vec![255, 0, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn decodes_gif_frame_without_color_table() {
        let _logs = ScopedThreadLogDir::new_temp("gif_no_ct");
        let limits = ResourceLimits::strict_for_tests();
        // 1x1 GIF89a with neither Global Color Table (packed=0x00) nor Local Color Table
        // (packed=0x00) and transparent index 0.
        let gif: &[u8] = &[
            0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x21,
            0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
            0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
        ];
        let decoded = decode_gif(gif, &limits).expect("GIF without color table must decode");
        assert_eq!(decoded.width, 1);
        assert_eq!(decoded.height, 1);
        assert_eq!(decoded.rgba_pixels, vec![0, 0, 0, 0]);
    }
}
