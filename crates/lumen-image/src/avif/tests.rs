//! AVIF tests. The AV1 streams in `testdata/` code flat colors drawn for these tests; the
//! container around them is written here, so that each test states the boxes it is about.
//! `alpha.avif` and `animated.avif` are whole files from another writer (libavif).

use lumen_error::{LumenError, ScopedThreadLogDir};
use lumen_limits::ResourceLimits;

use crate::{decode_image, detect_format, DecodedImage, ImageFormat};

const RED: &[u8] = include_bytes!("testdata/red.obu");
const GREEN: &[u8] = include_bytes!("testdata/green.obu");
const BLUE: &[u8] = include_bytes!("testdata/blue.obu");
const WHITE: &[u8] = include_bytes!("testdata/white.obu");
/// 64 x 32, 4:4:4: red and green above blue and white.
const QUARTERS: &[u8] = include_bytes!("testdata/quarters.obu");
/// 64 x 32, monochrome: transparent on the left, opaque on the right.
const HALF_ALPHA: &[u8] = include_bytes!("testdata/half_alpha.obu");
const ALPHA_FILE: &[u8] = include_bytes!("testdata/alpha.avif");
const ANIMATED_FILE: &[u8] = include_bytes!("testdata/animated.avif");

const ALPHA_URN: &[u8] = b"\0\0\0\0urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0";

fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32 + 8).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// An item of a test file: its number, type, data and properties (type, payload, essential).
struct TestItem<'a> {
    id: u16,
    kind: &'a [u8; 4],
    data: &'a [u8],
    properties: Vec<(&'a [u8; 4], Vec<u8>, bool)>,
}

fn coded<'a>(id: u16, data: &'a [u8]) -> TestItem<'a> {
    TestItem {
        id,
        kind: b"av01",
        data,
        properties: vec![(b"av1C", vec![0x81, 0, 0, 0], true)],
    }
}

impl<'a> TestItem<'a> {
    fn with(mut self, kind: &'a [u8; 4], payload: &[u8]) -> Self {
        self.properties.push((kind, payload.to_vec(), true));
        self
    }
}

/// Writes a file whose primary image is the first of `items`; `references` are
/// `(type, from, to)`.
fn file(items: &[TestItem<'_>], references: &[(&[u8; 4], u16, Vec<u16>)]) -> Vec<u8> {
    let ftyp = boxed(b"ftyp", b"avif\0\0\0\0avifmif1");
    let write = |data_start: u32| {
        let mut meta = vec![0; 4];
        meta.extend(boxed(
            b"hdlr",
            b"\0\0\0\0\0\0\0\0pict\0\0\0\0\0\0\0\0\0\0\0\0\0",
        ));
        let mut pitm = vec![0; 4];
        pitm.extend(items[0].id.to_be_bytes());
        meta.extend(boxed(b"pitm", &pitm));

        let count = (items.len() as u16).to_be_bytes();
        let (mut iinf, mut iloc) = (vec![0; 4], vec![0, 0, 0, 0, 0x44, 0]);
        iinf.extend(count);
        iloc.extend(count);
        let mut offset = data_start;
        for item in items {
            let mut infe = vec![2, 0, 0, 0];
            infe.extend(item.id.to_be_bytes());
            infe.extend([0, 0]);
            infe.extend(item.kind);
            infe.push(0);
            iinf.extend(boxed(b"infe", &infe));
            iloc.extend(item.id.to_be_bytes());
            iloc.extend([0, 0, 0, 1]);
            iloc.extend(words(&[offset, item.data.len() as u32]));
            offset += item.data.len() as u32;
        }
        meta.extend(boxed(b"iinf", &iinf));
        meta.extend(boxed(b"iloc", &iloc));

        let mut iref = vec![0; 4];
        for (kind, from, to) in references {
            let mut entry = from.to_be_bytes().to_vec();
            entry.extend((to.len() as u16).to_be_bytes());
            entry.extend(to.iter().flat_map(|id| id.to_be_bytes()));
            iref.extend(boxed(kind, &entry));
        }
        meta.extend(boxed(b"iref", &iref));

        let (mut ipco, mut ipma) = (Vec::new(), vec![0; 4]);
        ipma.extend((items.len() as u32).to_be_bytes());
        let mut index = 0u8;
        for item in items {
            ipma.extend(item.id.to_be_bytes());
            ipma.push(item.properties.len() as u8);
            for (kind, payload, essential) in &item.properties {
                ipco.extend(boxed(kind, payload));
                index += 1;
                ipma.push(index | u8::from(*essential) << 7);
            }
        }
        let mut iprp = boxed(b"ipco", &ipco);
        iprp.extend(boxed(b"ipma", &ipma));
        meta.extend(boxed(b"iprp", &iprp));
        boxed(b"meta", &meta)
    };
    let data_start = (ftyp.len() + write(0).len() + 8) as u32;
    let mut out = ftyp;
    out.extend(write(data_start));
    let data: Vec<u8> = items.iter().flat_map(|item| item.data).copied().collect();
    out.extend(boxed(b"mdat", &data));
    out
}

fn decode(bytes: &[u8]) -> Result<DecodedImage, LumenError> {
    let _logs = ScopedThreadLogDir::new_temp("avif");
    decode_image(bytes, &ResourceLimits::strict_for_tests())
}

fn shown(items: &[TestItem<'_>], references: &[(&[u8; 4], u16, Vec<u16>)]) -> DecodedImage {
    decode(&file(items, references)).expect("a valid file")
}

/// The name of the color of the pixel at `(x, y)`: exact values depend on the coding.
fn color(image: &DecodedImage, x: u32, y: u32) -> &'static str {
    let at = ((y * image.width + x) * 4) as usize;
    let near = |value: u8, want: u8| value.abs_diff(want) <= 6;
    let rgb = &image.rgba_pixels[at..at + 3];
    [
        ("red", [255, 0, 0]),
        ("green", [0, 255, 0]),
        ("blue", [0, 0, 255]),
        ("white", [255, 255, 255]),
        ("black", [0, 0, 0]),
    ]
    .into_iter()
    .find(|(_, want)| {
        rgb.iter()
            .zip(want)
            .all(|(&value, want)| near(value, *want))
    })
    .map_or("other", |(name, _)| name)
}

/// The colors near the corners: top left, top right, bottom left, bottom right.
fn corners(image: &DecodedImage) -> [&'static str; 4] {
    let (right, bottom) = (image.width - 3, image.height - 3);
    [(2, 2), (right, 2), (2, bottom), (right, bottom)].map(|(x, y)| color(image, x, y))
}

fn alpha(image: &DecodedImage, x: u32, y: u32) -> u8 {
    image.rgba_pixels[((y * image.width + x) * 4 + 3) as usize]
}

#[test]
fn a_picture_decodes_to_its_colors() {
    let bytes = file(&[coded(1, QUARTERS)], &[]);
    assert_eq!(detect_format(&bytes), Some(ImageFormat::Avif));
    let image = decode(&bytes).expect("valid");
    assert_eq!((image.width, image.height), (64, 32));
    assert_eq!(image.format, ImageFormat::Avif);
    assert_eq!(corners(&image), ["red", "green", "blue", "white"]);
    assert!(image
        .rgba_pixels
        .iter()
        .skip(3)
        .step_by(4)
        .all(|&a| a == 255));
}

#[test]
fn brands_tell_avif_from_other_containers() {
    let ftyp = |brands: &[u8]| detect_format(&boxed(b"ftyp", brands));
    assert_eq!(ftyp(b"avif\0\0\0\0mif1"), Some(ImageFormat::Avif));
    assert_eq!(ftyp(b"avis\0\0\0\0"), Some(ImageFormat::Avif));
    assert_eq!(ftyp(b"mif1\0\0\0\0miafavif"), Some(ImageFormat::Avif));
    assert_eq!(ftyp(b"heic\0\0\0\0mif1heic"), None);
    // The version is not a brand.
    assert_eq!(ftyp(b"mp42avifmp42"), None);
    assert_eq!(detect_format(b"\0\0\0\x18ftyp"), None);
}

#[test]
fn the_file_turns_mirrors_and_crops_the_picture() {
    let with = |properties: &[(&[u8; 4], &[u8])]| {
        let mut item = coded(1, QUARTERS);
        for (kind, payload) in properties {
            item.properties.push((kind, payload.to_vec(), true));
        }
        shown(&[item], &[])
    };
    // A quarter turn anti-clockwise takes the top right corner to the top left.
    let turned = with(&[(b"irot", &[1])]);
    assert_eq!((turned.width, turned.height), (32, 64));
    assert_eq!(corners(&turned), ["green", "white", "red", "blue"]);
    let half = with(&[(b"irot", &[2])]);
    assert_eq!(corners(&half), ["white", "blue", "green", "red"]);
    let three = with(&[(b"irot", &[3])]);
    assert_eq!(corners(&three), ["blue", "red", "white", "green"]);
    let flipped = with(&[(b"imir", &[0])]);
    assert_eq!(corners(&flipped), ["blue", "white", "red", "green"]);
    let mirrored = with(&[(b"imir", &[1])]);
    assert_eq!(corners(&mirrored), ["green", "red", "white", "blue"]);

    // The right half: 32 x 32, its center 16 pixels right of the picture's.
    let right = words(&[32, 1, 32, 1, 16, 1, 0, 1]);
    let cropped = with(&[(b"clap", &right)]);
    assert_eq!((cropped.width, cropped.height), (32, 32));
    assert_eq!(corners(&cropped), ["green", "green", "white", "white"]);
    // In the order the file gives.
    let both = with(&[(b"clap", &right), (b"irot", &[1])]);
    assert_eq!(corners(&both), ["green", "white", "green", "white"]);
}

#[test]
fn impossible_crops_are_errors() {
    for aperture in [
        [65, 1, 32, 1, 0, 1, 0, 1],
        [32, 1, 32, 1, 17, 1, 0, 1],
        [32, 1, 32, 1, (-17i32) as u32, 1, 0, 1],
        [32, 0, 32, 1, 0, 1, 0, 1],
        [32, 1, 32, 1, 0, 0, 0, 1],
        [0, 1, 32, 1, 0, 1, 0, 1],
        [
            u32::MAX,
            1,
            u32::MAX,
            u32::MAX,
            i32::MIN as u32,
            1,
            0,
            u32::MAX,
        ],
    ] {
        let item = coded(1, QUARTERS).with(b"clap", &words(&aperture));
        let error = decode(&file(&[item], &[])).expect_err("outside the picture");
        assert_eq!(error.code, "IMAGE_INVALID_AVIF", "{aperture:?}");
    }
}

#[test]
fn an_alpha_plane_makes_pixels_transparent() {
    let alpha_item = || coded(2, HALF_ALPHA).with(b"auxC", ALPHA_URN);
    let image = shown(
        &[coded(1, QUARTERS), alpha_item()],
        &[(b"auxl", 2, vec![1])],
    );
    assert_eq!(corners(&image), ["red", "green", "blue", "white"]);
    assert_eq!((alpha(&image, 5, 5), alpha(&image, 60, 5)), (0, 255));

    // Transformations of the picture apply to its alpha too.
    let image = shown(
        &[coded(1, QUARTERS).with(b"imir", &[1]), alpha_item()],
        &[(b"auxl", 2, vec![1])],
    );
    assert_eq!((alpha(&image, 5, 5), alpha(&image, 60, 5)), (255, 0));

    // A plane of another size is stretched over the picture.
    let image = shown(&[coded(1, RED), alpha_item()], &[(b"auxl", 2, vec![1])]);
    assert_eq!((image.width, image.height), (64, 64));
    assert_eq!((alpha(&image, 5, 60), alpha(&image, 60, 60)), (0, 255));

    // Colors multiplied by alpha: nothing is left where it is zero.
    let image = shown(
        &[coded(1, QUARTERS), alpha_item()],
        &[(b"auxl", 2, vec![1]), (b"prem", 1, vec![2])],
    );
    assert_eq!(corners(&image), ["black", "green", "black", "white"]);

    // An auxiliary image that is not alpha, such as depth, changes nothing.
    let depth = coded(2, HALF_ALPHA).with(b"auxC", b"\0\0\0\0urn:mpeg:hevc:2015:auxid:2\0");
    let image = shown(&[coded(1, QUARTERS), depth], &[(b"auxl", 2, vec![1])]);
    assert_eq!(alpha(&image, 5, 5), 255);
}

/// `grid` data for `rows` x `columns` tiles that make a `width` x `height` image.
fn grid(rows: u8, columns: u8, width: u16, height: u16) -> Vec<u8> {
    let mut data = vec![0, 0, rows - 1, columns - 1];
    data.extend(width.to_be_bytes());
    data.extend(height.to_be_bytes());
    data
}

fn grid_item(data: &[u8]) -> TestItem<'_> {
    TestItem {
        id: 1,
        kind: b"grid",
        data,
        properties: Vec::new(),
    }
}

#[test]
fn a_grid_puts_its_tiles_together() {
    let decode_grid = |data: &[u8], tiles: Vec<u16>| {
        decode(&file(
            &[
                grid_item(data),
                coded(2, RED),
                coded(3, GREEN),
                coded(4, BLUE),
                coded(5, WHITE),
                coded(6, QUARTERS),
            ],
            &[(b"dimg", 1, tiles)],
        ))
    };
    let image = decode_grid(&grid(2, 2, 100, 90), vec![2, 3, 4, 5]).expect("valid");
    assert_eq!((image.width, image.height), (100, 90), "cropped");
    assert_eq!(corners(&image), ["red", "green", "blue", "white"]);
    assert_eq!(color(&image, 60, 60), "red");
    assert_eq!(color(&image, 68, 60), "green");
    assert_eq!(color(&image, 60, 68), "blue");
    // The same with 32-bit sizes, and a tile used twice.
    let mut wide = vec![0, 1, 0, 1];
    wide.extend(words(&[128, 64]));
    let image = decode_grid(&wide, vec![3, 3]).expect("valid");
    assert_eq!((image.width, image.height), (128, 64));
    assert_eq!(corners(&image), ["green"; 4]);

    for (data, tiles) in [
        (grid(2, 2, 100, 90), vec![2, 3, 4]),
        (grid(2, 2, 100, 90), vec![2, 3, 4, 9]),
        // A tile unlike the others.
        (grid(1, 2, 128, 64), vec![2, 6]),
        // A grid of itself.
        (grid(1, 1, 64, 64), vec![1]),
        // Tiles that do not reach the edge, or lie past it.
        (grid(1, 2, 129, 64), vec![2, 3]),
        (grid(1, 2, 64, 64), vec![2, 3]),
        (grid(1, 2, 0, 64), vec![2, 3]),
        (vec![0, 0, 0], vec![2]),
        (vec![], vec![2]),
    ] {
        assert!(
            decode_grid(&data, tiles.clone()).is_err(),
            "{data:?} {tiles:?}"
        );
    }
}

#[test]
fn the_tiles_of_a_grid_may_have_alpha_planes_of_their_own() {
    let data = grid(1, 2, 128, 64);
    let alpha_item = |id| coded(id, HALF_ALPHA).with(b"auxC", ALPHA_URN);
    let image = decode(&file(
        &[
            grid_item(&data),
            coded(2, RED),
            coded(3, GREEN),
            alpha_item(4),
            alpha_item(5),
        ],
        &[
            (b"dimg", 1, vec![2, 3]),
            (b"auxl", 4, vec![2]),
            (b"auxl", 5, vec![3]),
        ],
    ));
    // These planes are half as tall as the tiles: they do not cover the grid.
    assert!(image.is_err());

    // Tiles 64 x 64 whose alpha is a color picture: only its luma counts.
    let alpha_item = |id, data| coded(id, data).with(b"auxC", ALPHA_URN);
    let image = shown(
        &[
            grid_item(&data),
            coded(2, RED),
            coded(3, GREEN),
            alpha_item(4, WHITE),
            alpha_item(5, BLUE),
        ],
        &[
            (b"dimg", 1, vec![2, 3]),
            (b"auxl", 4, vec![2]),
            (b"auxl", 5, vec![3]),
        ],
    );
    assert!(alpha(&image, 10, 10) > 250);
    assert!(alpha(&image, 100, 10) < 60);
}

#[test]
fn colors_stated_by_the_file_win_over_the_stream() {
    // Full range: the stream's limited-range white is a light gray.
    let nclx = [b"nclx".as_slice(), &[0, 1, 0, 13, 0, 6, 0x80]].concat();
    let image = shown(&[coded(1, WHITE).with(b"colr", &nclx)], &[]);
    let level = image.rgba_pixels[0];
    assert!((230..245).contains(&level), "{level}");
    // An ICC profile is ignored.
    let image = shown(&[coded(1, WHITE).with(b"colr", b"prof....")], &[]);
    assert_eq!(color(&image, 0, 0), "white");
    // Coefficients that are not supported are named.
    let nclx = [b"nclx".as_slice(), &[0, 9, 0, 16, 0, 14, 0]].concat();
    let error = decode(&file(&[coded(1, WHITE).with(b"colr", &nclx)], &[])).unwrap_err();
    assert!(
        error.message.contains("matrix coefficients 14"),
        "{error:?}"
    );
}

#[test]
fn unknown_properties_matter_only_when_essential() {
    let mut item = coded(1, RED);
    item.properties.push((b"abcd", vec![1, 2, 3], false));
    assert_eq!(color(&shown(&[item], &[]), 0, 0), "red");
    let item = coded(1, RED).with(b"abcd", &[1, 2, 3]);
    let error = decode(&file(&[item], &[])).expect_err("essential");
    assert!(error.message.contains("abcd"), "{error:?}");
}

#[test]
fn files_of_another_writer_decode() {
    let image = decode(ALPHA_FILE).expect("valid");
    assert_eq!((image.width, image.height), (70, 50));
    // As decoded by libavif.
    for (x, y, want) in [
        (3, 3, [8, 17, 134, 18]),
        (20, 20, [230, 40, 31, 105]),
        (50, 36, [25, 58, 196, 187]),
        (66, 46, [240, 237, 184, 238]),
    ] {
        let at = (y * 70 + x) * 4;
        for (got, want) in image.rgba_pixels[at..at + 4].iter().zip(want) {
            assert!(got.abs_diff(want) <= 3, "({x}, {y}): {got} for {want}");
        }
    }
    let first = decode(ANIMATED_FILE).expect("valid");
    assert_eq!((first.width, first.height), (32, 32));
    assert_eq!(corners(&first), ["red"; 4], "the first frame");
}

#[test]
fn sizes_are_checked_against_the_limits() {
    let _logs = ScopedThreadLogDir::new_temp("avif_limits");
    let bytes = file(&[coded(1, QUARTERS)], &[]);
    let narrow = ResourceLimits {
        max_image_width: 63,
        ..ResourceLimits::strict_for_tests()
    };
    let error = decode_image(&bytes, &narrow).expect_err("too wide");
    assert_eq!(error.code, "IMAGE_WIDTH");
    let small = ResourceLimits {
        max_image_bytes: 64 * 32 * 4 - 1,
        ..ResourceLimits::strict_for_tests()
    };
    assert!(decode_image(&bytes, &small).is_err());
    // A grid of small tiles that makes a large image.
    let data = grid(255, 255, 16_000, 16_000);
    let bytes = file(
        &[grid_item(&data), coded(2, RED)],
        &[(b"dimg", 1, vec![2; 255 * 255])],
    );
    let error = decode_image(&bytes, &ResourceLimits::strict_for_tests()).expect_err("too large");
    assert_eq!(error.code, "IMAGE_WIDTH");
}

#[test]
fn malformed_files_are_errors_and_are_logged() {
    let logs = ScopedThreadLogDir::new_temp("avif_malformed");
    let limits = ResourceLimits::strict_for_tests();
    let ftyp = boxed(b"ftyp", b"avif\0\0\0\0avif");
    let with_meta = |payload: &[u8]| [ftyp.clone(), boxed(b"meta", payload)].concat();
    let cases = [
        ftyp.clone(),
        with_meta(&[]),
        with_meta(&[0; 4]),
        // A box larger than what holds it, one smaller than its header, one of 64 bits.
        with_meta(&[0, 0, 0, 0, 0, 0, 1, 0, b'p', b'i', b't', b'm']),
        with_meta(&[0, 0, 0, 0, 0, 0, 0, 7, b'p', b'i', b't', b'm']),
        with_meta(&[
            0, 0, 0, 0, 0, 0, 0, 1, b'p', b'i', b't', b'm', 255, 255, 255, 255, 255, 255, 255, 255,
        ]),
        // No such item, no data, data that is no AV1, another codec.
        with_meta(&[[0; 4].as_slice(), &boxed(b"pitm", &[0, 0, 0, 0, 0, 9])].concat()),
        file(&[coded(1, &[])], &[]),
        file(&[coded(1, b"garbage")], &[]),
        file(
            &[TestItem {
                kind: b"hvc1",
                ..coded(1, RED)
            }],
            &[],
        ),
    ];
    for (index, bytes) in cases.iter().enumerate() {
        let error = decode_image(bytes, &limits).expect_err("malformed");
        assert_eq!(error.code, "IMAGE_INVALID_AVIF", "case {index}");
    }
    let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).expect("a log");
    assert!(log.contains("IMAGE_INVALID_AVIF"));
}

#[test]
fn truncated_and_damaged_files_never_panic() {
    let _logs = ScopedThreadLogDir::new_temp("avif_damaged");
    let limits = ResourceLimits::strict_for_tests();
    let data = grid(1, 2, 100, 64);
    let files = [
        ALPHA_FILE.to_vec(),
        ANIMATED_FILE.to_vec(),
        file(
            &[
                grid_item(&data),
                coded(2, RED).with(b"irot", &[1]),
                coded(3, GREEN),
            ],
            &[(b"dimg", 1, vec![2, 3])],
        ),
    ];
    for bytes in &files {
        for len in (0..bytes.len()).step_by(3) {
            let _ = decode_image(&bytes[..len], &limits);
        }
        for at in 0..bytes.len() {
            for value in [0, 0xFF, bytes[at] ^ 1] {
                let mut damaged = bytes.clone();
                damaged[at] = value;
                let _ = decode_image(&damaged, &limits);
            }
        }
    }
}
