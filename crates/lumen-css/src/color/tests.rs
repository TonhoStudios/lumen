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

#[test]
fn relative_colors_build_on_the_channels_of_their_origin() {
    // The channels unchanged, and the origin's alpha kept.
    near("rgb(from rgb(10 20 30 / 0.5) r g b)", (10, 20, 30, 128));
    near("rgb(from #ff8000 r g b / 50%)", (255, 128, 0, 128));
    near("rgb(from red b g r)", (0, 0, 255, 255));
    near(
        "rgb(from red calc(r / 2) g b / calc(alpha / 4))",
        (128, 0, 0, 64),
    );
    // Other spaces: a darker shade, a rotated hue, a grey.
    near("hsl(from rgb(0 0 255) h s calc(l - 25))", (0, 0, 128, 255));
    near("hsl(from red calc(h + 120) s l)", (0, 255, 0, 255));
    near("hwb(from red h 100 0)", (255, 255, 255, 255));
    near("oklch(from red l 0 h)", (136, 136, 136, 255));
    near("lab(from white l a b / 0.25)", (255, 255, 255, 64));
    near("color(from red srgb r g b)", (255, 0, 0, 255));
    near("color(from rgb(255 0 0) srgb g r b)", (0, 255, 0, 255));
    // Numbers and keywords mix; nested relative colors and light-dark origins work.
    near("rgb(from rgb(from blue b g r) r 255 b)", (255, 255, 0, 255));
    assert_eq!(
        parse_color("rgb(from light-dark(white, black) r g b)"),
        Some(ColorValue::LightDark {
            light: ColorRgba::WHITE,
            dark: ColorRgba::BLACK,
        })
    );
    // Components may be plain values with units.
    near("hsl(from red 180deg s l)", (0, 255, 255, 255));
    near("lab(from black 100 a b)", (255, 255, 255, 255));
}

#[test]
fn malformed_relative_colors_are_rejected() {
    for bad in [
        "rgb(from)",
        "rgb(from red)",
        "rgb(fromred r g b)",
        "rgb(from nocolor r g b)",
        "rgb(from red r, g, b)",
        "rgb(from red r g)",
        "rgb(from red h s l)",
        "rgb(from currentcolor r g b)",
        "color(from red nospace r g b)",
        "hsl(from red h s l / alpha / 1)",
    ] {
        assert_eq!(parse_color(bad), None, "{bad}");
    }
    // Deep nesting is bounded.
    let mut deep = "red".to_string();
    for _ in 0..40 {
        deep = format!("rgb(from {deep} r g b)");
    }
    assert_eq!(parse_color(&deep), None);
}
