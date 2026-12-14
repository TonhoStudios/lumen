#![forbid(unsafe_code)]

//! Pure-Rust PNG, baseline JPEG, GIF87a/89a and WebP (lossy, lossless, alpha, first animation
//! frame) image decoders for Lumen.

mod gif;
mod jpeg;
mod png;
mod webp;

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{LimitViolation, ResourceLimits};

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
const JPEG_SOI: [u8; 2] = [0xFF, 0xD8];

/// Supported raster image container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
}

/// Decoded 8-bit RGBA image buffer in top-down row-major pixel order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    pub rgba_pixels: Vec<u8>,
}

/// Inspects the leading magic bytes of `bytes` to identify the image container format.
#[must_use]
pub fn detect_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&JPEG_SOI) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if webp::is_webp(bytes) {
        Some(ImageFormat::WebP)
    } else {
        None
    }
}

/// Names what an undecodable image payload looks like, for error messages.
fn describe_payload(bytes: &[u8]) -> String {
    let head = &bytes[..bytes.len().min(512)];
    let text = String::from_utf8_lossy(head).to_ascii_lowercase();
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if bytes.is_empty() {
        "empty response".to_string()
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        "GIF".to_string()
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP".as_slice()) {
        "WebP".to_string()
    } else if head.get(4..8) == Some(b"ftyp".as_slice()) {
        "AVIF or HEIF".to_string()
    } else if head.starts_with(&[0, 0, 1, 0]) {
        "ICO".to_string()
    } else if head.starts_with(b"BM") {
        "BMP".to_string()
    } else if text.starts_with("<!doctype html") || text.starts_with("<html") {
        "an HTML page instead of an image".to_string()
    } else if text.starts_with("<svg") || (text.starts_with('<') && text.contains("<svg")) {
        "SVG".to_string()
    } else {
        let magic: Vec<String> = head.iter().take(4).map(|b| format!("{b:02X}")).collect();
        format!("unknown signature {}", magic.join(" "))
    }
}

/// Detects the format from `bytes` and decodes the image while enforcing `limits`.
pub fn decode_image(bytes: &[u8], limits: &ResourceLimits) -> Result<DecodedImage, LumenError> {
    match detect_format(bytes) {
        Some(ImageFormat::Png) => decode_png(bytes, limits),
        Some(ImageFormat::Jpeg) => decode_jpeg(bytes, limits),
        Some(ImageFormat::Gif) => gif::decode_gif(bytes, limits),
        Some(ImageFormat::WebP) => webp::decode_webp(bytes, limits),
        None => Err(image_error(
            "IMAGE_UNSUPPORTED_FORMAT",
            format!(
                "unsupported image format: {}; PNG, JPEG, GIF and WebP are decoded",
                describe_payload(bytes)
            ),
        )),
    }
}

/// Decodes a PNG byte stream into RGBA8 while enforcing `limits`.
pub fn decode_png(bytes: &[u8], limits: &ResourceLimits) -> Result<DecodedImage, LumenError> {
    png::decode_png(bytes, limits)
}

/// Decodes a baseline JPEG byte stream into RGBA8 while enforcing `limits`.
pub fn decode_jpeg(bytes: &[u8], limits: &ResourceLimits) -> Result<DecodedImage, LumenError> {
    jpeg::decode_jpeg(bytes, limits)
}

/// Encodes an RGBA8 image into a valid PNG using DEFLATE fixed Huffman blocks (`BTYPE=01`).
#[must_use]
pub fn encode_test_png_fixed_huffman(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    png::encode_test_png_fixed_huffman(width, height, rgba)
}

/// Encodes an RGBA8 image into a valid PNG using DEFLATE dynamic Huffman blocks (`BTYPE=10`).
#[must_use]
pub fn encode_test_png_dynamic_huffman(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    png::encode_test_png_dynamic_huffman(width, height, rgba)
}

/// Encodes an RGBA8 image into a valid baseline 4:4:4 JPEG byte stream.
#[must_use]
pub fn encode_test_jpeg(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    jpeg::encode_test_jpeg(width, height, rgba)
}

/// Decompresses a Zlib (RFC 1950) byte stream with a hard upper bound on output size.
pub fn inflate_zlib_bounded(zlib: &[u8], max_output: usize) -> Result<Vec<u8>, LumenError> {
    lumen_compress::deflate::decompress_zlib(zlib, max_output)
}

/// Decompresses a raw RFC 1951 DEFLATE byte stream with a hard upper bound on output size.
pub fn inflate_raw_deflate_bounded(
    deflate_bytes: &[u8],
    max_output: usize,
) -> Result<Vec<u8>, LumenError> {
    lumen_compress::deflate::decompress_deflate_raw(deflate_bytes, max_output)
}

/// Compresses `raw` bytes into a raw RFC 1951 DEFLATE stream using fixed Huffman (`BTYPE=01`).
#[must_use]
pub fn compress_raw_deflate_fixed(raw: &[u8]) -> Vec<u8> {
    lumen_compress::deflate::compress_raw_deflate_fixed(raw)
}

pub(crate) fn image_error(code: &'static str, detail: impl AsRef<str>) -> LumenError {
    record(ErrorTier::Medium, Subsystem::Image, code, detail)
}

pub(crate) fn limit_to_image_error(violation: LimitViolation) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Image,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::ScopedThreadLogDir;

    #[test]
    fn detect_format_identifies_png_jpeg_and_unknown() {
        assert_eq!(
            detect_format(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', 0x00]),
            Some(ImageFormat::Png)
        );
        assert_eq!(
            detect_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(detect_format(b"GIF89a"), Some(ImageFormat::Gif));
        assert_eq!(detect_format(&[]), None);
    }

    #[test]
    fn decode_image_dispatches_and_rejects_unknown_magic() {
        let _log_scope = ScopedThreadLogDir::new_temp("image_dispatch");
        let limits = ResourceLimits::strict_for_tests();

        let rgba = vec![
            10, 20, 30, 255, 40, 50, 60, 200, 70, 80, 90, 128, 1, 2, 3, 255,
        ];
        let png_bytes = encode_test_png_fixed_huffman(2, 2, &rgba);
        let decoded_png = decode_image(&png_bytes, &limits).expect("png decode must succeed");
        assert_eq!(decoded_png.format, ImageFormat::Png);
        assert_eq!(decoded_png.width, 2);
        assert_eq!(decoded_png.height, 2);
        assert_eq!(decoded_png.rgba_pixels, rgba);

        let jpg_bytes = encode_test_jpeg(2, 2, &rgba);
        let decoded_jpg = decode_image(&jpg_bytes, &limits).expect("jpeg decode must succeed");
        assert_eq!(decoded_jpg.format, ImageFormat::Jpeg);
        assert_eq!(decoded_jpg.width, 2);
        assert_eq!(decoded_jpg.height, 2);
        assert_eq!(decoded_jpg.rgba_pixels.len(), 16);

        let err =
            decode_image(b"BM\x00\x00\x00\x00", &limits).expect_err("unknown format must fail");
        assert!(err.message.contains("BMP"));
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Image);
        assert_eq!(err.code, "IMAGE_UNSUPPORTED_FORMAT");
    }
}
