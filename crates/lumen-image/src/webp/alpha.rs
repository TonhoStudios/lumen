//! The `ALPH` chunk of lossy WebP images (RFC 9649 section 2.7.1.2): an alpha plane stored
//! raw or as the green channel of a headerless VP8L stream, then spatially unfiltered.

use lumen_limits::ResourceLimits;

use super::{lossless, webp_error, WebpResult};

/// Decodes the alpha plane of a `width` x `height` image.
pub(super) fn decode(
    data: &[u8],
    width: usize,
    height: usize,
    limits: &ResourceLimits,
) -> WebpResult<Vec<u8>> {
    let Some((&header, payload)) = data.split_first() else {
        return Err(webp_error("empty ALPH chunk"));
    };
    let compression = header & 0x03;
    let filtering = (header >> 2) & 0x03;
    let len = width * height;
    let mut plane = match compression {
        0 => payload
            .get(..len)
            .ok_or_else(|| webp_error("raw alpha plane is truncated"))?
            .to_vec(),
        1 => lossless::decode_headerless(payload, width, height, limits)?
            .into_iter()
            .map(|argb| (argb >> 8) as u8)
            .collect(),
        _ => return Err(webp_error("unknown alpha compression")),
    };
    unfilter(&mut plane, width, height, filtering);
    Ok(plane)
}

/// Undoes the horizontal (1), vertical (2) or gradient (3) prediction filter in place.
fn unfilter(plane: &mut [u8], width: usize, height: usize, filtering: u8) {
    if filtering == 0 {
        return;
    }
    for y in 0..height {
        for x in 0..width {
            let pos = y * width + x;
            let predicted = match (x, y) {
                (0, 0) => 0,
                (_, 0) => plane[pos - 1],
                (0, _) => plane[pos - width],
                _ => match filtering {
                    1 => plane[pos - 1],
                    2 => plane[pos - width],
                    _ => {
                        let left = i32::from(plane[pos - 1]);
                        let top = i32::from(plane[pos - width]);
                        let top_left = i32::from(plane[pos - width - 1]);
                        (left + top - top_left).clamp(0, 255) as u8
                    }
                },
            };
            plane[pos] = plane[pos].wrapping_add(predicted);
        }
    }
}
