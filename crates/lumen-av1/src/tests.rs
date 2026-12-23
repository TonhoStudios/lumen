//! The streams in `testdata/` code a synthetic picture drawn for these tests. They were written
//! by libaom, and each CRC-32 is that of the planes as decoded by dav1d: decoding AV1 is exact,
//! so one different sample changes it.

use super::*;

macro_rules! streams {
    ($(($name:literal, $crc:literal, $size:expr, $depth:literal, $mono:literal, $sub:expr)),* $(,)?) => {
        &[$((
            $name,
            include_bytes!(concat!("testdata/", $name, ".obu")).as_slice(),
            $crc,
            $size,
            SampleFormat {
                bit_depth: $depth,
                monochrome: $mono,
                subsampling_x: $sub.0,
                subsampling_y: $sub.1,
            },
        )),*]
    };
}

type TestStream = (&'static str, &'static [u8], u32, (u32, u32), SampleFormat);

const STREAMS: &[TestStream] = streams![
    ("8_420", 0x0368_960E, (70, 50), 8, false, (true, true)),
    ("8_422", 0x6E87_F063, (70, 50), 8, false, (true, false)),
    ("8_444", 0x8D70_05BD, (70, 50), 8, false, (false, false)),
    ("8_mono", 0x3FDF_A3F0, (70, 50), 8, true, (true, true)),
    ("10_420", 0x0CA7_C597, (70, 50), 10, false, (true, true)),
    ("10_422", 0xC4D3_E4F2, (70, 50), 10, false, (true, false)),
    ("10_444", 0x75CF_1ECE, (70, 50), 10, false, (false, false)),
    ("10_mono", 0x02A4_1C06, (70, 50), 10, true, (true, true)),
    ("12_420", 0x8133_26B6, (70, 50), 12, false, (true, true)),
    ("12_422", 0x9CDD_6125, (70, 50), 12, false, (true, false)),
    ("12_444", 0xF80C_B252, (70, 50), 12, false, (false, false)),
    (
        "8_lossless",
        0x7ACA_0C58,
        (70, 50),
        8,
        false,
        (false, false)
    ),
    ("8_grain", 0x5C19_51C4, (70, 50), 8, false, (true, true)),
    ("8_tiles", 0xBA7F_2A23, (160, 140), 8, false, (true, true)),
];

const MAX_PIXELS: u64 = 1 << 20;

fn open(data: &[u8]) -> Result<Av1Stream<'_>, Av1Error> {
    Av1Stream::open(data, &[], LayerSelection::default(), MAX_PIXELS)
}

fn crc32(bytes: impl IntoIterator<Item = u8>) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn planes_crc(picture: &Picture) -> u32 {
    match &picture.planes {
        SamplePlanes::U8(planes) => crc32(planes.iter().flatten().copied()),
        SamplePlanes::U16(planes) => crc32(planes.iter().flatten().flat_map(|s| s.to_le_bytes())),
    }
}

#[test]
fn every_format_decodes_to_the_reference_samples() {
    for &(name, data, crc, (width, height), format) in STREAMS {
        let stream = open(data).unwrap_or_else(|error| panic!("{name}: {error}"));
        let info = stream.info();
        assert_eq!((info.width, info.height), (width, height), "{name}");
        assert_eq!(info.format, format, "{name}");
        let picture = stream
            .decode()
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!((picture.width, picture.height), (width, height), "{name}");
        assert_eq!(planes_crc(&picture), crc, "{name}: samples differ");
    }
}

#[test]
fn frames_over_the_limit_are_refused_from_their_headers() {
    let data = STREAMS[0].1;
    let open = |max| Av1Stream::open(data, &[], LayerSelection::default(), max);
    assert!(open(70 * 50).is_ok());
    assert!(matches!(open(70 * 50 - 1), Err(Av1Error::Unsupported(_))));
    // Each repetition is a new sequence with a frame of its own.
    let many = data.repeat(MAX_FRAMES + 1);
    let error = super::Av1Stream::open(&many, &[], LayerSelection::default(), u64::MAX)
        .expect_err("too many frames");
    assert!(error.to_string().contains("too many frames"), "{error}");
    let few = data.repeat(3);
    let error = super::Av1Stream::open(&few, &[], LayerSelection::default(), 70 * 50)
        .map(|stream| stream.info())
        .map_err(|error| error.to_string());
    assert!(error.is_ok(), "{error:?}");
    let five = data.repeat(5);
    assert!(super::Av1Stream::open(&five, &[], LayerSelection::default(), 70 * 50).is_err());
}

#[test]
fn missing_layers_and_operating_points_are_errors() {
    let data = STREAMS[0].1;
    let open = |operating_point, max_layer| {
        let layers = LayerSelection {
            operating_point,
            max_layer,
        };
        Av1Stream::open(data, &[], layers, MAX_PIXELS)
    };
    assert!(open(0, Some(0)).is_ok());
    assert!(open(0, Some(3)).is_ok());
    assert!(matches!(open(5, None), Err(Av1Error::Invalid(_))));
}

#[test]
fn truncated_and_damaged_streams_fail_without_panicking() {
    assert!(open(&[]).is_err());
    assert!(open(b"not an AV1 stream").is_err());
    // Every tool is in one of these; the others only change the sample format.
    let kept = [
        "8_420",
        "8_lossless",
        "8_grain",
        "8_tiles",
        "10_422",
        "12_444",
    ];
    for &(name, data, ..) in STREAMS.iter().filter(|stream| kept.contains(&stream.0)) {
        for len in (0..data.len()).step_by(data.len() / 64) {
            if let Ok(stream) = open(&data[..len]) {
                // A tile cut short may still decode; it must not do worse than that.
                let _ = stream.decode();
            }
        }
        // The headers bit by bit, then the coded blocks here and there.
        let step = data.len() / 64;
        for at in (0..48).chain((48..data.len()).step_by(step)) {
            for bit in [0, 3, 7] {
                let mut damaged = data.to_vec();
                damaged[at] ^= 1 << bit;
                if let Ok(stream) = open(&damaged) {
                    let info = stream.info();
                    if let Ok(picture) = stream.decode() {
                        let samples = match &picture.planes {
                            SamplePlanes::U8(planes) => planes.iter().map(Vec::len).sum(),
                            SamplePlanes::U16(planes) => planes.iter().map(Vec::len).sum::<usize>(),
                        };
                        assert_eq!(
                            samples,
                            info.format
                                .sample_count(info.width as usize, info.height as usize),
                            "{name}, byte {at}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_memory_estimate_covers_the_planes_and_grows_with_references() {
    let one = open(STREAMS[0].1).expect("valid");
    let planes = one.info().format.sample_count(70, 50);
    assert!(one.peak_bytes() > planes * 2);
    let repeated = STREAMS[0].1.repeat(3);
    let three = open(&repeated).expect("valid");
    assert!(three.peak_bytes() >= one.peak_bytes() + 2 * planes);
}
