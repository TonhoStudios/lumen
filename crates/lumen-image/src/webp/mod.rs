//! WebP (RFC 9649) decoding: the RIFF container, lossless VP8L images, lossy VP8 key frames
//! with an optional `ALPH` alpha plane, and the first frame of animated images.
//!
//! Every size comes from the file and is checked against `ResourceLimits` before anything is
//! allocated; malformed or truncated data fails with `IMAGE_INVALID_WEBP`.

mod alpha;
mod lossless;
mod lossy;
mod vp8_tables;
mod yuv;

use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::{image_error, limit_to_image_error, DecodeMemory, DecodedImage, ImageFormat};

pub(crate) type WebpResult<T> = Result<T, LumenError>;

pub(crate) fn webp_error(detail: impl AsRef<str>) -> LumenError {
    image_error("IMAGE_INVALID_WEBP", detail)
}

/// Whether `bytes` start like a WebP file.
pub(crate) fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP"
}

/// One RIFF chunk: its FourCC and payload.
struct Chunk<'a> {
    tag: [u8; 4],
    data: &'a [u8],
}

/// Splits `data` into RIFF chunks (each padded to an even size).
fn chunks(mut data: &[u8]) -> WebpResult<Vec<Chunk<'_>>> {
    let mut out = Vec::new();
    while data.len() >= 8 {
        let tag = [data[0], data[1], data[2], data[3]];
        let size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
        let body = &data[8..];
        let Some(payload) = body.get(..size) else {
            return Err(webp_error(format!(
                "chunk '{}' is truncated",
                String::from_utf8_lossy(&tag)
            )));
        };
        out.push(Chunk { tag, data: payload });
        let advance = size + (size & 1);
        data = body.get(advance..).unwrap_or(&[]);
    }
    Ok(out)
}

fn u24(bytes: &[u8]) -> u32 {
    u32::from(bytes[0]) | (u32::from(bytes[1]) << 8) | (u32::from(bytes[2]) << 16)
}

/// Decodes a WebP file into RGBA8 while enforcing `limits`.
pub(crate) fn decode_webp(
    bytes: &[u8],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
) -> WebpResult<DecodedImage> {
    if !is_webp(bytes) {
        return Err(webp_error("missing RIFF/WEBP header"));
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    // Some encoders write trailing bytes; others under-report. Trust the smaller of the two.
    let end = riff_size.saturating_add(8).min(bytes.len());
    let list = chunks(&bytes[12..end])?;
    let Some(first) = list.first() else {
        return Err(webp_error("file has no chunks"));
    };
    let (width, height, rgba) = match &first.tag {
        b"VP8 " => decode_lossy(None, first.data, limits, memory, 0)?,
        b"VP8L" => decode_lossless(first.data, limits, memory, 0)?,
        b"VP8X" => decode_extended(first.data, &list[1..], limits, memory)?,
        other => {
            return Err(webp_error(format!(
                "unknown first chunk '{}'",
                String::from_utf8_lossy(other)
            )))
        }
    };
    Ok(DecodedImage {
        width,
        height,
        format: ImageFormat::WebP,
        rgba_pixels: rgba,
    })
}

/// Decodes an extended-format file: a still image (with an optional `ALPH` chunk) or the first
/// frame of an animation, composed onto the canvas.
fn decode_extended(
    header: &[u8],
    rest: &[Chunk<'_>],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
) -> WebpResult<(u32, u32, Vec<u8>)> {
    if header.len() < 10 {
        return Err(webp_error("VP8X chunk is too short"));
    }
    let animated = header[0] & 0x02 != 0;
    let canvas_w = u24(&header[4..7]) + 1;
    let canvas_h = u24(&header[7..10]) + 1;
    let canvas_len = limits
        .validate_image_dimensions(canvas_w, canvas_h)
        .map_err(limit_to_image_error)?;

    if animated {
        let Some(frame) = rest.iter().find(|chunk| &chunk.tag == b"ANMF") else {
            return Err(webp_error("animated image without frames"));
        };
        let data = frame.data;
        if data.len() < 16 {
            return Err(webp_error("ANMF chunk is too short"));
        }
        let x0 = u24(&data[0..3]) * 2;
        let y0 = u24(&data[3..6]) * 2;
        let frame_chunks = chunks(&data[16..])?;
        let (fw, fh, pixels) = decode_still(&frame_chunks, limits, memory, canvas_len)?;
        if u64::from(x0) + u64::from(fw) > u64::from(canvas_w)
            || u64::from(y0) + u64::from(fh) > u64::from(canvas_h)
        {
            return Err(webp_error("animation frame lies outside the canvas"));
        }
        let mut canvas = vec![0u8; canvas_len];
        let (cw, fw, fh) = (canvas_w as usize, fw as usize, fh as usize);
        for row in 0..fh {
            let src = &pixels[row * fw * 4..(row + 1) * fw * 4];
            let dst_start = ((y0 as usize + row) * cw + x0 as usize) * 4;
            canvas[dst_start..dst_start + fw * 4].copy_from_slice(src);
        }
        return Ok((canvas_w, canvas_h, canvas));
    }

    let (w, h, pixels) = decode_still(rest, limits, memory, 0)?;
    if w != canvas_w || h != canvas_h {
        return Err(webp_error(format!(
            "image is {w}x{h} but the canvas is {canvas_w}x{canvas_h}"
        )));
    }
    Ok((w, h, pixels))
}

/// Decodes the image chunk (`VP8 ` or `VP8L`) among `list`, with its `ALPH` chunk if any.
/// `extra` is the memory the caller allocates next to the result.
fn decode_still(
    list: &[Chunk<'_>],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
    extra: usize,
) -> WebpResult<(u32, u32, Vec<u8>)> {
    let alpha = list.iter().find(|chunk| &chunk.tag == b"ALPH");
    let Some(image) = list
        .iter()
        .find(|chunk| &chunk.tag == b"VP8 " || &chunk.tag == b"VP8L")
    else {
        return Err(webp_error("no image data (VP8 or VP8L chunk)"));
    };
    if &image.tag == b"VP8L" {
        // A VP8L image carries its own alpha; an `ALPH` chunk next to it is ignored.
        decode_lossless(image.data, limits, memory, extra)
    } else {
        decode_lossy(
            alpha.map(|chunk| chunk.data),
            image.data,
            limits,
            memory,
            extra,
        )
    }
}

/// Decodes a `VP8L` payload.
fn decode_lossless(
    data: &[u8],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
    extra: usize,
) -> WebpResult<(u32, u32, Vec<u8>)> {
    let image = lossless::decode(data, limits, |rgba_len| {
        memory.reserve(argb_peak(rgba_len).saturating_add(extra));
    })?;
    Ok((image.width, image.height, argb_to_rgba(&image.pixels)))
}

/// Decodes a `VP8 ` payload, with the `ALPH` payload that goes with it if any.
fn decode_lossy(
    alpha: Option<&[u8]>,
    data: &[u8],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
    extra: usize,
) -> WebpResult<(u32, u32, Vec<u8>)> {
    let frame = lossy::decode(data, limits, |rgba_len, planes_len| {
        // The planes are gone when the alpha plane is unpacked.
        let alpha_peak = if alpha.is_some() {
            argb_peak(rgba_len)
        } else {
            0
        };
        memory.reserve(
            rgba_len
                .saturating_add(planes_len.max(alpha_peak))
                .saturating_add(extra),
        );
    })?;
    let (width, height) = (frame.width, frame.height);
    let (w, h) = (width as usize, height as usize);
    let mut rgba = yuv::to_rgba(&frame);
    drop(frame);
    if let Some(alpha_data) = alpha {
        let plane = alpha::decode(alpha_data, w, h, limits)?;
        for (pixel, a) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(plane) {
            pixel[3] = a;
        }
    }
    Ok((width, height, rgba))
}

/// The most memory a VP8L image of `rgba_len` bytes of pixels takes: its pixels twice, before
/// and after the last transform or in ARGB and RGBA order, and the images of the transforms.
fn argb_peak(rgba_len: usize) -> usize {
    rgba_len.saturating_mul(2).saturating_add(rgba_len / 8)
}

fn argb_to_rgba(pixels: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for &argb in pixels {
        out.extend_from_slice(&[
            (argb >> 16) as u8,
            (argb >> 8) as u8,
            argb as u8,
            (argb >> 24) as u8,
        ]);
    }
    out
}

#[cfg(test)]
mod tests;
