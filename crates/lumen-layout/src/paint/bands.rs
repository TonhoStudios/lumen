//! Rows of the page that large computed images are cut into.
//!
//! An image computed only for the part of a box on screen changes with every scroll step, and
//! everything it touches is painted again. Cut at fixed rows of the page instead, each piece
//! stays the same while the page scrolls, and only the pieces that come into view are computed.

/// Rows in one band, unless images may not be that tall.
const BAND_ROWS: u32 = 256;

/// Cuts the rows `top..bottom` (page coordinates) into bands and gives those a viewport of
/// height `viewport` scrolled to `scroll` shows. The cuts fall on whole pixels of the viewport,
/// so no seam shows between bands. Boxes of up to two bands are given whole. No piece is taller
/// than `max_rows`.
pub(super) fn visible(
    (top, bottom): (f32, f32),
    scroll: f32,
    viewport: f32,
    max_rows: u32,
) -> impl Iterator<Item = (f32, f32)> {
    let (first_row, end_row) = (top.max(scroll), bottom.min(scroll + viewport));
    let band_rows = BAND_ROWS.min(max_rows).max(1) as f32;
    let whole = bottom - top <= (2.0 * band_rows).min(max_rows as f32);
    // Cuts are multiples of the band height, off by the part of the scroll under a pixel.
    let fraction = scroll - scroll.round();
    let mut band = ((first_row - fraction) / band_rows).floor();
    let mut done = first_row >= end_row;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        if whole {
            done = true;
            return Some((top, bottom));
        }
        let start = band * band_rows + fraction;
        let end = start + band_rows;
        band += 1.0;
        // Past what an `f32` can tell apart the band no longer advances.
        done = end >= end_row || end <= start;
        Some((start.max(top), end.min(bottom)))
    })
    .filter(|(start, end)| start < end)
}

/// The rows `top..bottom` that a viewport like that of [`visible`] shows, cut only where
/// images may not be taller. A turned image has soft edges, which would show between bands.
pub(super) fn uncut(
    (top, bottom): (f32, f32),
    scroll: f32,
    viewport: f32,
    max_rows: u32,
) -> impl Iterator<Item = (f32, f32)> {
    let end = bottom.min(scroll + viewport);
    let rows = max_rows.max(1) as f32;
    let mut start = top.max(scroll);
    std::iter::from_fn(move || {
        // Past what an `f32` can tell apart the pieces no longer advance.
        let next = (start + rows).min(end);
        (next > start).then(|| (std::mem::replace(&mut start, next), next))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bands(rows: (f32, f32), scroll: f32) -> Vec<(f32, f32)> {
        visible(rows, scroll, 600.0, 4096).collect()
    }

    #[test]
    fn tall_boxes_are_cut_at_fixed_rows_of_the_page() {
        let page = (10.5, 5000.0);
        assert_eq!(
            bands(page, 0.0),
            [(10.5, 256.0), (256.0, 512.0), (512.0, 768.0)]
        );
        // Scrolling a little shows the same bands.
        assert_eq!(bands(page, 100.0), bands(page, 0.0));
        assert_eq!(
            bands(page, 4500.0),
            [(4352.0, 4608.0), (4608.0, 4864.0), (4864.0, 5000.0)]
        );
    }

    #[test]
    fn short_boxes_stay_whole_and_hidden_ones_give_nothing() {
        assert_eq!(bands((100.0, 612.0), 300.0), [(100.0, 612.0)]);
        assert!(bands((0.0, 200.0), 200.0).is_empty());
        assert!(bands((900.0, 5000.0), 0.0).is_empty());
        assert!(bands((f32::NAN, 5000.0), 0.0).len() <= 4);
        assert!(bands((0.0, f32::MAX), 1e30).len() <= 4);
    }

    #[test]
    fn no_piece_is_taller_than_images_may_be() {
        let pieces: Vec<_> = visible((0.0, 150.0), 0.0, 600.0, 100).collect();
        assert_eq!(pieces, [(0.0, 100.0), (100.0, 150.0)]);
        assert!(visible((0.0, 150.0), 0.0, 600.0, 0).count() <= 600);
    }

    #[test]
    fn uncut_rows_are_one_piece_unless_images_may_not_be_that_tall() {
        let uncut = |rows, max| super::uncut(rows, 100.0, 1000.0, max).collect::<Vec<_>>();
        assert_eq!(uncut((0.0, 5000.0), 4096), [(100.0, 1100.0)]);
        assert_eq!(uncut((150.0, 400.0), 200), [(150.0, 350.0), (350.0, 400.0)]);
        assert!(uncut((2000.0, 5000.0), 4096).is_empty());
        assert!(uncut((f32::NAN, f32::NAN), 4096).len() <= 1);
    }

    #[test]
    fn cuts_fall_on_whole_viewport_pixels() {
        for (start, end) in bands((0.0, 3000.0), 700.25) {
            assert_eq!((start - 700.25).fract(), 0.0);
            assert_eq!((end - 700.25).fract(), 0.0);
        }
    }
}
