#![forbid(unsafe_code)]

//! Authorial TrueType font generator for `LumenTestSans` (Apache-2.0).
//!
//! Generates a 100% original, specification-compliant `.ttf` binary in memory
//! containing `cmap` (format 4), `glyf`, `head`, `hhea`, `hmtx`, `loca`, `maxp`,
//! and `name` tables for printable ASCII (`0x20..=0x7E`) and common Latin-1
//! accented letters (`áéíóúãõçÁÉÍÓÚÃÕÇ`, etc., via TrueType composite glyphs), plus
//! common typographic punctuation (curly quotes, dashes, ellipsis, bullets, no-break space).

mod symbols;

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::OnceLock;

const UNITS_PER_EM: u16 = 1000;
const ASCENDER: i16 = 800;
const DESCENDER: i16 = -200;
const LINE_GAP: i16 = 200;

static BUILTIN_TTF_BYTES: OnceLock<Vec<u8>> = OnceLock::new();

/// Returns the cached TrueType binary bytes for `LumenTestSans`.
pub(crate) fn lumen_test_sans_bytes() -> Vec<u8> {
    BUILTIN_TTF_BYTES
        .get_or_init(build_lumen_test_sans_ttf)
        .clone()
}

#[derive(Debug, Clone, Copy)]
struct Pt {
    x: i16,
    y: i16,
    on: bool,
}

impl Pt {
    const fn on(x: i16, y: i16) -> Self {
        Self { x, y, on: true }
    }

    const fn off(x: i16, y: i16) -> Self {
        Self { x, y, on: false }
    }
}

#[derive(Debug, Clone)]
enum GlyphBody {
    Empty,
    Simple(Vec<Vec<Pt>>),
    Composite(Vec<Component>),
}

#[derive(Debug, Clone, Copy)]
struct Component {
    glyph_id: u16,
    dx: i16,
    dy: i16,
}

#[derive(Debug, Clone)]
struct GlyphSpec {
    advance: u16,
    body: GlyphBody,
}

#[derive(Debug, Clone, Copy)]
struct GlyphBoundsI16 {
    xmin: i16,
    ymin: i16,
    xmax: i16,
    ymax: i16,
}

fn signed_area(pts: &[Pt]) -> i64 {
    let n = pts.len();
    if n < 3 {
        return 0;
    }
    let mut sum: i64 = 0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        sum += (a.x as i64) * (b.y as i64) - (b.x as i64) * (a.y as i64);
    }
    sum
}

/// Ensures clockwise orientation in +Y-up font coordinates (`signed_area < 0`).
fn ensure_cw(mut pts: Vec<Pt>) -> Vec<Pt> {
    if signed_area(&pts) > 0 {
        pts.reverse();
    }
    pts
}

/// Ensures counter-clockwise orientation in +Y-up font coordinates (`signed_area > 0`).
fn ensure_ccw(mut pts: Vec<Pt>) -> Vec<Pt> {
    if signed_area(&pts) < 0 {
        pts.reverse();
    }
    pts
}

fn rect_cw(x0: i16, y0: i16, x1: i16, y1: i16) -> Vec<Pt> {
    ensure_cw(vec![
        Pt::on(x0, y0),
        Pt::on(x0, y1),
        Pt::on(x1, y1),
        Pt::on(x1, y0),
    ])
}

fn rect_ccw(x0: i16, y0: i16, x1: i16, y1: i16) -> Vec<Pt> {
    ensure_ccw(vec![
        Pt::on(x0, y0),
        Pt::on(x1, y0),
        Pt::on(x1, y1),
        Pt::on(x0, y1),
    ])
}

fn skew_bar_cw(xb0: i16, xt0: i16, yb: i16, yt: i16, width: i16) -> Vec<Pt> {
    ensure_cw(vec![
        Pt::on(xb0, yb),
        Pt::on(xt0, yt),
        Pt::on(xt0 + width, yt),
        Pt::on(xb0 + width, yb),
    ])
}

/// Generates an 8-segment smooth quadratic Bézier ellipse.
fn ellipse_pts(cx: f64, cy: f64, rx: f64, ry: f64, cw: bool) -> Vec<Pt> {
    let steps = 8usize;
    let mut pts = Vec::with_capacity(steps * 2);
    let total = if cw { -2.0 * PI } else { 2.0 * PI };
    let dtheta = total / (steps as f64);
    let factor = 1.0 / (0.5 * dtheta).cos();

    for i in 0..steps {
        let a0 = (i as f64) * dtheta;
        let amid = a0 + 0.5 * dtheta;
        pts.push(Pt::on(
            (cx + rx * a0.cos()).round() as i16,
            (cy + ry * a0.sin()).round() as i16,
        ));
        pts.push(Pt::off(
            (cx + rx * factor * amid.cos()).round() as i16,
            (cy + ry * factor * amid.sin()).round() as i16,
        ));
    }
    if cw {
        ensure_cw(pts)
    } else {
        ensure_ccw(pts)
    }
}

/// Generates quadratic Bézier arc vertices from `start_deg` to `end_deg` (on-curve start & end).
fn arc_pts(
    cx: f64,
    cy: f64,
    rx: f64,
    ry: f64,
    start_deg: f64,
    end_deg: f64,
    steps: usize,
) -> Vec<Pt> {
    let a0 = start_deg.to_radians();
    let a1 = end_deg.to_radians();
    let dtheta = (a1 - a0) / (steps as f64);
    let factor = 1.0 / (0.5 * dtheta).cos();

    let mut pts = Vec::with_capacity(steps * 2 + 1);
    pts.push(Pt::on(
        (cx + rx * a0.cos()).round() as i16,
        (cy + ry * a0.sin()).round() as i16,
    ));
    for i in 0..steps {
        let s = a0 + (i as f64) * dtheta;
        let e = s + dtheta;
        let m = 0.5 * (s + e);
        pts.push(Pt::off(
            (cx + rx * factor * m.cos()).round() as i16,
            (cy + ry * factor * m.sin()).round() as i16,
        ));
        pts.push(Pt::on(
            (cx + rx * e.cos()).round() as i16,
            (cy + ry * e.sin()).round() as i16,
        ));
    }
    pts
}

/// Builds a closed C-shaped curved band (CW in +Y-up).
#[allow(clippy::too_many_arguments)]
fn arc_band_cw(
    cx: f64,
    cy: f64,
    rx_out: f64,
    ry_out: f64,
    rx_in: f64,
    ry_in: f64,
    start_deg: f64,
    end_deg: f64,
    steps: usize,
) -> Vec<Pt> {
    let mut pts = arc_pts(cx, cy, rx_out, ry_out, start_deg, end_deg, steps);
    let inner = arc_pts(cx, cy, rx_in, ry_in, end_deg, start_deg, steps);
    pts.extend(inner);
    ensure_cw(pts)
}

/// Builds a smooth S-curve ribbon inside `[x0..x1] x [y0..y1]`.
fn s_curve_cw(x0: f64, x1: f64, y0: f64, y1: f64, stroke: f64) -> Vec<Pt> {
    let w = x1 - x0;
    let h = y1 - y0;
    let cx = 0.5 * (x0 + x1);
    let cy_top = y0 + 0.72 * h;
    let cy_bot = y0 + 0.28 * h;
    let rx_out = 0.5 * w;
    let ry_top = 0.28 * h;
    let ry_bot = 0.28 * h;
    let rx_in = (rx_out - stroke).max(20.0);
    let ry_top_in = (ry_top - stroke * 0.92).max(20.0);
    let ry_bot_in = (ry_bot - stroke * 0.92).max(20.0);

    let mut pts = Vec::new();
    // Top-right tip down-left through outer upper arc (30° -> 180°)
    pts.extend(arc_pts(cx, cy_top, rx_out, ry_top, 28.0, 180.0, 4));
    // Left waist transition into upper-right of lower bowl
    pts.push(Pt::off((x0).round() as i16, (y0 + 0.50 * h).round() as i16));
    pts.push(Pt::on((cx).round() as i16, (y0 + 0.46 * h).round() as i16));
    // Inner top-right side of lower bowl down around outer lower arc (60° -> -152°)
    pts.push(Pt::off(
        (x1 - stroke * 1.1).round() as i16,
        (y0 + 0.42 * h).round() as i16,
    ));
    pts.push(Pt::on(
        (cx + rx_in * 0.96).round() as i16,
        (cy_bot + 0.35 * ry_bot_in).round() as i16,
    ));
    pts.extend(arc_pts(cx, cy_bot, rx_in, ry_bot_in, 18.0, -152.0, 4));
    // Step down to outer lower-left cap
    pts.extend(arc_pts(cx, cy_bot, rx_out, ry_bot, -152.0, 22.0, 5));
    // Upper waist back up-left to inner upper bowl
    pts.push(Pt::off((x1).round() as i16, (y0 + 0.52 * h).round() as i16));
    pts.push(Pt::on((cx).round() as i16, (y0 + 0.54 * h).round() as i16));
    pts.push(Pt::off(
        (x0 + stroke * 1.1).round() as i16,
        (y0 + 0.58 * h).round() as i16,
    ));
    pts.extend(arc_pts(cx, cy_top, rx_in, ry_top_in, 198.0, 28.0, 4));
    ensure_cw(pts)
}

/// Builds a right-facing rounded bowl contour from `(x_stem, y_bot)` to `(x_stem, y_top)`.
fn right_bowl_cw(x_stem: i16, x_right: i16, y_bot: i16, y_top: i16, r: i16) -> Vec<Pt> {
    ensure_cw(vec![
        Pt::on(x_stem, y_bot),
        Pt::on(x_stem, y_top),
        Pt::on(x_right - r, y_top),
        Pt::off(x_right, y_top),
        Pt::on(x_right, y_top - r),
        Pt::on(x_right, y_bot + r),
        Pt::off(x_right, y_bot),
        Pt::on(x_right - r, y_bot),
    ])
}

/// Builds a right-facing rounded inner hole (CCW).
fn right_bowl_ccw(x_stem: i16, x_right: i16, y_bot: i16, y_top: i16, r: i16) -> Vec<Pt> {
    ensure_ccw(right_bowl_cw(x_stem, x_right, y_bot, y_top, r))
}

fn rotate_180(pts: &[Pt], cx: i16, cy: i16) -> Vec<Pt> {
    pts.iter()
        .map(|p| Pt {
            x: 2 * cx - p.x,
            y: 2 * cy - p.y,
            on: p.on,
        })
        .collect()
}

fn mirror_x(pts: &[Pt], cx: i16) -> Vec<Pt> {
    pts.iter()
        .map(|p| Pt {
            x: 2 * cx - p.x,
            y: p.y,
            on: p.on,
        })
        .collect()
}

fn make_glyphs() -> (Vec<GlyphSpec>, BTreeMap<u32, u16>) {
    let mut glyphs = Vec::<GlyphSpec>::new();
    let mut cmap = BTreeMap::<u32, u16>::new();

    let mut push_glyph = |ch: Option<char>, advance: u16, body: GlyphBody| -> u16 {
        let gid = glyphs.len() as u16;
        glyphs.push(GlyphSpec { advance, body });
        if let Some(c) = ch {
            cmap.insert(c as u32, gid);
        }
        gid
    };

    // Glyph 0: .notdef
    push_glyph(
        None,
        560,
        GlyphBody::Simple(vec![rect_cw(60, 0, 500, 720), rect_ccw(140, 80, 420, 640)]),
    );

    // 0x20: Space
    let space_gid = push_glyph(Some(' '), 300, GlyphBody::Empty);

    // 0x21..=0x2F punctuation
    push_glyph(
        Some('!'),
        280,
        GlyphBody::Simple(vec![rect_cw(95, 195, 185, 720), rect_cw(95, 0, 185, 95)]),
    );
    push_glyph(
        Some('"'),
        420,
        GlyphBody::Simple(vec![
            rect_cw(85, 470, 165, 720),
            rect_cw(255, 470, 335, 720),
        ]),
    );
    push_glyph(
        Some('#'),
        580,
        GlyphBody::Simple(vec![
            skew_bar_cw(120, 200, 60, 660, 75),
            skew_bar_cw(315, 395, 60, 660, 75),
            rect_cw(65, 205, 515, 280),
            rect_cw(65, 440, 515, 515),
        ]),
    );
    push_glyph(
        Some('$'),
        580,
        GlyphBody::Simple(vec![
            s_curve_cw(70.0, 510.0, 65.0, 655.0, 82.0),
            rect_cw(252, -30, 328, 750),
        ]),
    );
    push_glyph(
        Some('%'),
        780,
        GlyphBody::Simple(vec![
            ellipse_pts(190.0, 560.0, 130.0, 155.0, true),
            ellipse_pts(190.0, 560.0, 58.0, 83.0, false),
            ellipse_pts(590.0, 160.0, 130.0, 155.0, true),
            ellipse_pts(590.0, 160.0, 58.0, 83.0, false),
            skew_bar_cw(170, 535, 0, 720, 75),
        ]),
    );
    push_glyph(
        Some('&'),
        680,
        GlyphBody::Simple(vec![
            ensure_cw(vec![
                Pt::on(625, 0),
                Pt::on(510, 0),
                Pt::on(440, 75),
                Pt::off(360, 0),
                Pt::on(255, 0),
                Pt::off(55, 0),
                Pt::on(55, 195),
                Pt::off(55, 315),
                Pt::on(165, 395),
                Pt::off(110, 470),
                Pt::on(110, 555),
                Pt::off(110, 720),
                Pt::on(275, 720),
                Pt::off(440, 720),
                Pt::on(440, 555),
                Pt::off(440, 470),
                Pt::on(345, 395),
                Pt::on(475, 220),
                Pt::on(560, 355),
                Pt::on(640, 355),
                Pt::on(535, 135),
            ]),
            ellipse_pts(275.0, 555.0, 78.0, 82.0, false),
            ellipse_pts(260.0, 200.0, 110.0, 115.0, false),
        ]),
    );
    push_glyph(
        Some('\''),
        240,
        GlyphBody::Simple(vec![rect_cw(80, 470, 160, 720)]),
    );
    push_glyph(
        Some('('),
        340,
        GlyphBody::Simple(vec![arc_band_cw(
            360.0, 310.0, 270.0, 460.0, 182.0, 405.0, 125.0, 235.0, 6,
        )]),
    );
    push_glyph(
        Some(')'),
        340,
        GlyphBody::Simple(vec![ensure_cw(mirror_x(
            &arc_band_cw(360.0, 310.0, 270.0, 460.0, 182.0, 405.0, 125.0, 235.0, 6),
            170,
        ))]),
    );
    push_glyph(
        Some('*'),
        460,
        GlyphBody::Simple(vec![
            rect_cw(195, 375, 265, 705),
            ensure_cw(vec![
                Pt::on(95, 430),
                Pt::on(60, 490),
                Pt::on(365, 650),
                Pt::on(400, 590),
            ]),
            ensure_cw(vec![
                Pt::on(60, 590),
                Pt::on(95, 650),
                Pt::on(400, 490),
                Pt::on(365, 430),
            ]),
        ]),
    );
    push_glyph(
        Some('+'),
        580,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(80, 318),
            Pt::on(80, 402),
            Pt::on(248, 402),
            Pt::on(248, 570),
            Pt::on(332, 570),
            Pt::on(332, 402),
            Pt::on(500, 402),
            Pt::on(500, 318),
            Pt::on(332, 318),
            Pt::on(332, 150),
            Pt::on(248, 150),
            Pt::on(248, 318),
        ])]),
    );
    push_glyph(
        Some(','),
        260,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(85, 0),
            Pt::on(85, 105),
            Pt::on(175, 105),
            Pt::on(175, 0),
            Pt::on(115, -135),
            Pt::on(55, -135),
            Pt::on(105, 0),
        ])]),
    );
    push_glyph(
        Some('-'),
        380,
        GlyphBody::Simple(vec![rect_cw(65, 315, 315, 405)]),
    );
    push_glyph(
        Some('.'),
        260,
        GlyphBody::Simple(vec![rect_cw(85, 0, 175, 95)]),
    );
    push_glyph(
        Some('/'),
        440,
        GlyphBody::Simple(vec![skew_bar_cw(45, 315, -60, 740, 80)]),
    );

    // 0x30..=0x39 digits (uniform 580 advance)
    push_glyph(
        Some('0'),
        580,
        GlyphBody::Simple(vec![
            ellipse_pts(290.0, 360.0, 230.0, 360.0, true),
            ellipse_pts(290.0, 360.0, 140.0, 270.0, false),
        ]),
    );
    push_glyph(
        Some('1'),
        580,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(120, 0),
            Pt::on(120, 82),
            Pt::on(255, 82),
            Pt::on(255, 595),
            Pt::on(135, 520),
            Pt::on(135, 618),
            Pt::on(265, 720),
            Pt::on(345, 720),
            Pt::on(345, 82),
            Pt::on(465, 82),
            Pt::on(465, 0),
        ])]),
    );
    push_glyph(
        Some('2'),
        580,
        GlyphBody::Simple(vec![{
            let mut pts = arc_pts(290.0, 515.0, 225.0, 205.0, 180.0, 0.0, 4);
            pts.push(Pt::off(515, 400));
            pts.push(Pt::on(405, 290));
            pts.push(Pt::on(185, 85));
            pts.push(Pt::on(515, 85));
            pts.push(Pt::on(515, 0));
            pts.push(Pt::on(65, 0));
            pts.push(Pt::on(65, 95));
            pts.push(Pt::on(340, 345));
            pts.push(Pt::off(425, 425));
            pts.extend(arc_pts(290.0, 515.0, 135.0, 120.0, 0.0, 180.0, 4));
            pts.push(Pt::on(65, 515));
            ensure_cw(pts)
        }]),
    );
    push_glyph(
        Some('3'),
        580,
        GlyphBody::Simple(vec![{
            let mut pts = arc_pts(275.0, 530.0, 215.0, 190.0, 160.0, -75.0, 5);
            pts.extend(arc_pts(285.0, 195.0, 230.0, 195.0, 75.0, -160.0, 5));
            pts.push(Pt::on(140, 130));
            pts.extend(arc_pts(280.0, 195.0, 145.0, 115.0, -155.0, 88.0, 4));
            pts.push(Pt::on(210, 325));
            pts.push(Pt::on(210, 405));
            pts.extend(arc_pts(275.0, 530.0, 130.0, 108.0, -88.0, 155.0, 4));
            pts.push(Pt::on(72, 585));
            ensure_cw(pts)
        }]),
    );
    push_glyph(
        Some('4'),
        580,
        GlyphBody::Simple(vec![
            ensure_cw(vec![
                Pt::on(335, 0),
                Pt::on(335, 175),
                Pt::on(55, 175),
                Pt::on(55, 255),
                Pt::on(335, 720),
                Pt::on(425, 720),
                Pt::on(425, 260),
                Pt::on(525, 260),
                Pt::on(525, 175),
                Pt::on(425, 175),
                Pt::on(425, 0),
            ]),
            ensure_ccw(vec![Pt::on(162, 260), Pt::on(335, 260), Pt::on(335, 548)]),
        ]),
    );
    push_glyph(
        Some('5'),
        580,
        GlyphBody::Simple(vec![{
            let mut pts = vec![
                Pt::on(95, 360),
                Pt::on(115, 720),
                Pt::on(485, 720),
                Pt::on(485, 635),
                Pt::on(195, 635),
                Pt::on(185, 445),
            ];
            pts.extend(arc_pts(290.0, 235.0, 230.0, 235.0, 118.0, -150.0, 5));
            pts.push(Pt::on(145, 125));
            pts.extend(arc_pts(285.0, 235.0, 145.0, 150.0, -145.0, 125.0, 4));
            ensure_cw(pts)
        }]),
    );
    let six_outer = {
        let mut outer = arc_pts(290.0, 235.0, 225.0, 235.0, 180.0, 360.0, 4);
        outer.extend(arc_pts(290.0, 235.0, 225.0, 235.0, 0.0, 118.0, 3));
        outer.push(Pt::off(155, 535));
        outer.extend(arc_pts(315.0, 415.0, 175.0, 220.0, 130.0, 45.0, 2));
        outer.push(Pt::on(495, 650));
        outer.extend(arc_pts(310.0, 410.0, 245.0, 310.0, 48.0, 180.0, 3));
        ensure_cw(outer)
    };
    let six_inner = ellipse_pts(290.0, 225.0, 135.0, 145.0, false);
    push_glyph(
        Some('6'),
        580,
        GlyphBody::Simple(vec![six_outer.clone(), six_inner.clone()]),
    );
    push_glyph(
        Some('7'),
        580,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(75, 632),
            Pt::on(75, 720),
            Pt::on(505, 720),
            Pt::on(505, 640),
            Pt::on(255, 0),
            Pt::on(160, 0),
            Pt::on(405, 632),
        ])]),
    );
    push_glyph(
        Some('8'),
        580,
        GlyphBody::Simple(vec![
            ensure_cw(vec![
                Pt::on(185, 375),
                Pt::off(85, 425),
                Pt::on(85, 540),
                Pt::off(85, 720),
                Pt::on(290, 720),
                Pt::off(495, 720),
                Pt::on(495, 540),
                Pt::off(495, 425),
                Pt::on(395, 375),
                Pt::off(515, 325),
                Pt::on(515, 195),
                Pt::off(515, 0),
                Pt::on(290, 0),
                Pt::off(65, 0),
                Pt::on(65, 195),
                Pt::off(65, 325),
            ]),
            ellipse_pts(290.0, 535.0, 120.0, 105.0, false),
            ellipse_pts(290.0, 195.0, 135.0, 115.0, false),
        ]),
    );
    push_glyph(
        Some('9'),
        580,
        GlyphBody::Simple(vec![
            ensure_cw(rotate_180(&six_outer, 290, 360)),
            ensure_ccw(rotate_180(&six_inner, 290, 360)),
        ]),
    );

    // 0x3A..=0x40
    push_glyph(
        Some(':'),
        260,
        GlyphBody::Simple(vec![rect_cw(85, 0, 175, 95), rect_cw(85, 390, 175, 485)]),
    );
    push_glyph(
        Some(';'),
        260,
        GlyphBody::Simple(vec![
            rect_cw(85, 390, 175, 485),
            ensure_cw(vec![
                Pt::on(85, 0),
                Pt::on(85, 105),
                Pt::on(175, 105),
                Pt::on(175, 0),
                Pt::on(115, -135),
                Pt::on(55, -135),
                Pt::on(105, 0),
            ]),
        ]),
    );
    push_glyph(
        Some('<'),
        580,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(85, 320),
            Pt::on(85, 400),
            Pt::on(495, 585),
            Pt::on(495, 490),
            Pt::on(185, 360),
            Pt::on(495, 230),
            Pt::on(495, 135),
        ])]),
    );
    push_glyph(
        Some('='),
        580,
        GlyphBody::Simple(vec![rect_cw(80, 225, 500, 308), rect_cw(80, 412, 500, 495)]),
    );
    push_glyph(
        Some('>'),
        580,
        GlyphBody::Simple(vec![ensure_cw(mirror_x(
            &[
                Pt::on(85, 320),
                Pt::on(85, 400),
                Pt::on(495, 585),
                Pt::on(495, 490),
                Pt::on(185, 360),
                Pt::on(495, 230),
                Pt::on(495, 135),
            ],
            290,
        ))]),
    );
    push_glyph(
        Some('?'),
        520,
        GlyphBody::Simple(vec![
            {
                let mut pts = arc_pts(260.0, 525.0, 195.0, 195.0, 175.0, -35.0, 5);
                pts.push(Pt::on(300, 280));
                pts.push(Pt::on(300, 195));
                pts.push(Pt::on(215, 195));
                pts.push(Pt::on(215, 315));
                pts.extend(arc_pts(260.0, 525.0, 110.0, 115.0, -25.0, 175.0, 4));
                ensure_cw(pts)
            },
            rect_cw(212, 0, 302, 95),
        ]),
    );
    push_glyph(
        Some('@'),
        800,
        GlyphBody::Simple(vec![
            arc_band_cw(400.0, 360.0, 340.0, 355.0, 274.0, 285.0, 315.0, -25.0, 7),
            ensure_cw(vec![
                Pt::on(490, 195),
                Pt::on(490, 240),
                Pt::off(435, 195),
                Pt::on(355, 195),
                Pt::off(235, 195),
                Pt::on(235, 360),
                Pt::off(235, 525),
                Pt::on(355, 525),
                Pt::off(435, 525),
                Pt::on(490, 480),
                Pt::on(490, 525),
                Pt::on(565, 525),
                Pt::on(565, 195),
            ]),
            ellipse_pts(370.0, 360.0, 82.0, 98.0, false),
        ]),
    );

    // 0x41..=0x5A Uppercase A-Z
    let cap_a = GlyphBody::Simple(vec![
        ensure_cw(vec![
            Pt::on(35, 0),
            Pt::on(265, 720),
            Pt::on(395, 720),
            Pt::on(625, 0),
            Pt::on(522, 0),
            Pt::on(462, 185),
            Pt::on(198, 185),
            Pt::on(138, 0),
        ]),
        ensure_ccw(vec![Pt::on(226, 275), Pt::on(434, 275), Pt::on(330, 608)]),
    ]);
    let cap_a_gid = push_glyph(Some('A'), 660, cap_a);

    push_glyph(
        Some('B'),
        640,
        GlyphBody::Simple(vec![
            ensure_cw(vec![
                Pt::on(70, 0),
                Pt::on(70, 720),
                Pt::on(365, 720),
                Pt::off(555, 720),
                Pt::on(555, 540),
                Pt::off(555, 405),
                Pt::on(440, 375),
                Pt::off(585, 345),
                Pt::on(585, 190),
                Pt::off(585, 0),
                Pt::on(385, 0),
            ]),
            right_bowl_ccw(160, 465, 418, 638, 105),
            right_bowl_ccw(160, 492, 82, 336, 118),
        ]),
    );

    let cap_c_gid = push_glyph(
        Some('C'),
        660,
        GlyphBody::Simple(vec![arc_band_cw(
            355.0, 360.0, 295.0, 360.0, 202.0, 270.0, 318.0, 42.0, 7,
        )]),
    );

    push_glyph(
        Some('D'),
        660,
        GlyphBody::Simple(vec![
            right_bowl_cw(70, 600, 0, 720, 285),
            right_bowl_ccw(160, 505, 88, 632, 200),
        ]),
    );

    let cap_e_gid = push_glyph(
        Some('E'),
        580,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(70, 0),
            Pt::on(70, 720),
            Pt::on(520, 720),
            Pt::on(520, 632),
            Pt::on(160, 632),
            Pt::on(160, 408),
            Pt::on(475, 408),
            Pt::on(475, 320),
            Pt::on(160, 320),
            Pt::on(160, 88),
            Pt::on(525, 88),
            Pt::on(525, 0),
        ])]),
    );

    push_glyph(
        Some('F'),
        540,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(70, 0),
            Pt::on(70, 720),
            Pt::on(495, 720),
            Pt::on(495, 632),
            Pt::on(160, 632),
            Pt::on(160, 408),
            Pt::on(445, 408),
            Pt::on(445, 320),
            Pt::on(160, 320),
            Pt::on(160, 0),
        ])]),
    );

    push_glyph(
        Some('G'),
        680,
        GlyphBody::Simple(vec![{
            let mut pts = arc_pts(355.0, 360.0, 295.0, 360.0, 38.0, 295.0, 6);
            pts.push(Pt::on(550, 12));
            pts.push(Pt::on(622, 12));
            pts.push(Pt::on(622, 375));
            pts.push(Pt::on(355, 375));
            pts.push(Pt::on(355, 290));
            pts.push(Pt::on(530, 290));
            pts.push(Pt::on(530, 145));
            pts.extend(arc_pts(355.0, 360.0, 202.0, 270.0, 305.0, 38.0, 6));
            ensure_cw(pts)
        }]),
    );

    push_glyph(
        Some('H'),
        660,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(70, 0),
            Pt::on(70, 720),
            Pt::on(160, 720),
            Pt::on(160, 410),
            Pt::on(500, 410),
            Pt::on(500, 720),
            Pt::on(590, 720),
            Pt::on(590, 0),
            Pt::on(500, 0),
            Pt::on(500, 320),
            Pt::on(160, 320),
            Pt::on(160, 0),
        ])]),
    );

    let cap_i_gid = push_glyph(
        Some('I'),
        340,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(60, 0),
            Pt::on(60, 82),
            Pt::on(125, 82),
            Pt::on(125, 638),
            Pt::on(60, 638),
            Pt::on(60, 720),
            Pt::on(280, 720),
            Pt::on(280, 638),
            Pt::on(215, 638),
            Pt::on(215, 82),
            Pt::on(280, 82),
            Pt::on(280, 0),
        ])]),
    );

    push_glyph(
        Some('J'),
        500,
        GlyphBody::Simple(vec![{
            let mut pts = vec![Pt::on(340, 720), Pt::on(430, 720)];
            pts.extend(arc_pts(245.0, 210.0, 185.0, 210.0, 0.0, -165.0, 4));
            pts.extend(arc_pts(245.0, 210.0, 95.0, 125.0, -165.0, 0.0, 4));
            ensure_cw(pts)
        }]),
    );

    push_glyph(
        Some('K'),
        620,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(70, 0),
            Pt::on(70, 720),
            Pt::on(160, 720),
            Pt::on(160, 395),
            Pt::on(465, 720),
            Pt::on(585, 720),
            Pt::on(285, 405),
            Pt::on(590, 0),
            Pt::on(470, 0),
            Pt::on(215, 335),
            Pt::on(160, 275),
            Pt::on(160, 0),
        ])]),
    );

    push_glyph(
        Some('L'),
        540,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(70, 0),
            Pt::on(70, 720),
            Pt::on(160, 720),
            Pt::on(160, 88),
            Pt::on(495, 88),
            Pt::on(495, 0),
        ])]),
    );

    push_glyph(
        Some('M'),
        760,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(70, 0),
            Pt::on(70, 720),
            Pt::on(185, 720),
            Pt::on(380, 240),
            Pt::on(575, 720),
            Pt::on(690, 720),
            Pt::on(690, 0),
            Pt::on(602, 0),
            Pt::on(602, 540),
            Pt::on(418, 95),
            Pt::on(342, 95),
            Pt::on(158, 540),
            Pt::on(158, 0),
        ])]),
    );

    let cap_n_gid = push_glyph(
        Some('N'),
        660,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(70, 0),
            Pt::on(70, 720),
            Pt::on(170, 720),
            Pt::on(502, 165),
            Pt::on(502, 720),
            Pt::on(590, 720),
            Pt::on(590, 0),
            Pt::on(490, 0),
            Pt::on(158, 555),
            Pt::on(158, 0),
        ])]),
    );

    let cap_o_gid = push_glyph(
        Some('O'),
        700,
        GlyphBody::Simple(vec![
            ellipse_pts(350.0, 360.0, 295.0, 360.0, true),
            ellipse_pts(350.0, 360.0, 200.0, 270.0, false),
        ]),
    );

    push_glyph(
        Some('P'),
        620,
        GlyphBody::Simple(vec![
            ensure_cw(vec![
                Pt::on(70, 0),
                Pt::on(70, 720),
                Pt::on(370, 720),
                Pt::off(565, 720),
                Pt::on(565, 515),
                Pt::off(565, 310),
                Pt::on(370, 310),
                Pt::on(160, 310),
                Pt::on(160, 0),
            ]),
            right_bowl_ccw(160, 475, 396, 634, 115),
        ]),
    );

    push_glyph(
        Some('Q'),
        700,
        GlyphBody::Simple(vec![
            ellipse_pts(350.0, 360.0, 295.0, 360.0, true),
            ellipse_pts(350.0, 360.0, 200.0, 270.0, false),
            skew_bar_cw(520, 375, -75, 165, 95),
        ]),
    );

    push_glyph(
        Some('R'),
        640,
        GlyphBody::Simple(vec![
            ensure_cw(vec![
                Pt::on(70, 0),
                Pt::on(70, 720),
                Pt::on(365, 720),
                Pt::off(565, 720),
                Pt::on(565, 520),
                Pt::off(565, 355),
                Pt::on(425, 325),
                Pt::on(595, 0),
                Pt::on(488, 0),
                Pt::on(332, 315),
                Pt::on(160, 315),
                Pt::on(160, 0),
            ]),
            right_bowl_ccw(160, 475, 402, 634, 110),
        ]),
    );

    push_glyph(
        Some('S'),
        600,
        GlyphBody::Simple(vec![s_curve_cw(55.0, 545.0, 0.0, 720.0, 88.0)]),
    );

    push_glyph(
        Some('T'),
        600,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(255, 0),
            Pt::on(255, 632),
            Pt::on(45, 632),
            Pt::on(45, 720),
            Pt::on(555, 720),
            Pt::on(555, 632),
            Pt::on(345, 632),
            Pt::on(345, 0),
        ])]),
    );

    let cap_u_gid = push_glyph(
        Some('U'),
        660,
        GlyphBody::Simple(vec![{
            let mut pts = vec![Pt::on(70, 720), Pt::on(160, 720)];
            pts.extend(arc_pts(330.0, 240.0, 170.0, 155.0, 180.0, 360.0, 4));
            pts.push(Pt::on(500, 720));
            pts.push(Pt::on(590, 720));
            pts.extend(arc_pts(330.0, 240.0, 260.0, 240.0, 360.0, 180.0, 4));
            ensure_cw(pts)
        }]),
    );

    push_glyph(
        Some('V'),
        640,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(265, 0),
            Pt::on(35, 720),
            Pt::on(135, 720),
            Pt::on(320, 130),
            Pt::on(505, 720),
            Pt::on(605, 720),
            Pt::on(375, 0),
        ])]),
    );

    push_glyph(
        Some('W'),
        840,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(175, 0),
            Pt::on(30, 720),
            Pt::on(125, 720),
            Pt::on(228, 175),
            Pt::on(370, 720),
            Pt::on(470, 720),
            Pt::on(612, 175),
            Pt::on(715, 720),
            Pt::on(810, 720),
            Pt::on(665, 0),
            Pt::on(565, 0),
            Pt::on(420, 540),
            Pt::on(275, 0),
        ])]),
    );

    push_glyph(
        Some('X'),
        620,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(45, 0),
            Pt::on(252, 365),
            Pt::on(55, 720),
            Pt::on(160, 720),
            Pt::on(310, 445),
            Pt::on(460, 720),
            Pt::on(565, 720),
            Pt::on(368, 365),
            Pt::on(575, 0),
            Pt::on(465, 0),
            Pt::on(310, 285),
            Pt::on(155, 0),
        ])]),
    );

    push_glyph(
        Some('Y'),
        620,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(265, 0),
            Pt::on(265, 310),
            Pt::on(45, 720),
            Pt::on(150, 720),
            Pt::on(310, 405),
            Pt::on(470, 720),
            Pt::on(575, 720),
            Pt::on(355, 310),
            Pt::on(355, 0),
        ])]),
    );

    push_glyph(
        Some('Z'),
        600,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(55, 0),
            Pt::on(55, 85),
            Pt::on(415, 632),
            Pt::on(65, 632),
            Pt::on(65, 720),
            Pt::on(545, 720),
            Pt::on(545, 635),
            Pt::on(185, 88),
            Pt::on(550, 88),
            Pt::on(550, 0),
        ])]),
    );

    // 0x5B..=0x60
    push_glyph(
        Some('['),
        320,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(75, -120),
            Pt::on(75, 720),
            Pt::on(265, 720),
            Pt::on(265, 640),
            Pt::on(155, 640),
            Pt::on(155, -40),
            Pt::on(265, -40),
            Pt::on(265, -120),
        ])]),
    );
    push_glyph(
        Some('\\'),
        440,
        GlyphBody::Simple(vec![skew_bar_cw(315, 45, -60, 740, 80)]),
    );
    push_glyph(
        Some(']'),
        320,
        GlyphBody::Simple(vec![ensure_cw(mirror_x(
            &[
                Pt::on(75, -120),
                Pt::on(75, 720),
                Pt::on(265, 720),
                Pt::on(265, 640),
                Pt::on(155, 640),
                Pt::on(155, -40),
                Pt::on(265, -40),
                Pt::on(265, -120),
            ],
            160,
        ))]),
    );
    push_glyph(
        Some('^'),
        540,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(75, 440),
            Pt::on(230, 720),
            Pt::on(310, 720),
            Pt::on(465, 440),
            Pt::on(375, 440),
            Pt::on(270, 625),
            Pt::on(165, 440),
        ])]),
    );
    push_glyph(
        Some('_'),
        540,
        GlyphBody::Simple(vec![rect_cw(20, -140, 520, -60)]),
    );
    push_glyph(
        Some('`'),
        340,
        GlyphBody::Simple(vec![skew_bar_cw(185, 65, 550, 720, 85)]),
    );

    // 0x61..=0x7A Lowercase a-z (x-height 520)
    let low_a_gid = push_glyph(
        Some('a'),
        540,
        GlyphBody::Simple(vec![
            ensure_cw(vec![
                Pt::on(390, 0),
                Pt::on(390, 55),
                Pt::off(325, 0),
                Pt::on(225, 0),
                Pt::off(45, 0),
                Pt::on(45, 260),
                Pt::off(45, 520),
                Pt::on(225, 520),
                Pt::off(325, 520),
                Pt::on(390, 465),
                Pt::on(390, 520),
                Pt::on(480, 520),
                Pt::on(480, 0),
            ]),
            ellipse_pts(260.0, 260.0, 128.0, 178.0, false),
        ]),
    );

    let low_b_outer = ensure_cw(vec![
        Pt::on(60, 0),
        Pt::on(60, 720),
        Pt::on(148, 720),
        Pt::on(148, 465),
        Pt::off(215, 520),
        Pt::on(315, 520),
        Pt::off(505, 520),
        Pt::on(505, 260),
        Pt::off(505, 0),
        Pt::on(315, 0),
        Pt::off(215, 0),
        Pt::on(148, 55),
        Pt::on(148, 0),
    ]);
    let low_b_hole = ellipse_pts(280.0, 260.0, 134.0, 178.0, false);

    push_glyph(
        Some('b'),
        560,
        GlyphBody::Simple(vec![low_b_outer.clone(), low_b_hole.clone()]),
    );

    let low_c_gid = push_glyph(
        Some('c'),
        500,
        GlyphBody::Simple(vec![arc_band_cw(
            270.0, 260.0, 225.0, 260.0, 138.0, 178.0, 315.0, 45.0, 7,
        )]),
    );

    push_glyph(
        Some('d'),
        560,
        GlyphBody::Simple(vec![
            ensure_cw(mirror_x(&low_b_outer, 280)),
            ensure_ccw(mirror_x(&low_b_hole, 280)),
        ]),
    );

    let low_e_gid = push_glyph(
        Some('e'),
        540,
        GlyphBody::Simple(vec![
            {
                let mut pts = vec![Pt::on(495, 225), Pt::on(134, 225)];
                pts.extend(arc_pts(275.0, 260.0, 145.0, 178.0, 195.0, 318.0, 3));
                pts.push(Pt::on(465, 85));
                pts.extend(arc_pts(270.0, 260.0, 225.0, 260.0, 318.0, 0.0, 7));
                ensure_cw(pts)
            },
            ensure_ccw({
                let mut hole = vec![Pt::on(134, 300), Pt::on(408, 300)];
                hole.extend(arc_pts(272.0, 300.0, 136.0, 142.0, 0.0, 180.0, 4));
                hole
            }),
        ]),
    );

    push_glyph(
        Some('f'),
        340,
        GlyphBody::Simple(vec![{
            let pts = vec![
                Pt::on(118, 0),
                Pt::on(118, 438),
                Pt::on(40, 438),
                Pt::on(40, 520),
                Pt::on(118, 520),
                Pt::on(118, 575),
                Pt::off(118, 720),
                Pt::on(260, 720),
                Pt::on(315, 720),
                Pt::on(315, 636),
                Pt::on(265, 636),
                Pt::off(205, 636),
                Pt::on(205, 570),
                Pt::on(205, 520),
                Pt::on(300, 520),
                Pt::on(300, 438),
                Pt::on(205, 438),
                Pt::on(205, 0),
            ];
            ensure_cw(pts)
        }]),
    );

    push_glyph(
        Some('g'),
        560,
        GlyphBody::Simple(vec![
            {
                let mut pts = vec![Pt::on(412, 520), Pt::on(500, 520), Pt::on(500, -10)];
                pts.extend(arc_pts(275.0, -10.0, 225.0, 190.0, 0.0, -155.0, 4));
                pts.push(Pt::on(145, -110));
                pts.extend(arc_pts(275.0, -10.0, 137.0, 110.0, -150.0, 0.0, 4));
                pts.push(Pt::on(412, 55));
                pts.push(Pt::off(345, 0));
                pts.push(Pt::on(245, 0));
                pts.push(Pt::off(55, 0));
                pts.push(Pt::on(55, 260));
                pts.push(Pt::off(55, 520));
                pts.push(Pt::on(245, 520));
                pts.push(Pt::off(345, 520));
                pts.push(Pt::on(412, 465));
                ensure_cw(pts)
            },
            ellipse_pts(280.0, 260.0, 134.0, 178.0, false),
        ]),
    );

    push_glyph(
        Some('h'),
        560,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(60, 0),
            Pt::on(60, 720),
            Pt::on(148, 720),
            Pt::on(148, 455),
            Pt::off(215, 520),
            Pt::on(330, 520),
            Pt::off(500, 520),
            Pt::on(500, 340),
            Pt::on(500, 0),
            Pt::on(412, 0),
            Pt::on(412, 330),
            Pt::off(412, 438),
            Pt::on(290, 438),
            Pt::off(148, 438),
            Pt::on(148, 320),
            Pt::on(148, 0),
        ])]),
    );

    push_glyph(
        Some('i'),
        240,
        GlyphBody::Simple(vec![rect_cw(76, 0, 164, 520), rect_cw(76, 615, 164, 710)]),
    );

    push_glyph(
        Some('j'),
        260,
        GlyphBody::Simple(vec![
            ensure_cw(vec![
                Pt::on(96, 520),
                Pt::on(184, 520),
                Pt::on(184, -30),
                Pt::off(184, -200),
                Pt::on(40, -200),
                Pt::on(15, -200),
                Pt::on(15, -118),
                Pt::on(42, -118),
                Pt::off(96, -118),
                Pt::on(96, -35),
            ]),
            rect_cw(96, 615, 184, 710),
        ]),
    );

    push_glyph(
        Some('k'),
        520,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(60, 0),
            Pt::on(60, 720),
            Pt::on(148, 720),
            Pt::on(148, 285),
            Pt::on(370, 520),
            Pt::on(485, 520),
            Pt::on(265, 290),
            Pt::on(495, 0),
            Pt::on(380, 0),
            Pt::on(195, 235),
            Pt::on(148, 185),
            Pt::on(148, 0),
        ])]),
    );

    push_glyph(
        Some('l'),
        240,
        GlyphBody::Simple(vec![rect_cw(76, 0, 164, 720)]),
    );

    push_glyph(
        Some('m'),
        800,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(60, 0),
            Pt::on(60, 520),
            Pt::on(145, 520),
            Pt::on(145, 458),
            Pt::off(200, 520),
            Pt::on(295, 520),
            Pt::off(382, 520),
            Pt::on(418, 450),
            Pt::off(478, 520),
            Pt::on(575, 520),
            Pt::off(740, 520),
            Pt::on(740, 340),
            Pt::on(740, 0),
            Pt::on(655, 0),
            Pt::on(655, 330),
            Pt::off(655, 438),
            Pt::on(550, 438),
            Pt::off(442, 438),
            Pt::on(442, 325),
            Pt::on(442, 0),
            Pt::on(358, 0),
            Pt::on(358, 330),
            Pt::off(358, 438),
            Pt::on(260, 438),
            Pt::off(145, 438),
            Pt::on(145, 325),
            Pt::on(145, 0),
        ])]),
    );

    let low_n_gid = push_glyph(
        Some('n'),
        560,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(60, 0),
            Pt::on(60, 520),
            Pt::on(148, 520),
            Pt::on(148, 455),
            Pt::off(215, 520),
            Pt::on(330, 520),
            Pt::off(500, 520),
            Pt::on(500, 340),
            Pt::on(500, 0),
            Pt::on(412, 0),
            Pt::on(412, 330),
            Pt::off(412, 438),
            Pt::on(290, 438),
            Pt::off(148, 438),
            Pt::on(148, 320),
            Pt::on(148, 0),
        ])]),
    );

    let low_o_gid = push_glyph(
        Some('o'),
        560,
        GlyphBody::Simple(vec![
            ellipse_pts(280.0, 260.0, 230.0, 260.0, true),
            ellipse_pts(280.0, 260.0, 142.0, 178.0, false),
        ]),
    );

    let low_p_outer = ensure_cw(vec![
        Pt::on(60, -200),
        Pt::on(60, 520),
        Pt::on(148, 520),
        Pt::on(148, 465),
        Pt::off(215, 520),
        Pt::on(315, 520),
        Pt::off(505, 520),
        Pt::on(505, 260),
        Pt::off(505, 0),
        Pt::on(315, 0),
        Pt::off(215, 0),
        Pt::on(148, 55),
        Pt::on(148, -200),
    ]);
    push_glyph(
        Some('p'),
        560,
        GlyphBody::Simple(vec![low_p_outer.clone(), low_b_hole.clone()]),
    );

    push_glyph(
        Some('q'),
        560,
        GlyphBody::Simple(vec![
            ensure_cw(mirror_x(&low_p_outer, 280)),
            ensure_ccw(mirror_x(&low_b_hole, 280)),
        ]),
    );

    push_glyph(
        Some('r'),
        360,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(60, 0),
            Pt::on(60, 520),
            Pt::on(148, 520),
            Pt::on(148, 445),
            Pt::off(195, 520),
            Pt::on(290, 520),
            Pt::on(335, 520),
            Pt::on(335, 434),
            Pt::on(280, 434),
            Pt::off(148, 434),
            Pt::on(148, 305),
            Pt::on(148, 0),
        ])]),
    );

    push_glyph(
        Some('s'),
        480,
        GlyphBody::Simple(vec![s_curve_cw(45.0, 435.0, 0.0, 520.0, 78.0)]),
    );

    push_glyph(
        Some('t'),
        360,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(125, 95),
            Pt::on(125, 438),
            Pt::on(35, 438),
            Pt::on(35, 520),
            Pt::on(125, 520),
            Pt::on(125, 665),
            Pt::on(212, 665),
            Pt::on(212, 520),
            Pt::on(325, 520),
            Pt::on(325, 438),
            Pt::on(212, 438),
            Pt::on(212, 115),
            Pt::off(212, 78),
            Pt::on(268, 78),
            Pt::on(325, 78),
            Pt::on(325, 0),
            Pt::on(245, 0),
            Pt::off(125, 0),
        ])]),
    );

    let low_u_gid = push_glyph(
        Some('u'),
        560,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(60, 520),
            Pt::on(148, 520),
            Pt::on(148, 190),
            Pt::off(148, 82),
            Pt::on(270, 82),
            Pt::off(412, 82),
            Pt::on(412, 200),
            Pt::on(412, 520),
            Pt::on(500, 520),
            Pt::on(500, 0),
            Pt::on(412, 0),
            Pt::on(412, 65),
            Pt::off(345, 0),
            Pt::on(230, 0),
            Pt::off(60, 0),
            Pt::on(60, 180),
        ])]),
    );

    push_glyph(
        Some('v'),
        500,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(205, 0),
            Pt::on(35, 520),
            Pt::on(130, 520),
            Pt::on(250, 115),
            Pt::on(370, 520),
            Pt::on(465, 520),
            Pt::on(295, 0),
        ])]),
    );

    push_glyph(
        Some('w'),
        720,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(155, 0),
            Pt::on(30, 520),
            Pt::on(120, 520),
            Pt::on(204, 145),
            Pt::on(315, 520),
            Pt::on(405, 520),
            Pt::on(516, 145),
            Pt::on(600, 520),
            Pt::on(690, 520),
            Pt::on(565, 0),
            Pt::on(475, 0),
            Pt::on(360, 380),
            Pt::on(245, 0),
        ])]),
    );

    push_glyph(
        Some('x'),
        500,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(35, 0),
            Pt::on(195, 265),
            Pt::on(45, 520),
            Pt::on(145, 520),
            Pt::on(250, 335),
            Pt::on(355, 520),
            Pt::on(455, 520),
            Pt::on(305, 265),
            Pt::on(465, 0),
            Pt::on(365, 0),
            Pt::on(250, 195),
            Pt::on(135, 0),
        ])]),
    );

    let low_y_gid = push_glyph(
        Some('y'),
        500,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(95, -200),
            Pt::on(180, 0),
            Pt::on(30, 520),
            Pt::on(125, 520),
            Pt::on(230, 130),
            Pt::on(370, 520),
            Pt::on(465, 520),
            Pt::on(190, -200),
        ])]),
    );

    push_glyph(
        Some('z'),
        480,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(45, 0),
            Pt::on(45, 78),
            Pt::on(315, 438),
            Pt::on(55, 438),
            Pt::on(55, 520),
            Pt::on(435, 520),
            Pt::on(435, 442),
            Pt::on(165, 82),
            Pt::on(440, 82),
            Pt::on(440, 0),
        ])]),
    );

    // 0x7B..=0x7E
    push_glyph(
        Some('{'),
        360,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(285, -120),
            Pt::on(210, -120),
            Pt::off(135, -120),
            Pt::on(135, -30),
            Pt::on(135, 225),
            Pt::off(135, 275),
            Pt::on(65, 290),
            Pt::on(65, 370),
            Pt::off(135, 385),
            Pt::on(135, 435),
            Pt::on(135, 630),
            Pt::off(135, 720),
            Pt::on(210, 720),
            Pt::on(285, 720),
            Pt::on(285, 640),
            Pt::on(235, 640),
            Pt::off(215, 640),
            Pt::on(215, 600),
            Pt::on(215, 420),
            Pt::off(215, 345),
            Pt::on(145, 330),
            Pt::off(215, 315),
            Pt::on(215, 240),
            Pt::on(215, 0),
            Pt::off(215, -40),
            Pt::on(235, -40),
            Pt::on(285, -40),
        ])]),
    );
    push_glyph(
        Some('|'),
        280,
        GlyphBody::Simple(vec![rect_cw(100, -140, 180, 740)]),
    );
    push_glyph(
        Some('}'),
        360,
        GlyphBody::Simple(vec![ensure_cw(mirror_x(
            &[
                Pt::on(285, -120),
                Pt::on(210, -120),
                Pt::off(135, -120),
                Pt::on(135, -30),
                Pt::on(135, 225),
                Pt::off(135, 275),
                Pt::on(65, 290),
                Pt::on(65, 370),
                Pt::off(135, 385),
                Pt::on(135, 435),
                Pt::on(135, 630),
                Pt::off(135, 720),
                Pt::on(210, 720),
                Pt::on(285, 720),
                Pt::on(285, 640),
                Pt::on(235, 640),
                Pt::off(215, 640),
                Pt::on(215, 600),
                Pt::on(215, 420),
                Pt::off(215, 345),
                Pt::on(145, 330),
                Pt::off(215, 315),
                Pt::on(215, 240),
                Pt::on(215, 0),
                Pt::off(215, -40),
                Pt::on(235, -40),
                Pt::on(285, -40),
            ],
            180,
        ))]),
    );
    push_glyph(
        Some('~'),
        580,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(65, 290),
            Pt::off(165, 435),
            Pt::on(290, 355),
            Pt::off(415, 275),
            Pt::on(515, 415),
            Pt::on(515, 315),
            Pt::off(415, 175),
            Pt::on(290, 255),
            Pt::off(165, 335),
            Pt::on(65, 195),
        ])]),
    );

    // Typographic punctuation that web text uses constantly: curly quotes, dashes,
    // ellipsis, bullets and the no-break space. The quotes reuse the comma's outline,
    // raised to the cap band; opening quotes are that outline turned by 180 degrees.
    let closing_quote = |dx: i16| {
        ensure_cw(vec![
            Pt::on(85 + dx, 615),
            Pt::on(85 + dx, 720),
            Pt::on(175 + dx, 720),
            Pt::on(175 + dx, 615),
            Pt::on(115 + dx, 480),
            Pt::on(55 + dx, 480),
            Pt::on(105 + dx, 615),
        ])
    };
    let opening_quote = |dx: i16| {
        ensure_cw(
            closing_quote(0)
                .into_iter()
                .map(|p| Pt {
                    x: 230 - p.x + dx,
                    y: 1200 - p.y,
                    on: p.on,
                })
                .collect(),
        )
    };
    push_glyph(
        Some('\u{2018}'),
        240,
        GlyphBody::Simple(vec![opening_quote(0)]),
    );
    push_glyph(
        Some('\u{2019}'),
        240,
        GlyphBody::Simple(vec![closing_quote(0)]),
    );
    push_glyph(
        Some('\u{201C}'),
        390,
        GlyphBody::Simple(vec![opening_quote(0), opening_quote(150)]),
    );
    push_glyph(
        Some('\u{201D}'),
        390,
        GlyphBody::Simple(vec![closing_quote(0), closing_quote(150)]),
    );
    push_glyph(
        Some('\u{2013}'),
        500,
        GlyphBody::Simple(vec![rect_cw(0, 315, 500, 405)]),
    );
    push_glyph(
        Some('\u{2014}'),
        1000,
        GlyphBody::Simple(vec![rect_cw(0, 315, 1000, 405)]),
    );
    push_glyph(
        Some('\u{2026}'),
        780,
        GlyphBody::Simple(vec![
            rect_cw(85, 0, 175, 95),
            rect_cw(345, 0, 435, 95),
            rect_cw(605, 0, 695, 95),
        ]),
    );
    push_glyph(
        Some('\u{2022}'),
        460,
        GlyphBody::Simple(vec![ellipse_pts(230.0, 360.0, 110.0, 110.0, true)]),
    );
    push_glyph(
        Some('\u{00B7}'),
        260,
        GlyphBody::Simple(vec![rect_cw(85, 310, 175, 400)]),
    );

    // Helper base glyphs for Latin-1 accented characters
    let dotless_i_gid = push_glyph(
        Some('\u{0131}'),
        240,
        GlyphBody::Simple(vec![rect_cw(76, 0, 164, 520)]),
    );

    // Diacritic marks positioned for lowercase (x-height 520, accent band 575..735)
    let acute_gid = push_glyph(
        None,
        0,
        GlyphBody::Simple(vec![skew_bar_cw(0, 110, 580, 740, 85)]),
    );
    let grave_gid = push_glyph(
        None,
        0,
        GlyphBody::Simple(vec![skew_bar_cw(110, 0, 580, 740, 85)]),
    );
    let circumflex_gid = push_glyph(
        None,
        0,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(0, 580),
            Pt::on(110, 735),
            Pt::on(190, 735),
            Pt::on(300, 580),
            Pt::on(220, 580),
            Pt::on(150, 675),
            Pt::on(80, 580),
        ])]),
    );
    let tilde_gid = push_glyph(
        None,
        0,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(0, 600),
            Pt::off(80, 720),
            Pt::on(165, 655),
            Pt::off(250, 590),
            Pt::on(330, 705),
            Pt::on(330, 625),
            Pt::off(250, 510),
            Pt::on(165, 575),
            Pt::off(80, 640),
            Pt::on(0, 525),
        ])]),
    );
    let diaeresis_gid = push_glyph(
        None,
        0,
        GlyphBody::Simple(vec![rect_cw(0, 595, 85, 685), rect_cw(175, 595, 260, 685)]),
    );
    let ring_gid = push_glyph(
        None,
        0,
        GlyphBody::Simple(vec![
            ellipse_pts(110.0, 650.0, 85.0, 85.0, true),
            ellipse_pts(110.0, 650.0, 42.0, 42.0, false),
        ]),
    );
    let cedilla_gid = push_glyph(
        None,
        0,
        GlyphBody::Simple(vec![ensure_cw(vec![
            Pt::on(45, 0),
            Pt::on(105, 0),
            Pt::on(105, -45),
            Pt::off(180, -45),
            Pt::on(180, -110),
            Pt::off(180, -180),
            Pt::on(80, -180),
            Pt::on(25, -180),
            Pt::on(25, -125),
            Pt::on(78, -125),
            Pt::off(118, -125),
            Pt::on(118, -98),
            Pt::off(118, -75),
            Pt::on(45, -75),
        ])]),
    );

    // The no-break space and the other Unicode spaces (thin, narrow no-break as in French
    // "2 793 000", figure, ...) draw like a space; zero-width characters draw nothing.
    for code in [
        0x00A0, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007,
    ]
    .into_iter()
    .chain([0x2008, 0x2009, 0x200A, 0x202F, 0x205F])
    {
        cmap.insert(code, space_gid);
    }
    let zero_width_gid = glyphs.len() as u16;
    glyphs.push(GlyphSpec {
        advance: 0,
        body: GlyphBody::Empty,
    });
    for code in [0x200B, 0x200C, 0x200D, 0x2060, 0xFEFF]
        .into_iter()
        .chain(0xFE00..=0xFE0F)
    {
        cmap.insert(code, zero_width_gid);
    }
    let add_composite = |glyphs: &mut Vec<GlyphSpec>,
                         cmap: &mut BTreeMap<u32, u16>,
                         ch: char,
                         base_gid: u16,
                         mark_gid: u16,
                         mark_dx: i16,
                         mark_dy: i16| {
        let advance = glyphs[base_gid as usize].advance;
        let gid = glyphs.len() as u16;
        glyphs.push(GlyphSpec {
            advance,
            body: GlyphBody::Composite(vec![
                Component {
                    glyph_id: base_gid,
                    dx: 0,
                    dy: 0,
                },
                Component {
                    glyph_id: mark_gid,
                    dx: mark_dx,
                    dy: mark_dy,
                },
            ]),
        });
        cmap.insert(ch as u32, gid);
    };

    // Uppercase Latin-1 accented characters (marks lifted +190 above cap height)
    add_composite(&mut glyphs, &mut cmap, 'À', cap_a_gid, grave_gid, 230, 185);
    add_composite(&mut glyphs, &mut cmap, 'Á', cap_a_gid, acute_gid, 230, 185);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Â',
        cap_a_gid,
        circumflex_gid,
        180,
        185,
    );
    add_composite(&mut glyphs, &mut cmap, 'Ã', cap_a_gid, tilde_gid, 165, 185);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Ä',
        cap_a_gid,
        diaeresis_gid,
        200,
        185,
    );
    add_composite(&mut glyphs, &mut cmap, 'Å', cap_a_gid, ring_gid, 220, 185);
    add_composite(&mut glyphs, &mut cmap, 'Ç', cap_c_gid, cedilla_gid, 250, 0);
    add_composite(&mut glyphs, &mut cmap, 'È', cap_e_gid, grave_gid, 190, 185);
    add_composite(&mut glyphs, &mut cmap, 'É', cap_e_gid, acute_gid, 190, 185);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Ê',
        cap_e_gid,
        circumflex_gid,
        140,
        185,
    );
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Ë',
        cap_e_gid,
        diaeresis_gid,
        160,
        185,
    );
    add_composite(&mut glyphs, &mut cmap, 'Ì', cap_i_gid, grave_gid, 75, 185);
    add_composite(&mut glyphs, &mut cmap, 'Í', cap_i_gid, acute_gid, 75, 185);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Î',
        cap_i_gid,
        circumflex_gid,
        20,
        185,
    );
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Ï',
        cap_i_gid,
        diaeresis_gid,
        40,
        185,
    );
    add_composite(&mut glyphs, &mut cmap, 'Ñ', cap_n_gid, tilde_gid, 165, 185);
    add_composite(&mut glyphs, &mut cmap, 'Ò', cap_o_gid, grave_gid, 250, 185);
    add_composite(&mut glyphs, &mut cmap, 'Ó', cap_o_gid, acute_gid, 250, 185);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Ô',
        cap_o_gid,
        circumflex_gid,
        200,
        185,
    );
    add_composite(&mut glyphs, &mut cmap, 'Õ', cap_o_gid, tilde_gid, 185, 185);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Ö',
        cap_o_gid,
        diaeresis_gid,
        220,
        185,
    );
    add_composite(&mut glyphs, &mut cmap, 'Ù', cap_u_gid, grave_gid, 230, 185);
    add_composite(&mut glyphs, &mut cmap, 'Ú', cap_u_gid, acute_gid, 230, 185);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Û',
        cap_u_gid,
        circumflex_gid,
        180,
        185,
    );
    add_composite(
        &mut glyphs,
        &mut cmap,
        'Ü',
        cap_u_gid,
        diaeresis_gid,
        200,
        185,
    );

    // Lowercase Latin-1 accented characters
    add_composite(&mut glyphs, &mut cmap, 'à', low_a_gid, grave_gid, 170, 0);
    add_composite(&mut glyphs, &mut cmap, 'á', low_a_gid, acute_gid, 170, 0);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'â',
        low_a_gid,
        circumflex_gid,
        120,
        0,
    );
    add_composite(&mut glyphs, &mut cmap, 'ã', low_a_gid, tilde_gid, 105, 0);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'ä',
        low_a_gid,
        diaeresis_gid,
        140,
        0,
    );
    add_composite(&mut glyphs, &mut cmap, 'å', low_a_gid, ring_gid, 160, 0);
    add_composite(&mut glyphs, &mut cmap, 'ç', low_c_gid, cedilla_gid, 175, 0);
    add_composite(&mut glyphs, &mut cmap, 'è', low_e_gid, grave_gid, 170, 0);
    add_composite(&mut glyphs, &mut cmap, 'é', low_e_gid, acute_gid, 170, 0);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'ê',
        low_e_gid,
        circumflex_gid,
        120,
        0,
    );
    add_composite(
        &mut glyphs,
        &mut cmap,
        'ë',
        low_e_gid,
        diaeresis_gid,
        140,
        0,
    );
    add_composite(&mut glyphs, &mut cmap, 'ì', dotless_i_gid, grave_gid, 25, 0);
    add_composite(&mut glyphs, &mut cmap, 'í', dotless_i_gid, acute_gid, 25, 0);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'î',
        dotless_i_gid,
        circumflex_gid,
        -30,
        0,
    );
    add_composite(
        &mut glyphs,
        &mut cmap,
        'ï',
        dotless_i_gid,
        diaeresis_gid,
        -10,
        0,
    );
    add_composite(&mut glyphs, &mut cmap, 'ñ', low_n_gid, tilde_gid, 115, 0);
    add_composite(&mut glyphs, &mut cmap, 'ò', low_o_gid, grave_gid, 180, 0);
    add_composite(&mut glyphs, &mut cmap, 'ó', low_o_gid, acute_gid, 180, 0);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'ô',
        low_o_gid,
        circumflex_gid,
        130,
        0,
    );
    add_composite(&mut glyphs, &mut cmap, 'õ', low_o_gid, tilde_gid, 115, 0);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'ö',
        low_o_gid,
        diaeresis_gid,
        150,
        0,
    );
    add_composite(&mut glyphs, &mut cmap, 'ù', low_u_gid, grave_gid, 180, 0);
    add_composite(&mut glyphs, &mut cmap, 'ú', low_u_gid, acute_gid, 180, 0);
    add_composite(
        &mut glyphs,
        &mut cmap,
        'û',
        low_u_gid,
        circumflex_gid,
        130,
        0,
    );
    add_composite(
        &mut glyphs,
        &mut cmap,
        'ü',
        low_u_gid,
        diaeresis_gid,
        150,
        0,
    );
    add_composite(
        &mut glyphs,
        &mut cmap,
        'ÿ',
        low_y_gid,
        diaeresis_gid,
        120,
        0,
    );
    cmap.insert(0x00A0, space_gid);

    symbols::append(&mut glyphs, &mut cmap);
    (glyphs, cmap)
}

fn glyph_bounds(glyphs: &[GlyphSpec], idx: usize) -> GlyphBoundsI16 {
    match &glyphs[idx].body {
        GlyphBody::Empty => GlyphBoundsI16 {
            xmin: 0,
            ymin: 0,
            xmax: 0,
            ymax: 0,
        },
        GlyphBody::Simple(contours) => {
            let mut xmin = i16::MAX;
            let mut ymin = i16::MAX;
            let mut xmax = i16::MIN;
            let mut ymax = i16::MIN;
            for c in contours {
                for p in c {
                    xmin = xmin.min(p.x);
                    ymin = ymin.min(p.y);
                    xmax = xmax.max(p.x);
                    ymax = ymax.max(p.y);
                }
            }
            if xmin > xmax {
                GlyphBoundsI16 {
                    xmin: 0,
                    ymin: 0,
                    xmax: 0,
                    ymax: 0,
                }
            } else {
                GlyphBoundsI16 {
                    xmin,
                    ymin,
                    xmax,
                    ymax,
                }
            }
        }
        GlyphBody::Composite(comps) => {
            let mut xmin = i16::MAX;
            let mut ymin = i16::MAX;
            let mut xmax = i16::MIN;
            let mut ymax = i16::MIN;
            for comp in comps {
                let b = glyph_bounds(glyphs, comp.glyph_id as usize);
                if b.xmin <= b.xmax && b.ymin <= b.ymax {
                    xmin = xmin.min(b.xmin.saturating_add(comp.dx));
                    ymin = ymin.min(b.ymin.saturating_add(comp.dy));
                    xmax = xmax.max(b.xmax.saturating_add(comp.dx));
                    ymax = ymax.max(b.ymax.saturating_add(comp.dy));
                }
            }
            if xmin > xmax {
                GlyphBoundsI16 {
                    xmin: 0,
                    ymin: 0,
                    xmax: 0,
                    ymax: 0,
                }
            } else {
                GlyphBoundsI16 {
                    xmin,
                    ymin,
                    xmax,
                    ymax,
                }
            }
        }
    }
}

fn encode_glyf_and_loca(glyphs: &[GlyphSpec], bounds: &[GlyphBoundsI16]) -> (Vec<u8>, Vec<u8>) {
    let mut glyf = Vec::new();
    let mut offsets = Vec::with_capacity(glyphs.len() + 1);

    for (idx, spec) in glyphs.iter().enumerate() {
        offsets.push(glyf.len() as u32);
        let b = bounds[idx];
        match &spec.body {
            GlyphBody::Empty => {}
            GlyphBody::Simple(contours) => {
                write_i16(&mut glyf, contours.len() as i16);
                write_i16(&mut glyf, b.xmin);
                write_i16(&mut glyf, b.ymin);
                write_i16(&mut glyf, b.xmax);
                write_i16(&mut glyf, b.ymax);

                let mut total_pts = 0usize;
                for c in contours {
                    total_pts += c.len();
                    write_u16(&mut glyf, (total_pts - 1) as u16);
                }
                // instructionLength = 0
                write_u16(&mut glyf, 0);

                // Flags (always long 16-bit delta encoding for simplicity & robustness)
                for c in contours {
                    for p in c {
                        glyf.push(if p.on { 0x01 } else { 0x00 });
                    }
                }

                let mut prev_x = 0i16;
                for c in contours {
                    for p in c {
                        write_i16(&mut glyf, p.x - prev_x);
                        prev_x = p.x;
                    }
                }

                let mut prev_y = 0i16;
                for c in contours {
                    for p in c {
                        write_i16(&mut glyf, p.y - prev_y);
                        prev_y = p.y;
                    }
                }

                while glyf.len() % 4 != 0 {
                    glyf.push(0);
                }
            }
            GlyphBody::Composite(comps) => {
                write_i16(&mut glyf, -1);
                write_i16(&mut glyf, b.xmin);
                write_i16(&mut glyf, b.ymin);
                write_i16(&mut glyf, b.xmax);
                write_i16(&mut glyf, b.ymax);

                for (ci, comp) in comps.iter().enumerate() {
                    // ARG_1_AND_2_ARE_WORDS (0x0001) | ARGS_ARE_XY_VALUES (0x0002)
                    let mut flags: u16 = 0x0001 | 0x0002;
                    if ci + 1 < comps.len() {
                        flags |= 0x0020; // MORE_COMPONENTS
                    }
                    write_u16(&mut glyf, flags);
                    write_u16(&mut glyf, comp.glyph_id);
                    write_i16(&mut glyf, comp.dx);
                    write_i16(&mut glyf, comp.dy);
                }

                while glyf.len() % 4 != 0 {
                    glyf.push(0);
                }
            }
        }
    }
    offsets.push(glyf.len() as u32);

    // Long loca format (indexToLocFormat = 1)
    let mut loca = Vec::with_capacity(offsets.len() * 4);
    for off in offsets {
        write_u32(&mut loca, off);
    }
    (glyf, loca)
}

fn encode_cmap_format4(cmap: &BTreeMap<u32, u16>) -> Vec<u8> {
    #[derive(Clone, Copy)]
    struct Seg {
        start: u16,
        end: u16,
        delta: i16,
    }

    let mut segments = Vec::<Seg>::new();
    for (&cp, &gid) in cmap {
        if cp > 0xFFFE {
            continue;
        }
        let code = cp as u16;
        let delta = (gid as i32 - code as i32) as i16;
        if let Some(last) = segments.last_mut() {
            if last.end + 1 == code && last.delta == delta {
                last.end = code;
                continue;
            }
        }
        segments.push(Seg {
            start: code,
            end: code,
            delta,
        });
    }
    // Sentinel segment required by OpenType cmap format 4
    segments.push(Seg {
        start: 0xFFFF,
        end: 0xFFFF,
        delta: 1,
    });

    let seg_count = segments.len() as u16;
    let seg_count_x2 = seg_count * 2;
    let entry_selector = seg_count.ilog2() as u16;
    let search_range = 2 * (1u16 << entry_selector);
    let range_shift = seg_count_x2 - search_range;

    let subtable_len = 16 + (seg_count as usize) * 8;
    let mut subtable = Vec::with_capacity(subtable_len);
    write_u16(&mut subtable, 4); // format
    write_u16(&mut subtable, subtable_len as u16);
    write_u16(&mut subtable, 0); // language
    write_u16(&mut subtable, seg_count_x2);
    write_u16(&mut subtable, search_range);
    write_u16(&mut subtable, entry_selector);
    write_u16(&mut subtable, range_shift);

    for seg in &segments {
        write_u16(&mut subtable, seg.end);
    }
    write_u16(&mut subtable, 0); // reservedPad
    for seg in &segments {
        write_u16(&mut subtable, seg.start);
    }
    for seg in &segments {
        write_i16(&mut subtable, seg.delta);
    }
    for _ in &segments {
        write_u16(&mut subtable, 0); // idRangeOffset
    }

    let mut table = Vec::with_capacity(12 + subtable.len());
    write_u16(&mut table, 0); // cmap version
    write_u16(&mut table, 1); // numTables
    write_u16(&mut table, 3); // platformID: Windows
    write_u16(&mut table, 1); // encodingID: Unicode BMP
    write_u32(&mut table, 12); // subtable offset
    table.extend_from_slice(&subtable);
    table
}

fn encode_name_table() -> Vec<u8> {
    let entries: [(u16, &str); 5] = [
        (1, "LumenTestSans"),
        (2, "Regular"),
        (4, "LumenTestSans Regular"),
        (6, "LumenTestSans-Regular"),
        (13, "Apache-2.0"),
    ];

    let mut string_storage = Vec::new();
    let mut records = Vec::new();
    for (name_id, text) in entries {
        let offset = string_storage.len() as u16;
        for unit in text.encode_utf16() {
            write_u16(&mut string_storage, unit);
        }
        let len = (string_storage.len() as u16) - offset;
        records.push((name_id, len, offset));
    }

    let storage_offset = 6 + (records.len() as u16) * 12;
    let mut table = Vec::with_capacity(storage_offset as usize + string_storage.len());
    write_u16(&mut table, 0); // format
    write_u16(&mut table, records.len() as u16);
    write_u16(&mut table, storage_offset);
    for (name_id, len, offset) in records {
        write_u16(&mut table, 3); // platformID: Windows
        write_u16(&mut table, 1); // encodingID: Unicode BMP
        write_u16(&mut table, 0x0409); // languageID: en-US
        write_u16(&mut table, name_id);
        write_u16(&mut table, len);
        write_u16(&mut table, offset);
    }
    table.extend_from_slice(&string_storage);
    table
}

fn build_lumen_test_sans_ttf() -> Vec<u8> {
    let (glyphs, cmap_map) = make_glyphs();
    let num_glyphs = glyphs.len() as u16;
    let bounds: Vec<GlyphBoundsI16> = (0..glyphs.len())
        .map(|i| glyph_bounds(&glyphs, i))
        .collect();

    let (glyf_data, loca_data) = encode_glyf_and_loca(&glyphs, &bounds);
    let cmap_data = encode_cmap_format4(&cmap_map);
    let name_data = encode_name_table();

    let mut font_xmin = 0i16;
    let mut font_ymin = 0i16;
    let mut font_xmax = 0i16;
    let mut font_ymax = 0i16;
    let mut adv_max = 0u16;
    let mut min_lsb = i16::MAX;
    let mut min_rsb = i16::MAX;
    let mut max_extent = i16::MIN;

    let mut hmtx_data = Vec::with_capacity(glyphs.len() * 4);
    for (idx, spec) in glyphs.iter().enumerate() {
        let b = bounds[idx];
        let lsb = b.xmin;
        write_u16(&mut hmtx_data, spec.advance);
        write_i16(&mut hmtx_data, lsb);

        adv_max = adv_max.max(spec.advance);
        if b.xmin <= b.xmax && b.ymin <= b.ymax {
            font_xmin = font_xmin.min(b.xmin);
            font_ymin = font_ymin.min(b.ymin);
            font_xmax = font_xmax.max(b.xmax);
            font_ymax = font_ymax.max(b.ymax);
            min_lsb = min_lsb.min(lsb);
            let width = b.xmax.saturating_sub(b.xmin);
            let rsb = (spec.advance as i16).saturating_sub(lsb.saturating_add(width));
            min_rsb = min_rsb.min(rsb);
            max_extent = max_extent.max(lsb.saturating_add(width));
        }
    }
    if min_lsb == i16::MAX {
        min_lsb = 0;
        min_rsb = 0;
        max_extent = 0;
    }

    let mut hhea_data = Vec::with_capacity(36);
    write_u16(&mut hhea_data, 1); // majorVersion
    write_u16(&mut hhea_data, 0); // minorVersion
    write_i16(&mut hhea_data, ASCENDER);
    write_i16(&mut hhea_data, DESCENDER);
    write_i16(&mut hhea_data, LINE_GAP);
    write_u16(&mut hhea_data, adv_max);
    write_i16(&mut hhea_data, min_lsb);
    write_i16(&mut hhea_data, min_rsb);
    write_i16(&mut hhea_data, max_extent);
    write_i16(&mut hhea_data, 1); // caretSlopeRise
    write_i16(&mut hhea_data, 0); // caretSlopeRun
    write_i16(&mut hhea_data, 0); // caretOffset
    write_i16(&mut hhea_data, 0); // reserved
    write_i16(&mut hhea_data, 0);
    write_i16(&mut hhea_data, 0);
    write_i16(&mut hhea_data, 0);
    write_i16(&mut hhea_data, 0); // metricDataFormat
    write_u16(&mut hhea_data, num_glyphs);

    let mut max_pts = 0u16;
    let mut max_contours = 0u16;
    let mut max_comp_pts = 0u16;
    let mut max_comp_contours = 0u16;
    let mut max_comp_elems = 0u16;
    for spec in &glyphs {
        match &spec.body {
            GlyphBody::Empty => {}
            GlyphBody::Simple(contours) => {
                let pts: usize = contours.iter().map(|c| c.len()).sum();
                max_pts = max_pts.max(pts as u16);
                max_contours = max_contours.max(contours.len() as u16);
            }
            GlyphBody::Composite(comps) => {
                max_comp_elems = max_comp_elems.max(comps.len() as u16);
                let mut total_pts = 0u16;
                let mut total_c = 0u16;
                for c in comps {
                    if let GlyphBody::Simple(contours) = &glyphs[c.glyph_id as usize].body {
                        total_c += contours.len() as u16;
                        total_pts += contours.iter().map(|ct| ct.len() as u16).sum::<u16>();
                    }
                }
                max_comp_pts = max_comp_pts.max(total_pts);
                max_comp_contours = max_comp_contours.max(total_c);
            }
        }
    }

    let mut maxp_data = Vec::with_capacity(32);
    write_u32(&mut maxp_data, 0x0001_0000); // version 1.0
    write_u16(&mut maxp_data, num_glyphs);
    write_u16(&mut maxp_data, max_pts);
    write_u16(&mut maxp_data, max_contours);
    write_u16(&mut maxp_data, max_comp_pts);
    write_u16(&mut maxp_data, max_comp_contours);
    write_u16(&mut maxp_data, 1); // maxZones
    write_u16(&mut maxp_data, 0); // maxTwilightPoints
    write_u16(&mut maxp_data, 0); // maxStorage
    write_u16(&mut maxp_data, 0); // maxFunctionDefs
    write_u16(&mut maxp_data, 0); // maxInstructionDefs
    write_u16(&mut maxp_data, 0); // maxStackElements
    write_u16(&mut maxp_data, 0); // maxSizeOfInstructions
    write_u16(&mut maxp_data, max_comp_elems);
    write_u16(&mut maxp_data, if max_comp_elems > 0 { 1 } else { 0 }); // maxComponentDepth

    let mut head_data = Vec::with_capacity(54);
    write_u16(&mut head_data, 1); // majorVersion
    write_u16(&mut head_data, 0); // minorVersion
    write_u32(&mut head_data, 0x0001_0000); // fontRevision
    write_u32(&mut head_data, 0); // checkSumAdjustment (filled below)
    write_u32(&mut head_data, 0x5F0F_3CF5); // magicNumber
    write_u16(&mut head_data, 0x000B); // flags
    write_u16(&mut head_data, UNITS_PER_EM);
    write_u32(&mut head_data, 0); // created high
    write_u32(&mut head_data, 0); // created low
    write_u32(&mut head_data, 0); // modified high
    write_u32(&mut head_data, 0); // modified low
    write_i16(&mut head_data, font_xmin);
    write_i16(&mut head_data, font_ymin);
    write_i16(&mut head_data, font_xmax);
    write_i16(&mut head_data, font_ymax);
    write_u16(&mut head_data, 0); // macStyle
    write_u16(&mut head_data, 8); // lowestRecPPEM
    write_i16(&mut head_data, 2); // fontDirectionHint
    write_i16(&mut head_data, 1); // indexToLocFormat (long)
    write_i16(&mut head_data, 0); // glyphDataFormat

    // Assemble sorted sfnt tables
    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"cmap", cmap_data),
        (*b"glyf", glyf_data),
        (*b"head", head_data),
        (*b"hhea", hhea_data),
        (*b"hmtx", hmtx_data),
        (*b"loca", loca_data),
        (*b"maxp", maxp_data),
        (*b"name", name_data),
    ];
    tables.sort_by_key(|(tag, _)| *tag);

    let num_tables = tables.len() as u16;
    let entry_selector = num_tables.ilog2() as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = num_tables * 16 - search_range;

    let dir_end = 12 + (tables.len() * 16);
    let mut out = Vec::new();
    write_u32(&mut out, 0x0001_0000); // sfntVersion
    write_u16(&mut out, num_tables);
    write_u16(&mut out, search_range);
    write_u16(&mut out, entry_selector);
    write_u16(&mut out, range_shift);
    out.resize(dir_end, 0);

    let mut head_offset = 0usize;
    let mut dir_pos = 12usize;
    for (tag, mut data) in tables {
        let unpadded_len = data.len() as u32;
        while data.len() % 4 != 0 {
            data.push(0);
        }
        let checksum = calc_checksum(&data);
        let offset = out.len() as u32;
        if tag == *b"head" {
            head_offset = offset as usize;
        }
        out.extend_from_slice(&data);

        out[dir_pos..dir_pos + 4].copy_from_slice(&tag);
        out[dir_pos + 4..dir_pos + 8].copy_from_slice(&checksum.to_be_bytes());
        out[dir_pos + 8..dir_pos + 12].copy_from_slice(&offset.to_be_bytes());
        out[dir_pos + 12..dir_pos + 16].copy_from_slice(&unpadded_len.to_be_bytes());
        dir_pos += 16;
    }

    let whole_sum = calc_checksum(&out);
    let checksum_adj = 0xB1B0_AFBA_u32.wrapping_sub(whole_sum);
    let adj_pos = head_offset + 8;
    out[adj_pos..adj_pos + 4].copy_from_slice(&checksum_adj.to_be_bytes());

    out
}

fn calc_checksum(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut idx = 0usize;
    while idx < bytes.len() {
        let b0 = bytes.get(idx).copied().unwrap_or(0);
        let b1 = bytes.get(idx + 1).copied().unwrap_or(0);
        let b2 = bytes.get(idx + 2).copied().unwrap_or(0);
        let b3 = bytes.get(idx + 3).copied().unwrap_or(0);
        sum = sum.wrapping_add(u32::from_be_bytes([b0, b1, b2, b3]));
        idx += 4;
    }
    sum
}

fn write_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn write_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}
