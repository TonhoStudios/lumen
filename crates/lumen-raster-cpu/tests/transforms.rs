//! Items drawn through transforms, by the full rasterizer and by the tile compositor.

use lumen_display::{
    Affine, BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, Framebuffer, PaintBackend,
    PositionedGlyph, Rect,
};
use lumen_error::{ErrorTier, ScopedThreadLogDir};
use lumen_limits::ResourceLimits;
use lumen_raster_cpu::{CpuRasterizer, TileCompositor};

const RED: Color = Color::rgba(255, 0, 0, 255);
const QUARTER: Affine = Affine::new([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]);

fn turn(degrees: f64) -> Affine {
    let (sin, cos) = degrees.to_radians().sin_cos();
    Affine::new([cos, sin, -sin, cos, 0.0, 0.0])
}

fn fill(rect: Rect, radii: f32) -> DisplayItem {
    DisplayItem::FillRect {
        rect,
        color: RED,
        radii: BorderRadii::uniform(radii),
    }
}

fn list_of(items: &[DisplayItem]) -> DisplayList {
    let mut list = DisplayList::new(40, 40, Color::WHITE);
    for item in items {
        list.push_item(item.clone(), &ResourceLimits::strict_for_tests())
            .unwrap();
    }
    list
}

fn through(matrix: Affine, items: &[DisplayItem]) -> DisplayList {
    let mut all = vec![DisplayItem::PushTransform { matrix }];
    all.extend_from_slice(items);
    all.push(DisplayItem::PopTransform);
    list_of(&all)
}

fn paint(list: &DisplayList) -> Framebuffer {
    CpuRasterizer
        .paint(list, &ResourceLimits::strict_for_tests())
        .unwrap()
}

/// How many pixels' worth of red covers the white page.
fn red_area(fb: &Framebuffer) -> f64 {
    let covered = |px: &[u8; 4]| f64::from(255 - px[1]) / 255.0;
    fb.pixels.as_chunks::<4>().0.iter().map(covered).sum()
}

#[track_caller]
fn assert_area(fb: &Framebuffer, expected: f64) {
    let area = red_area(fb);
    assert!((area - expected).abs() < expected * 0.02 + 0.5, "{area}");
}

#[test]
fn a_turned_fill_keeps_its_area_and_has_soft_edges() {
    let square = fill(Rect::new(10.0, 10.0, 20.0, 20.0), 0.0);
    for degrees in [10.0, 45.0, 133.0] {
        let fb = paint(&through(
            turn(degrees).at(20.0, 20.0),
            std::slice::from_ref(&square),
        ));
        assert_area(&fb, 400.0);
    }
    let fb = paint(&through(turn(45.0).at(20.0, 20.0), &[square]));
    assert_eq!(fb.pixel(20, 8), Some([255, 0, 0, 255]));
    assert_eq!(fb.pixel(11, 11), Some([255; 4]));
    let edge = fb.pixel(12, 13).unwrap()[1];
    assert!(edge > 0 && edge < 255, "{edge}");
}

#[test]
fn skews_and_mirrors_keep_the_area_too() {
    let square = fill(Rect::new(10.0, 10.0, 16.0, 16.0), 0.0);
    let skew = Affine::new([1.0, 0.0, 0.5, 1.0, 0.0, 0.0]).at(18.0, 18.0);
    assert_area(&paint(&through(skew, std::slice::from_ref(&square))), 256.0);
    let mirror = Affine::new([-1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).at(20.0, 20.0);
    let fb = paint(&through(mirror, &[square]));
    assert_eq!(
        fb,
        paint(&list_of(&[fill(Rect::new(14.0, 10.0, 16.0, 16.0), 0.0)]))
    );
}

#[test]
fn a_quarter_turn_and_a_zoom_give_what_upright_items_do() {
    let bar = fill(Rect::new(5.0, 3.0, 20.0, 6.0), 0.0);
    let turned = QUARTER.at(20.0, 20.0);
    assert_eq!(
        paint(&through(turned, &[bar])),
        paint(&list_of(&[fill(Rect::new(31.0, 5.0, 6.0, 20.0), 0.0)]))
    );
    assert_eq!(
        paint(&through(
            Affine::scale(2.0),
            &[fill(Rect::new(4.0, 5.0, 10.0, 8.0), 3.0)]
        )),
        paint(&list_of(&[fill(Rect::new(8.0, 10.0, 20.0, 16.0), 6.0)]))
    );
}

#[test]
fn borders_and_rounded_corners_turn() {
    let ring = DisplayItem::StrokeBorder {
        rect: Rect::new(8.0, 8.0, 24.0, 24.0),
        widths: BorderWidths::uniform(3.0),
        color: RED,
        radii: BorderRadii::ZERO,
    };
    let fb = paint(&through(turn(30.0).at(20.0, 20.0), &[ring]));
    assert_area(&fb, 576.0 - 324.0);
    assert_eq!(fb.pixel(20, 20), Some([255; 4]));

    // A turned circle is the same circle.
    let circle = fill(Rect::new(8.0, 8.0, 24.0, 24.0), 12.0);
    let fb = paint(&through(turn(30.0).at(20.0, 20.0), &[circle]));
    assert_area(&fb, std::f64::consts::PI * 144.0);
}

#[test]
fn clips_turn_with_what_they_clip() {
    let clip = DisplayItem::PushClip {
        rect: Rect::new(10.0, 10.0, 20.0, 20.0),
        radii: BorderRadii::ZERO,
    };
    let everything = fill(Rect::new(-50.0, -50.0, 200.0, 200.0), 0.0);
    let turned = DisplayItem::PushTransform {
        matrix: turn(45.0).at(20.0, 20.0),
    };
    // A turned clip over an upright fill, and an upright clip over a turned fill.
    let fb = paint(&list_of(&[
        turned.clone(),
        clip.clone(),
        DisplayItem::PushTransform {
            matrix: turn(-45.0).at(20.0, 20.0),
        },
        everything.clone(),
        DisplayItem::PopTransform,
        DisplayItem::PopClip,
        DisplayItem::PopTransform,
    ]));
    assert_area(&fb, 400.0);
    assert_eq!(fb.pixel(11, 11), Some([255; 4]));
    let fb = paint(&list_of(&[
        clip.clone(),
        turned,
        everything,
        DisplayItem::PopTransform,
        DisplayItem::PopClip,
    ]));
    assert_eq!(
        fb,
        paint(&list_of(&[fill(Rect::new(10.0, 10.0, 20.0, 20.0), 0.0)]))
    );
}

#[test]
fn an_image_turns_with_its_pixels() {
    let pixels = [[255, 0, 0, 255], [0, 0, 255, 255]].concat();
    let image = |rect, width, height| DisplayItem::DrawImage {
        rect,
        width,
        height,
        rgba_pixels: pixels.clone().into(),
    };
    // Red on the left, blue on the right; turned, red is on top.
    let fb = paint(&through(
        QUARTER.at(20.0, 20.0),
        &[image(Rect::new(10.0, 15.0, 20.0, 10.0), 2, 1)],
    ));
    assert_eq!(fb.pixel(20, 11), Some([255, 0, 0, 255]));
    assert_eq!(fb.pixel(20, 28), Some([0, 0, 255, 255]));
    assert_eq!(fb.pixel(11, 20), Some([255; 4]));
}

fn with_glyph(list: &mut DisplayList, x: f32, y: f32) -> DisplayItem {
    let limits = ResourceLimits::strict_for_tests();
    let start = u32::try_from(list.glyphs.len()).unwrap();
    let glyph = PositionedGlyph {
        glyph_id: 1,
        codepoint: 'a',
        x,
        y,
        font_size_px: 14.0,
        width: 8,
        height: 10,
        bearing_x: 0,
        bearing_y: 10,
        coverage: vec![255; 80],
    };
    list.push_glyph(glyph, &limits).unwrap();
    DisplayItem::DrawGlyphRun {
        glyph_start: start,
        glyph_count: 1,
        color: RED,
    }
}

#[test]
fn glyphs_turn_and_move() {
    let limits = ResourceLimits::strict_for_tests();
    let drawn = |matrix: Option<Affine>, x, y| {
        let mut list = DisplayList::new(40, 40, Color::WHITE);
        let run = with_glyph(&mut list, x, y);
        let items = match matrix {
            Some(matrix) => vec![
                DisplayItem::PushTransform { matrix },
                run,
                DisplayItem::PopTransform,
            ],
            None => vec![run],
        };
        for item in items {
            list.push_item(item, &limits).unwrap();
        }
        paint(&list)
    };
    // The glyph covers 10..18 by 10..20.
    let moved = drawn(Some(Affine::translate(5.0, -3.0)), 5.0, 23.0);
    assert_eq!(moved, drawn(None, 10.0, 20.0));
    let turned = drawn(Some(turn(33.0).at(14.0, 15.0)), 10.0, 20.0);
    assert_area(&turned, 80.0);
    let quarter = drawn(Some(QUARTER.at(20.0, 20.0)), 10.0, 20.0);
    // Turned around (20, 20), it covers 20..30 by 10..18.
    assert_eq!(quarter.pixel(25, 14), Some([255, 0, 0, 255]));
    assert_eq!(quarter.pixel(18, 14), Some([255; 4]));
}

#[test]
fn flat_huge_and_broken_transforms_draw_nothing_and_do_not_panic() {
    let everything = [
        DisplayItem::PushClip {
            rect: Rect::new(0.0, 0.0, 30.0, 30.0),
            radii: BorderRadii::uniform(4.0),
        },
        fill(Rect::new(5.0, 5.0, 10.0, 10.0), 2.0),
        DisplayItem::PopClip,
    ];
    let blank = paint(&list_of(&[]));
    for matrix in [
        Affine::scale(0.0),
        Affine::new([1.0, 1.0, 1.0, 1.0, 0.0, 0.0]),
        Affine::new([1.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        Affine::scale(f64::NAN),
        Affine::translate(f64::INFINITY, 0.0),
        Affine::translate(1e300, 1e300),
    ] {
        assert_eq!(paint(&through(matrix, &everything)), blank, "{matrix:?}");
    }
    // Whatever these draw, they end.
    for matrix in [
        Affine::scale(1e200),
        turn(10.0).then_inner(Affine::scale(1e100)),
        turn(10.0).then_inner(Affine::scale(1e-5)),
    ] {
        let _ = paint(&through(matrix, &everything));
    }
    // Two transforms whose product is not finite.
    let outer = DisplayItem::PushTransform {
        matrix: Affine::scale(1e200),
    };
    let mut items = vec![outer.clone(), outer];
    items.extend_from_slice(&everything);
    items.extend([DisplayItem::PopTransform, DisplayItem::PopTransform]);
    assert_eq!(paint(&list_of(&items)), blank);
}

#[test]
fn the_transform_stack_is_bounded_and_balanced() {
    let _logs = ScopedThreadLogDir::new_temp("transform_stack");
    let limits = ResourceLimits::strict_for_tests();
    let push = DisplayItem::PushTransform { matrix: turn(1.0) };
    let deepest = list_of(&vec![push.clone(); limits.max_transform_stack_depth]);
    assert!(CpuRasterizer.paint(&deepest, &limits).is_ok());
    let deeper = list_of(&vec![push; limits.max_transform_stack_depth + 1]);
    let unbalanced = list_of(&[DisplayItem::PopTransform]);
    for list in [deeper, unbalanced] {
        let error = CpuRasterizer.paint(&list, &limits).unwrap_err();
        assert_eq!(error.tier, ErrorTier::Medium);
    }
}

/// A page taller than the viewport with turned boxes, text and clips on it, and a turned box
/// fixed to the viewport.
fn page((ox, oy): (i32, i32), degrees: f64) -> DisplayList {
    let limits = ResourceLimits::strict_for_tests();
    let (x, y) = (-(ox as f32), -(oy as f32));
    let mut list = DisplayList::new(256, 192, Color::WHITE);
    list.page_origin = (ox, oy);
    let run = with_glyph(&mut list, 60.0 + x, 150.0 + y);
    let around = |cx: f32, cy: f32, matrix: Affine| DisplayItem::PushTransform {
        matrix: matrix.at(f64::from(cx + x), f64::from(cy + y)),
    };
    let items = [
        fill(Rect::new(x, 300.0 + y, 200.0, 40.0), 6.0),
        around(60.0, 80.0, turn(degrees)),
        fill(Rect::new(20.0 + x, 60.0 + y, 80.0, 40.0), 9.0),
        DisplayItem::PushClip {
            rect: Rect::new(20.0 + x, 100.0 + y, 90.0, 60.0),
            radii: BorderRadii::uniform(12.0),
        },
        DisplayItem::PushOpacity { opacity: 0.5 },
        around(70.0, 130.0, Affine::new([1.0, 0.0, 0.4, 1.0, 0.0, 0.0])),
        DisplayItem::StrokeBorder {
            rect: Rect::new(30.0 + x, 110.0 + y, 70.0, 45.0),
            widths: BorderWidths::uniform(4.0),
            color: Color::rgba(0, 90, 0, 255),
            radii: BorderRadii::uniform(5.0),
        },
        run,
        DisplayItem::PopTransform,
        DisplayItem::PopOpacity,
        DisplayItem::PopClip,
        DisplayItem::PopTransform,
        DisplayItem::PushTransform {
            matrix: turn(45.0).at(220.0, 40.0),
        },
        fill(Rect::new(205.0, 25.0, 30.0, 30.0), 0.0),
        DisplayItem::PopTransform,
    ];
    let count = u32::try_from(items.len()).unwrap();
    for item in items {
        list.push_item(item, &limits).unwrap();
    }
    list.fixed_ranges = vec![(count - 3, count)];
    list
}

#[test]
fn tiles_draw_what_the_whole_viewport_does() {
    let limits = ResourceLimits::strict_for_tests();
    let mut compositor = TileCompositor::new();
    let frames = [
        ((0, 0), 20.0),
        ((0, 37), 20.0),
        ((0, 128), 20.0),
        ((5, 128), 20.0),
        ((0, 64), 20.0),
        ((0, 64), 21.0),
        ((0, 64), 80.0),
        ((0, 0), 20.0),
    ];
    for (origin, degrees) in frames {
        let list = page(origin, degrees);
        assert_eq!(
            compositor.paint(&list, &limits).unwrap(),
            CpuRasterizer.paint(&list, &limits).unwrap(),
            "{origin:?} at {degrees} degrees"
        );
    }
    // The same frame again paints nothing; turning the box leaves the tiles away from it.
    compositor.paint(&page((0, 0), 20.0), &limits).unwrap();
    assert_eq!(compositor.last_stats().dirty_tiles, 0);
    compositor.paint(&page((0, 0), 25.0), &limits).unwrap();
    let stats = compositor.last_stats();
    assert!(stats.dirty_tiles > 0 && stats.cached_tiles > 0, "{stats:?}");
}
