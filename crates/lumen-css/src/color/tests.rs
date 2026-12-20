use super::*;

fn rgba(input: &str) -> ColorRgba {
    match parse_color(input) {
        Some(ColorValue::Rgba(c)) => c,
        other => panic!("{input}: expected a fixed color, got {other:?}"),
    }
}

fn near(input: &str, expected: (u8, u8, u8, u8)) {
    let c = rgba(input);
    let diffs = [
        c.r.abs_diff(expected.0),
        c.g.abs_diff(expected.1),
        c.b.abs_diff(expected.2),
        c.a.abs_diff(expected.3),
    ];
    assert!(
        diffs.iter().all(|d| *d <= 1),
        "{input}: got {c:?}, expected {expected:?}"
    );
}

#[test]
fn hsl_and_hwb_in_legacy_and_modern_syntax() {
    near("hsl(120, 100%, 25%)", (0, 128, 0, 255));
    near("hsla(240, 100%, 50%, .5)", (0, 0, 255, 128));
    near("hsl(30deg 100 50)", (255, 128, 0, 255));
    near("HSL(0.5turn 100% 50% / 25%)", (0, 255, 255, 64));
    near("hsl(none 0% 50%)", (128, 128, 128, 255));
    near("hwb(0 0% 0%)", (255, 0, 0, 255));
    near("hwb(120 20% 20%)", (51, 204, 51, 255));
    near("hwb(0 60% 60%)", (128, 128, 128, 255));
}

#[test]
fn lab_lch_oklab_and_oklch() {
    near("lab(54.29% 80.8 69.89)", (255, 0, 0, 255));
    near("lch(54.29 106.84 40.85)", (255, 0, 0, 255));
    near("oklab(0.62796 0.22486 0.12585)", (255, 0, 0, 255));
    near("oklch(62.796% 0.25768 29.23 / 0.5)", (255, 0, 0, 128));
    near("oklch(100% 0 0)", (255, 255, 255, 255));
    near("oklch(0% 0 0)", (0, 0, 0, 255));
    near("lab(50% 0 0)", (119, 119, 119, 255));
}

#[test]
fn predefined_spaces_through_color_function() {
    near("color(srgb 1 0 0 / 50%)", (255, 0, 0, 128));
    near("color(srgb-linear 0.214 0.214 0.214)", (128, 128, 128, 255));
    near("color(xyz-d65 0.9505 1 1.089)", (255, 255, 255, 255));
    near("color(xyz-d50 0.9642 1 0.8251)", (255, 255, 255, 255));
    let p3 = rgba("color(display-p3 1 0 0)");
    assert!(p3.r == 255 && p3.g < 80 && p3.b < 80, "{p3:?}");
    let rec = rgba("color(rec2020 0 1 0)");
    assert!(rec.g > 200 && rec.r < 120 && rec.b < 120, "{rec:?}");
    near("color(a98-rgb 1 1 1)", (255, 255, 255, 255));
    near("color(prophoto-rgb 1 1 1)", (255, 255, 255, 255));
}

#[test]
fn rgb_keeps_working_and_clamps() {
    near("rgb(300, -5, 128)", (255, 0, 128, 255));
    near("rgb(none 0 0)", (0, 0, 0, 255));
    near("rgb(calc(100 + 155) 0 0 / calc(25% * 2))", (255, 0, 0, 128));
    near("rgba(10 20 30)", (10, 20, 30, 255));
}

#[test]
fn color_mix_interpolates_with_premultiplied_alpha() {
    near("color-mix(in srgb, red, blue)", (128, 0, 128, 255));
    near("color-mix(in srgb, red 25%, blue)", (64, 0, 191, 255));
    near("color-mix(in srgb, red 30%, blue 30%)", (128, 0, 128, 153));
    near(
        "color-mix(in oklab, red 50%, transparent)",
        (255, 0, 0, 128),
    );
    near("color-mix(in hsl, red, blue)", (255, 0, 255, 255));
    near("color-mix(in hsl longer hue, red, blue)", (0, 255, 0, 255));
    let toward_blue = rgba("color-mix(in oklch, white, blue)");
    assert!(toward_blue.b > toward_blue.r && toward_blue.b > toward_blue.g);
    near(
        "color-mix(in srgb, color-mix(in srgb, black, white), white)",
        (191, 191, 191, 255),
    );
}

#[test]
fn light_dark_and_system_colors_follow_the_scheme() {
    let value = parse_color("light-dark(#fff, rgb(0 0 0))").unwrap();
    assert_eq!(value.resolve(ColorRgba::BLACK, false), ColorRgba::WHITE);
    assert_eq!(value.resolve(ColorRgba::WHITE, true), ColorRgba::BLACK);
    assert_eq!(
        parse_color("light-dark(red, red)"),
        Some(ColorValue::Rgba(ColorRgba::rgb(255, 0, 0)))
    );
    let canvas = parse_color("Canvas").unwrap();
    assert_eq!(canvas.resolve(ColorRgba::BLACK, false), ColorRgba::WHITE);
    assert_ne!(canvas.resolve(ColorRgba::BLACK, true), ColorRgba::WHITE);
    let mixed = parse_color("color-mix(in srgb, light-dark(white, black), black)").unwrap();
    assert!(matches!(mixed, ColorValue::LightDark { .. }));
    assert_eq!(
        mixed.resolve(ColorRgba::BLACK, true),
        ColorRgba::rgb(0, 0, 0)
    );
    let nested = parse_color("light-dark(light-dark(red, blue), light-dark(lime, black))").unwrap();
    assert_eq!(
        nested,
        ColorValue::LightDark {
            light: ColorRgba::rgb(255, 0, 0),
            dark: ColorRgba::rgb(0, 0, 0)
        }
    );
}

#[test]
fn rejects_malformed_and_unsupported_colors() {
    let deep = format!("{}red{}", "light-dark(".repeat(20), ", blue)".repeat(20));
    for bad in [
        "hsl(1, 2, 3)",
        "hwb(1, 2%, 3%)",
        "lab(1 2)",
        "oklch(50% 0.1 20% )",
        "color(foo 1 2 3)",
        "color(srgb)",
        "light-dark(red)",
        "light-dark(red, blue, green)",
        "light-dark(currentcolor, red)",
        "color-mix(in srgb, currentcolor, red)",
        "rgb(1 2 3",
        "notacolor",
        "hsl(10 20% 30% / none / 1)",
        deep.as_str(),
    ] {
        assert_eq!(parse_color(bad), None, "{bad}");
    }
}
