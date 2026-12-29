//! Web font decoding, registration and fallback diagnostics.

use lumen_css::{FontFaceRule, Stylesheet};
use lumen_error::{record, report_error, ErrorTier, LumenError, Subsystem};
use lumen_font::{
    normalize_font_family_key, FaceDescriptors, FontDecodeCache, FontRegistry, FontSource,
};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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

/// How a registry decodes its fonts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FontLoading {
    /// Every face now.
    #[cfg(test)]
    Eager,
    /// Each face when text first needs it.
    OnDemand,
}

#[cfg(test)]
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

#[cfg(test)]
pub(crate) fn build_font_registry_tracking_failures(
    stylesheets: &[Stylesheet],
    loaded_web_fonts: &HashMap<String, Vec<u8>>,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
    failed_srcs: &mut HashSet<String>,
) -> FontRegistry {
    build_cached_font_registry(
        stylesheets,
        loaded_web_fonts,
        limits,
        warnings,
        failed_srcs,
        &FontDecodeCache::new(limits),
        FontLoading::Eager,
    )
}

/// A registry whose fonts are decoded when text needs them, sharing the files of `cache`.
pub(crate) fn build_page_font_registry(
    stylesheets: &[Stylesheet],
    loaded_web_fonts: &HashMap<String, Vec<u8>>,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
    cache: &FontDecodeCache,
) -> FontRegistry {
    build_cached_font_registry(
        stylesheets,
        loaded_web_fonts,
        limits,
        warnings,
        &mut HashSet::new(),
        cache,
        FontLoading::OnDemand,
    )
}

/// The cache of `registry` when it decodes with `limits`, or a new one.
pub(crate) fn decode_cache_after(
    registry: Option<&FontRegistry>,
    limits: &ResourceLimits,
) -> FontDecodeCache {
    registry
        .and_then(FontRegistry::decode_cache)
        .filter(|cache| cache.limits() == limits)
        .cloned()
        .unwrap_or_else(|| FontDecodeCache::new(limits))
}

/// Moves the failures of fonts decoded on demand into `warnings`.
pub(crate) fn take_font_failures(registry: &FontRegistry, warnings: &mut Vec<LumenError>) {
    if let Some(cache) = registry.decode_cache() {
        warnings.extend(cache.take_failures());
    }
}

pub(crate) fn build_cached_font_registry(
    stylesheets: &[Stylesheet],
    loaded_web_fonts: &HashMap<String, Vec<u8>>,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
    failed_srcs: &mut HashSet<String>,
    cache: &FontDecodeCache,
    loading: FontLoading,
) -> FontRegistry {
    let mut registry = FontRegistry::new(cached_builtin_font().clone());
    registry.set_decode_cache(cache.clone());
    let mut registered_count = 0usize;
    let mut available = HashSet::new();
    let mut unsupported = Vec::new();
    let mut sources: HashMap<&str, Arc<FontSource>> = HashMap::new();
    let mut bad_embedded: HashSet<&str> = HashSet::new();
    let eager = loading != FontLoading::OnDemand;

    'sheets: for sheet in stylesheets {
        for face in &sheet.font_faces {
            let src = face.src_url.trim();
            if src.is_empty() {
                continue;
            }
            let embedded = crate::data_url::is_data_url(src);
            if embedded {
                if bad_embedded.contains(src) {
                    continue;
                }
            } else {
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

            let shown = if embedded {
                "data: URL"
            } else {
                src.split(['?', '#']).next().unwrap_or(src)
            };
            let context = || format!("@font-face '{}' from {shown}", face.font_family);
            let source = if let Some(known) = sources.get(src) {
                Arc::clone(known)
            } else {
                let source = if embedded {
                    match decode_base64_data_bytes(src, limits.max_font_bytes) {
                        Ok(bytes) => cache.source(&bytes, context),
                        Err(err) => {
                            bad_embedded.insert(src);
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
                    cache.source(bytes, context)
                } else {
                    continue;
                };
                sources.insert(src, Arc::clone(&source));
                source
            };
            let descriptors = face_descriptors(face);
            let was_failed = source.failed();
            let registered = if eager {
                registry.register_source(&face.font_family, &source, &descriptors, limits)
            } else if let Some(Err(err)) = source.decoded() {
                Err(err.clone())
            } else {
                registry.defer_face(&face.font_family, Arc::clone(&source), &descriptors, limits)
            };
            match registered {
                Ok(()) => {
                    registered_count += 1;
                    available.insert(face_key(face));
                }
                Err(err) => {
                    if embedded {
                        bad_embedded.insert(src);
                    } else {
                        failed_srcs.insert(src.to_owned());
                    }
                    let decode_failure = source
                        .decoded()
                        .and_then(|decoded| decoded.as_ref().err())
                        .is_some_and(|failure| failure.message == err.message);
                    if !decode_failure {
                        warnings.push(font_context(&err, face, shown));
                    } else if !was_failed {
                        take_font_failures(&registry, warnings);
                    }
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
    take_font_failures(&registry, warnings);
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

    fn font_bytes(tag: u8) -> Vec<u8> {
        let mut bytes = Font::builtin_test_font_bytes();
        bytes.extend_from_slice(&[tag; 4]);
        bytes
    }

    #[test]
    fn repeated_font_files_are_decoded_once_across_builds() {
        let logs = ScopedThreadLogDir::new_temp("repeated_font_files");
        let limits = ResourceLimits::default();
        let sheet = parse_stylesheet(
            "@font-face { font-family: Good; src: url(good.ttf); } \
             @font-face { font-family: Same; src: url(copy.ttf); } \
             @font-face { font-family: Bad; src: url(bad.ttf); } \
             @font-face { font-family: Worse; src: url(bad-copy.ttf); }",
            &limits,
        )
        .unwrap();
        let files = HashMap::from([
            ("good.ttf".to_owned(), font_bytes(1)),
            ("copy.ttf".to_owned(), font_bytes(1)),
            ("bad.ttf".to_owned(), vec![0u8; 8]),
            ("bad-copy.ttf".to_owned(), vec![0u8; 8]),
        ]);
        let sheets = [sheet.clone(), sheet.clone(), sheet];
        let cache = FontDecodeCache::new(&limits);
        let mut warnings = Vec::new();
        for _ in 0..2 {
            let mut failed = HashSet::new();
            let registry = build_cached_font_registry(
                &sheets,
                &files,
                &limits,
                &mut warnings,
                &mut failed,
                &cache,
                FontLoading::Eager,
            );
            assert_eq!(registry.len(), 2);
            assert!(failed.contains("bad.ttf") && failed.contains("bad-copy.ttf"));
        }
        assert_eq!(cache.decode_count(), 2);
        assert_eq!(warnings.len(), 1);
        let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
        assert_eq!(log.matches("@font-face").count(), 1, "{log}");
    }

    #[test]
    fn only_the_fonts_text_uses_are_decoded() {
        let _logs = ScopedThreadLogDir::new_temp("used_fonts_only");
        let limits = ResourceLimits::default();
        let html = "<!doctype html><html><head><style>\
            @font-face { font-family: Main; src: url(main.ttf); unicode-range: U+0030-0039; } \
            @font-face { font-family: Main; src: url(main-bold.ttf); font-weight: 700; } \
            @font-face { font-family: Second; src: url(second.ttf); } \
            @font-face { font-family: Third; src: url(third.ttf); } \
            @font-face { font-family: Pseudo; src: url(pseudo.ttf); } \
            @font-face { font-family: Unused; src: url(unused.ttf); } \
            p { font-family: Main, Second, Third; } \
            p::before { content: 'x'; font-family: Pseudo; } \
            .never { font-family: Unused; }\
            </style></head><body><p>1a</p></body></html>";
        let doc = lumen_html::parse_html(html, &limits).unwrap().document;
        let css = html
            .split("<style>")
            .nth(1)
            .unwrap()
            .split("</style>")
            .next()
            .unwrap();
        let sheets = [parse_stylesheet(css, &limits).unwrap()];
        let names = ["main", "main-bold", "second", "third", "pseudo", "unused"];
        let files: HashMap<String, Vec<u8>> = names
            .iter()
            .zip(1u8..)
            .map(|(name, tag)| (format!("{name}.ttf"), font_bytes(tag)))
            .collect();
        let cache = FontDecodeCache::new(&limits);
        let mut warnings = Vec::new();
        let registry = build_page_font_registry(&sheets, &files, &limits, &mut warnings, &cache);
        assert_eq!(cache.decode_count(), 0);
        let decoded = |name: &str| {
            cache
                .source(&files[&format!("{name}.ttf")], String::new)
                .decoded()
                .is_some()
        };

        let styles = lumen_css::compute_styles(&doc, &sheets, &limits).unwrap();
        let pseudo = lumen_css::compute_pseudo_styles_with_state(
            &doc,
            &sheets,
            &styles,
            &Default::default(),
            &limits,
        )
        .unwrap();
        let eager = build_font_registry(&sheets, &files, &limits, &mut warnings);
        for style in styles.iter().chain(pseudo.values()) {
            let request = lumen_font::FontRequest {
                family: style.font_family.as_deref(),
                weight: style.font_weight,
                italic: style.font_italic,
            };
            let (lazy, full) = (registry.resolve(&request), eager.resolve(&request));
            assert_eq!(lazy.ascender(16.0), full.ascender(16.0));
            assert_eq!(lazy.measure_text("1a", 16.0), full.measure_text("1a", 16.0));
        }
        assert!(decoded("main") && decoded("second") && decoded("pseudo"));
        assert!(!decoded("main-bold") && !decoded("third") && !decoded("unused"));
    }

    #[test]
    fn a_failed_deferred_face_leaves_its_place_to_the_next() {
        let _logs = ScopedThreadLogDir::new_temp("failed_deferred_face");
        let limits = ResourceLimits::default();
        let sheet = parse_stylesheet(
            "@font-face { font-family: Web; src: url(good.ttf); } \
             @font-face { font-family: Web; src: url(bad.ttf); } \
             @font-face { font-family: Web; src: url(bold.ttf); font-weight: 700; }",
            &limits,
        )
        .unwrap();
        let files = HashMap::from([
            ("good.ttf".to_owned(), font_bytes(1)),
            ("bad.ttf".to_owned(), vec![0u8; 8]),
            ("bold.ttf".to_owned(), font_bytes(2)),
        ]);
        let cache = FontDecodeCache::new(&limits);
        let mut warnings = Vec::new();
        let registry = build_page_font_registry(&[sheet], &files, &limits, &mut warnings, &cache);
        let font = registry.resolve(&lumen_font::FontRequest::regular(Some("Web")));
        assert_eq!(cache.decode_count(), 2);
        assert!(font != *registry.fallback());
        take_font_failures(&registry, &mut warnings);
        assert_eq!(warnings.len(), 1);
    }
}
