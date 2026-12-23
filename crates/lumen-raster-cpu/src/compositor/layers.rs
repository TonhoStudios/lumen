//! Splitting a display list into the page, kept in tiles, and the content fixed to the
//! viewport, drawn over the page each frame.
//!
//! A list names its fixed content as item ranges ([`DisplayList::fixed_ranges`]). Drawing a
//! range after the page instead of in its place gives the same pixels only when nothing the
//! page draws after the range covers it, and when the range starts and ends outside every
//! clip, opacity and transform group. Ranges that do not qualify are drawn with the page, as any other
//! content.

use std::ops::Range;

use lumen_display::{Affine, DisplayItem, DisplayList};

/// At most this many ranges are drawn apart; the others are drawn with the page.
const MAX_FIXED_RANGES: usize = 32;

/// Viewport bounds of what an item may draw: left, top, right, bottom.
type Bounds = [f32; 4];

/// The items of a list, split into the page and the fixed content drawn over it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Layers {
    /// The page's items, as ranges in order. Each starts and ends outside every group.
    pub(super) page: Vec<Range<usize>>,
    /// The fixed content drawn over the page, as ranges in order.
    pub(super) fixed: Vec<Range<usize>>,
}

impl Layers {
    pub(super) fn of(list: &DisplayList) -> Self {
        let count = list.items.len();
        let candidates = candidates(list);
        let mut accepted = vec![false; candidates.len()];
        if !candidates.is_empty() {
            let first = candidates[0].start;
            let bounds = bounds_from(list, first);
            let bounds_of = |index: usize| bounds[index - first];
            let balanced = balanced_ranges(list, &candidates);
            // From the last range back: whether a range is drawn apart depends on what is drawn
            // with the page after it.
            for i in (0..candidates.len()).rev() {
                if !balanced[i] {
                    continue;
                }
                let range = &candidates[i];
                let covered = range
                    .clone()
                    .filter_map(bounds_of)
                    .reduce(union)
                    .is_some_and(|area| {
                        let mut later = candidates[i + 1..]
                            .iter()
                            .zip(&accepted[i + 1..])
                            .filter(|(_, apart)| **apart)
                            .map(|(r, _)| r)
                            .peekable();
                        (range.end..count).any(|index| {
                            while later.next_if(|r| r.end <= index).is_some() {}
                            let apart = later.peek().is_some_and(|r| r.contains(&index));
                            !apart && bounds_of(index).is_some_and(|b| intersects(area, b))
                        })
                    });
                accepted[i] = !covered;
            }
        }
        let fixed: Vec<Range<usize>> = candidates
            .into_iter()
            .zip(accepted)
            .filter_map(|(range, apart)| apart.then_some(range))
            .collect();
        let mut page = Vec::with_capacity(fixed.len() + 1);
        let mut next = 0;
        for range in &fixed {
            if range.start > next {
                page.push(next..range.start);
            }
            next = range.end;
        }
        if next < count {
            page.push(next..count);
        }
        Self { page, fixed }
    }

    /// The page's items, in order.
    pub(super) fn page_items<'a>(
        &'a self,
        list: &'a DisplayList,
    ) -> impl Iterator<Item = &'a DisplayItem> + 'a {
        self.page
            .iter()
            .flat_map(|range| list.items.get(range.clone()).unwrap_or_default())
    }
}

/// The list's fixed ranges, when they are in order, apart and inside the list; at most
/// [`MAX_FIXED_RANGES`] of them.
fn candidates(list: &DisplayList) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut previous_end = 0;
    for &(start, end) in list.fixed_ranges.iter().take(MAX_FIXED_RANGES) {
        let (start, end) = (start as usize, end as usize);
        if start < previous_end || start >= end || end > list.items.len() {
            return Vec::new();
        }
        ranges.push(start..end);
        previous_end = end;
    }
    ranges
}

/// Whether each range starts and ends outside every clip, opacity and transform group, and never closes
/// one it did not open.
fn balanced_ranges(list: &DisplayList, ranges: &[Range<usize>]) -> Vec<bool> {
    let mut balanced = vec![false; ranges.len()];
    let mut depth = 0usize;
    // Depth at the start of the current range, and the lowest it went inside it.
    let mut inside: Option<(usize, usize)> = None;
    let mut next = 0;
    for (index, item) in list.items.iter().enumerate() {
        if let Some(range) = ranges.get(next) {
            if index == range.start {
                inside = Some((depth, depth));
            }
        }
        match item {
            DisplayItem::PushClip { .. }
            | DisplayItem::PushOpacity { .. }
            | DisplayItem::PushTransform { .. } => depth += 1,
            DisplayItem::PopClip | DisplayItem::PopOpacity | DisplayItem::PopTransform => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        if let Some((start_depth, lowest)) = inside.as_mut() {
            *lowest = (*lowest).min(depth);
            if ranges.get(next).is_some_and(|r| index + 1 == r.end) {
                balanced[next] = *start_depth == 0 && depth == 0 && *lowest == 0;
                inside = None;
                next += 1;
            }
        }
    }
    balanced
}

/// What each item from `first` on may draw.
fn bounds_from(list: &DisplayList, first: usize) -> Vec<Option<Bounds>> {
    let mut transforms: Vec<Affine> = Vec::new();
    let mut bounds = Vec::with_capacity(list.items.len() - first);
    for (index, item) in list.items.iter().enumerate() {
        match item {
            DisplayItem::PushTransform { matrix } => {
                let outer = transforms.last().copied().unwrap_or(Affine::IDENTITY);
                transforms.push(outer.then_inner(*matrix));
            }
            DisplayItem::PopTransform => {
                transforms.pop();
            }
            _ => {}
        }
        if index < first {
            continue;
        }
        let own = item_bounds(list, item);
        bounds.push(match transforms.last() {
            None => own,
            Some(matrix) => own.map(|[left, top, right, bottom]| {
                let area = lumen_display::Rect::new(left, top, right - left, bottom - top);
                let area = matrix.map_rect(area);
                [
                    area.x - 1.0,
                    area.y - 1.0,
                    area.x + area.width + 1.0,
                    area.y + area.height + 1.0,
                ]
            }),
        });
    }
    bounds
}

/// The area `item` may draw, in its own coordinates, with a pixel of margin for antialiasing; `None` for
/// items that draw nothing themselves.
fn item_bounds(list: &DisplayList, item: &DisplayItem) -> Option<Bounds> {
    let rect_bounds = |rect: lumen_display::Rect| -> Option<Bounds> {
        let bounds = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
        bounds.iter().all(|v| v.is_finite()).then_some(bounds)
    };
    let bounds = match item {
        DisplayItem::FillRect { rect, .. }
        | DisplayItem::StrokeBorder { rect, .. }
        | DisplayItem::DrawImage { rect, .. } => rect_bounds(*rect),
        DisplayItem::DrawGlyphRun {
            glyph_start,
            glyph_count,
            ..
        } => {
            let start = *glyph_start as usize;
            let glyphs = list
                .glyphs
                .get(start..start.checked_add(*glyph_count as usize)?)?;
            glyphs
                .iter()
                .filter_map(|g| {
                    let x = g.x + g.bearing_x as f32;
                    let y = g.y - g.bearing_y as f32;
                    rect_bounds(lumen_display::Rect::new(
                        x,
                        y,
                        g.width as f32,
                        g.height as f32,
                    ))
                })
                .reduce(union)
        }
        DisplayItem::PushClip { .. }
        | DisplayItem::PopClip
        | DisplayItem::PushOpacity { .. }
        | DisplayItem::PopOpacity
        | DisplayItem::PushTransform { .. }
        | DisplayItem::PopTransform => None,
    }?;
    Some([
        bounds[0] - 1.0,
        bounds[1] - 1.0,
        bounds[2] + 1.0,
        bounds[3] + 1.0,
    ])
}

fn union(a: Bounds, b: Bounds) -> Bounds {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn intersects(a: Bounds, b: Bounds) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_display::{BorderRadii, Color, Rect};
    use lumen_limits::ResourceLimits;

    fn fill(x: f32, y: f32) -> DisplayItem {
        DisplayItem::FillRect {
            rect: Rect::new(x, y, 10.0, 10.0),
            color: Color::rgba(0, 0, 0, 255),
            radii: BorderRadii::ZERO,
        }
    }

    fn list(items: Vec<DisplayItem>, ranges: Vec<(u32, u32)>) -> DisplayList {
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(100, 100, Color::WHITE);
        for item in items {
            list.push_item(item, &limits).unwrap();
        }
        list.fixed_ranges = ranges;
        list
    }

    #[test]
    fn ranges_nothing_later_covers_are_drawn_apart() {
        // Page, fixed at the top left, page elsewhere, fixed at the bottom.
        let l = list(
            vec![
                fill(0.0, 50.0),
                fill(0.0, 0.0),
                fill(50.0, 50.0),
                fill(0.0, 90.0),
            ],
            vec![(1, 2), (3, 4)],
        );
        let layers = Layers::of(&l);
        assert_eq!(layers.fixed, vec![1..2, 3..4]);
        assert_eq!(layers.page, vec![0..1, 2..3]);
        assert_eq!(layers.page_items(&l).count(), 2);
    }

    #[test]
    fn a_range_later_page_content_covers_stays_with_the_page() {
        let l = list(
            vec![fill(0.0, 0.0), fill(5.0, 5.0), fill(80.0, 80.0)],
            vec![(0, 1), (2, 3)],
        );
        let layers = Layers::of(&l);
        assert_eq!(layers.fixed, vec![2..3]);
        assert_eq!(layers.page, vec![0..2]);
    }

    #[test]
    fn a_later_range_drawn_with_the_page_covers_an_earlier_one() {
        // The second range is inside a clip, so it stays with the page, and it covers the
        // first.
        let clip = DisplayItem::PushClip {
            rect: Rect::new(0.0, 0.0, 100.0, 100.0),
            radii: BorderRadii::ZERO,
        };
        let l = list(
            vec![fill(0.0, 0.0), clip, fill(2.0, 2.0), DisplayItem::PopClip],
            vec![(0, 1), (2, 3)],
        );
        let layers = Layers::of(&l);
        assert!(layers.fixed.is_empty());
        assert_eq!(layers.page, vec![0..4]);
    }

    #[test]
    fn ranges_must_hold_whole_groups() {
        let opacity = DisplayItem::PushOpacity { opacity: 0.5 };
        let l = list(
            vec![
                opacity.clone(),
                fill(0.0, 0.0),
                DisplayItem::PopOpacity,
                fill(50.0, 50.0),
            ],
            vec![(1, 2)],
        );
        assert!(Layers::of(&l).fixed.is_empty(), "inside a group");
        let l = list(
            vec![
                opacity,
                fill(0.0, 0.0),
                DisplayItem::PopOpacity,
                fill(50.0, 50.0),
            ],
            vec![(0, 3)],
        );
        assert_eq!(Layers::of(&l).fixed, vec![0..3], "the whole group");
    }

    #[test]
    fn malformed_ranges_are_ignored() {
        for ranges in [vec![(1, 1)], vec![(0, 9)], vec![(1, 2), (0, 1)]] {
            let l = list(vec![fill(0.0, 0.0), fill(50.0, 50.0)], ranges.clone());
            let layers = Layers::of(&l);
            assert!(layers.fixed.is_empty(), "{ranges:?}");
            assert_eq!(layers.page, vec![0..2]);
        }
    }

    #[test]
    fn only_the_first_ranges_are_drawn_apart() {
        let count = MAX_FIXED_RANGES + 8;
        let items = (0..count).map(|i| fill(0.0, i as f32 * 20.0)).collect();
        let ranges = (0..count as u32).map(|i| (i, i + 1)).collect();
        let layers = Layers::of(&list(items, ranges));
        assert!(layers.fixed.len() <= MAX_FIXED_RANGES);
    }
}
