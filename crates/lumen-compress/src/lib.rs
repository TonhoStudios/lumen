#![forbid(unsafe_code)]

//! Decompressors shared by Lumen's image, font and network code: RFC 1950/1951 (Zlib and
//! DEFLATE) and RFC 7932 (Brotli). Every decoder writes into a bounded buffer and fails
//! closed on malformed input, so a hostile stream can neither exhaust memory nor panic.

pub mod brotli;
pub mod deflate;

use lumen_error::{record, ErrorTier, LumenError, Subsystem};

pub(crate) fn compress_error(code: &'static str, detail: impl AsRef<str>) -> LumenError {
    record(ErrorTier::Medium, Subsystem::Compress, code, detail)
}
