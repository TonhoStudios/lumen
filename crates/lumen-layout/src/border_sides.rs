//! Splits a border with per-side colors into single-color strokes.
//!
//! The display list strokes a border with one color. When the sides of a box
//! use different colors, each distinct color becomes its own stroke that keeps
//! only the widths of the sides drawn in that color. Sides that are invisible
//! (zero width or fully transparent) produce no stroke at all.

use lumen_display::{BorderWidths, Color};

/// Up to four single-color strokes, in the order their color first appears
/// going top, right, bottom, left.
pub(crate) fn split_border(widths: BorderWidths, colors: [Color; 4]) -> Vec<(BorderWidths, Color)> {
    let side_widths = [widths.top, widths.right, widths.bottom, widths.left];
    let visible = |side: usize| side_widths[side] > 0.0 && colors[side].a > 0;
    if (0..4).all(|side| !visible(side) || colors[side] == colors[0]) {
        return if (0..4).any(visible) {
            vec![(widths, colors[0])]
        } else {
            Vec::new()
        };
    }

    let mut strokes: Vec<(BorderWidths, Color)> = Vec::with_capacity(4);
    for side in (0..4).filter(|side| visible(*side)) {
        let color = colors[side];
        let index = match strokes.iter().position(|(_, c)| *c == color) {
            Some(index) => index,
            None => {
                strokes.push((BorderWidths::ZERO, color));
                strokes.len() - 1
            }
        };
        let target = &mut strokes[index].0;
        match side {
            0 => target.top = widths.top,
            1 => target.right = widths.right,
            2 => target.bottom = widths.bottom,
            _ => target.left = widths.left,
        }
    }
    strokes
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = Color::rgba(255, 0, 0, 255);
    const BLUE: Color = Color::rgba(0, 0, 255, 255);
    const CLEAR: Color = Color::rgba(0, 0, 0, 0);

    #[test]
    fn uniform_color_is_one_stroke_with_all_widths() {
        let widths = BorderWidths::uniform(2.0);
        assert_eq!(split_border(widths, [RED; 4]), vec![(widths, RED)]);
    }

    #[test]
    fn transparent_sides_are_dropped() {
        let widths = BorderWidths::uniform(1.0);
        let strokes = split_border(widths, [CLEAR, RED, CLEAR, CLEAR]);
        assert_eq!(
            strokes,
            vec![(
                BorderWidths {
                    right: 1.0,
                    ..BorderWidths::ZERO
                },
                RED
            )]
        );
        assert!(split_border(widths, [CLEAR; 4]).is_empty());
    }

    #[test]
    fn distinct_colors_keep_their_own_sides() {
        let widths = BorderWidths {
            top: 1.0,
            right: 2.0,
            bottom: 3.0,
            left: 4.0,
        };
        let strokes = split_border(widths, [RED, BLUE, RED, BLUE]);
        assert_eq!(
            strokes,
            vec![
                (
                    BorderWidths {
                        top: 1.0,
                        bottom: 3.0,
                        ..BorderWidths::ZERO
                    },
                    RED
                ),
                (
                    BorderWidths {
                        right: 2.0,
                        left: 4.0,
                        ..BorderWidths::ZERO
                    },
                    BLUE
                ),
            ]
        );
    }

    #[test]
    fn zero_width_sides_do_not_split_the_stroke() {
        let widths = BorderWidths {
            bottom: 0.0,
            ..BorderWidths::uniform(1.0)
        };
        assert_eq!(
            split_border(widths, [RED, RED, BLUE, RED]),
            vec![(widths, RED)]
        );
    }
}
