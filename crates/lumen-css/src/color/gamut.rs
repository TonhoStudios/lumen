//! Maps colors outside sRGB into it with the CSS Color 4 gamut mapping
//! algorithm (§13.2): lower the OKLCH chroma until clipping the color
//! changes it by less than one just-noticeable difference.

use super::spaces::{from_xyz_d65, to_xyz_d65, Space};

const JND: f64 = 0.02;
const EPSILON: f64 = 0.0001;
/// Rounding slack: an sRGB channel this close to the range is in gamut.
const SLACK: f64 = 0.5 / 255.0;

/// The sRGB components (0..=1) to display a color with.
pub(crate) fn to_srgb(space: Space, c: [f64; 3]) -> [f64; 3] {
    let srgb = from_xyz_d65(Space::Srgb, to_xyz_d65(space, c));
    if srgb.iter().all(|v| v.is_finite()) && in_gamut(srgb) {
        return clip(srgb);
    }
    let origin = from_xyz_d65(Space::Oklch, to_xyz_d65(space, c));
    if !origin.iter().all(|v| v.is_finite()) {
        return clip(srgb.map(|v| if v.is_finite() { v } else { 0.0 }));
    }
    if origin[0] >= 1.0 {
        return [1.0; 3];
    }
    if origin[0] <= 0.0 {
        return [0.0; 3];
    }

    let srgb_of = |lch: [f64; 3]| from_xyz_d65(Space::Srgb, to_xyz_d65(Space::Oklch, lch));
    let mut current = origin;
    let mut clipped = clip(srgb_of(current));
    if delta_eok(clipped, current) < JND {
        return clipped;
    }
    let (mut min, mut max) = (0.0, origin[1]);
    let mut min_in_gamut = true;
    while max - min > EPSILON {
        let chroma = (min + max) / 2.0;
        current[1] = chroma;
        let candidate = srgb_of(current);
        if min_in_gamut && in_gamut(candidate) {
            min = chroma;
            continue;
        }
        clipped = clip(candidate);
        let error = delta_eok(clipped, current);
        if error < JND {
            if JND - error < EPSILON {
                return clipped;
            }
            min_in_gamut = false;
            min = chroma;
        } else {
            max = chroma;
        }
    }
    clipped
}

fn in_gamut(srgb: [f64; 3]) -> bool {
    srgb.iter().all(|v| (-SLACK..=1.0 + SLACK).contains(v))
}

fn clip(srgb: [f64; 3]) -> [f64; 3] {
    srgb.map(|v| v.clamp(0.0, 1.0))
}

/// Euclidean distance in OKLab between an sRGB color and an OKLCH color.
fn delta_eok(srgb: [f64; 3], oklch: [f64; 3]) -> f64 {
    let a = from_xyz_d65(Space::Oklab, to_xyz_d65(Space::Srgb, srgb));
    let b = from_xyz_d65(Space::Oklab, to_xyz_d65(Space::Oklch, oklch));
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_gamut_colors_are_unchanged() {
        let c = to_srgb(Space::Srgb, [0.25, 0.5, 0.75]);
        assert!(c
            .iter()
            .zip([0.25, 0.5, 0.75])
            .all(|(a, b)| (a - b).abs() < 1e-9));
    }

    #[test]
    fn wide_gamut_colors_land_inside_srgb_keeping_their_hue() {
        let p3_green = to_srgb(Space::DisplayP3, [0.0, 1.0, 0.0]);
        assert!(p3_green.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(p3_green[1] > 0.9 && p3_green[0] < 0.3 && p3_green[2] < 0.3);

        let vivid = to_srgb(Space::Oklch, [0.7, 0.4, 150.0]);
        assert!(vivid.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(vivid[1] > vivid[0] && vivid[1] > vivid[2]);
    }

    #[test]
    fn lightness_extremes_map_to_white_and_black() {
        assert_eq!(to_srgb(Space::Oklch, [1.2, 0.3, 40.0]), [1.0; 3]);
        assert_eq!(to_srgb(Space::Lab, [-10.0, 80.0, 0.0]), [0.0; 3]);
    }
}
