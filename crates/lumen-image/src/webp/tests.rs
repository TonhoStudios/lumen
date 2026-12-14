//! WebP decoder tests. The files in `testdata/` were written by an independent encoder from
//! synthetic pictures; each test compares the decoded RGBA bytes with the CRC-32 of that
//! encoder's own decoding of the file (lossy output depends on exact integer arithmetic, so a
//! single different pixel changes the CRC).

use lumen_limits::ResourceLimits;

use crate::{decode_image, detect_format, ImageFormat};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn check(bytes: &[u8], width: u32, height: u32, expected_crc: u32) {
    assert_eq!(detect_format(bytes), Some(ImageFormat::WebP));
    let image = decode_image(bytes, &ResourceLimits::default()).expect("valid WebP");
    assert_eq!((image.width, image.height), (width, height));
    assert_eq!(image.format, ImageFormat::WebP);
    assert_eq!(image.rgba_pixels.len(), (width * height * 4) as usize);
    assert_eq!(
        crc32(&image.rgba_pixels),
        expected_crc,
        "decoded pixels differ"
    );
}

#[test]
fn decodes_lossless_images_with_every_transform() {
    check(
        include_bytes!("testdata/lossless.webp"),
        37,
        29,
        0x868B_33EA,
    );
    check(
        include_bytes!("testdata/lossless_alpha.webp"),
        37,
        29,
        0xE869_000B,
    );
}

#[test]
fn decodes_packed_palette_images() {
    check(
        include_bytes!("testdata/lossless_2colors.webp"),
        21,
        13,
        0xEAA3_683E,
    );
    check(
        include_bytes!("testdata/lossless_12colors.webp"),
        23,
        11,
        0x1005_039F,
    );
}

#[test]
fn decodes_lossy_images_bit_exactly() {
    check(
        include_bytes!("testdata/lossy_q80.webp"),
        37,
        29,
        0xD732_925C,
    );
    check(
        include_bytes!("testdata/lossy_q10.webp"),
        37,
        29,
        0x44D4_4D25,
    );
    check(
        include_bytes!("testdata/lossy_big_q90.webp"),
        203,
        151,
        0xAFE6_FC1D,
    );
    check(
        include_bytes!("testdata/lossy_big_q35.webp"),
        203,
        151,
        0x9084_A38E,
    );
}

#[test]
fn decodes_lossy_images_with_an_alpha_plane() {
    check(
        include_bytes!("testdata/lossy_alpha.webp"),
        37,
        29,
        0x804E_930E,
    );
    check(
        include_bytes!("testdata/lossy_alpha_q20.webp"),
        40,
        32,
        0x5062_A30F,
    );
}

#[test]
fn shows_the_first_frame_of_an_animation() {
    check(
        include_bytes!("testdata/animated.webp"),
        30,
        20,
        0x007F_D12C,
    );
}

#[test]
fn malformed_files_fail_without_panicking() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("webp_malformed");
    let limits = ResourceLimits::default();
    let files: [&[u8]; 4] = [
        include_bytes!("testdata/lossless.webp"),
        include_bytes!("testdata/lossy_big_q35.webp"),
        include_bytes!("testdata/lossy_alpha.webp"),
        include_bytes!("testdata/animated.webp"),
    ];
    for file in files {
        for cut in [12, 20, 30, file.len() / 2] {
            assert!(decode_image(&file[..cut], &limits).is_err(), "cut at {cut}");
        }
        let mut state = 12_345u32;
        for _ in 0..300 {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let mut corrupted = file.to_vec();
            let at = 12 + (state >> 8) as usize % (corrupted.len() - 12);
            corrupted[at] ^= 1 << (state % 8);
            let _ = decode_image(&corrupted, &limits);
        }
    }
}

#[test]
fn dimensions_are_checked_against_the_limits() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("webp_limits");
    let limits = ResourceLimits {
        max_image_width: 100,
        ..ResourceLimits::default()
    };
    let error = decode_image(include_bytes!("testdata/lossy_big_q90.webp"), &limits)
        .expect_err("203 px is over the limit");
    assert_eq!(error.code, "IMAGE_WIDTH");
}
