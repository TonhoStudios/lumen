//! CSS color spaces and conversions between them (CSS Color 4 §10).
//!
//! Every conversion passes through CIE XYZ with a D65 white point. RGB spaces
//! derive their matrices from their primaries and white point, and D50 spaces
//! use Bradford chromatic adaptation, as the CSS Color 4 sample code does.

use std::sync::OnceLock;

type Mat3 = [[f64; 3]; 3];

/// A color space a CSS color can be written in or interpolated in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Space {
    Srgb,
    SrgbLinear,
    DisplayP3,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    XyzD50,
    XyzD65,
    Lab,
    Lch,
    Oklab,
    Oklch,
    /// Hue in degrees, saturation and lightness in 0..=100.
    Hsl,
    /// Hue in degrees, whiteness and blackness in 0..=100.
    Hwb,
}

/// What a component measures, used to carry missing components across spaces
/// (CSS Color 4 §12.2, "analogous components").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Analog {
    Red,
    Green,
    Blue,
    Lightness,
    Colorfulness,
    Hue,
    OpposingA,
    OpposingB,
    Other,
}

impl Space {
    /// A space accepted by `color()`.
    pub(crate) fn from_predefined(name: &str) -> Option<Self> {
        Some(match name {
            "srgb" => Self::Srgb,
            "srgb-linear" => Self::SrgbLinear,
            "display-p3" => Self::DisplayP3,
            "a98-rgb" => Self::A98Rgb,
            "prophoto-rgb" => Self::ProphotoRgb,
            "rec2020" => Self::Rec2020,
            "xyz" | "xyz-d65" => Self::XyzD65,
            "xyz-d50" => Self::XyzD50,
            _ => return None,
        })
    }

    /// A space accepted as the interpolation space of `color-mix()`.
    pub(crate) fn from_interpolation(name: &str) -> Option<Self> {
        Self::from_predefined(name).or(match name {
            "lab" => Some(Self::Lab),
            "lch" => Some(Self::Lch),
            "oklab" => Some(Self::Oklab),
            "oklch" => Some(Self::Oklch),
            "hsl" => Some(Self::Hsl),
            "hwb" => Some(Self::Hwb),
            _ => None,
        })
    }

    /// The index of the hue component, for polar spaces.
    pub(crate) const fn hue_index(self) -> Option<usize> {
        match self {
            Self::Hsl | Self::Hwb => Some(0),
            Self::Lch | Self::Oklch => Some(2),
            _ => None,
        }
    }

    pub(crate) const fn analogs(self) -> [Analog; 3] {
        use Analog::*;
        match self {
            Self::Srgb
            | Self::SrgbLinear
            | Self::DisplayP3
            | Self::A98Rgb
            | Self::ProphotoRgb
            | Self::Rec2020
            | Self::XyzD50
            | Self::XyzD65 => [Red, Green, Blue],
            Self::Lab | Self::Oklab => [Lightness, OpposingA, OpposingB],
            Self::Lch | Self::Oklch => [Lightness, Colorfulness, Hue],
            Self::Hsl => [Hue, Colorfulness, Lightness],
            Self::Hwb => [Hue, Other, Other],
        }
    }
}

/// Converts components between two spaces. When the conversion produces an
/// achromatic color in a polar space, its powerless hue is `None`.
pub(crate) fn convert(from: Space, to: Space, c: [f64; 3]) -> [Option<f64>; 3] {
    let out = if from == to {
        c
    } else {
        from_xyz_d65(to, to_xyz_d65(from, c))
    };
    let mut result = out.map(Some);
    if let (Some(hue), true) = (to.hue_index(), from != to) {
        if hue_is_powerless(to, out) {
            result[hue] = None;
        }
    }
    result
}

fn hue_is_powerless(space: Space, c: [f64; 3]) -> bool {
    match space {
        Space::Hsl => c[1].abs() < 1e-4,
        Space::Hwb => c[1] + c[2] >= 100.0 - 1e-4,
        Space::Lch => c[1].abs() < 1e-3,
        Space::Oklch => c[1].abs() < 1e-6,
        _ => false,
    }
}

pub(crate) fn to_xyz_d65(space: Space, c: [f64; 3]) -> [f64; 3] {
    let t = tables();
    match space {
        Space::Srgb => mul(t.srgb.to_xyz, c.map(srgb_to_linear)),
        Space::SrgbLinear => mul(t.srgb.to_xyz, c),
        Space::DisplayP3 => mul(t.p3.to_xyz, c.map(srgb_to_linear)),
        Space::A98Rgb => mul(t.a98.to_xyz, c.map(a98_to_linear)),
        Space::ProphotoRgb => mul(t.prophoto.to_xyz, c.map(prophoto_to_linear)),
        Space::Rec2020 => mul(t.rec2020.to_xyz, c.map(rec2020_to_linear)),
        Space::XyzD65 => c,
        Space::XyzD50 => mul(t.d50_to_d65, c),
        Space::Lab => mul(t.d50_to_d65, lab_to_xyz_d50(c)),
        Space::Lch => mul(t.d50_to_d65, lab_to_xyz_d50(polar_to_rect(c))),
        Space::Oklab => mul(t.srgb.to_xyz, oklab_to_linear_srgb(c)),
        Space::Oklch => mul(t.srgb.to_xyz, oklab_to_linear_srgb(polar_to_rect(c))),
        Space::Hsl => to_xyz_d65(Space::Srgb, hsl_to_srgb(c)),
        Space::Hwb => to_xyz_d65(Space::Srgb, hwb_to_srgb(c)),
    }
}

pub(crate) fn from_xyz_d65(space: Space, xyz: [f64; 3]) -> [f64; 3] {
    let t = tables();
    match space {
        Space::Srgb => mul(t.srgb.from_xyz, xyz).map(linear_to_srgb),
        Space::SrgbLinear => mul(t.srgb.from_xyz, xyz),
        Space::DisplayP3 => mul(t.p3.from_xyz, xyz).map(linear_to_srgb),
        Space::A98Rgb => mul(t.a98.from_xyz, xyz).map(linear_to_a98),
        Space::ProphotoRgb => mul(t.prophoto.from_xyz, xyz).map(linear_to_prophoto),
        Space::Rec2020 => mul(t.rec2020.from_xyz, xyz).map(linear_to_rec2020),
        Space::XyzD65 => xyz,
        Space::XyzD50 => mul(t.d65_to_d50, xyz),
        Space::Lab => xyz_d50_to_lab(mul(t.d65_to_d50, xyz)),
        Space::Lch => rect_to_polar(xyz_d50_to_lab(mul(t.d65_to_d50, xyz))),
        Space::Oklab => linear_srgb_to_oklab(mul(t.srgb.from_xyz, xyz)),
        Space::Oklch => rect_to_polar(linear_srgb_to_oklab(mul(t.srgb.from_xyz, xyz))),
        Space::Hsl => srgb_to_hsl(from_xyz_d65(Space::Srgb, xyz)),
        Space::Hwb => srgb_to_hwb(from_xyz_d65(Space::Srgb, xyz)),
    }
}

// ---- RGB transfer functions -------------------------------------------------

fn srgb_to_linear(v: f64) -> f64 {
    let a = v.abs();
    if a <= 0.04045 {
        v / 12.92
    } else {
        v.signum() * ((a + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(v: f64) -> f64 {
    let a = v.abs();
    if a <= 0.003_130_8 {
        v * 12.92
    } else {
        v.signum() * (1.055 * a.powf(1.0 / 2.4) - 0.055)
    }
}

fn a98_to_linear(v: f64) -> f64 {
    v.signum() * v.abs().powf(563.0 / 256.0)
}

fn linear_to_a98(v: f64) -> f64 {
    v.signum() * v.abs().powf(256.0 / 563.0)
}

fn prophoto_to_linear(v: f64) -> f64 {
    let a = v.abs();
    if a <= 16.0 / 512.0 {
        v / 16.0
    } else {
        v.signum() * a.powf(1.8)
    }
}

fn linear_to_prophoto(v: f64) -> f64 {
    let a = v.abs();
    if a >= 1.0 / 512.0 {
        v.signum() * a.powf(1.0 / 1.8)
    } else {
        16.0 * v
    }
}

const REC2020_ALPHA: f64 = 1.099_296_826_809_44;
const REC2020_BETA: f64 = 0.018_053_968_510_807;

fn rec2020_to_linear(v: f64) -> f64 {
    let a = v.abs();
    if a < REC2020_BETA * 4.5 {
        v / 4.5
    } else {
        v.signum() * ((a + REC2020_ALPHA - 1.0) / REC2020_ALPHA).powf(1.0 / 0.45)
    }
}

fn linear_to_rec2020(v: f64) -> f64 {
    let a = v.abs();
    if a > REC2020_BETA {
        v.signum() * (REC2020_ALPHA * a.powf(0.45) - (REC2020_ALPHA - 1.0))
    } else {
        4.5 * v
    }
}

// ---- Lab, OKLab and polar forms ---------------------------------------------

const LAB_KAPPA: f64 = 24389.0 / 27.0;
const LAB_EPSILON: f64 = 216.0 / 24389.0;

fn lab_to_xyz_d50([l, a, b]: [f64; 3]) -> [f64; 3] {
    let fy = (l + 16.0) / 116.0;
    let fx = a / 500.0 + fy;
    let fz = fy - b / 200.0;
    let x = if fx.powi(3) > LAB_EPSILON {
        fx.powi(3)
    } else {
        (116.0 * fx - 16.0) / LAB_KAPPA
    };
    let y = if l > LAB_KAPPA * LAB_EPSILON {
        fy.powi(3)
    } else {
        l / LAB_KAPPA
    };
    let z = if fz.powi(3) > LAB_EPSILON {
        fz.powi(3)
    } else {
        (116.0 * fz - 16.0) / LAB_KAPPA
    };
    let white = tables().d50_white;
    [x * white[0], y * white[1], z * white[2]]
}

fn xyz_d50_to_lab(xyz: [f64; 3]) -> [f64; 3] {
    let white = tables().d50_white;
    let f = |t: f64| {
        if t > LAB_EPSILON {
            t.cbrt()
        } else {
            (LAB_KAPPA * t + 16.0) / 116.0
        }
    };
    let fx = f(xyz[0] / white[0]);
    let fy = f(xyz[1] / white[1]);
    let fz = f(xyz[2] / white[2]);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// Björn Ottosson's OKLab, defined from linear sRGB.
fn linear_srgb_to_oklab([r, g, b]: [f64; 3]) -> [f64; 3] {
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

fn oklab_to_linear_srgb([l, a, b]: [f64; 3]) -> [f64; 3] {
    let l_ = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m_ = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s_ = (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    [
        4.076_741_662_1 * l_ - 3.307_711_591_3 * m_ + 0.230_969_929_2 * s_,
        -1.268_438_004_6 * l_ + 2.609_757_401_1 * m_ - 0.341_319_396_5 * s_,
        -0.004_196_086_3 * l_ - 0.703_418_614_7 * m_ + 1.707_614_701_0 * s_,
    ]
}

fn polar_to_rect([l, c, h]: [f64; 3]) -> [f64; 3] {
    let rad = h.to_radians();
    [l, c * rad.cos(), c * rad.sin()]
}

fn rect_to_polar([l, a, b]: [f64; 3]) -> [f64; 3] {
    let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
    [l, a.hypot(b), hue]
}

// ---- HSL and HWB -------------------------------------------------------------

pub(crate) fn hsl_to_srgb([h, s, l]: [f64; 3]) -> [f64; 3] {
    let s = s / 100.0;
    let l = l / 100.0;
    let h = h.rem_euclid(360.0);
    let f = |n: f64| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

fn srgb_to_hsl([r, g, b]: [f64; 3]) -> [f64; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    let (mut h, mut s) = (0.0, 0.0);
    if d != 0.0 {
        s = if l == 0.0 || l == 1.0 {
            0.0
        } else {
            (max - l) / l.min(1.0 - l)
        };
        h = if max == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        } * 60.0;
    }
    if s < 0.0 {
        h += 180.0;
        s = s.abs();
    }
    [h.rem_euclid(360.0), s * 100.0, l * 100.0]
}

pub(crate) fn hwb_to_srgb([h, w, b]: [f64; 3]) -> [f64; 3] {
    let w = w / 100.0;
    let b = b / 100.0;
    if w + b >= 1.0 {
        let gray = w / (w + b);
        return [gray; 3];
    }
    hsl_to_srgb([h, 100.0, 50.0]).map(|c| c * (1.0 - w - b) + w)
}

fn srgb_to_hwb(rgb: [f64; 3]) -> [f64; 3] {
    let hue = srgb_to_hsl(rgb)[0];
    let white = rgb[0].min(rgb[1]).min(rgb[2]);
    let black = 1.0 - rgb[0].max(rgb[1]).max(rgb[2]);
    [hue, white * 100.0, black * 100.0]
}

// ---- Matrices ----------------------------------------------------------------

struct RgbMatrices {
    to_xyz: Mat3,
    from_xyz: Mat3,
}

struct Tables {
    srgb: RgbMatrices,
    p3: RgbMatrices,
    a98: RgbMatrices,
    rec2020: RgbMatrices,
    prophoto: RgbMatrices,
    d50_to_d65: Mat3,
    d65_to_d50: Mat3,
    d50_white: [f64; 3],
}

const D65: (f64, f64) = (0.3127, 0.3290);
const D50: (f64, f64) = (0.3457, 0.3585);

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let d65_white = white_xyz(D65);
        let d50_white = white_xyz(D50);
        let d50_to_d65 = bradford(d50_white, d65_white);
        let d65_to_d50 = invert(d50_to_d65);
        let d65_rgb = |primaries| {
            let to_xyz = rgb_to_xyz(primaries, D65);
            RgbMatrices {
                to_xyz,
                from_xyz: invert(to_xyz),
            }
        };
        let prophoto_to_xyz = mul_mat(
            d50_to_d65,
            rgb_to_xyz(
                [
                    (0.734_699, 0.265_301),
                    (0.159_597, 0.840_403),
                    (0.036_598, 0.000_105),
                ],
                D50,
            ),
        );
        Tables {
            srgb: d65_rgb([(0.64, 0.33), (0.30, 0.60), (0.15, 0.06)]),
            p3: d65_rgb([(0.680, 0.320), (0.265, 0.690), (0.150, 0.060)]),
            a98: d65_rgb([(0.64, 0.33), (0.21, 0.71), (0.15, 0.06)]),
            rec2020: d65_rgb([(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)]),
            prophoto: RgbMatrices {
                to_xyz: prophoto_to_xyz,
                from_xyz: invert(prophoto_to_xyz),
            },
            d50_to_d65,
            d65_to_d50,
            d50_white,
        }
    })
}

fn white_xyz((x, y): (f64, f64)) -> [f64; 3] {
    [x / y, 1.0, (1.0 - x - y) / y]
}

/// The linear RGB to XYZ matrix of a space, from its primaries' chromaticities.
fn rgb_to_xyz(primaries: [(f64, f64); 3], white: (f64, f64)) -> Mat3 {
    let columns = primaries.map(white_xyz);
    let m = [
        [columns[0][0], columns[1][0], columns[2][0]],
        [columns[0][1], columns[1][1], columns[2][1]],
        [columns[0][2], columns[1][2], columns[2][2]],
    ];
    let scale = mul(invert(m), white_xyz(white));
    m.map(|row| [row[0] * scale[0], row[1] * scale[1], row[2] * scale[2]])
}

fn bradford(from_white: [f64; 3], to_white: [f64; 3]) -> Mat3 {
    const M: Mat3 = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let from = mul(M, from_white);
    let to = mul(M, to_white);
    let scale = [
        [to[0] / from[0], 0.0, 0.0],
        [0.0, to[1] / from[1], 0.0],
        [0.0, 0.0, to[2] / from[2]],
    ];
    mul_mat(invert(M), mul_mat(scale, M))
}

fn mul(m: Mat3, v: [f64; 3]) -> [f64; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

fn mul_mat(a: Mat3, b: Mat3) -> Mat3 {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

fn invert(m: Mat3) -> Mat3 {
    let cof =
        |r0: usize, r1: usize, c0: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    let adj = [
        [cof(1, 2, 1, 2), -cof(0, 2, 1, 2), cof(0, 1, 1, 2)],
        [-cof(1, 2, 0, 2), cof(0, 2, 0, 2), -cof(0, 1, 0, 2)],
        [cof(1, 2, 0, 1), -cof(0, 2, 0, 1), cof(0, 1, 0, 1)],
    ];
    let det = m[0][0] * adj[0][0] + m[0][1] * adj[1][0] + m[0][2] * adj[2][0];
    adj.map(|row| row.map(|v| v / det))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3], tolerance: f64) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tolerance)
    }

    #[test]
    fn srgb_matrix_matches_the_published_values() {
        let m = tables().srgb.to_xyz;
        assert!(close(m[0], [0.412_390_8, 0.357_584_3, 0.180_480_8], 1e-6));
        assert!(close(m[1], [0.212_639_0, 0.715_168_7, 0.072_192_3], 1e-6));
    }

    #[test]
    fn known_colors_round_trip_through_every_space() {
        let red = [1.0, 0.0, 0.0];
        let lab = from_xyz_d65(Space::Lab, to_xyz_d65(Space::Srgb, red));
        assert!(close(lab, [54.29, 80.80, 69.89], 0.05), "{lab:?}");
        let oklch = from_xyz_d65(Space::Oklch, to_xyz_d65(Space::Srgb, red));
        assert!(
            close(oklch, [0.627_96, 0.257_68, 29.234], 1e-3),
            "{oklch:?}"
        );
        let spaces = [
            Space::SrgbLinear,
            Space::DisplayP3,
            Space::A98Rgb,
            Space::ProphotoRgb,
            Space::Rec2020,
            Space::XyzD50,
            Space::Lab,
            Space::Lch,
            Space::Oklab,
            Space::Oklch,
            Space::Hsl,
            Space::Hwb,
        ];
        let color = [0.2, 0.6, 0.9];
        for space in spaces {
            let there = from_xyz_d65(space, to_xyz_d65(Space::Srgb, color));
            let back = from_xyz_d65(Space::Srgb, to_xyz_d65(space, there));
            assert!(close(back, color, 1e-6), "{space:?}: {back:?}");
        }
    }

    #[test]
    fn achromatic_colors_have_a_powerless_hue() {
        let gray = convert(Space::Srgb, Space::Oklch, [0.5; 3]);
        assert_eq!(gray[2], None);
        let gray = convert(Space::Srgb, Space::Hsl, [0.5; 3]);
        assert_eq!(gray[0], None);
        let red = convert(Space::Srgb, Space::Hsl, [1.0, 0.0, 0.0]);
        assert!(red[0].is_some_and(|h| h.abs() < 1e-9));
    }
}
