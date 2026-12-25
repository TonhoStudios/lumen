//! `<text>`, `<tspan>`, and `<textPath>`, drawn as the outlines of their glyphs, including
//! per-character `x`/`y`/`dx`/`dy`/`rotate` lists and text along a path.

use lumen_dom::{NodeId, NodeKind};
use lumen_font::Font;

use super::geometry::{length, Numbers, Point};
use super::path::{Contour, Outline};
use super::style::{Anchor, Baseline, ShapeStyle};
use super::{tolerance_under, Place, Scene, MAX_DEPTH};
use crate::inline::Spacing;
use crate::tree::font_for_style;

/// Maximum entries read from a single `x`/`y`/`dx`/`dy`/`rotate` attribute list.
const MAX_POS_LIST: usize = 1024;

/// Characters with one style, and where the text moves before them.
struct Piece {
    text: String,
    style: ShapeStyle,
    font: Font,
    size: f32,
    spacing: Spacing,
    /// Absolute positions, which start a new chunk.
    x: Option<f32>,
    y: Option<f32>,
    dx: f32,
    dy: f32,
    /// Per-glyph rotation in degrees around the glyph origin.
    rotate: f32,
}

/// Positioned attribute lists active on a `<text>` or `<tspan>` ancestor.
struct PosFrame {
    x: Vec<f32>,
    y: Vec<f32>,
    dx: Vec<f32>,
    dy: Vec<f32>,
    rotate: Vec<f32>,
    cursor: usize,
}

/// One straight segment of a flattened `<textPath>` target.
struct PathSegment {
    start: Point,
    cos: f32,
    sin: f32,
    cum_start: f32,
    length: f32,
}

/// Flattened polyline representation of a path for arc-length sampling.
struct FlattenedPath {
    segments: Vec<PathSegment>,
    total_length: f32,
}

impl FlattenedPath {
    fn from_outline(outline: &Outline, reverse: bool) -> Self {
        let mut raw_segments: Vec<(Point, Point)> = Vec::new();
        for contour in &outline.contours {
            if contour.points.len() < 2 {
                continue;
            }
            for pair in contour.points.windows(2) {
                raw_segments.push((pair[0], pair[1]));
            }
            if contour.closed {
                if let (Some(&last), Some(&first)) = (contour.points.last(), contour.points.first())
                {
                    if (last.0 - first.0).hypot(last.1 - first.1) > 1e-6 {
                        raw_segments.push((last, first));
                    }
                }
            }
        }
        if reverse {
            raw_segments.reverse();
            for (a, b) in &mut raw_segments {
                std::mem::swap(a, b);
            }
        }
        let mut segments = Vec::with_capacity(raw_segments.len());
        let mut cum = 0.0_f32;
        for (a, b) in raw_segments {
            let dx = b.0 - a.0;
            let dy = b.1 - a.1;
            let len = dx.hypot(dy);
            if len <= 1e-6 || !len.is_finite() {
                continue;
            }
            segments.push(PathSegment {
                start: a,
                cos: dx / len,
                sin: dy / len,
                cum_start: cum,
                length: len,
            });
            cum += len;
        }
        Self {
            segments,
            total_length: cum,
        }
    }

    /// Samples `(point, cos, sin)` at arc-length `dist`, or `None` if outside `[0, total_length]`.
    fn sample(&self, dist: f32) -> Option<(Point, f32, f32)> {
        if dist < 0.0 || dist > self.total_length || self.segments.is_empty() {
            return None;
        }
        let idx = self
            .segments
            .partition_point(|seg| seg.cum_start + seg.length < dist)
            .min(self.segments.len() - 1);
        let seg = &self.segments[idx];
        let local = (dist - seg.cum_start).clamp(0.0, seg.length);
        let point = (seg.start.0 + seg.cos * local, seg.start.1 + seg.sin * local);
        Some((point, seg.cos, seg.sin))
    }
}

impl Scene<'_> {
    /// Draws the `<text>` element `node`.
    pub(super) fn text(&mut self, node: NodeId, style: &ShapeStyle, place: &Place) {
        let mut pieces = Vec::new();
        let mut text_paths = Vec::new();
        let mut frames = Vec::new();
        self.collect_text(
            node,
            style,
            place,
            &mut frames,
            &mut pieces,
            &mut text_paths,
        );
        if let Some(last) = pieces.last_mut() {
            last.text.truncate(last.text.trim_end().len());
        }
        let mut pen = (0.0, 0.0);
        let mut rest = pieces.as_slice();
        while !rest.is_empty() {
            let next = rest
                .iter()
                .skip(1)
                .position(|piece| piece.x.is_some() || piece.y.is_some())
                .map_or(rest.len(), |at| at + 1);
            let (chunk, after) = rest.split_at(next);
            pen = self.chunk(chunk, pen, place);
            rest = after;
        }
        for (tp_node, tp_style, tp_place) in text_paths {
            self.draw_text_path(tp_node, &tp_style, &tp_place);
        }
    }

    fn read_pos_frame(&self, node: NodeId, view: Point, size: f32) -> PosFrame {
        let read_lengths = |name: &str, whole: f32| -> Vec<f32> {
            let Some(text) = self.attribute(node, name) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for part in text.split([',', ' ', '\t', '\n', '\r']) {
                if part.is_empty() {
                    continue;
                }
                if out.len() >= MAX_POS_LIST {
                    break;
                }
                let val = match part.strip_suffix("em") {
                    Some(ems) if !ems.ends_with('r') => {
                        Numbers::new(ems).number().map(|n| n * size)
                    }
                    _ => length(part, whole),
                };
                if let Some(v) = val {
                    out.push(v);
                }
            }
            out
        };
        let read_angles = |name: &str| -> Vec<f32> {
            let Some(text) = self.attribute(node, name) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for part in text.split([',', ' ', '\t', '\n', '\r']) {
                if part.is_empty() {
                    continue;
                }
                if out.len() >= MAX_POS_LIST {
                    break;
                }
                if let Some(v) = Numbers::new(part).number() {
                    out.push(v);
                }
            }
            out
        };
        PosFrame {
            x: read_lengths("x", view.0),
            y: read_lengths("y", view.1),
            dx: read_lengths("dx", view.0),
            dy: read_lengths("dy", view.1),
            rotate: read_angles("rotate"),
            cursor: 0,
        }
    }

    fn collect_text(
        &mut self,
        node: NodeId,
        style: &ShapeStyle,
        place: &Place,
        frames: &mut Vec<PosFrame>,
        pieces: &mut Vec<Piece>,
        text_paths: &mut Vec<(NodeId, ShapeStyle, Place)>,
    ) {
        let (Some(fonts), Some(computed)) = (self.fonts, self.styles.computed(node)) else {
            return;
        };
        let size = computed.font_size;
        frames.push(self.read_pos_frame(node, place.view, size));
        for child in self.doc.children(node) {
            if !self.step() {
                frames.pop();
                return;
            }
            match self.doc.node(child).map(|child| &child.kind) {
                Some(NodeKind::Text(text)) => {
                    let at_space = pieces
                        .last()
                        .is_none_or(|piece: &Piece| piece.text.ends_with(' '));
                    let text = collapsed(text, at_space);
                    if text.is_empty() {
                        continue;
                    }
                    let font = font_for_style(fonts, computed);
                    let spacing: Spacing = computed.into();
                    let has_per_char = frames.iter().any(|f| {
                        f.x.len() > 1
                            || f.y.len() > 1
                            || f.dx.len() > 1
                            || f.dy.len() > 1
                            || !f.rotate.is_empty()
                    });
                    if !has_per_char {
                        let (x, y, dx, dy, rotate) = take_char_pos(frames);
                        advance_frames(frames, text.chars().count().saturating_sub(1));
                        pieces.push(Piece {
                            text,
                            style: style.clone(),
                            font,
                            size,
                            spacing,
                            x,
                            y,
                            dx,
                            dy,
                            rotate,
                        });
                    } else {
                        for ch in text.chars() {
                            let (x, y, dx, dy, rotate) = take_char_pos(frames);
                            let can_append = x.is_none()
                                && y.is_none()
                                && dx == 0.0
                                && dy == 0.0
                                && rotate == 0.0
                                && pieces.last().is_some_and(|last| {
                                    last.rotate == 0.0
                                        && last.size == size
                                        && last.spacing == spacing
                                        && last.style.anchor == style.anchor
                                        && last.style.baseline == style.baseline
                                        && last.style.fill == style.fill
                                        && last.style.stroke == style.stroke
                                });
                            if can_append {
                                if let Some(last) = pieces.last_mut() {
                                    last.text.push(ch);
                                }
                            } else {
                                let mut s = String::with_capacity(ch.len_utf8());
                                s.push(ch);
                                pieces.push(Piece {
                                    text: s,
                                    style: style.clone(),
                                    font: font.clone(),
                                    size,
                                    spacing,
                                    x,
                                    y,
                                    dx,
                                    dy,
                                    rotate,
                                });
                            }
                        }
                    }
                }
                Some(NodeKind::Element(_)) => {
                    if let Some(tag) = self.doc.tag_name(child) {
                        if place.depth < MAX_DEPTH && !self.styles.is_hidden(child) {
                            let child_style = style.of_child(self.styles, child);
                            let child_place = Place {
                                depth: place.depth + 1,
                                ..place.clone()
                            };
                            if tag.eq_ignore_ascii_case("textpath") {
                                text_paths.push((child, child_style, child_place));
                            } else if matches!(tag, "tspan" | "a") {
                                self.collect_text(
                                    child,
                                    &child_style,
                                    &child_place,
                                    frames,
                                    pieces,
                                    text_paths,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        frames.pop();
    }

    /// Draws pieces that `text-anchor` places together, from `pen` on unless they say where, and
    /// returns where the text after them goes on.
    fn chunk(&mut self, pieces: &[Piece], pen: (f32, f32), place: &Place) -> (f32, f32) {
        let Some(first) = pieces.first() else {
            return pen;
        };
        let width: f32 = pieces
            .iter()
            .map(|piece| piece.dx + piece.spacing.measure(&piece.font, &piece.text, piece.size))
            .sum();
        let before = match first.style.anchor {
            Anchor::Start => 0.0,
            Anchor::Middle => width / 2.0,
            Anchor::End => width,
        };
        let mut x = first.x.unwrap_or(pen.0) - before;
        let mut y = first.y.unwrap_or(pen.1);
        let tolerance = tolerance_under(place.transform);
        for piece in pieces {
            x += piece.dx;
            y += piece.dy;
            let baseline = y + baseline_offset(&piece.font, piece.size, piece.style.baseline);
            let (sin, cos) = if piece.rotate != 0.0 {
                piece.rotate.to_radians().sin_cos()
            } else {
                (0.0, 1.0)
            };
            let mut outline = Outline::default();
            for (at, ch) in piece.text.char_indices() {
                if !self.step() {
                    return (x, y);
                }
                let left =
                    x + piece
                        .spacing
                        .measure_prefix(&piece.font, &piece.text, piece.size, at);
                for line in piece.font.char_outline(ch, piece.size, tolerance) {
                    let points = line
                        .into_iter()
                        .map(|(px, py)| {
                            if piece.rotate != 0.0 {
                                (left + px * cos - py * sin, baseline + px * sin + py * cos)
                            } else {
                                (left + px, baseline + py)
                            }
                        })
                        .collect();
                    outline.contours.push(Contour {
                        points,
                        closed: true,
                    });
                }
            }
            if !outline.contours.is_empty() {
                // Glyphs that overlap are filled as one.
                let style = ShapeStyle {
                    fill_rule: super::raster::FillRule::NonZero,
                    ..piece.style.clone()
                };
                self.paint(&outline, &style, place, tolerance);
            }
            x += piece.spacing.measure(&piece.font, &piece.text, piece.size);
        }
        // What `text-anchor` moved to the left moves the text after it, too.
        (x, y)
    }

    /// Draws `<textPath>` along its referenced `<path>` / shape or inline `path` attribute.
    fn draw_text_path(&mut self, node: NodeId, style: &ShapeStyle, place: &Place) {
        let tolerance = tolerance_under(place.transform);
        let target_outline = if let Some(target) = self.linked(node) {
            let tag = self
                .doc
                .tag_name(target)
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            self.outline(target, &tag, place, tolerance)
                .map(|mut outline| {
                    let tr = self.own_transform(target, place.view);
                    for contour in &mut outline.contours {
                        for pt in &mut contour.points {
                            *pt = tr.apply(*pt);
                        }
                    }
                    outline
                })
        } else {
            self.attribute(node, "path")
                .map(str::to_owned)
                .map(|d| super::path::parse(&d, tolerance, &mut || self.step()))
        };
        let Some(target_outline) = target_outline else {
            return;
        };
        let reverse = self
            .attribute(node, "side")
            .is_some_and(|side| side.trim().eq_ignore_ascii_case("right"));
        let flattened = FlattenedPath::from_outline(&target_outline, reverse);
        if flattened.total_length <= 0.0 {
            return;
        }
        let start_offset = self
            .attribute(node, "startOffset")
            .or_else(|| self.attribute(node, "startoffset"))
            .and_then(|raw| {
                let raw = raw.trim();
                if let Some(pct) = raw.strip_suffix('%') {
                    Numbers::new(pct)
                        .number()
                        .map(|n| n / 100.0 * flattened.total_length)
                } else {
                    length(raw, flattened.total_length)
                }
            })
            .unwrap_or(0.0);

        let mut pieces = Vec::new();
        let mut nested_paths = Vec::new();
        let mut frames = Vec::new();
        self.collect_text(
            node,
            style,
            place,
            &mut frames,
            &mut pieces,
            &mut nested_paths,
        );
        if let Some(last) = pieces.last_mut() {
            last.text.truncate(last.text.trim_end().len());
        }
        if pieces.is_empty() {
            return;
        }
        let total_width: f32 = pieces
            .iter()
            .map(|piece| piece.dx + piece.spacing.measure(&piece.font, &piece.text, piece.size))
            .sum();
        let anchor_shift = match style.anchor {
            Anchor::Start => 0.0,
            Anchor::Middle => total_width / 2.0,
            Anchor::End => total_width,
        };
        let mut offset = start_offset - anchor_shift;
        let mut dy_accum = 0.0_f32;
        for piece in &pieces {
            offset += piece.dx;
            dy_accum += piece.dy;
            let baseline =
                dy_accum + baseline_offset(&piece.font, piece.size, piece.style.baseline);
            let (rsin, rcos) = if piece.rotate != 0.0 {
                piece.rotate.to_radians().sin_cos()
            } else {
                (0.0, 1.0)
            };
            let mut outline = Outline::default();
            let mut char_buf = [0u8; 4];
            for ch in piece.text.chars() {
                if !self.step() {
                    return;
                }
                let ch_str = ch.encode_utf8(&mut char_buf);
                let adv = piece.spacing.measure(&piece.font, ch_str, piece.size);
                let mid = offset + adv * 0.5;
                if let Some((pos, cos, sin)) = flattened.sample(mid) {
                    for line in piece.font.char_outline(ch, piece.size, tolerance) {
                        let points = line
                            .into_iter()
                            .map(|(px, py)| {
                                let (rx, ry) = if piece.rotate != 0.0 {
                                    (px * rcos - py * rsin, px * rsin + py * rcos)
                                } else {
                                    (px, py)
                                };
                                let lx = rx - adv * 0.5;
                                let ly = ry + baseline;
                                (pos.0 + cos * lx - sin * ly, pos.1 + sin * lx + cos * ly)
                            })
                            .collect();
                        outline.contours.push(Contour {
                            points,
                            closed: true,
                        });
                    }
                }
                offset += adv;
            }
            if !outline.contours.is_empty() {
                let paint_style = ShapeStyle {
                    fill_rule: super::raster::FillRule::NonZero,
                    ..piece.style.clone()
                };
                self.paint(&outline, &paint_style, place, tolerance);
            }
        }
    }
}

fn baseline_offset(font: &Font, size: f32, baseline: Baseline) -> f32 {
    let (up, down) = (font.ascender(size), font.descender(size));
    match baseline {
        Baseline::Alphabetic => 0.0,
        Baseline::Central => (up + down) / 2.0,
        // Half of the height of a lowercase letter, about half an em.
        Baseline::Middle => size * 0.25,
        Baseline::Hanging => up * 0.8,
        Baseline::Top => up,
        Baseline::Bottom => down,
    }
}

/// Reads the positioning attributes for the next character from the active `<text>`/`<tspan>`
/// stack and advances every frame's character cursor by 1.
fn take_char_pos(frames: &mut [PosFrame]) -> (Option<f32>, Option<f32>, f32, f32, f32) {
    let mut x = None;
    let mut y = None;
    let mut dx = 0.0;
    let mut dy = 0.0;
    let mut rotate = None;
    for frame in frames.iter().rev() {
        let i = frame.cursor;
        if x.is_none() {
            x = frame.x.get(i).copied();
        }
        if y.is_none() {
            y = frame.y.get(i).copied();
        }
        if let Some(&v) = frame.dx.get(i) {
            dx += v;
        }
        if let Some(&v) = frame.dy.get(i) {
            dy += v;
        }
        if rotate.is_none() && !frame.rotate.is_empty() {
            rotate = frame.rotate.get(i).or_else(|| frame.rotate.last()).copied();
        }
    }
    advance_frames(frames, 1);
    (x, y, dx, dy, rotate.unwrap_or(0.0))
}

fn advance_frames(frames: &mut [PosFrame], count: usize) {
    for frame in frames {
        frame.cursor = frame.cursor.saturating_add(count);
    }
}

/// `text` with every run of white space as one space, and none first when `at_space`.
fn collapsed(text: &str, mut at_space: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii_whitespace() {
            if !at_space {
                out.push(' ');
            }
            at_space = true;
        } else {
            out.push(ch);
            at_space = false;
        }
    }
    out
}
