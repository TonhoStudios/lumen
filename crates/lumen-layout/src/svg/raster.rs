//! Filling polygons with smooth edges.

use super::geometry::{Affine, Point};

/// How many lines each row of pixels is sampled along.
const LINES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FillRule {
    NonZero,
    EvenOdd,
}

/// A color with parts from 0 to 1, not multiplied by alpha.
pub(super) type Rgba = [f32; 4];

/// What fills a shape.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Shader {
    Solid(Rgba),
    Gradient(Gradient),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum GradientShape {
    /// Along the x axis, from 0 to 1.
    Linear,
    /// From the point `focus` to the circle of radius 1 around the origin.
    Radial { focus: Point },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Spread {
    Pad,
    Reflect,
    Repeat,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Gradient {
    pub shape: GradientShape,
    /// From pixels to the space `shape` is in.
    pub from_pixels: Affine,
    /// Offsets in rising order, at least one.
    pub stops: Vec<(f32, Rgba)>,
    pub spread: Spread,
}

impl Shader {
    fn color_at(&self, pixel: Point) -> Rgba {
        match self {
            Self::Solid(color) => *color,
            Self::Gradient(gradient) => gradient.color_at(pixel),
        }
    }
}

impl Gradient {
    fn color_at(&self, pixel: Point) -> Rgba {
        let (x, y) = self.from_pixels.apply(pixel);
        let t = match self.shape {
            GradientShape::Linear => x,
            GradientShape::Radial { focus: (fx, fy) } => {
                // Where the ray from the focus through the point leaves the circle.
                let (dx, dy) = (x - fx, y - fy);
                let squared = dx * dx + dy * dy;
                let along = fx * dx + fy * dy;
                let inside = (1.0 - fx * fx - fy * fy).max(0.0);
                let root = (along * along + squared * inside).sqrt();
                if inside > 0.0 {
                    (along + root) / inside
                } else {
                    squared.sqrt()
                }
            }
        };
        let t = match self.spread {
            Spread::Pad => t,
            Spread::Repeat => t.rem_euclid(1.0),
            Spread::Reflect => 1.0 - (t.rem_euclid(2.0) - 1.0).abs(),
        };
        let after = self.stops.partition_point(|(offset, _)| *offset <= t);
        let last = self.stops.len() - 1;
        if after == 0 || t.is_nan() {
            return self.stops[0].1;
        }
        if after > last {
            return self.stops[last].1;
        }
        let ((low, from), (high, to)) = (self.stops[after - 1], self.stops[after]);
        let part = ((t - low) / (high - low).max(1e-6)).clamp(0.0, 1.0);
        std::array::from_fn(|index| from[index] + part * (to[index] - from[index]))
    }
}

/// How much of each pixel of the drawing a clip lets through.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Mask(pub Vec<f32>);

struct Edge {
    top: f32,
    bottom: f32,
    x: f32,
    slope: f32,
    winding: i32,
}

/// The pixels a drawing is made on, as straight-alpha RGBA bytes.
pub(super) struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width * height * 4],
        }
    }

    /// Fills `polygons`, given in pixels.
    pub fn fill(
        &mut self,
        polygons: &[Vec<Point>],
        rule: FillRule,
        shader: &Shader,
        opacity: f32,
        mask: Option<&Mask>,
    ) {
        let (width, height) = (self.width, self.height);
        let pixels = &mut self.pixels;
        cover(polygons, rule, width, height, |y, start, row| {
            for (offset, &covered) in row.iter().enumerate() {
                let x = start + offset;
                let index = y * width + x;
                let through = mask.map_or(1.0, |mask| mask.0[index]);
                let covered = covered.min(1.0) * through;
                if covered <= 0.0 {
                    continue;
                }
                let [r, g, b, a] = shader.color_at((x as f32 + 0.5, y as f32 + 0.5));
                blend(
                    &mut pixels[index * 4..index * 4 + 4],
                    [r, g, b, a * opacity * covered],
                );
            }
        });
    }
}

/// Draws `color` over one pixel.
fn blend(pixel: &mut [u8], [r, g, b, a]: Rgba) {
    let below = f32::from(pixel[3]) / 255.0 * (1.0 - a);
    let total = a + below;
    if total <= 0.0 {
        return;
    }
    for (held, part) in pixel.iter_mut().zip([r, g, b]) {
        let mixed = (part * 255.0 * a + f32::from(*held) * below) / total;
        *held = mixed.round().clamp(0.0, 255.0) as u8;
    }
    pixel[3] = (total * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// Adds `polygons` to `mask`, a mask of `width` by `height` pixels.
pub(super) fn add_to_mask(
    mask: &mut Mask,
    polygons: &[Vec<Point>],
    rule: FillRule,
    width: usize,
    height: usize,
) {
    cover(polygons, rule, width, height, |y, start, row| {
        for (held, &covered) in mask.0[y * width + start..].iter_mut().zip(row) {
            *held = held.max(covered.min(1.0));
        }
    });
}

/// Calls `emit(y, x, covered)` for each row of pixels `polygons` touch: how much of the pixel at
/// `x` and of the ones after it they cover.
fn cover(
    polygons: &[Vec<Point>],
    rule: FillRule,
    width: usize,
    height: usize,
    mut emit: impl FnMut(usize, usize, &[f32]),
) {
    let mut edges = edges_of(polygons, height as f32);
    if edges.is_empty() {
        return;
    }
    edges.sort_by(|a, b| a.top.total_cmp(&b.top));
    let first = edges[0].top.floor().max(0.0) as usize;
    let mut waiting = edges.into_iter().peekable();
    let mut active: Vec<Edge> = Vec::new();
    let mut row = vec![0.0_f32; width];
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    let weight = 1.0 / LINES as f32;
    for y in first..height {
        let (row_top, row_bottom) = (y as f32, (y + 1) as f32);
        active.retain(|edge| edge.bottom > row_top);
        while let Some(edge) = waiting.next_if(|edge| edge.top < row_bottom) {
            active.push(edge);
        }
        if active.is_empty() {
            if waiting.peek().is_none() {
                return;
            }
            continue;
        }
        let (mut low, mut high) = (width, 0);
        for line in 0..LINES {
            let at = row_top + (line as f32 + 0.5) * weight;
            crossings.clear();
            crossings.extend(
                active
                    .iter()
                    .filter(|edge| edge.top <= at && at < edge.bottom)
                    .map(|edge| (edge.x + (at - edge.top) * edge.slope, edge.winding)),
            );
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for pair in crossings.windows(2) {
                winding += pair[0].1;
                let inside = match rule {
                    FillRule::NonZero => winding != 0,
                    FillRule::EvenOdd => winding % 2 != 0,
                };
                let from = pair[0].0.clamp(0.0, width as f32);
                let to = pair[1].0.clamp(0.0, width as f32);
                if inside && to > from {
                    let last = add_span(&mut row, from, to, weight);
                    low = low.min(from as usize);
                    high = high.max(last + 1);
                }
            }
        }
        if low < high {
            emit(y, low, &row[low..high]);
            row[low..high].fill(0.0);
        }
    }
}

/// Adds `weight` to the pixels between `from` and `to`, by how much of each is between them.
/// Returns the last pixel touched.
fn add_span(row: &mut [f32], from: f32, to: f32, weight: f32) -> usize {
    let end = row.len() - 1;
    let (first, last) = ((from as usize).min(end), (to as usize).min(end));
    if first == last {
        row[first] += (to - from) * weight;
        return last;
    }
    row[first] += (first as f32 + 1.0 - from) * weight;
    for covered in &mut row[first + 1..last] {
        *covered += weight;
    }
    row[last] += (to - last as f32) * weight;
    last
}

fn edges_of(polygons: &[Vec<Point>], height: f32) -> Vec<Edge> {
    let mut edges = Vec::new();
    for polygon in polygons {
        for (&(ax, ay), &(bx, by)) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
            let finite = ax.is_finite() && ay.is_finite() && bx.is_finite() && by.is_finite();
            let (top, bottom) = (ay.min(by), ay.max(by));
            if !finite || ay == by || bottom <= 0.0 || top >= height {
                continue;
            }
            let slope = (bx - ax) / (by - ay);
            let x = if ay < by { ax } else { bx };
            // Edges that start above the drawing are cut at its top.
            let skipped = (-top).max(0.0);
            edges.push(Edge {
                top: top.max(0.0),
                bottom,
                x: x + skipped * slope,
                slope,
                winding: if ay < by { 1 } else { -1 },
            });
        }
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Shader = Shader::Solid([1.0, 0.0, 0.0, 1.0]);

    fn square(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<Point> {
        vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
    }

    fn alpha(canvas: &Canvas, x: usize, y: usize) -> u8 {
        canvas.pixels[(y * canvas.width + x) * 4 + 3]
    }

    #[test]
    fn edges_between_pixels_are_smooth() {
        let mut canvas = Canvas::new(4, 4);
        canvas.fill(
            &[square(0.5, 1.0, 3.0, 2.5)],
            FillRule::NonZero,
            &RED,
            1.0,
            None,
        );
        assert_eq!(alpha(&canvas, 0, 1), 128);
        assert_eq!(alpha(&canvas, 1, 1), 255);
        assert_eq!(alpha(&canvas, 1, 2), 128);
        assert_eq!(alpha(&canvas, 3, 1), 0);
        assert_eq!(alpha(&canvas, 1, 0), 0);
    }

    #[test]
    fn the_rule_decides_about_holes() {
        let shape = [square(0.0, 0.0, 6.0, 6.0), square(2.0, 2.0, 4.0, 4.0)];
        for (rule, expected) in [(FillRule::NonZero, 255), (FillRule::EvenOdd, 0)] {
            let mut canvas = Canvas::new(6, 6);
            canvas.fill(&shape, rule, &RED, 1.0, None);
            assert_eq!(alpha(&canvas, 3, 3), expected);
            assert_eq!(alpha(&canvas, 1, 1), 255);
        }
    }

    #[test]
    fn shapes_may_reach_outside_the_drawing() {
        let mut canvas = Canvas::new(3, 3);
        let huge = [square(-1e6, -1e6, 1e6, 1e6), vec![(f32::NAN, 0.0); 3]];
        canvas.fill(&huge, FillRule::NonZero, &RED, 0.5, None);
        assert!((0..3).all(|at| alpha(&canvas, at, at) == 128));
        canvas.fill(
            &[square(5.0, 5.0, 9.0, 9.0)],
            FillRule::NonZero,
            &RED,
            1.0,
            None,
        );
        assert_eq!(alpha(&canvas, 2, 2), 128);
    }

    #[test]
    fn gradients_spread_past_their_ends() {
        let gradient = |spread, shape| Gradient {
            shape,
            from_pixels: Affine::IDENTITY,
            stops: vec![(0.0, [0.0; 4]), (1.0, [1.0; 4])],
            spread,
        };
        let red = |gradient: &Gradient, x: f32| gradient.color_at((x, 0.0))[0];
        let linear = gradient(Spread::Pad, GradientShape::Linear);
        assert_eq!(red(&linear, -1.0), 0.0);
        assert_eq!(red(&linear, 0.25), 0.25);
        assert_eq!(red(&linear, 3.0), 1.0);
        let repeated = gradient(Spread::Repeat, GradientShape::Linear);
        assert!((red(&repeated, 2.25) - 0.25).abs() < 1e-5);
        let reflected = gradient(Spread::Reflect, GradientShape::Linear);
        assert!((red(&reflected, 1.25) - 0.75).abs() < 1e-5);
        let radial = gradient(Spread::Pad, GradientShape::Radial { focus: (0.5, 0.0) });
        assert!(red(&radial, 0.5).abs() < 1e-5);
        assert!((red(&radial, 1.0) - 1.0).abs() < 1e-5);
        assert!((red(&radial, -1.0) - 1.0).abs() < 1e-5);
    }
}
