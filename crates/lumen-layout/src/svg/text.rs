//! `<text>` and `<tspan>`, drawn as the outlines of their glyphs. Text along a path, one position
//! per character and color glyphs are not drawn.

use lumen_dom::{NodeId, NodeKind};
use lumen_font::Font;

use super::geometry::{length, Numbers};
use super::path::{Contour, Outline};
use super::style::{Anchor, Baseline, ShapeStyle};
use super::{tolerance_under, Place, Scene, MAX_DEPTH};
use crate::inline::Spacing;
use crate::tree::font_for_style;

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
}

/// What an element says about the position of its first character.
#[derive(Default)]
struct Start {
    x: Option<f32>,
    y: Option<f32>,
    dx: f32,
    dy: f32,
}

impl Scene<'_> {
    /// Draws the `<text>` element `node`.
    pub(super) fn text(&mut self, node: NodeId, style: &ShapeStyle, place: &Place) {
        let mut pieces = Vec::new();
        let mut start = Start::default();
        self.collect_text(node, style, place, &mut start, &mut pieces);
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
    }

    fn collect_text(
        &mut self,
        node: NodeId,
        style: &ShapeStyle,
        place: &Place,
        start: &mut Start,
        pieces: &mut Vec<Piece>,
    ) {
        let (Some(fonts), Some(computed)) = (self.fonts, self.styles.computed(node)) else {
            return;
        };
        let size = computed.font_size;
        // The first position of a list; the ones for the characters after it are not used.
        let read = |name: &str, whole: f32| {
            let text = self.attribute(node, name)?;
            let first = text.split([',', ' ']).find(|part| !part.is_empty())?;
            match first.strip_suffix("em") {
                Some(ems) if !ems.ends_with('r') => Numbers::new(ems).number().map(|n| n * size),
                _ => length(first, whole),
            }
        };
        start.x = read("x", place.view.0).or(start.x);
        start.y = read("y", place.view.1).or(start.y);
        start.dx += read("dx", place.view.0).unwrap_or(0.0);
        start.dy += read("dy", place.view.1).unwrap_or(0.0);
        for child in self.doc.children(node) {
            if !self.step() {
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
                    let start = std::mem::take(start);
                    pieces.push(Piece {
                        text,
                        style: style.clone(),
                        font: font_for_style(fonts, computed),
                        size,
                        spacing: computed.into(),
                        x: start.x,
                        y: start.y,
                        dx: start.dx,
                        dy: start.dy,
                    });
                }
                Some(NodeKind::Element(_)) => {
                    let is_span = self
                        .doc
                        .tag_name(child)
                        .is_some_and(|tag| matches!(tag, "tspan" | "a"));
                    if is_span && place.depth < MAX_DEPTH && !self.styles.is_hidden(child) {
                        let style = style.of_child(self.styles, child);
                        let place = Place {
                            depth: place.depth + 1,
                            ..place.clone()
                        };
                        self.collect_text(child, &style, &place, start, pieces);
                    }
                }
                _ => {}
            }
        }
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
            let (up, down) = (
                piece.font.ascender(piece.size),
                piece.font.descender(piece.size),
            );
            let baseline = y + match piece.style.baseline {
                Baseline::Alphabetic => 0.0,
                Baseline::Central => (up + down) / 2.0,
                // Half of the height of a lowercase letter, about half an em.
                Baseline::Middle => piece.size * 0.25,
                Baseline::Hanging => up * 0.8,
                Baseline::Top => up,
                Baseline::Bottom => down,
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
                        .map(|(px, py)| (left + px, baseline + py))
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
