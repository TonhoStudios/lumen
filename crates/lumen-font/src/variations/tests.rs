use std::sync::Arc;

use lumen_limits::ResourceLimits;

use super::{Gvar, VariationTables};
use crate::test_fonts::{assemble_sfnt, make_head, make_hhea, make_maxp};
use crate::{FaceDescriptors, Font, FontRegistry, FontRequest};

fn words(values: &[i32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|&v| (v as u16).to_be_bytes())
        .collect()
}

fn long(value: usize) -> [u8; 4] {
    (value as u32).to_be_bytes()
}

fn fixed(value: i32) -> [u8; 4] {
    (value << 16).to_be_bytes()
}

/// One `wght` axis, 200..900 with its default at 200.
fn fvar() -> Vec<u8> {
    let mut table = words(&[1, 0, 16, 2, 1, 20, 0, 8]);
    table.extend_from_slice(b"wght");
    for value in [200, 200, 900] {
        table.extend(fixed(value));
    }
    table.extend(words(&[0, 256]));
    table
}

/// Packed words for every delta.
fn packed(deltas: &[i16]) -> Vec<u8> {
    let mut out = vec![0x40 | (deltas.len() as u8 - 1)];
    out.extend(deltas.iter().flat_map(|d| d.to_be_bytes()));
    out
}

/// One glyph's variation data: a single tuple peaking at the axis maximum. `points` empty
/// means every point.
fn tuple(points: &[u8], xs: &[i16], ys: &[i16]) -> Vec<u8> {
    let mut serialized = vec![points.len() as u8];
    let mut last = 0;
    if !points.is_empty() {
        serialized.push(points.len() as u8 - 1);
        for &point in points {
            serialized.push(point - last);
            last = point;
        }
    }
    serialized.extend(packed(xs));
    serialized.extend(packed(ys));
    // One tuple with an embedded peak and private point numbers.
    let mut data = words(&[1, 10, serialized.len() as i32, 0xA000, 0x4000]);
    data.extend(serialized);
    if !data.len().is_multiple_of(2) {
        data.push(0);
    }
    data
}

fn gvar_table(shared_tuples: &[i16], glyphs: &[Vec<u8>]) -> Vec<u8> {
    let offsets_len = (glyphs.len() + 1) * 4;
    let shared_at = 20 + offsets_len;
    let array = shared_at + shared_tuples.len() * 2;
    let mut table = words(&[1, 0, 1, shared_tuples.len() as i32]);
    table.extend(long(shared_at));
    table.extend(words(&[glyphs.len() as i32, 1]));
    table.extend(long(array));
    let mut offset = 0;
    table.extend(long(0));
    for glyph in glyphs {
        offset += glyph.len();
        table.extend(long(offset));
    }
    table.extend(shared_tuples.iter().flat_map(|v| v.to_be_bytes()));
    glyphs.iter().for_each(|glyph| table.extend(glyph));
    table
}

fn gvar() -> Vec<u8> {
    gvar_table(
        &[],
        &[
            Vec::new(),
            // 'A': two corners and the advance point are touched; the rest is inferred.
            tuple(&[0, 3, 6], &[-20, 40, 80], &[-10, 30, 0]),
            // 'B': the second component and the advance move; all points are listed.
            tuple(&[], &[0, 100, 0, 180, 0, 0], &[0; 6]),
            // Space: only the advance.
            tuple(&[1], &[50], &[0]),
        ],
    )
}

/// An `HVAR` giving glyph 1 an advance delta of 100 at the axis maximum, with or without a
/// `DeltaSetIndexMap`.
fn hvar(mapped: bool) -> Vec<u8> {
    let map_at: usize = if mapped { 56 } else { 0 };
    let mut table = words(&[1, 0]);
    table.extend(long(20));
    table.extend(long(map_at));
    table.extend([0; 8]);
    // Item variation store at 20: one region, one data set of four byte rows.
    table.extend(words(&[1]));
    table.extend(long(12));
    table.extend(words(&[1]));
    table.extend(long(22));
    table.extend(words(&[1, 1, 0, 0x4000, 0x4000]));
    table.extend(words(&[4, 0, 1, 0]));
    table.extend([0, 100, 0, 0]);
    table.resize(56, 0);
    if mapped {
        // Every glyph uses row 1 (+100).
        table.extend([0, 0x0F, 0, 1, 1]);
    }
    table
}

fn square_with_midpoint() -> Vec<u8> {
    let points: [(i16, i16); 5] = [(100, 0), (100, 700), (300, 700), (500, 700), (500, 0)];
    let mut glyph = words(&[1, 100, 0, 500, 700, 4, 0]);
    glyph.extend([1u8; 5]);
    let mut last = 0;
    for (x, _) in points {
        glyph.extend((x - last).to_be_bytes());
        last = x;
    }
    let mut last = 0;
    for (_, y) in points {
        glyph.extend((y - last).to_be_bytes());
        last = y;
    }
    glyph
}

/// Glyph 1 twice, the second 600 units to the right.
fn two_squares() -> Vec<u8> {
    words(&[-1, 100, 0, 1100, 700, 0x23, 1, 0, 0, 0x03, 1, 600, 0])
}

/// `.notdef`, 'A' (simple), 'B' (composite) and space, with the tables of `extra`.
fn font_bytes(extra: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    let glyphs = [
        Vec::new(),
        square_with_midpoint(),
        two_squares(),
        Vec::new(),
    ];
    let mut loca = long(0).to_vec();
    let mut glyf = Vec::new();
    for glyph in &glyphs {
        glyf.extend(glyph);
        loca.extend(long(glyf.len()));
    }
    let hmtx = words(&[500, 0, 600, 100, 1200, 100, 250, 0]);
    // Format 0 'cmap'.
    let mut cmap = words(&[0, 1, 1, 0, 0, 12, 0, 262, 0]);
    let mut ids = [0u8; 256];
    (ids[65], ids[66], ids[32]) = (1, 2, 3);
    cmap.extend(ids);
    let mut tables = vec![
        (*b"head", make_head(1000, 1)),
        (*b"hhea", make_hhea(800, -200, 0, 4)),
        (*b"maxp", make_maxp(4)),
        (*b"cmap", cmap),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"glyf", glyf),
    ];
    tables.extend(extra);
    assemble_sfnt(tables)
}

fn variable_tables() -> Vec<([u8; 4], Vec<u8>)> {
    vec![(*b"fvar", fvar()), (*b"gvar", gvar())]
}

fn load(bytes: &[u8]) -> Font {
    Font::from_ttf_bytes(bytes, &ResourceLimits::default()).expect("font must parse")
}

fn at(font: &Font, weight: f32) -> Font {
    font.with_variations(&[(*b"wght", weight)])
}

fn points(font: &Font, ch: char) -> Vec<(f32, f32)> {
    let (link, glyph) = font.pick(ch);
    let outline = link.outline(glyph).expect("glyph exists");
    outline
        .contours
        .iter()
        .flat_map(|c| c.points.iter().map(|p| (p.x, p.y)))
        .collect()
}

/// Advance in font units.
fn advance(font: &Font, ch: char) -> f32 {
    font.glyph_advance(ch, 1000.0)
}

const DEFAULT_A: [(f32, f32); 5] = [
    (100.0, 0.0),
    (100.0, 700.0),
    (300.0, 700.0),
    (500.0, 700.0),
    (500.0, 0.0),
];
const HEAVIEST_A: [(f32, f32); 5] = [
    (80.0, -10.0),
    (80.0, 730.0),
    (310.0, 730.0),
    (540.0, 730.0),
    (540.0, -10.0),
];

#[test]
fn fvar_axes_are_read_and_coordinates_normalized() {
    let parse = |avar: Option<&[u8]>| {
        VariationTables::parse(Some(&fvar()), avar, Some(&gvar()), None, 4).unwrap()
    };
    let tables = parse(None);
    let axis = tables.axis(*b"wght").unwrap();
    assert_eq!((axis.min, axis.default, axis.max), (200.0, 200.0, 900.0));
    for (value, coord) in [
        (100.0, 0),
        (200.0, 0),
        (550.0, 8192),
        (900.0, 16384),
        (1000.0, 16384),
        (f32::NAN, 0),
    ] {
        assert_eq!(tables.normalize(&[(*b"wght", value)]), [coord], "{value}");
    }
    assert_eq!(tables.normalize(&[(*b"wdth", 50.0)]), [0]);

    // A default in the middle gives both signs.
    let mut middle = fvar();
    middle[24..28].copy_from_slice(&fixed(400));
    let middle = VariationTables::parse(Some(&middle), None, Some(&gvar()), None, 4).unwrap();
    assert_eq!(middle.normalize(&[(*b"wght", 300.0)]), [-8192]);
    assert_eq!(middle.normalize(&[(*b"wght", 200.0)]), [-16384]);
    assert_eq!(middle.normalize(&[(*b"wght", 650.0)]), [8192]);

    // 'avar' bends the middle of the range: 0.5 becomes 0.25.
    let avar = words(&[
        1, 0, 0, 1, 4, -16384, -16384, 0, 0, 8192, 4096, 16384, 16384,
    ]);
    let bent = parse(Some(&avar));
    assert_eq!(bent.normalize(&[(*b"wght", 550.0)]), [4096]);
    assert_eq!(bent.normalize(&[(*b"wght", 375.0)]), [2048]);
    assert_eq!(bent.normalize(&[(*b"wght", 900.0)]), [16384]);

    // Non-monotonic `toCoordinate` (seen on unused negative segments in real fonts) is accepted
    // as long as `fromCoordinate` is strictly increasing, and mapped outputs stay in [-1, 1].
    let non_mono_to = words(&[1, 0, 0, 1, 3, -16384, 1638, 0, 0, 16384, 20000]);
    let relaxed = parse(Some(&non_mono_to));
    assert_eq!(relaxed.normalize(&[(*b"wght", 200.0)]), [0]);
    assert_eq!(relaxed.normalize(&[(*b"wght", 900.0)]), [16384]);

    // Non-increasing `fromCoordinate` is still rejected (falls back to identity mapping).
    let bad_from = words(&[1, 0, 0, 1, 2, 0, 0, 0, 8192]);
    let fallback = parse(Some(&bad_from));
    assert_eq!(fallback.normalize(&[(*b"wght", 550.0)]), [8192]);
}

#[test]
fn gvar_moves_points_and_advances_with_the_weight() {
    let font = load(&font_bytes(variable_tables()));
    assert_eq!(points(&font, 'A'), DEFAULT_A);
    assert_eq!(advance(&font, 'A'), 600.0);
    assert_eq!(points(&at(&font, 200.0), 'A'), DEFAULT_A);

    let heavy = at(&font, 900.0);
    assert_eq!(points(&heavy, 'A'), HEAVIEST_A, "touched and inferred");
    assert_eq!(advance(&heavy, 'A'), 680.0);
    let id = heavy.glyph_id_for_char('A');
    let metrics = heavy.glyph_metrics(id, 1000.0).unwrap();
    assert_eq!(
        (
            metrics.advance_width,
            metrics.bounds_xmin,
            metrics.bounds_ymax
        ),
        (680.0, 80, 730)
    );

    let half = at(&font, 550.0);
    assert_eq!(points(&half, 'A')[2], (305.0, 715.0));
    assert_eq!(advance(&half, 'A'), 640.0);

    // The composite's second component moves by its own delta, its parts by theirs.
    let composite = points(&heavy, 'B');
    assert_eq!(composite[..5], HEAVIEST_A);
    assert_eq!(composite[5], (80.0 + 700.0, -10.0));
    assert_eq!(advance(&heavy, 'B'), 1380.0);
    // A glyph without an outline still changes its advance.
    assert_eq!(advance(&heavy, ' '), 300.0);
    assert_eq!(heavy.measure_text("A B", 1000.0), 680.0 + 300.0 + 1380.0);

    // Bitmaps of one instance are not handed to another.
    let light_bitmap = font.rasterize_char('A', 64.0).unwrap();
    let heavy_bitmap = heavy.rasterize_char('A', 64.0).unwrap();
    assert!(heavy_bitmap.width > light_bitmap.width);
    assert_eq!(font.rasterize_char('A', 64.0).unwrap(), light_bitmap);
    assert_ne!(
        heavy.char_outline('A', 64.0, 0.1),
        font.char_outline('A', 64.0, 0.1)
    );
}

#[test]
fn hvar_advances_are_preferred_to_phantom_points() {
    for (mapped, ch, expected) in [(false, 'A', 700.0), (true, 'A', 700.0), (true, 'B', 1300.0)] {
        let mut tables = variable_tables();
        tables.push((*b"HVAR", hvar(mapped)));
        let font = load(&font_bytes(tables));
        assert_eq!(advance(&at(&font, 900.0), ch), expected, "mapped {mapped}");
        assert_eq!(advance(&at(&font, 550.0), 'A'), 650.0);
        assert_eq!(points(&at(&font, 900.0), 'A'), HEAVIEST_A);
    }
}

#[test]
fn shared_points_shared_tuples_intermediate_regions_and_runs() {
    // Two tuples sharing point numbers [0, 2]: one on shared tuple 0, one on an intermediate
    // region peaking halfway.
    let mut serialized = vec![2u8, 1, 0, 2];
    // x: one word run of 256 and one byte; y: a run of two zeros.
    let first = [0x40, 1, 0, 0x00, 8, 0x81];
    let second = [0x01, 4, 4, 0x01, 2, 0xFE];
    serialized.extend(first);
    serialized.extend(second);
    let mut data = words(&[0x8002, 18]);
    data.extend(words(&[first.len() as i32, 0]));
    data.extend(words(&[second.len() as i32, 0xC000, 0x2000, 0, 0x4000]));
    assert_eq!(data.len(), 18);
    data.extend(serialized);
    let table = gvar_table(&[0x4000], &[data]);
    let gvar = Gvar::parse(&table, 1, 1).unwrap();
    let points = [(0.0, 0.0), (50.0, 0.0), (100.0, 0.0)];
    let limits = ResourceLimits::default();
    let deltas = |coord| gvar.deltas(0, &[coord], &points, &[3], &limits).unwrap();
    assert_eq!(deltas(0), [(0.0, 0.0); 3]);
    // Halfway: half of the first tuple, all of the second.
    assert_eq!(deltas(8192), [(132.0, 2.0), (70.0, 0.0), (8.0, -2.0)]);
    assert_eq!(deltas(16384), [(256.0, 0.0), (132.0, 0.0), (8.0, 0.0)]);
    assert_eq!(deltas(-16384), [(0.0, 0.0); 3]);
}

#[test]
fn the_requested_weight_reaches_a_variable_face() {
    let bytes = font_bytes(variable_tables());
    let registry = |weights| {
        let mut registry = FontRegistry::new(Font::builtin_test_font());
        let face = FaceDescriptors {
            weights,
            italic: false,
            unicode_ranges: Vec::new(),
        };
        registry
            .register_face("Var", &bytes, &face, &ResourceLimits::default())
            .unwrap();
        registry
    };
    let resolve = |registry: &FontRegistry, weight| {
        registry.resolve(&FontRequest {
            weight,
            ..FontRequest::regular(Some("var"))
        })
    };
    let ranged = registry(200..=900);
    let plain = load(&bytes);
    for weight in [200, 400, 500, 600, 700, 900] {
        let font = resolve(&ranged, weight);
        let expected = at(&plain, f32::from(weight));
        assert_eq!(advance(&font, 'A'), advance(&expected, 'A'), "{weight}");
        // Real weights are not thickened again.
        assert_eq!(
            font.rasterize_char('A', 40.0).unwrap(),
            expected.rasterize_char('A', 40.0).unwrap(),
            "{weight}"
        );
    }
    assert!(advance(&resolve(&ranged, 600), 'A') > advance(&resolve(&ranged, 500), 'A'));

    // A rule for one weight pins the axis there; bolder text is thickened from it.
    let single = registry(400..=400);
    let bold = resolve(&single, 700);
    assert_eq!(advance(&bold, 'A'), advance(&at(&plain, 400.0), 'A'));
    let ink = |font: &Font| -> u64 {
        let glyph = font.rasterize_char('A', 40.0).unwrap();
        glyph.coverage.iter().map(|&c| u64::from(c)).sum()
    };
    assert!(ink(&bold) > ink(&at(&plain, 400.0)));
}

#[test]
fn instances_are_reused_and_bounded() {
    let font = load(&font_bytes(variable_tables()));
    let first = at(&font, 500.0);
    let again = at(&font, 500.0);
    let instance = |f: &Font| Arc::clone(f.primary().instance.as_ref().unwrap());
    assert!(Arc::ptr_eq(&instance(&first), &instance(&again)));
    for weight in 201..300 {
        at(&font, weight as f32);
    }
    assert!(font.primary().inner.instances.lock().unwrap().len() <= crate::MAX_INSTANCES);
}

/// Loads and draws a font with possibly broken tables; nothing may panic.
fn exercise(tables: Vec<([u8; 4], Vec<u8>)>) -> Font {
    let font = load(&font_bytes(tables));
    for weight in [550.0, 900.0] {
        let varied = at(&font, weight);
        for ch in ['A', 'B', ' '] {
            assert!(advance(&varied, ch).is_finite());
            assert!(varied.rasterize_char(ch, 16.0).is_ok());
        }
    }
    font
}

#[test]
fn truncated_and_corrupted_variation_tables_never_panic() {
    let _scope = lumen_error::ScopedThreadLogDir::new_temp("font_variation_fuzz");
    let avar = words(&[1, 0, 0, 1, 3, -16384, -16384, 0, 0, 16384, 16384]);
    let tables = [
        (*b"fvar", fvar()),
        (*b"gvar", gvar()),
        (*b"avar", avar),
        (*b"HVAR", hvar(true)),
    ];
    for target in 0..tables.len() {
        let original = &tables[target].1;
        let with = |table: Vec<u8>| {
            let mut broken = tables.to_vec();
            broken[target].1 = table;
            exercise(broken);
        };
        for length in 0..original.len() {
            with(original[..length].to_vec());
        }
        for index in 0..original.len() {
            for value in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                let mut table = original.clone();
                table[index] = value;
                with(table);
            }
        }
    }
}

#[test]
fn oversized_counts_fail_closed_and_are_logged() {
    let scope = lumen_error::ScopedThreadLogDir::new_temp("font_variation_errors");
    let logged = || std::fs::read_to_string(scope.path().join("medium.jsonl")).unwrap_or_default();

    // Far too many axes: the font still loads, as its default instance.
    let mut many_axes = fvar();
    many_axes[8..10].copy_from_slice(&[0xFF, 0xFF]);
    let font = exercise(vec![(*b"fvar", many_axes), (*b"gvar", gvar())]);
    assert_eq!(advance(&at(&font, 900.0), 'A'), 600.0);
    assert!(logged().contains("'fvar'"));

    // A glyph claiming 4095 tuples, or 32767 points, keeps its default outline.
    for data in [words(&[0x0FFF, 4]), {
        let mut data = tuple(&[0], &[1], &[1]);
        data[10..12].copy_from_slice(&[0xFF, 0xFF]);
        data
    }] {
        let gvar = gvar_table(&[], &[Vec::new(), data, Vec::new(), Vec::new()]);
        let font = exercise(vec![(*b"fvar", fvar()), (*b"gvar", gvar)]);
        let heavy = at(&font, 900.0);
        assert_eq!(points(&heavy, 'A'), DEFAULT_A);
        assert_eq!(advance(&heavy, 'A'), 600.0);
    }
    assert!(logged().contains("'gvar'"));
}
