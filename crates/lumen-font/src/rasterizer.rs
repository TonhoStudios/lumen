#![forbid(unsafe_code)]

//! Deterministic analytical/supersampled outline glyph rasterizer.
//!
//! Flattens TrueType quadratic Bézier contours adaptively into line segments
//! and computes anti-aliased 8x8 supersampled coverage using the non-zero
//! winding rule, producing identical results on Windows and Linux.

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::ttf::Contour;
use crate::RasterizedGlyph;

const SUB: i32 = 8;
const SUB_F: f32 = 8.0;
const SUB_SAMPLES: u32 = 64;
const FLATTEN_TOLERANCE_SQ: f32 = 0.05 * 0.05;
const MAX_FLATTEN_DEPTH: u8 = 10;

#[derive(Debug, Clone, Copy)]
struct Point2D {
    x: f32,
    y: f32,
}

#[derive(Debug, Clone, Copy)]
struct RawSegment {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

#[derive(Debug, Clone, Copy)]
struct ScanEdge {
    top_y: f32,
    bot_y: f32,
    x_at_top: f32,
    dx_dy: f32,
    dir: i32,
}

#[derive(Debug, Clone, Copy)]
struct BBox {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl BBox {
    const fn empty() -> Self {
        Self {
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
        }
    }

    fn include(&mut self, x: f32, y: f32) {
        if x < self.min_x {
            self.min_x = x;
        }
        if x > self.max_x {
            self.max_x = x;
        }
        if y < self.min_y {
            self.min_y = y;
        }
        if y > self.max_y {
            self.max_y = y;
        }
    }

    fn is_valid(&self) -> bool {
        self.min_x.is_finite()
            && self.max_x.is_finite()
            && self.min_y.is_finite()
            && self.max_y.is_finite()
            && self.max_x > self.min_x
            && self.max_y > self.min_y
    }
}

/// Thickens the strokes of a glyph by `stroke` pixels, half to each side, keeping its advance.
pub(crate) fn embolden(glyph: &mut RasterizedGlyph, stroke: f32) {
    let old_width = glyph.width as usize;
    if old_width == 0 || !stroke.is_finite() || stroke <= 0.0 {
        return;
    }
    let whole = stroke as usize;
    let part = stroke - whole as f32;
    let width = old_width + whole + 1;
    let mut coverage = Vec::with_capacity(width * glyph.height as usize);
    for row in glyph.coverage.chunks_exact(old_width) {
        // `row` drawn again at every offset up to `stroke`, the last one partly covered.
        let at = |x: usize| row.get(x).copied().unwrap_or(0);
        for x in 0..width {
            let full = (0..=whole.min(x)).map(|back| at(x - back)).max();
            let full = f32::from(full.unwrap_or(0));
            let last = x.checked_sub(whole + 1).map_or(0, at);
            coverage.push((full + f32::from(last) * part).min(255.0).round() as u8);
        }
    }
    glyph.width = width as u32;
    glyph.bearing_x -= (stroke * 0.5).round() as i32;
    glyph.coverage = coverage;
}

/// Rasterizes decoded TrueType contours scaled by `scale = font_size_px / units_per_em` and
/// leaning to the right by `slant` pixels per pixel of height.
pub(crate) fn rasterize_contours(
    contours: &[Contour],
    scale: f32,
    slant: f32,
    advance_x: f32,
    limits: &ResourceLimits,
) -> Result<RasterizedGlyph, LumenError> {
    if contours.is_empty() || scale <= 0.0 || !scale.is_finite() {
        return Ok(RasterizedGlyph {
            width: 0,
            height: 0,
            bearing_x: 0,
            bearing_y: 0,
            advance_x,
            coverage: Vec::new(),
        });
    }

    let mut segments = Vec::new();
    let mut bbox = BBox::empty();

    for contour in contours {
        contour_to_segments(contour, scale, slant, &mut segments, &mut bbox);
    }

    if segments.is_empty() || !bbox.is_valid() {
        return Ok(RasterizedGlyph {
            width: 0,
            height: 0,
            bearing_x: 0,
            bearing_y: 0,
            advance_x,
            coverage: Vec::new(),
        });
    }

    let px_left = bbox.min_x.floor() as i32;
    let px_right = bbox.max_x.ceil() as i32;
    let px_top = bbox.min_y.floor() as i32;
    let px_bottom = bbox.max_y.ceil() as i32;

    if px_right <= px_left || px_bottom <= px_top {
        return Ok(RasterizedGlyph {
            width: 0,
            height: 0,
            bearing_x: 0,
            bearing_y: 0,
            advance_x,
            coverage: Vec::new(),
        });
    }

    let width = (px_right - px_left) as u32;
    let height = (px_bottom - px_top) as u32;

    if let Err(violation) = limits.validate_framebuffer_dimensions(width, height) {
        return Err(lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Font,
            violation.kind.as_str(),
            format!("glyph rasterization bounds {width}x{height} exceeded limits: {violation}"),
        ));
    }

    let origin_x = px_left as f32;
    let origin_y = px_top as f32;

    let mut edges = Vec::with_capacity(segments.len());
    for seg in segments {
        let x0 = seg.x0 - origin_x;
        let y0 = seg.y0 - origin_y;
        let x1 = seg.x1 - origin_x;
        let y1 = seg.y1 - origin_y;

        if y0 == y1 {
            continue;
        }
        if y0 < y1 {
            edges.push(ScanEdge {
                top_y: y0,
                bot_y: y1,
                x_at_top: x0,
                dx_dy: (x1 - x0) / (y1 - y0),
                dir: 1,
            });
        } else {
            edges.push(ScanEdge {
                top_y: y1,
                bot_y: y0,
                x_at_top: x1,
                dx_dy: (x0 - x1) / (y0 - y1),
                dir: -1,
            });
        }
    }

    edges.sort_by(|a, b| a.top_y.total_cmp(&b.top_y));

    let w_usize = width as usize;
    let h_usize = height as usize;
    let mut coverage = vec![0u8; w_usize * h_usize];
    let mut row_hits = vec![0u16; w_usize];
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    let sub_width_max = (width as i32) * SUB;
    let width_clamp_hi = (width as f32) + 1.0;

    for py in 0..h_usize {
        row_hits.fill(0);

        for sy in 0..SUB {
            let scan_y = (py as f32) + ((sy as f32) + 0.5) / SUB_F;
            crossings.clear();

            for edge in &edges {
                if edge.top_y > scan_y {
                    break;
                }
                if scan_y < edge.bot_y {
                    let ix = edge.x_at_top + (scan_y - edge.top_y) * edge.dx_dy;
                    crossings.push((ix, edge.dir));
                }
            }

            if crossings.len() < 2 {
                continue;
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));

            let mut winding = 0i32;
            let mut idx = 0usize;
            while idx < crossings.len() {
                let x_start = crossings[idx].0;
                winding += crossings[idx].1;
                idx += 1;
                while idx < crossings.len() && crossings[idx].0 == x_start {
                    winding += crossings[idx].1;
                    idx += 1;
                }
                if winding != 0 {
                    if let Some(&(x_end, _)) = crossings.get(idx) {
                        if x_end > x_start {
                            let xs_clamped = x_start.clamp(-1.0, width_clamp_hi);
                            let xe_clamped = x_end.clamp(-1.0, width_clamp_hi);
                            let s0 =
                                ((xs_clamped * SUB_F - 0.5).ceil() as i32).clamp(0, sub_width_max);
                            let s1 =
                                ((xe_clamped * SUB_F - 0.5).ceil() as i32).clamp(0, sub_width_max);
                            if s0 < s1 {
                                accumulate_span(&mut row_hits, s0, s1);
                            }
                        }
                    }
                }
            }
        }

        let row_offset = py * w_usize;
        for (px, &hits) in row_hits.iter().enumerate() {
            let clamped_hits = u32::from(hits).min(SUB_SAMPLES);
            let alpha = ((clamped_hits * 255 + (SUB_SAMPLES / 2)) / SUB_SAMPLES) as u8;
            if let Some(dst) = coverage.get_mut(row_offset + px) {
                *dst = alpha;
            }
        }
    }

    Ok(RasterizedGlyph {
        width,
        height,
        bearing_x: px_left,
        bearing_y: -px_top,
        advance_x,
        coverage,
    })
}

fn accumulate_span(row_hits: &mut [u16], s0: i32, s1: i32) {
    let p0 = (s0 / SUB) as usize;
    let p1 = ((s1 - 1) / SUB) as usize;
    if p0 == p1 {
        if let Some(cell) = row_hits.get_mut(p0) {
            *cell += (s1 - s0) as u16;
        }
    } else {
        let first_hits = (SUB - (s0 % SUB)) as u16;
        if let Some(cell) = row_hits.get_mut(p0) {
            *cell += first_hits;
        }
        for p in (p0 + 1)..p1 {
            if let Some(cell) = row_hits.get_mut(p) {
                *cell += SUB as u16;
            }
        }
        let last_hits = (((s1 - 1) % SUB) + 1) as u16;
        if let Some(cell) = row_hits.get_mut(p1) {
            *cell += last_hits;
        }
    }
}

fn contour_to_segments(
    contour: &Contour,
    scale: f32,
    slant: f32,
    segments: &mut Vec<RawSegment>,
    bbox: &mut BBox,
) {
    let n = contour.points.len();
    if n < 2 {
        return;
    }

    let pts: Vec<(Point2D, bool)> = contour
        .points
        .iter()
        .map(|p| {
            (
                Point2D {
                    x: (p.x + p.y * slant) * scale,
                    y: -p.y * scale,
                },
                p.on_curve,
            )
        })
        .collect();

    if let Some(first_on) = pts.iter().position(|&(_, on)| on) {
        let q0 = pts[first_on].0;
        let mut cur = q0;
        let mut i = 1usize;

        while i < n {
            let (p, on_curve) = pts[(first_on + i) % n];
            if on_curve {
                push_segment(cur, p, segments, bbox);
                cur = p;
                i += 1;
            } else {
                let (next, next_on) = pts[(first_on + i + 1) % n];
                if next_on {
                    flatten_quad(cur, p, next, segments, bbox, 0);
                    cur = next;
                    i += 2;
                } else {
                    let mid = midpoint(p, next);
                    flatten_quad(cur, p, mid, segments, bbox, 0);
                    cur = mid;
                    i += 1;
                }
            }
        }

        if i == n {
            push_segment(cur, q0, segments, bbox);
        }
    } else {
        let start = midpoint(pts[n - 1].0, pts[0].0);
        let mut cur = start;
        for i in 0..n {
            let ctrl = pts[i].0;
            let next = pts[(i + 1) % n].0;
            let mid = midpoint(ctrl, next);
            flatten_quad(cur, ctrl, mid, segments, bbox, 0);
            cur = mid;
        }
    }
}

fn midpoint(a: Point2D, b: Point2D) -> Point2D {
    Point2D {
        x: 0.5 * (a.x + b.x),
        y: 0.5 * (a.y + b.y),
    }
}

fn push_segment(p0: Point2D, p1: Point2D, segments: &mut Vec<RawSegment>, bbox: &mut BBox) {
    if !p0.x.is_finite() || !p0.y.is_finite() || !p1.x.is_finite() || !p1.y.is_finite() {
        return;
    }
    bbox.include(p0.x, p0.y);
    bbox.include(p1.x, p1.y);
    if p0.x != p1.x || p0.y != p1.y {
        segments.push(RawSegment {
            x0: p0.x,
            y0: p0.y,
            x1: p1.x,
            y1: p1.y,
        });
    }
}

fn flatten_quad(
    p0: Point2D,
    p1: Point2D,
    p2: Point2D,
    segments: &mut Vec<RawSegment>,
    bbox: &mut BBox,
    depth: u8,
) {
    let dx = 0.5 * p1.x - 0.25 * (p0.x + p2.x);
    let dy = 0.5 * p1.y - 0.25 * (p0.y + p2.y);
    let err_sq = dx * dx + dy * dy;

    if err_sq <= FLATTEN_TOLERANCE_SQ || depth >= MAX_FLATTEN_DEPTH {
        push_segment(p0, p2, segments, bbox);
        return;
    }

    let q0 = midpoint(p0, p1);
    let q1 = midpoint(p1, p2);
    let m = midpoint(q0, q1);
    flatten_quad(p0, q0, m, segments, bbox, depth + 1);
    flatten_quad(m, q1, p2, segments, bbox, depth + 1);
}
