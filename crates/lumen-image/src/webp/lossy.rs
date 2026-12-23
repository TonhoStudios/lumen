//! Lossy WebP: a VP8 key frame (RFC 6386) decoded into Y, U and V planes.
//!
//! Macroblocks are predicted from unfiltered neighbours and reconstructed into whole-frame
//! planes; the loop filter then runs over the frame in macroblock order, which gives the same
//! result as filtering row by row.

use lumen_limits::ResourceLimits;

use super::vp8_tables::{
    AC_QUANT, COEFF_UPDATE_PROBS, DC_QUANT, DEFAULT_COEFF_PROBS, KF_BMODE_PROBS,
};
use super::{webp_error, WebpResult};
use crate::limit_to_image_error;

/// A decoded frame: planes cover whole macroblocks; `width`/`height` give the visible part.
pub(super) struct Frame {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub y_stride: usize,
    pub uv_stride: usize,
}

// ---------------------------------------------------------------------------------------------
// Boolean entropy decoder (section 7)
// ---------------------------------------------------------------------------------------------

struct BoolDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    value: u32,
    range: u32,
    bit_count: u32,
    /// Bytes read past the end of `data` (zeros are fed instead).
    overrun: usize,
}

impl<'a> BoolDecoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut decoder = Self {
            data,
            pos: 0,
            value: 0,
            range: 255,
            bit_count: 0,
            overrun: 0,
        };
        decoder.value = (u32::from(decoder.next_byte()) << 8) | u32::from(decoder.next_byte());
        decoder
    }

    fn next_byte(&mut self) -> u8 {
        let byte = self.data.get(self.pos).copied().unwrap_or_else(|| {
            self.overrun += 1;
            0
        });
        self.pos += 1;
        byte
    }

    fn bit(&mut self, probability: u8) -> bool {
        let split = 1 + (((self.range - 1) * u32::from(probability)) >> 8);
        let big_split = split << 8;
        let bit = if self.value >= big_split {
            self.range -= split;
            self.value -= big_split;
            true
        } else {
            self.range = split;
            false
        };
        while self.range < 128 {
            self.value <<= 1;
            self.range <<= 1;
            self.bit_count += 1;
            if self.bit_count == 8 {
                self.bit_count = 0;
                self.value |= u32::from(self.next_byte());
            }
        }
        bit
    }

    fn literal(&mut self, bits: u32) -> u32 {
        (0..bits).fold(0, |value, _| (value << 1) | u32::from(self.bit(128)))
    }

    fn signed(&mut self, bits: u32) -> i32 {
        let value = self.literal(bits) as i32;
        if self.bit(128) {
            -value
        } else {
            value
        }
    }

    /// An optional signed field: a flag, then magnitude and sign.
    fn optional_signed(&mut self, bits: u32) -> i32 {
        if self.bit(128) {
            self.signed(bits)
        } else {
            0
        }
    }

    /// Whether the data ran out well before the decoder finished (truncated stream).
    fn truncated(&self) -> bool {
        self.overrun > 8
    }
}

// ---------------------------------------------------------------------------------------------
// Modes
// ---------------------------------------------------------------------------------------------

const DC_PRED: u8 = 0;
const V_PRED: u8 = 1;
const H_PRED: u8 = 2;
const TM_PRED: u8 = 3;
const B_PRED: u8 = 4;

const B_DC_PRED: u8 = 0;
const B_TM_PRED: u8 = 1;
const B_VE_PRED: u8 = 2;
const B_HE_PRED: u8 = 3;
const B_LD_PRED: u8 = 4;
const B_RD_PRED: u8 = 5;
const B_VR_PRED: u8 = 6;
const B_VL_PRED: u8 = 7;
const B_HD_PRED: u8 = 8;
const B_HU_PRED: u8 = 9;

/// The sub-block mode tree (section 11.2): positive entries index the tree, others are
/// negated leaves.
const BMODE_TREE: [i8; 18] = [
    -(B_DC_PRED as i8),
    2,
    -(B_TM_PRED as i8),
    4,
    -(B_VE_PRED as i8),
    6,
    8,
    12,
    -(B_HE_PRED as i8),
    10,
    -(B_RD_PRED as i8),
    -(B_VR_PRED as i8),
    -(B_LD_PRED as i8),
    14,
    -(B_VL_PRED as i8),
    16,
    -(B_HD_PRED as i8),
    -(B_HU_PRED as i8),
];

fn read_tree(d: &mut BoolDecoder<'_>, tree: &[i8], probs: &[u8]) -> u8 {
    let mut index = 0usize;
    loop {
        let next = tree[index + usize::from(d.bit(probs[index >> 1]))];
        if next <= 0 {
            return (-next) as u8;
        }
        index = next as usize;
    }
}

// ---------------------------------------------------------------------------------------------
// Headers
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Quant {
    y_dc: i32,
    y_ac: i32,
    y2_dc: i32,
    y2_ac: i32,
    uv_dc: i32,
    uv_ac: i32,
}

#[derive(Clone, Copy, Default)]
struct FilterParams {
    /// 0 = no filtering for this macroblock.
    limit: i32,
    inner_limit: i32,
    hev_threshold: i32,
}

struct MacroblockInfo {
    segment: usize,
    is_4x4: bool,
    has_coefficients: bool,
}

type CoeffProbs = [[[[u8; 11]; 3]; 8]; 4];

const BANDS: [usize; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];
const ZIGZAG: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const CAT3: &[u8] = &[173, 148, 140];
const CAT4: &[u8] = &[176, 155, 140, 135];
const CAT5: &[u8] = &[180, 157, 141, 134, 130];
const CAT6: &[u8] = &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129];

/// Decodes a `VP8 ` chunk payload (a key frame). `reserve` is called before anything is
/// allocated, with the bytes its pixels take as RGBA and those of its sample planes.
pub(super) fn decode(
    data: &[u8],
    limits: &ResourceLimits,
    reserve: impl FnOnce(usize, usize),
) -> WebpResult<Frame> {
    if data.len() < 10 {
        return Err(webp_error("VP8 frame is too short"));
    }
    let tag = u32::from(data[0]) | (u32::from(data[1]) << 8) | (u32::from(data[2]) << 16);
    if tag & 1 != 0 {
        return Err(webp_error("VP8 data is not a key frame"));
    }
    if (tag >> 1) & 7 > 3 {
        return Err(webp_error("unknown VP8 profile"));
    }
    let first_partition_len = (tag >> 5) as usize;
    if data[3..6] != [0x9D, 0x01, 0x2A] {
        return Err(webp_error("bad VP8 start code"));
    }
    let width = u32::from(u16::from_le_bytes([data[6], data[7]]) & 0x3FFF);
    let height = u32::from(u16::from_le_bytes([data[8], data[9]]) & 0x3FFF);
    let rgba_len = limits
        .validate_image_dimensions(width, height)
        .map_err(limit_to_image_error)?;
    // 4:2:0 planes of whole macroblocks, and what is kept of each macroblock.
    let macroblocks = (width as usize).div_ceil(16) * (height as usize).div_ceil(16);
    reserve(
        rgba_len,
        macroblocks * (384 + std::mem::size_of::<MacroblockInfo>()),
    );
    let rest = &data[10..];
    let first = rest
        .get(..first_partition_len)
        .ok_or_else(|| webp_error("VP8 first partition is truncated"))?;
    let mut d = BoolDecoder::new(first);

    // Frame header (section 9.2 onwards).
    let _color_space = d.literal(1);
    let _clamping = d.literal(1);

    let mut segment_quant = [0i32; 4];
    let mut segment_filter = [0i32; 4];
    let mut segment_absolute = false;
    let mut segment_probs = [255u8; 3];
    let segmentation = d.literal(1) == 1;
    let mut update_map = false;
    if segmentation {
        update_map = d.literal(1) == 1;
        let update_data = d.literal(1) == 1;
        if update_data {
            segment_absolute = d.literal(1) == 1;
            for value in &mut segment_quant {
                *value = d.optional_signed(7);
            }
            for value in &mut segment_filter {
                *value = d.optional_signed(6);
            }
        }
        if update_map {
            for prob in &mut segment_probs {
                *prob = if d.bit(128) { d.literal(8) as u8 } else { 255 };
            }
        }
    }

    let simple_filter = d.literal(1) == 1;
    let filter_level = d.literal(6) as i32;
    let sharpness = d.literal(3) as i32;
    let mut ref_lf_delta = 0;
    let mut mode_lf_delta = 0;
    let lf_adjust = d.literal(1) == 1;
    if lf_adjust && d.literal(1) == 1 {
        for i in 0..4 {
            let value = d.optional_signed(6);
            if i == 0 {
                ref_lf_delta = value;
            }
        }
        for i in 0..4 {
            let value = d.optional_signed(6);
            if i == 0 {
                mode_lf_delta = value;
            }
        }
    }

    let partition_count = 1usize << d.literal(2);
    let base_q = d.literal(7) as i32;
    let y_dc_delta = d.optional_signed(4);
    let y2_dc_delta = d.optional_signed(4);
    let y2_ac_delta = d.optional_signed(4);
    let uv_dc_delta = d.optional_signed(4);
    let uv_ac_delta = d.optional_signed(4);
    let _refresh_entropy = d.literal(1);

    let mut probs: CoeffProbs = DEFAULT_COEFF_PROBS;
    for (i, block) in probs.iter_mut().enumerate() {
        for (j, band) in block.iter_mut().enumerate() {
            for (k, ctx) in band.iter_mut().enumerate() {
                for (l, prob) in ctx.iter_mut().enumerate() {
                    if d.bit(COEFF_UPDATE_PROBS[i][j][k][l]) {
                        *prob = d.literal(8) as u8;
                    }
                }
            }
        }
    }
    let skip_prob = if d.literal(1) == 1 {
        Some(d.literal(8) as u8)
    } else {
        None
    };

    // Token partitions follow the first partition: sizes (3 bytes each, little-endian) of all
    // but the last, then the partitions.
    let after_first = &rest[first_partition_len..];
    let sizes_len = 3 * (partition_count - 1);
    let sizes = after_first
        .get(..sizes_len)
        .ok_or_else(|| webp_error("VP8 partition table is truncated"))?;
    let mut partition_data = &after_first[sizes_len..];
    let mut partitions = Vec::with_capacity(partition_count);
    for i in 0..partition_count {
        let len = if i + 1 == partition_count {
            partition_data.len()
        } else {
            let s = &sizes[3 * i..3 * i + 3];
            (usize::from(s[0]) | (usize::from(s[1]) << 8) | (usize::from(s[2]) << 16))
                .min(partition_data.len())
        };
        partitions.push(BoolDecoder::new(&partition_data[..len]));
        partition_data = &partition_data[len..];
    }

    // Dequantization factors per segment (section 14.1).
    let mut quants = [Quant::default(); 4];
    for (segment, quant) in quants.iter_mut().enumerate() {
        let q = if segmentation {
            if segment_absolute {
                segment_quant[segment]
            } else {
                base_q + segment_quant[segment]
            }
        } else {
            base_q
        };
        let index = |delta: i32, max: i32| (q + delta).clamp(0, max) as usize;
        quant.y_dc = i32::from(DC_QUANT[index(y_dc_delta, 127)]);
        quant.y_ac = i32::from(AC_QUANT[index(0, 127)]);
        quant.y2_dc = i32::from(DC_QUANT[index(y2_dc_delta, 127)]) * 2;
        quant.y2_ac = ((i32::from(AC_QUANT[index(y2_ac_delta, 127)]) * 101_581) >> 16).max(8);
        quant.uv_dc = i32::from(DC_QUANT[index(uv_dc_delta, 117)]);
        quant.uv_ac = i32::from(AC_QUANT[index(uv_ac_delta, 127)]);
    }

    // Loop-filter strength per segment and per "uses 4x4 prediction" (section 15.1).
    let mut filters = [[FilterParams::default(); 2]; 4];
    for (segment, pair) in filters.iter_mut().enumerate() {
        let base = if segmentation {
            if segment_absolute {
                segment_filter[segment]
            } else {
                filter_level + segment_filter[segment]
            }
        } else {
            filter_level
        };
        for (is_4x4, params) in pair.iter_mut().enumerate() {
            let mut level = base;
            if lf_adjust {
                level += ref_lf_delta;
                if is_4x4 == 1 {
                    level += mode_lf_delta;
                }
            }
            let level = level.clamp(0, 63);
            if level == 0 {
                continue;
            }
            let mut inner = level;
            if sharpness > 0 {
                inner >>= if sharpness > 4 { 2 } else { 1 };
                inner = inner.min(9 - sharpness);
            }
            let inner = inner.max(1);
            *params = FilterParams {
                limit: 2 * level + inner,
                inner_limit: inner,
                hev_threshold: if level >= 40 {
                    2
                } else if level >= 15 {
                    1
                } else {
                    0
                },
            };
        }
    }

    let mb_w = (width as usize).div_ceil(16);
    let mb_h = (height as usize).div_ceil(16);
    let y_stride = mb_w * 16;
    let uv_stride = mb_w * 8;
    let mut frame = Frame {
        width,
        height,
        y: vec![0; y_stride * mb_h * 16],
        u: vec![0; uv_stride * mb_h * 8],
        v: vec![0; uv_stride * mb_h * 8],
        y_stride,
        uv_stride,
    };

    // Non-zero contexts: per 4x4 column above, and per row to the left.
    let mut top_nz_y = vec![false; mb_w * 4];
    let mut top_nz_u = vec![false; mb_w * 2];
    let mut top_nz_v = vec![false; mb_w * 2];
    let mut top_nz_dc = vec![false; mb_w];
    // Sub-block modes of the row of 4x4 blocks above, for mode contexts.
    let mut top_modes = vec![B_DC_PRED; mb_w * 4];
    let mut infos = Vec::with_capacity(mb_w * mb_h);

    for mb_y in 0..mb_h {
        let mut left_nz_y = [false; 4];
        let mut left_nz_u = [false; 2];
        let mut left_nz_v = [false; 2];
        let mut left_nz_dc = false;
        let mut left_modes = [B_DC_PRED; 4];
        let tokens = &mut partitions[mb_y % partition_count];
        for mb_x in 0..mb_w {
            // Macroblock header (section 19.3).
            let segment = if update_map {
                if d.bit(segment_probs[0]) {
                    2 + usize::from(d.bit(segment_probs[2]))
                } else {
                    usize::from(d.bit(segment_probs[1]))
                }
            } else {
                0
            };
            let skip = skip_prob.is_some_and(|p| d.bit(p));
            let y_mode = if !d.bit(145) {
                B_PRED
            } else if d.bit(156) {
                if d.bit(128) {
                    TM_PRED
                } else {
                    H_PRED
                }
            } else if d.bit(163) {
                V_PRED
            } else {
                DC_PRED
            };
            let mut sub_modes = [B_DC_PRED; 16];
            if y_mode == B_PRED {
                for by in 0..4 {
                    for bx in 0..4 {
                        let above = if by == 0 {
                            top_modes[mb_x * 4 + bx]
                        } else {
                            sub_modes[(by - 1) * 4 + bx]
                        };
                        let left = if bx == 0 {
                            left_modes[by]
                        } else {
                            sub_modes[by * 4 + bx - 1]
                        };
                        sub_modes[by * 4 + bx] = read_tree(
                            &mut d,
                            &BMODE_TREE,
                            &KF_BMODE_PROBS[usize::from(above)][usize::from(left)],
                        );
                    }
                }
            } else {
                let implied = match y_mode {
                    V_PRED => B_VE_PRED,
                    H_PRED => B_HE_PRED,
                    TM_PRED => B_TM_PRED,
                    _ => B_DC_PRED,
                };
                sub_modes = [implied; 16];
            }
            for i in 0..4 {
                top_modes[mb_x * 4 + i] = sub_modes[12 + i];
                left_modes[i] = sub_modes[i * 4 + 3];
            }
            let uv_mode = if !d.bit(142) {
                DC_PRED
            } else if !d.bit(114) {
                V_PRED
            } else if d.bit(183) {
                TM_PRED
            } else {
                H_PRED
            };

            // Residual coefficients (section 13).
            let quant = &quants[segment];
            let mut coeffs = [0i32; 384];
            let mut has_coefficients = false;
            if skip {
                for i in 0..4 {
                    top_nz_y[mb_x * 4 + i] = false;
                    left_nz_y[i] = false;
                }
                for i in 0..2 {
                    top_nz_u[mb_x * 2 + i] = false;
                    top_nz_v[mb_x * 2 + i] = false;
                    left_nz_u[i] = false;
                    left_nz_v[i] = false;
                }
                if y_mode != B_PRED {
                    top_nz_dc[mb_x] = false;
                    left_nz_dc = false;
                }
            } else {
                let (first_coeff, y_type) = if y_mode != B_PRED {
                    let mut dc = [0i32; 16];
                    let ctx = usize::from(top_nz_dc[mb_x]) + usize::from(left_nz_dc);
                    let nz = coefficients(
                        tokens,
                        &probs[1],
                        ctx,
                        (quant.y2_dc, quant.y2_ac),
                        0,
                        &mut dc,
                    );
                    top_nz_dc[mb_x] = nz > 0;
                    left_nz_dc = nz > 0;
                    inverse_wht(&dc, &mut coeffs);
                    (1, 0)
                } else {
                    (0, 3)
                };
                for by in 0..4 {
                    for bx in 0..4 {
                        let ctx = usize::from(top_nz_y[mb_x * 4 + bx]) + usize::from(left_nz_y[by]);
                        let block: &mut [i32; 16] = (&mut coeffs[(by * 4 + bx) * 16..][..16])
                            .try_into()
                            .unwrap_or_else(|_| unreachable!());
                        let nz = coefficients(
                            tokens,
                            &probs[y_type],
                            ctx,
                            (quant.y_dc, quant.y_ac),
                            first_coeff,
                            block,
                        );
                        let flag = nz > first_coeff;
                        top_nz_y[mb_x * 4 + bx] = flag;
                        left_nz_y[by] = flag;
                        // As the reference decoder counts it: AC data, or a non-zero DC (which
                        // may come from the Y2 block).
                        has_coefficients |= nz > 1 || block[0] != 0;
                    }
                }
                for (plane, top_nz, left_nz) in [
                    (0usize, &mut top_nz_u, &mut left_nz_u),
                    (1, &mut top_nz_v, &mut left_nz_v),
                ] {
                    for (by, left_flag) in left_nz.iter_mut().enumerate() {
                        for bx in 0..2 {
                            let ctx = usize::from(top_nz[mb_x * 2 + bx]) + usize::from(*left_flag);
                            let start = 256 + plane * 64 + (by * 2 + bx) * 16;
                            let block: &mut [i32; 16] = (&mut coeffs[start..][..16])
                                .try_into()
                                .unwrap_or_else(|_| unreachable!());
                            let nz = coefficients(
                                tokens,
                                &probs[2],
                                ctx,
                                (quant.uv_dc, quant.uv_ac),
                                0,
                                block,
                            );
                            top_nz[mb_x * 2 + bx] = nz > 0;
                            *left_flag = nz > 0;
                            has_coefficients |= nz > 1 || block[0] != 0;
                        }
                    }
                }
            }

            reconstruct_macroblock(
                &mut frame, mb_x, mb_y, mb_w, y_mode, &sub_modes, uv_mode, &coeffs,
            );
            infos.push(MacroblockInfo {
                segment,
                is_4x4: y_mode == B_PRED,
                has_coefficients,
            });
        }
        if d.truncated() || tokens.truncated() {
            return Err(webp_error("VP8 data is truncated"));
        }
    }

    // A frame-level strength of 0 turns the filter off, whatever the segments say.
    if filter_level > 0 {
        loop_filter(&mut frame, mb_w, mb_h, &infos, &filters, simple_filter);
    }
    Ok(frame)
}

/// Reads one block's coefficients (section 13.2), dequantized and in raster order; returns
/// the index after the last coefficient read (0 = none).
fn coefficients(
    d: &mut BoolDecoder<'_>,
    probs: &[[[u8; 11]; 3]; 8],
    ctx: usize,
    (dc_factor, ac_factor): (i32, i32),
    first: usize,
    out: &mut [i32; 16],
) -> usize {
    let mut n = first;
    let mut p = &probs[BANDS[n]][ctx];
    while n < 16 {
        if !d.bit(p[0]) {
            return n; // end of block
        }
        while !d.bit(p[1]) {
            n += 1;
            if n == 16 {
                return 16;
            }
            p = &probs[BANDS[n]][0];
        }
        let (value, next_ctx) = if !d.bit(p[2]) {
            (1, 1)
        } else {
            (large_value(d, p), 2)
        };
        let value = if d.bit(128) { -value } else { value };
        // Coefficients are 16-bit in the format; valid streams never wrap here.
        let factor = if n > 0 { ac_factor } else { dc_factor };
        out[ZIGZAG[n]] = i32::from(value.wrapping_mul(factor) as i16);
        n += 1;
        p = &probs[BANDS[n]][next_ctx];
    }
    16
}

fn large_value(d: &mut BoolDecoder<'_>, p: &[u8; 11]) -> i32 {
    if !d.bit(p[3]) {
        if !d.bit(p[4]) {
            2
        } else {
            3 + i32::from(d.bit(p[5]))
        }
    } else if !d.bit(p[6]) {
        if !d.bit(p[7]) {
            5 + i32::from(d.bit(159))
        } else {
            7 + 2 * i32::from(d.bit(165)) + i32::from(d.bit(145))
        }
    } else {
        let high = usize::from(d.bit(p[8]));
        let low = usize::from(d.bit(p[9 + high]));
        let category = 2 * high + low;
        let table = [CAT3, CAT4, CAT5, CAT6][category];
        let extra = table
            .iter()
            .fold(0, |value, &prob| value + value + i32::from(d.bit(prob)));
        extra + 3 + (8 << category)
    }
}

/// Inverse Walsh-Hadamard transform of the Y2 block into the DC of the 16 Y blocks.
fn inverse_wht(input: &[i32; 16], coeffs: &mut [i32; 384]) {
    let mut tmp = [0i32; 16];
    for i in 0..4 {
        let a0 = input[i] + input[12 + i];
        let a1 = input[4 + i] + input[8 + i];
        let a2 = input[4 + i] - input[8 + i];
        let a3 = input[i] - input[12 + i];
        tmp[i] = a0 + a1;
        tmp[8 + i] = a0 - a1;
        tmp[4 + i] = a3 + a2;
        tmp[12 + i] = a3 - a2;
    }
    for i in 0..4 {
        let dc = tmp[i * 4] + 3;
        let a0 = dc + tmp[3 + i * 4];
        let a1 = tmp[1 + i * 4] + tmp[2 + i * 4];
        let a2 = tmp[1 + i * 4] - tmp[2 + i * 4];
        let a3 = dc - tmp[3 + i * 4];
        let base = i * 64;
        coeffs[base] = i32::from(((a0 + a1) >> 3) as i16);
        coeffs[base + 16] = i32::from(((a3 + a2) >> 3) as i16);
        coeffs[base + 32] = i32::from(((a0 - a1) >> 3) as i16);
        coeffs[base + 48] = i32::from(((a3 - a2) >> 3) as i16);
    }
}

/// Adds the inverse DCT of `input` to the 4x4 block at `dst[offset..]` (section 14.3).
fn add_inverse_dct(input: &[i32], dst: &mut [u8], offset: usize, stride: usize) {
    if input.iter().all(|&c| c == 0) {
        return;
    }
    // Inputs fit 16 bits; 64-bit products keep corrupt data from overflowing.
    let mul1 = |a: i32| ((i64::from(a) * 20091) >> 16) as i32 + a;
    let mul2 = |a: i32| ((i64::from(a) * 35468) >> 16) as i32;
    let mut tmp = [0i32; 16];
    for i in 0..4 {
        let a = input[i] + input[8 + i];
        let b = input[i] - input[8 + i];
        let c = mul2(input[4 + i]) - mul1(input[12 + i]);
        let d = mul1(input[4 + i]) + mul2(input[12 + i]);
        tmp[i * 4] = a + d;
        tmp[i * 4 + 1] = b + c;
        tmp[i * 4 + 2] = b - c;
        tmp[i * 4 + 3] = a - d;
    }
    for i in 0..4 {
        let dc = tmp[i] + 4;
        let a = dc + tmp[8 + i];
        let b = dc - tmp[8 + i];
        let c = mul2(tmp[4 + i]) - mul1(tmp[12 + i]);
        let d = mul1(tmp[4 + i]) + mul2(tmp[12 + i]);
        let row = offset + i * stride;
        for (x, value) in [a + d, b + c, b - c, a - d].into_iter().enumerate() {
            let pixel = &mut dst[row + x];
            *pixel = (i32::from(*pixel) + (value >> 3)).clamp(0, 255) as u8;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Prediction and reconstruction (section 12)
// ---------------------------------------------------------------------------------------------

/// The pixels a block is predicted from, with VP8's stand-ins outside the frame: 127 above,
/// 129 to the left.
struct Edges {
    top: [u8; 20],
    left: [u8; 16],
    top_left: u8,
    has_top: bool,
    has_left: bool,
}

/// Gathers the edges of the `size`-pixel square at (`x`, `y`) of a plane; `top_right` more
/// pixels of the row above are included when available.
fn plane_edges(
    plane: &[u8],
    stride: usize,
    x: usize,
    y: usize,
    size: usize,
    has_top: bool,
    has_left: bool,
) -> Edges {
    let mut edges = Edges {
        top: [127; 20],
        left: [129; 16],
        top_left: if has_top {
            if has_left {
                plane[(y - 1) * stride + x - 1]
            } else {
                129
            }
        } else {
            127
        },
        has_top,
        has_left,
    };
    if has_top {
        edges.top[..size].copy_from_slice(&plane[(y - 1) * stride + x..][..size]);
    }
    if has_left {
        for (i, value) in edges.left[..size].iter_mut().enumerate() {
            *value = plane[(y + i) * stride + x - 1];
        }
    }
    edges
}

fn avg2(a: u8, b: u8) -> u8 {
    ((u16::from(a) + u16::from(b) + 1) >> 1) as u8
}

fn avg3(a: u8, b: u8, c: u8) -> u8 {
    ((u16::from(a) + 2 * u16::from(b) + u16::from(c) + 2) >> 2) as u8
}

/// Predicts a `size` x `size` block with a whole-block mode (16x16 luma or 8x8 chroma).
fn predict_block(mode: u8, edges: &Edges, size: usize, out: &mut [u8]) {
    match mode {
        V_PRED => {
            for row in out.chunks_exact_mut(size) {
                row.copy_from_slice(&edges.top[..size]);
            }
        }
        H_PRED => {
            for (row, &left) in out.chunks_exact_mut(size).zip(&edges.left) {
                row.fill(left);
            }
        }
        TM_PRED => {
            for (y, row) in out.chunks_exact_mut(size).enumerate() {
                for (x, pixel) in row.iter_mut().enumerate() {
                    *pixel = (i32::from(edges.left[y]) + i32::from(edges.top[x])
                        - i32::from(edges.top_left))
                    .clamp(0, 255) as u8;
                }
            }
        }
        _ => {
            let shift = size.trailing_zeros();
            let top: u32 = edges.top[..size].iter().map(|&v| u32::from(v)).sum();
            let left: u32 = edges.left[..size].iter().map(|&v| u32::from(v)).sum();
            let value = match (edges.has_top, edges.has_left) {
                (true, true) => (top + left + size as u32) >> (shift + 1),
                (true, false) => (top + (size as u32 >> 1)) >> shift,
                (false, true) => (left + (size as u32 >> 1)) >> shift,
                (false, false) => 128,
            };
            out.fill(value as u8);
        }
    }
}

/// Predicts a 4x4 luma sub-block; `top` holds 8 pixels (4 above, 4 above-right), `left` 4.
fn predict_subblock(mode: u8, top: &[u8; 8], left: &[u8; 4], top_left: u8, out: &mut [u8; 16]) {
    let (a, b, c, d, e, f, g, h) = (
        top[0], top[1], top[2], top[3], top[4], top[5], top[6], top[7],
    );
    let (i, j, k, l) = (left[0], left[1], left[2], left[3]);
    let x = top_left;
    let mut set = |px: usize, py: usize, value: u8| out[py * 4 + px] = value;
    match mode {
        B_VE_PRED => {
            let row = [avg3(x, a, b), avg3(a, b, c), avg3(b, c, d), avg3(c, d, e)];
            for py in 0..4 {
                for (px, &value) in row.iter().enumerate() {
                    set(px, py, value);
                }
            }
        }
        B_HE_PRED => {
            let column = [avg3(x, i, j), avg3(i, j, k), avg3(j, k, l), avg3(k, l, l)];
            for (py, &value) in column.iter().enumerate() {
                for px in 0..4 {
                    set(px, py, value);
                }
            }
        }
        B_TM_PRED => {
            for (py, &l) in left.iter().enumerate() {
                for (px, &t) in top[..4].iter().enumerate() {
                    let value = i32::from(l) + i32::from(t) - i32::from(x);
                    set(px, py, value.clamp(0, 255) as u8);
                }
            }
        }
        B_LD_PRED => {
            set(0, 0, avg3(a, b, c));
            let v = avg3(b, c, d);
            set(1, 0, v);
            set(0, 1, v);
            let v = avg3(c, d, e);
            set(2, 0, v);
            set(1, 1, v);
            set(0, 2, v);
            let v = avg3(d, e, f);
            set(3, 0, v);
            set(2, 1, v);
            set(1, 2, v);
            set(0, 3, v);
            let v = avg3(e, f, g);
            set(3, 1, v);
            set(2, 2, v);
            set(1, 3, v);
            let v = avg3(f, g, h);
            set(3, 2, v);
            set(2, 3, v);
            set(3, 3, avg3(g, h, h));
        }
        B_RD_PRED => {
            set(0, 3, avg3(j, k, l));
            let v = avg3(i, j, k);
            set(1, 3, v);
            set(0, 2, v);
            let v = avg3(x, i, j);
            set(2, 3, v);
            set(1, 2, v);
            set(0, 1, v);
            let v = avg3(a, x, i);
            set(3, 3, v);
            set(2, 2, v);
            set(1, 1, v);
            set(0, 0, v);
            let v = avg3(b, a, x);
            set(3, 2, v);
            set(2, 1, v);
            set(1, 0, v);
            let v = avg3(c, b, a);
            set(3, 1, v);
            set(2, 0, v);
            set(3, 0, avg3(d, c, b));
        }
        B_VR_PRED => {
            let v = avg2(x, a);
            set(0, 0, v);
            set(1, 2, v);
            let v = avg2(a, b);
            set(1, 0, v);
            set(2, 2, v);
            let v = avg2(b, c);
            set(2, 0, v);
            set(3, 2, v);
            set(3, 0, avg2(c, d));
            set(0, 3, avg3(k, j, i));
            set(0, 2, avg3(j, i, x));
            let v = avg3(i, x, a);
            set(0, 1, v);
            set(1, 3, v);
            let v = avg3(x, a, b);
            set(1, 1, v);
            set(2, 3, v);
            let v = avg3(a, b, c);
            set(2, 1, v);
            set(3, 3, v);
            set(3, 1, avg3(b, c, d));
        }
        B_VL_PRED => {
            set(0, 0, avg2(a, b));
            let v = avg2(b, c);
            set(1, 0, v);
            set(0, 2, v);
            let v = avg2(c, d);
            set(2, 0, v);
            set(1, 2, v);
            let v = avg2(d, e);
            set(3, 0, v);
            set(2, 2, v);
            set(0, 1, avg3(a, b, c));
            let v = avg3(b, c, d);
            set(1, 1, v);
            set(0, 3, v);
            let v = avg3(c, d, e);
            set(2, 1, v);
            set(1, 3, v);
            let v = avg3(d, e, f);
            set(3, 1, v);
            set(2, 3, v);
            set(3, 2, avg3(e, f, g));
            set(3, 3, avg3(f, g, h));
        }
        B_HD_PRED => {
            let v = avg2(i, x);
            set(0, 0, v);
            set(2, 1, v);
            let v = avg2(j, i);
            set(0, 1, v);
            set(2, 2, v);
            let v = avg2(k, j);
            set(0, 2, v);
            set(2, 3, v);
            set(0, 3, avg2(l, k));
            set(3, 0, avg3(a, b, c));
            set(2, 0, avg3(x, a, b));
            let v = avg3(i, x, a);
            set(1, 0, v);
            set(3, 1, v);
            let v = avg3(j, i, x);
            set(1, 1, v);
            set(3, 2, v);
            let v = avg3(k, j, i);
            set(1, 2, v);
            set(3, 3, v);
            set(1, 3, avg3(l, k, j));
        }
        B_HU_PRED => {
            set(0, 0, avg2(i, j));
            let v = avg2(j, k);
            set(2, 0, v);
            set(0, 1, v);
            let v = avg2(k, l);
            set(2, 1, v);
            set(0, 2, v);
            set(1, 0, avg3(i, j, k));
            let v = avg3(j, k, l);
            set(3, 0, v);
            set(1, 1, v);
            let v = avg3(k, l, l);
            set(3, 1, v);
            set(1, 2, v);
            for (px, py) in [(3, 2), (2, 2), (0, 3), (1, 3), (2, 3), (3, 3)] {
                set(px, py, l);
            }
        }
        _ => {
            let sum: u32 = top[..4].iter().chain(left).map(|&v| u32::from(v)).sum();
            out.fill(((sum + 4) >> 3) as u8);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn reconstruct_macroblock(
    frame: &mut Frame,
    mb_x: usize,
    mb_y: usize,
    mb_w: usize,
    y_mode: u8,
    sub_modes: &[u8; 16],
    uv_mode: u8,
    coeffs: &[i32; 384],
) {
    let has_top = mb_y > 0;
    let has_left = mb_x > 0;
    let stride = frame.y_stride;
    let x0 = mb_x * 16;
    let y0 = mb_y * 16;

    if y_mode == B_PRED {
        // Pixels above and to the right of the macroblock, shared by its right column.
        let top_right: [u8; 4] = if !has_top {
            [127; 4]
        } else if mb_x + 1 < mb_w {
            let start = (y0 - 1) * stride + x0 + 16;
            frame.y[start..start + 4].try_into().unwrap_or([127; 4])
        } else {
            [frame.y[(y0 - 1) * stride + x0 + 15]; 4]
        };
        for by in 0..4 {
            for bx in 0..4 {
                let px = x0 + bx * 4;
                let py = y0 + by * 4;
                let block_has_top = has_top || by > 0;
                let block_has_left = has_left || bx > 0;
                let mut top = [127u8; 8];
                if block_has_top {
                    top[..4].copy_from_slice(&frame.y[(py - 1) * stride + px..][..4]);
                    // The right column uses the macroblock's top-right pixels on every row.
                    if bx == 3 {
                        top[4..].copy_from_slice(&top_right);
                    } else {
                        top[4..].copy_from_slice(&frame.y[(py - 1) * stride + px + 4..][..4]);
                    }
                }
                let mut left = [129u8; 4];
                if block_has_left {
                    for (i, value) in left.iter_mut().enumerate() {
                        *value = frame.y[(py + i) * stride + px - 1];
                    }
                }
                let top_left = if block_has_top {
                    if block_has_left {
                        frame.y[(py - 1) * stride + px - 1]
                    } else {
                        129
                    }
                } else {
                    127
                };
                let mut predicted = [0u8; 16];
                predict_subblock(
                    sub_modes[by * 4 + bx],
                    &top,
                    &left,
                    top_left,
                    &mut predicted,
                );
                for row in 0..4 {
                    frame.y[(py + row) * stride + px..][..4]
                        .copy_from_slice(&predicted[row * 4..row * 4 + 4]);
                }
                add_inverse_dct(
                    &coeffs[(by * 4 + bx) * 16..][..16],
                    &mut frame.y,
                    py * stride + px,
                    stride,
                );
            }
        }
    } else {
        let edges = plane_edges(&frame.y, stride, x0, y0, 16, has_top, has_left);
        let mut predicted = [0u8; 256];
        predict_block(y_mode, &edges, 16, &mut predicted);
        for row in 0..16 {
            frame.y[(y0 + row) * stride + x0..][..16]
                .copy_from_slice(&predicted[row * 16..row * 16 + 16]);
        }
        for block in 0..16 {
            let (bx, by) = (block % 4, block / 4);
            add_inverse_dct(
                &coeffs[block * 16..][..16],
                &mut frame.y,
                (y0 + by * 4) * stride + x0 + bx * 4,
                stride,
            );
        }
    }

    let uv_stride = frame.uv_stride;
    let (cx, cy) = (mb_x * 8, mb_y * 8);
    for (index, plane) in [&mut frame.u, &mut frame.v].into_iter().enumerate() {
        let edges = plane_edges(plane, uv_stride, cx, cy, 8, has_top, has_left);
        let mut predicted = [0u8; 64];
        predict_block(uv_mode, &edges, 8, &mut predicted);
        for row in 0..8 {
            plane[(cy + row) * uv_stride + cx..][..8]
                .copy_from_slice(&predicted[row * 8..row * 8 + 8]);
        }
        for block in 0..4 {
            let (bx, by) = (block % 2, block / 2);
            add_inverse_dct(
                &coeffs[256 + index * 64 + block * 16..][..16],
                plane,
                (cy + by * 4) * uv_stride + cx + bx * 4,
                uv_stride,
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Loop filter (section 15)
// ---------------------------------------------------------------------------------------------

fn clip_signed(value: i32) -> i32 {
    value.clamp(-128, 127)
}

fn clip_pixel(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

/// A view of the 8 pixels across an edge at `pos`, `step` apart (p3..p0 | q0..q3).
struct Edge<'a> {
    plane: &'a mut [u8],
    pos: usize,
    step: usize,
}

impl Edge<'_> {
    fn at(&self, offset: isize) -> i32 {
        i32::from(self.plane[(self.pos as isize + offset * self.step as isize) as usize])
    }

    fn set(&mut self, offset: isize, value: u8) {
        self.plane[(self.pos as isize + offset * self.step as isize) as usize] = value;
    }

    fn simple_needs_filter(&self, threshold: i32) -> bool {
        4 * (self.at(-1) - self.at(0)).abs() + (self.at(-2) - self.at(1)).abs() <= threshold
    }

    fn needs_filter(&self, threshold: i32, inner: i32) -> bool {
        let (p3, p2, p1, p0) = (self.at(-4), self.at(-3), self.at(-2), self.at(-1));
        let (q0, q1, q2, q3) = (self.at(0), self.at(1), self.at(2), self.at(3));
        4 * (p0 - q0).abs() + (p1 - q1).abs() <= threshold
            && (p3 - p2).abs() <= inner
            && (p2 - p1).abs() <= inner
            && (p1 - p0).abs() <= inner
            && (q3 - q2).abs() <= inner
            && (q2 - q1).abs() <= inner
            && (q1 - q0).abs() <= inner
    }

    fn high_edge_variance(&self, threshold: i32) -> bool {
        (self.at(-2) - self.at(-1)).abs() > threshold || (self.at(1) - self.at(0)).abs() > threshold
    }

    /// Adjusts p0 and q0 (the "common adjustment" using the outer taps).
    fn filter2(&mut self) {
        let (p1, p0, q0, q1) = (self.at(-2), self.at(-1), self.at(0), self.at(1));
        let a = 3 * (q0 - p0) + clip_signed(p1 - q1);
        let a1 = ((a + 4) >> 3).clamp(-16, 15);
        let a2 = ((a + 3) >> 3).clamp(-16, 15);
        self.set(-1, clip_pixel(p0 + a2));
        self.set(0, clip_pixel(q0 - a1));
    }

    /// Inner-edge filter: adjusts p1, p0, q0 and q1.
    fn filter4(&mut self) {
        let (p1, p0, q0, q1) = (self.at(-2), self.at(-1), self.at(0), self.at(1));
        let a = 3 * (q0 - p0);
        let a1 = ((a + 4) >> 3).clamp(-16, 15);
        let a2 = ((a + 3) >> 3).clamp(-16, 15);
        let a3 = (a1 + 1) >> 1;
        self.set(-2, clip_pixel(p1 + a3));
        self.set(-1, clip_pixel(p0 + a2));
        self.set(0, clip_pixel(q0 - a1));
        self.set(1, clip_pixel(q1 - a3));
    }

    /// Macroblock-edge filter: adjusts three pixels on each side.
    fn filter6(&mut self) {
        let (p2, p1, p0) = (self.at(-3), self.at(-2), self.at(-1));
        let (q0, q1, q2) = (self.at(0), self.at(1), self.at(2));
        let a = clip_signed(3 * (q0 - p0) + clip_signed(p1 - q1));
        let a1 = (27 * a + 63) >> 7;
        let a2 = (18 * a + 63) >> 7;
        let a3 = (9 * a + 63) >> 7;
        self.set(-3, clip_pixel(p2 + a3));
        self.set(-2, clip_pixel(p1 + a2));
        self.set(-1, clip_pixel(p0 + a1));
        self.set(0, clip_pixel(q0 - a1));
        self.set(1, clip_pixel(q1 - a2));
        self.set(2, clip_pixel(q2 - a3));
    }
}

/// Filters `count` edge positions starting at `start`: each edge runs across `step`, and
/// successive positions are `advance` apart.
#[allow(clippy::too_many_arguments)]
fn filter_edges(
    plane: &mut [u8],
    start: usize,
    step: usize,
    advance: usize,
    count: usize,
    params: &FilterParams,
    limit: i32,
    macroblock_edge: bool,
) {
    let threshold = 2 * limit + 1;
    for i in 0..count {
        let mut edge = Edge {
            plane: &mut *plane,
            pos: start + i * advance,
            step,
        };
        if edge.needs_filter(threshold, params.inner_limit) {
            if edge.high_edge_variance(params.hev_threshold) {
                edge.filter2();
            } else if macroblock_edge {
                edge.filter6();
            } else {
                edge.filter4();
            }
        }
    }
}

fn simple_filter_edges(plane: &mut [u8], start: usize, step: usize, advance: usize, limit: i32) {
    let threshold = 2 * limit + 1;
    for i in 0..16 {
        let mut edge = Edge {
            plane: &mut *plane,
            pos: start + i * advance,
            step,
        };
        if edge.simple_needs_filter(threshold) {
            edge.filter2();
        }
    }
}

fn loop_filter(
    frame: &mut Frame,
    mb_w: usize,
    mb_h: usize,
    infos: &[MacroblockInfo],
    filters: &[[FilterParams; 2]; 4],
    simple: bool,
) {
    let ys = frame.y_stride;
    let uvs = frame.uv_stride;
    for mb_y in 0..mb_h {
        for mb_x in 0..mb_w {
            let info = &infos[mb_y * mb_w + mb_x];
            let params = filters[info.segment][usize::from(info.is_4x4)];
            if params.limit == 0 {
                continue;
            }
            let inner = info.is_4x4 || info.has_coefficients;
            let y_origin = mb_y * 16 * ys + mb_x * 16;
            let uv_origin = mb_y * 8 * uvs + mb_x * 8;
            let edge_limit = params.limit + 4;
            if simple {
                if mb_x > 0 {
                    simple_filter_edges(&mut frame.y, y_origin, 1, ys, edge_limit);
                }
                if inner {
                    for i in 1..4 {
                        simple_filter_edges(&mut frame.y, y_origin + 4 * i, 1, ys, params.limit);
                    }
                }
                if mb_y > 0 {
                    simple_filter_edges(&mut frame.y, y_origin, ys, 1, edge_limit);
                }
                if inner {
                    for i in 1..4 {
                        simple_filter_edges(
                            &mut frame.y,
                            y_origin + 4 * i * ys,
                            ys,
                            1,
                            params.limit,
                        );
                    }
                }
                continue;
            }
            if mb_x > 0 {
                filter_edges(&mut frame.y, y_origin, 1, ys, 16, &params, edge_limit, true);
                filter_edges(
                    &mut frame.u,
                    uv_origin,
                    1,
                    uvs,
                    8,
                    &params,
                    edge_limit,
                    true,
                );
                filter_edges(
                    &mut frame.v,
                    uv_origin,
                    1,
                    uvs,
                    8,
                    &params,
                    edge_limit,
                    true,
                );
            }
            if inner {
                for i in 1..4 {
                    filter_edges(
                        &mut frame.y,
                        y_origin + 4 * i,
                        1,
                        ys,
                        16,
                        &params,
                        params.limit,
                        false,
                    );
                }
                filter_edges(
                    &mut frame.u,
                    uv_origin + 4,
                    1,
                    uvs,
                    8,
                    &params,
                    params.limit,
                    false,
                );
                filter_edges(
                    &mut frame.v,
                    uv_origin + 4,
                    1,
                    uvs,
                    8,
                    &params,
                    params.limit,
                    false,
                );
            }
            if mb_y > 0 {
                filter_edges(&mut frame.y, y_origin, ys, 1, 16, &params, edge_limit, true);
                filter_edges(
                    &mut frame.u,
                    uv_origin,
                    uvs,
                    1,
                    8,
                    &params,
                    edge_limit,
                    true,
                );
                filter_edges(
                    &mut frame.v,
                    uv_origin,
                    uvs,
                    1,
                    8,
                    &params,
                    edge_limit,
                    true,
                );
            }
            if inner {
                for i in 1..4 {
                    filter_edges(
                        &mut frame.y,
                        y_origin + 4 * i * ys,
                        ys,
                        1,
                        16,
                        &params,
                        params.limit,
                        false,
                    );
                }
                filter_edges(
                    &mut frame.u,
                    uv_origin + 4 * uvs,
                    uvs,
                    1,
                    8,
                    &params,
                    params.limit,
                    false,
                );
                filter_edges(
                    &mut frame.v,
                    uv_origin + 4 * uvs,
                    uvs,
                    1,
                    8,
                    &params,
                    params.limit,
                    false,
                );
            }
        }
    }
}
