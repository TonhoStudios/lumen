//! YUV 4:2:0 to RGBA conversion for lossy WebP: chroma is upsampled with the 9-3-3-1
//! ("fancy") filter and converted with BT.601 limited-range coefficients in 14-bit fixed
//! point, as WebP decoders conventionally do.

use super::lossy::Frame;

fn mult_hi(value: i32, coefficient: i32) -> i32 {
    (value * coefficient) >> 8
}

fn clip8(value: i32) -> u8 {
    if value & !((256 << 6) - 1) == 0 {
        (value >> 6) as u8
    } else if value < 0 {
        0
    } else {
        255
    }
}

fn yuv_to_rgb(y: u8, u: u8, v: u8, out: &mut [u8]) {
    let (y, u, v) = (i32::from(y), i32::from(u), i32::from(v));
    out[0] = clip8(mult_hi(y, 19077) + mult_hi(v, 26149) - 14234);
    out[1] = clip8(mult_hi(y, 19077) - mult_hi(u, 6419) - mult_hi(v, 13320) + 8708);
    out[2] = clip8(mult_hi(y, 19077) + mult_hi(u, 33050) - 17685);
    out[3] = 255;
}

/// Converts one or two luma rows sharing the chroma rows `top_uv` (nearer row) and `cur_uv`
/// (the other one); `bottom` is the second luma row, if any.
fn upsample_pair(
    top_y: &[u8],
    bottom_y: Option<&[u8]>,
    (top_u, top_v): (&[u8], &[u8]),
    (cur_u, cur_v): (&[u8], &[u8]),
    top_out: &mut [u8],
    mut bottom_out: Option<&mut [u8]>,
    width: usize,
) {
    let load = |u: &[u8], v: &[u8], x: usize| u32::from(u[x]) | (u32::from(v[x]) << 16);
    let emit = |y_row: &[u8], x: usize, uv: u32, out: &mut [u8]| {
        yuv_to_rgb(
            y_row[x],
            uv as u8,
            (uv >> 16) as u8,
            &mut out[x * 4..x * 4 + 4],
        );
    };
    let last_pair = (width - 1) >> 1;
    let mut tl = load(top_u, top_v, 0);
    let mut l = load(cur_u, cur_v, 0);
    emit(top_y, 0, (3 * tl + l + 0x0002_0002) >> 2, top_out);
    if let (Some(bottom), Some(out)) = (bottom_y, bottom_out.as_deref_mut()) {
        emit(bottom, 0, (3 * l + tl + 0x0002_0002) >> 2, out);
    }
    for x in 1..=last_pair {
        let t = load(top_u, top_v, x);
        let uv = load(cur_u, cur_v, x);
        let avg = tl + t + l + uv + 0x0008_0008;
        let diag_12 = (avg + 2 * (t + l)) >> 3;
        let diag_03 = (avg + 2 * (tl + uv)) >> 3;
        emit(top_y, 2 * x - 1, (diag_12 + tl) >> 1, top_out);
        emit(top_y, 2 * x, (diag_03 + t) >> 1, top_out);
        if let (Some(bottom), Some(out)) = (bottom_y, bottom_out.as_deref_mut()) {
            emit(bottom, 2 * x - 1, (diag_03 + l) >> 1, out);
            emit(bottom, 2 * x, (diag_12 + uv) >> 1, out);
        }
        tl = t;
        l = uv;
    }
    if width & 1 == 0 {
        emit(top_y, width - 1, (3 * tl + l + 0x0002_0002) >> 2, top_out);
        if let (Some(bottom), Some(out)) = (bottom_y, bottom_out) {
            emit(bottom, width - 1, (3 * l + tl + 0x0002_0002) >> 2, out);
        }
    }
}

/// Converts the visible part of `frame` to RGBA8 (alpha 255).
pub(super) fn to_rgba(frame: &Frame) -> Vec<u8> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    let mut out = vec![0u8; width * height * 4];
    let y_row = |row: usize| &frame.y[row * frame.y_stride..][..width];
    let uv_width = width.div_ceil(2);
    let uv_row = |row: usize| {
        (
            &frame.u[row * frame.uv_stride..][..uv_width],
            &frame.v[row * frame.uv_stride..][..uv_width],
        )
    };
    let row_bytes = width * 4;

    // First row: the first chroma row on both sides.
    upsample_pair(
        y_row(0),
        None,
        uv_row(0),
        uv_row(0),
        &mut out[..row_bytes],
        None,
        width,
    );
    // Rows 2k-1 and 2k sit between chroma rows k-1 and k.
    let mut k = 1;
    while 2 * k < height {
        let (head, tail) = out.split_at_mut(2 * k * row_bytes);
        let top_out = &mut head[(2 * k - 1) * row_bytes..];
        let bottom_out = &mut tail[..row_bytes];
        upsample_pair(
            y_row(2 * k - 1),
            Some(y_row(2 * k)),
            uv_row(k - 1),
            uv_row(k),
            top_out,
            Some(bottom_out),
            width,
        );
        k += 1;
    }
    // With an even height the last row only has the last chroma row.
    if height > 1 && height.is_multiple_of(2) {
        let last = height - 1;
        let chroma = uv_row(last / 2);
        upsample_pair(
            y_row(last),
            None,
            chroma,
            chroma,
            &mut out[last * row_bytes..],
            None,
            width,
        );
    }
    out
}
