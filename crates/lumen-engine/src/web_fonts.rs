//! Web font decoding, registration and fallback diagnostics.

use lumen_css::{FontFaceRule, Stylesheet};
use lumen_error::{record, report_error, ErrorTier, LumenError, Subsystem};
use lumen_font::{normalize_font_family_key, FaceDescriptors, FontRegistry};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use std::collections::{HashMap, HashSet};

use crate::cached_builtin_font;

pub(crate) fn unsupported_webfont_ext(src: &str) -> Option<&'static str> {
    let path = src.split(['?', '#']).next().unwrap_or(src);
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".eot") {
        Some("EOT")
    } else if lower.ends_with(".svg") {
        Some("SVG")
    } else {
        None
    }
}

fn decode_base64_data_bytes(raw: &str, max_bytes: usize) -> Result<Vec<u8>, LumenError> {
    let payload = raw.trim();
    if let Some(comma_idx) = payload.find(',') {
        let meta = &payload[..comma_idx];
        let body = &payload[comma_idx + 1..];
        let is_base64 = meta
            .split(';')
            .any(|part| part.trim().eq_ignore_ascii_case("base64"));
        if !is_base64 {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Font,
                "FONT_DATA_URL_UNSUPPORTED",
                "@font-face data: URL must use base64 encoding",
            ));
        }
        let mut out = Vec::with_capacity((body.len() / 4) * 3);
        let mut quartet = [0u8; 4];
        let mut qlen = 0usize;
        let mut pad_count = 0usize;
        for byte in body.bytes() {
            if byte.is_ascii_whitespace() {
                continue;
            }
            if pad_count > 0 && byte != b'=' {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Font,
                    "FONT_DATA_URL_INVALID",
                    "unexpected data after base64 padding in @font-face",
                ));
            }
            let val = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => {
                    pad_count += 1;
                    0
                }
                _ => {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Font,
                        "FONT_DATA_URL_INVALID",
                        "invalid base64 character in @font-face data URL",
                    ));
                }
            };
            quartet[qlen] = val;
            qlen += 1;
            if qlen == 4 {
                if pad_count > 2 {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Font,
                        "FONT_DATA_URL_INVALID",
                        "invalid base64 padding count in @font-face data URL",
                    ));
                }
                out.push((quartet[0] << 2) | (quartet[1] >> 4));
                if pad_count < 2 {
                    out.push((quartet[1] << 4) | (quartet[2] >> 2));
                }
                if pad_count == 0 {
                    out.push((quartet[2] << 6) | quartet[3]);
                }
                if let Err(violation) = check_limit(LimitKind::FontBytes, out.len(), max_bytes) {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Font,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                }
                qlen = 0;
            }
        }
        if qlen != 0 {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Font,
                "FONT_DATA_URL_INVALID",
                "truncated base64 payload in @font-face data URL",
            ));
        }
        return Ok(out);
    }
    Err(record(
        ErrorTier::Medium,
        Subsystem::Font,
        "FONT_DATA_URL_INVALID",
        "malformed @font-face data URL",
    ))
}

pub(crate) fn build_font_registry(
    stylesheets: &[Stylesheet],
    loaded_web_fonts: &HashMap<String, Vec<u8>>,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
) -> FontRegistry {
    let mut failed_srcs = HashSet::new();
    build_font_registry_tracking_failures(
        stylesheets,
        loaded_web_fonts,
        limits,
        warnings,
        &mut failed_srcs,
    )
}

pub(crate) fn build_font_registry_tracking_failures(
    stylesheets: &[Stylesheet],
    loaded_web_fonts: &HashMap<String, Vec<u8>>,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
    failed_srcs: &mut HashSet<String>,
) -> FontRegistry {
    let mut registry = FontRegistry::new(cached_builtin_font().clone());
    let mut registered_count = 0usize;
    let mut available = HashSet::new();
    let mut unsupported = Vec::new();

    'sheets: for sheet in stylesheets {
        for face in &sheet.font_faces {
            let src = face.src_url.trim();
            if src.is_empty() {
                continue;
            }
            let embedded = crate::data_url::is_data_url(src);
            if !embedded {
                if failed_srcs.contains(src) {
                    continue;
                }
                if let Some(format) = unsupported_webfont_ext(src) {
                    unsupported.push((face, format));
                    continue;
                }
            }
            if let Err(violation) = check_limit(
                LimitKind::WebFonts,
                registered_count.saturating_add(1),
                limits.max_web_fonts,
            ) {
                warnings.push(record(
                    ErrorTier::Medium,
                    Subsystem::Font,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
                break 'sheets;
            }

            let decoded;
            let bytes = if embedded {
                match decode_base64_data_bytes(src, limits.max_font_bytes) {
                    Ok(bytes) => {
                        decoded = bytes;
                        &decoded
                    }
                    Err(err) => {
                        warnings.push(font_context(&err, face, "data: URL"));
                        continue;
                    }
                }
            } else if let Some(bytes) = loaded_web_fonts.get(src) {
                if let Err(violation) =
                    check_limit(LimitKind::FontBytes, bytes.len(), limits.max_font_bytes)
                {
                    failed_srcs.insert(src.to_owned());
                    warnings.push(record(
                        ErrorTier::Medium,
                        Subsystem::Font,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                    continue;
                }
                bytes
            } else {
                continue;
            };
            match registry.register_face(&face.font_family, bytes, &face_descriptors(face), limits)
            {
                Ok(()) => {
                    registered_count += 1;
                    available.insert(face_key(face));
                }
                Err(err) => {
                    if !embedded {
                        failed_srcs.insert(src.to_owned());
                    }
                    let shown = if embedded {
                        "data: URL"
                    } else {
                        src.split(['?', '#']).next().unwrap_or(src)
                    };
                    warnings.push(font_context(&err, face, shown));
                }
            }
        }
    }

    // Legacy and modern sources can be in separate rules or sheets. Only a successful
    // registration with the same descriptors establishes a usable replacement.
    let mut reported = HashSet::new();
    for (face, format) in unsupported {
        if !available.contains(&face_key(face)) && reported.insert(&face.src_url) {
            // Browsers other than old Internet Explorer and Safari cannot use these formats
            // either: pages keep such faces for them, so this is a minor diagnostic.
            warnings.push(record(ErrorTier::Low, Subsystem::Font, "FONT_UNSUPPORTED_FORMAT",
                format!("{format} font has no registered alternative with matching family, weight, style and Unicode range")));
        }
    }
    registry
}

#[derive(Hash, PartialEq, Eq)]
struct FaceKey<'a> {
    family: String,
    weights: (u16, u16),
    italic: bool,
    ranges: &'a [(u32, u32)],
}

fn face_key(face: &FontFaceRule) -> FaceKey<'_> {
    FaceKey {
        family: normalize_font_family_key(&face.font_family),
        weights: face.weights,
        italic: face.italic,
        ranges: &face.unicode_ranges,
    }
}

fn face_descriptors(face: &FontFaceRule) -> FaceDescriptors {
    FaceDescriptors {
        weights: face.weights.0..=face.weights.1,
        italic: face.italic,
        unicode_ranges: face
            .unicode_ranges
            .iter()
            .map(|&(first, last)| first..=last)
            .collect(),
    }
}

/// Adds the `@font-face` family and source to a font loading error.
fn font_context(err: &LumenError, face: &FontFaceRule, source: &str) -> LumenError {
    let err = err.with_context(format!("@font-face '{}' from {source}", face.font_family));
    report_error(&err);
    err
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_css::parse_stylesheet;
    use lumen_error::ScopedThreadLogDir;
    use lumen_font::Font;

    #[test]
    fn legacy_font_needs_a_successfully_registered_matching_face() {
        let logs = ScopedThreadLogDir::new_temp("legacy_font_alternative");
        let limits = ResourceLimits::strict_for_tests();
        let legacy = parse_stylesheet(
            "@font-face {font-family: Icons; src: url(old.eot?private-query)}",
            &limits,
        )
        .unwrap();
        let check = |descriptor: &str, bytes: Vec<u8>| {
            let modern = parse_stylesheet(
                &format!("@font-face {{font-family: icons; src: url(modern.ttf); {descriptor}}}"),
                &limits,
            )
            .unwrap();
            let mut warnings = Vec::new();
            build_font_registry(
                &[legacy.clone(), modern],
                &HashMap::from([("modern.ttf".to_owned(), bytes)]),
                &limits,
                &mut warnings,
            );
            warnings
        };
        assert!(check("", Font::builtin_test_font_bytes()).is_empty());
        for different in [
            "font-weight: 700",
            "font-style: italic",
            "unicode-range: U+0030-0039",
        ] {
            let warnings = check(different, Font::builtin_test_font_bytes());
            assert_eq!(warnings.len(), 1);
            assert_eq!(warnings[0].code, "FONT_UNSUPPORTED_FORMAT");
            assert_eq!(warnings[0].tier, ErrorTier::Low);
        }
        let warnings = check("", vec![0; 5]);
        assert!(warnings
            .iter()
            .any(|err| err.code == "FONT_UNSUPPORTED_FORMAT"));
        assert!(warnings
            .iter()
            .any(|err| err.code != "FONT_UNSUPPORTED_FORMAT"));
        let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
        assert!(!log.contains("private-query"));
    }

    #[test]
    fn failed_web_fonts_are_tracked_and_not_redecoded_within_the_same_build() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("failed_web_fonts_tracked");
        let limits = ResourceLimits::default();
        let sheet = parse_stylesheet(
            "@font-face { font-family: BadA; src: url(bad.woff2); } \
             @font-face { font-family: BadB; src: url(bad.woff2); }",
            &limits,
        )
        .unwrap();
        let mut warnings = Vec::new();
        let mut failed = HashSet::new();
        build_font_registry_tracking_failures(
            &[sheet],
            &HashMap::from([("bad.woff2".to_owned(), vec![0u8; 8])]),
            &limits,
            &mut warnings,
            &mut failed,
        );
        assert!(failed.contains("bad.woff2"));
        assert_eq!(warnings.len(), 1);
    }
}
