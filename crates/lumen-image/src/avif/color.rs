//! From AV1 sample planes to RGBA8: chroma upsampling, range and matrix coefficients.

use lumen_av1::{ColorInfo, Picture, SampleFormat, SamplePlanes};
use lumen_error::LumenError;

use super::avif_error;

/// Fraction bits of the fixed-point coefficients.
const BITS: i32 = 16;

/// How the three planes of a picture turn into red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Matrix {
    /// The planes are green, blue and red.
    Identity,
    /// `Y`, `Cb`, `Cr` with these luma weights of red and blue.
    Luma { kr: f64, kb: f64 },
    /// `Y`, `Cg`, `Co`.
    YCgCo,
}

/// Chromaticities `[red, green, blue, white]` of ITU-T H.273 color primaries.
fn primaries(code: u16) -> Option<[(f64, f64); 4]> {
    const D65: (f64, f64) = (0.3127, 0.3290);
    const C: (f64, f64) = (0.310, 0.316);
    Some(match code {
        1 => [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06), D65],
        4 => [(0.67, 0.33), (0.21, 0.71), (0.14, 0.08), C],
        5 => [(0.64, 0.33), (0.29, 0.60), (0.15, 0.06), D65],
        6 | 7 => [(0.630, 0.340), (0.310, 0.595), (0.155, 0.070), D65],
        8 => [(0.681, 0.319), (0.243, 0.692), (0.145, 0.049), C],
        9 => [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046), D65],
        11 => [
            (0.680, 0.320),
            (0.265, 0.690),
            (0.150, 0.060),
            (0.314, 0.351),
        ],
        12 => [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060), D65],
        22 => [(0.630, 0.340), (0.295, 0.605), (0.155, 0.077), D65],
        _ => return None,
    })
}

/// The luma weights of red and blue that follow from the color primaries (H.273, matrix 12).
fn derived_weights(code: u16) -> Option<(f64, f64)> {
    let [r, g, b, w] = primaries(code)?;
    let z = |(x, y): (f64, f64)| 1.0 - x - y;
    let (zr, zg, zb, zw) = (z(r), z(g), z(b), z(w));
    let common =
        r.0 * (g.1 * zb - b.1 * zg) + g.0 * (b.1 * zr - r.1 * zb) + b.0 * (r.1 * zg - g.1 * zr);
    let kr = r.1
        * (w.0 * (g.1 * zb - b.1 * zg)
            + w.1 * (b.0 * zg - g.0 * zb)
            + zw * (g.0 * b.1 - b.0 * g.1))
        / (w.1 * common);
    let kb = b.1
        * (w.0 * (r.1 * zg - g.1 * zr)
            + w.1 * (g.0 * zr - r.0 * zg)
            + zw * (r.0 * g.1 - g.0 * r.1))
        / (w.1 * common);
    Some((kr, kb))
}

fn matrix(color: ColorInfo, format: SampleFormat) -> Result<Matrix, LumenError> {
    let luma = |kr, kb| Ok(Matrix::Luma { kr, kb });
    match color.matrix {
        // The planes are samples of the same kind: none can be smaller than the others.
        0 if format.subsampling_x || format.subsampling_y => Err(avif_error(
            "identity matrix coefficients need chroma planes of full size",
        )),
        0 => Ok(Matrix::Identity),
        1 => luma(0.2126, 0.0722),
        4 => luma(0.30, 0.11),
        // Unspecified: taken as BT.601, as AVIF readers do.
        2 | 5 | 6 => luma(0.299, 0.114),
        7 => luma(0.212, 0.087),
        8 => Ok(Matrix::YCgCo),
        9 => luma(0.2627, 0.0593),
        12 => {
            // Unspecified primaries are taken as BT.709.
            let code = if color.primaries == 2 {
                1
            } else {
                color.primaries
            };
            let (kr, kb) =
                derived_weights(code).ok_or_else(|| avif_error("unknown AVIF color primaries"))?;
            luma(kr, kb)
        }
        other => Err(avif_error(format!(
            "AVIF matrix coefficients {other} are not supported"
        ))),
    }
}

/// Fixed-point steps from samples to 8 bits.
#[derive(Debug, Clone, Copy)]
struct Converter {
    /// What black is coded as, and gray in the chroma planes.
    black: i32,
    gray: i32,
    luma: i32,
    /// What each chroma sample adds to red, green and blue.
    u: [i32; 3],
    v: [i32; 3],
    identity: bool,
}

impl Converter {
    fn new(color: ColorInfo, format: SampleFormat) -> Result<Self, LumenError> {
        // Without chroma planes the matrix changes nothing.
        let matrix = if format.monochrome {
            Matrix::Luma { kr: 0.0, kb: 0.0 }
        } else {
            matrix(color, format)?
        };
        let shift = format.bit_depth - 8;
        let one = 255.0 * f64::from(1 << BITS);
        let full = f64::from((1i32 << format.bit_depth) - 1);
        let (black, luma, chroma) = if color.full_range {
            (0, one / full, one / full)
        } else {
            (
                16 << shift,
                one / f64::from(219 << shift),
                one / f64::from(224 << shift),
            )
        };
        let fixed = |factors: [f64; 3]| factors.map(|factor| (factor * chroma).round() as i32);
        let (u, v) = match matrix {
            Matrix::Identity => ([0; 3], [0; 3]),
            Matrix::YCgCo => (fixed([-1.0, 1.0, -1.0]), fixed([1.0, 0.0, -1.0])),
            Matrix::Luma { kr, kb } => {
                let kg = 1.0 - kr - kb;
                let (to_red, to_blue) = (2.0 * (1.0 - kr), 2.0 * (1.0 - kb));
                (
                    fixed([0.0, -kb * to_blue / kg, to_blue]),
                    fixed([to_red, -kr * to_red / kg, 0.0]),
                )
            }
        };
        Ok(Self {
            black,
            gray: 128 << shift,
            luma: luma.round() as i32,
            u,
            v,
            identity: matrix == Matrix::Identity,
        })
    }

    /// A sample of a luma plane, or of any plane of an identity picture, in 8 bits.
    fn level(&self, sample: i32) -> u8 {
        clip((sample - self.black) * self.luma)
    }

    fn rgb(&self, y: i32, u: i32, v: i32) -> [u8; 3] {
        if self.identity {
            return [self.level(v), self.level(y), self.level(u)];
        }
        let y = (y - self.black) * self.luma;
        let (u, v) = (u - self.gray, v - self.gray);
        [0, 1, 2].map(|c| clip(y + u * self.u[c] + v * self.v[c]))
    }
}

/// Rounds a fixed-point value to 8 bits.
fn clip(value: i32) -> u8 {
    ((value + (1 << (BITS - 1))) >> BITS).clamp(0, 255) as u8
}

/// Writes into `out` the chroma row that goes with luma row `y`, one sample per luma sample.
/// Subsampled chroma lies midway between luma samples and is interpolated linearly.
fn upsample_row<S: Copy + Into<i32>>(
    plane: &[S],
    (chroma_w, chroma_h): (usize, usize),
    format: SampleFormat,
    y: usize,
    out: &mut [i32],
) {
    let row = |r: usize| &plane[r * chroma_w..(r + 1) * chroma_w];
    // The row nearer to the luma row weighs three times the other one.
    let (near, far) = if format.subsampling_y {
        let near = y / 2;
        let far = if y.is_multiple_of(2) {
            near.saturating_sub(1)
        } else {
            (near + 1).min(chroma_h - 1)
        };
        (row(near), row(far))
    } else {
        (row(y), row(y))
    };
    if !format.subsampling_x {
        for ((out, &near), &far) in out.iter_mut().zip(near).zip(far) {
            *out = (3 * near.into() + far.into() + 2) >> 2;
        }
        return;
    }
    let column = |x: usize| 3 * near[x].into() + far[x].into();
    let mut before = column(0);
    let mut here = before;
    for (x, pair) in out.chunks_mut(2).enumerate() {
        let after = if x + 1 < chroma_w {
            column(x + 1)
        } else {
            here
        };
        pair[0] = (3 * here + before + 8) >> 4;
        if let Some(second) = pair.get_mut(1) {
            *second = (3 * here + after + 8) >> 4;
        }
        (before, here) = (here, after);
    }
}

fn convert<S: Copy + Into<i32>>(
    planes: &[Vec<S>],
    (width, height): (usize, usize),
    format: SampleFormat,
    converter: &Converter,
    out: &mut Vec<u8>,
) {
    let chroma_size = format.chroma_size(width, height);
    let mut chroma = [vec![converter.gray; width], vec![converter.gray; width]];
    for (y, luma) in planes[0].chunks_exact(width).enumerate() {
        if format.monochrome {
            for &sample in luma {
                let level = converter.level(sample.into());
                out.extend_from_slice(&[level, level, level, 255]);
            }
            continue;
        }
        for (row, plane) in chroma.iter_mut().zip(&planes[1..]) {
            upsample_row(plane, chroma_size, format, y, row);
        }
        for ((&sample, &u), &v) in luma.iter().zip(&chroma[0]).zip(&chroma[1]) {
            let [r, g, b] = converter.rgb(sample.into(), u, v);
            out.extend_from_slice(&[r, g, b, 255]);
        }
    }
}

/// The opaque RGBA8 pixels of `picture`.
pub(super) fn to_rgba(picture: &Picture, color: ColorInfo) -> Result<Vec<u8>, LumenError> {
    let converter = Converter::new(color, picture.format)?;
    let size = (picture.width as usize, picture.height as usize);
    let mut out = Vec::with_capacity(size.0 * size.1 * 4);
    match &picture.planes {
        SamplePlanes::U8(planes) => convert(planes, size, picture.format, &converter, &mut out),
        SamplePlanes::U16(planes) => convert(planes, size, picture.format, &converter, &mut out),
    }
    Ok(out)
}

/// Sets the alpha of the `width` x `height` pixels of `rgba` from the luma plane of `alpha`,
/// which is stretched if its size differs.
pub(super) fn apply_alpha(
    rgba: &mut [u8],
    (width, height): (usize, usize),
    alpha: &Picture,
    color: ColorInfo,
) -> Result<(), LumenError> {
    let format = SampleFormat {
        monochrome: true,
        ..alpha.format
    };
    let converter = Converter::new(color, format)?;
    let (alpha_w, alpha_h) = (alpha.width as usize, alpha.height as usize);
    let sample = |index: usize| match &alpha.planes {
        SamplePlanes::U8(planes) => i32::from(planes[0][index]),
        SamplePlanes::U16(planes) => i32::from(planes[0][index]),
    };
    for (y, row) in rgba.chunks_exact_mut(width * 4).enumerate() {
        let start = y * alpha_h / height * alpha_w;
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel[3] = converter.level(sample(start + x * alpha_w / width));
        }
    }
    Ok(())
}

/// Divides the colors of `rgba` by their alpha: they were stored multiplied by it.
pub(super) fn unpremultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = (u32::from(*channel) * 255 + alpha / 2)
                .checked_div(alpha)
                .unwrap_or(0)
                .min(255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn format(bit_depth: u8, sub_x: bool, sub_y: bool) -> SampleFormat {
        SampleFormat {
            bit_depth,
            monochrome: false,
            subsampling_x: sub_x,
            subsampling_y: sub_y,
        }
    }

    fn color(matrix: u16, full_range: bool) -> ColorInfo {
        ColorInfo {
            primaries: 1,
            matrix,
            full_range,
        }
    }

    /// The color of one pixel of samples `y`, `u`, `v`.
    fn pixel(color: ColorInfo, bit_depth: u8, [y, u, v]: [i32; 3]) -> [u8; 3] {
        Converter::new(color, format(bit_depth, false, false))
            .expect("known matrix")
            .rgb(y, u, v)
    }

    /// Codes a color the way an encoder does, straight from the definitions of H.273.
    fn code(rgb: [f64; 3], (kr, kb): (f64, f64), full: bool, depth: u8) -> [i32; 3] {
        let [r, g, b] = rgb.map(|c| c / 255.0);
        let y = kr * r + (1.0 - kr - kb) * g + kb * b;
        let (cb, cr) = ((b - y) / (2.0 * (1.0 - kb)), (r - y) / (2.0 * (1.0 - kr)));
        let scale = f64::from(1i32 << (depth - 8));
        let max = f64::from((1i32 << depth) - 1);
        let quantized = if full {
            [y * max, cb * max + 128.0 * scale, cr * max + 128.0 * scale]
        } else {
            [
                (219.0 * y + 16.0) * scale,
                (224.0 * cb + 128.0) * scale,
                (224.0 * cr + 128.0) * scale,
            ]
        };
        quantized.map(|sample| (sample.round() as i32).clamp(0, max as i32))
    }

    #[test]
    fn every_matrix_range_and_depth_gives_the_color_back() {
        let weights = [
            (1, (0.2126, 0.0722)),
            (2, (0.299, 0.114)),
            (4, (0.30, 0.11)),
            (5, (0.299, 0.114)),
            (6, (0.299, 0.114)),
            (7, (0.212, 0.087)),
            (9, (0.2627, 0.0593)),
            // Derived from the BT.709 primaries.
            (12, (0.2126, 0.0722)),
        ];
        for (matrix, weights) in weights {
            for full in [false, true] {
                for depth in [8, 10, 12] {
                    for rgb in [
                        [0, 0, 0],
                        [255, 255, 255],
                        [255, 0, 0],
                        [0, 255, 0],
                        [0, 0, 255],
                        [30, 140, 220],
                    ] {
                        let samples = code(rgb.map(f64::from), weights, full, depth);
                        let got = pixel(color(matrix, full), depth, samples);
                        for (got, want) in got.iter().zip(rgb) {
                            assert!(
                                (i32::from(*got) - want).abs() <= 2,
                                "matrix {matrix}, full {full}, {depth} bits: {got} for {want}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn identity_and_ycgco_planes_are_reordered() {
        // Identity: green, blue, red.
        assert_eq!(pixel(color(0, true), 8, [10, 20, 30]), [30, 10, 20]);
        assert_eq!(pixel(color(0, false), 8, [235, 16, 16]), [0, 255, 0]);
        // Y = 128, Cg = 28, Co = 50.
        assert_eq!(
            pixel(color(8, true), 8, [128, 128 + 28, 128 + 50]),
            [150, 156, 50]
        );
        assert!(Converter::new(color(0, true), format(8, true, true)).is_err());
        assert!(Converter::new(color(14, true), format(8, false, false)).is_err());
    }

    #[test]
    fn derived_weights_match_the_published_ones() {
        for (code, want) in [(1, (0.2126, 0.0722)), (9, (0.2627, 0.0593))] {
            let (kr, kb) = derived_weights(code).expect("known primaries");
            assert!((kr - want.0).abs() < 1e-3 && (kb - want.1).abs() < 1e-3);
        }
        assert!(derived_weights(3).is_none());
    }

    #[test]
    fn chroma_is_interpolated_between_its_samples() {
        let mut row = [0; 5];
        // 3 x 2 chroma samples for 5 x 3 luma samples.
        let plane: [u8; 6] = [0, 160, 160, 80, 240, 240];
        upsample_row(&plane, (3, 2), format(8, true, true), 0, &mut row);
        assert_eq!(row, [0, 40, 120, 160, 160], "edges repeat");
        upsample_row(&plane, (3, 2), format(8, true, true), 1, &mut row);
        assert_eq!(row, [20, 60, 140, 180, 180], "a quarter of the next row");
        upsample_row(&plane, (3, 2), format(8, true, false), 1, &mut row);
        assert_eq!(row, [80, 120, 200, 240, 240]);
        // Full size: as they are.
        let mut row = [0; 3];
        upsample_row(&plane, (3, 2), format(8, false, false), 1, &mut row);
        assert_eq!(row, [80, 240, 240]);
    }

    #[test]
    fn premultiplied_colors_are_divided() {
        let mut rgba = [64, 32, 0, 128, 10, 10, 10, 0, 200, 100, 50, 255];
        unpremultiply(&mut rgba);
        assert_eq!(rgba, [128, 64, 0, 128, 0, 0, 0, 0, 200, 100, 50, 255]);
    }
}
