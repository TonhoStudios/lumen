//! Rebases `url(...)` references of an external stylesheet.
//!
//! Relative references in CSS are relative to the stylesheet, not to the page that links
//! it, so they are made absolute before the stylesheet joins the document.

use lumen_limits::ResourceLimits;
use lumen_net::ParsedUrl;

/// Returns `css` with every relative `url(...)` resolved against `sheet_url`. Comments,
/// strings, `data:` URLs, fragments and references that cannot be resolved are kept.
pub(crate) fn rebase_css_urls(css: &str, sheet_url: &ParsedUrl, limits: &ResourceLimits) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = css[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |end| i + end + 4);
            }
            quote @ (b'"' | b'\'') => i = skip_string(bytes, i, quote),
            b'u' | b'U' if starts_url_function(bytes, i) => {
                let open = i + 4;
                let start = open + css[open..].len() - css[open..].trim_start().len();
                let (from, to, next) = match bytes.get(start) {
                    Some(&quote @ (b'"' | b'\'')) => {
                        let next = skip_string(bytes, start, quote);
                        (start + 1, next.saturating_sub(1).max(start + 1), next)
                    }
                    _ => {
                        let end = css[start..].find(')').map_or(bytes.len(), |n| start + n);
                        (start, start + css[start..end].trim_end().len(), end)
                    }
                };
                if let Some(absolute) = absolute_reference(&css[from..to], sheet_url, limits) {
                    out.push_str(&css[copied..from]);
                    out.push_str(&absolute);
                    copied = to;
                }
                i = next.max(open);
            }
            _ => i += 1,
        }
    }
    out.push_str(&css[copied..]);
    out
}

/// Extracts non-empty, non-fragment, non-`data:` `url(...)` references from `css`, bounded by
/// `max_urls`.
pub(crate) fn extract_css_urls(css: &str, max_urls: usize) -> Vec<String> {
    let bytes = css.as_bytes();
    let mut urls = Vec::new();
    let mut i = 0;
    while i < bytes.len() && urls.len() < max_urls {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = css[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |end| i + end + 4);
            }
            quote @ (b'"' | b'\'') => i = skip_string(bytes, i, quote),
            b'u' | b'U' if starts_url_function(bytes, i) => {
                let open = i + 4;
                let start = open + css[open..].len() - css[open..].trim_start().len();
                let (from, to, next) = match bytes.get(start) {
                    Some(&quote @ (b'"' | b'\'')) => {
                        let next = skip_string(bytes, start, quote);
                        (start + 1, next.saturating_sub(1).max(start + 1), next)
                    }
                    _ => {
                        let end = css[start..].find(')').map_or(bytes.len(), |n| start + n);
                        (start, start + css[start..end].trim_end().len(), end)
                    }
                };
                let reference = css[from..to].trim();
                if !reference.is_empty()
                    && !reference.starts_with('#')
                    && !crate::data_url::is_data_url(reference)
                {
                    urls.push(reference.to_owned());
                }
                i = next.max(open);
            }
            _ => i += 1,
        }
    }
    urls
}

fn starts_url_function(bytes: &[u8], i: usize) -> bool {
    let is_name_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    bytes
        .get(i..i + 4)
        .is_some_and(|head| head.eq_ignore_ascii_case(b"url("))
        && (i == 0 || !is_name_byte(bytes[i - 1]))
}

/// Returns the index after the string that opens at `start`.
fn skip_string(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == quote => return i + 1,
            b'\n' => return i,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn absolute_reference(
    reference: &str,
    sheet_url: &ParsedUrl,
    limits: &ResourceLimits,
) -> Option<String> {
    let has_scheme = reference
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|head| head.contains(':'));
    if reference.is_empty() || reference.starts_with('#') || has_scheme || reference.contains('\\')
    {
        return None;
    }
    let url = sheet_url.resolve(reference, limits).ok()?;
    let fragment = reference.find('#').map_or("", |at| &reference[at..]);
    let text = format!("{}{fragment}", url.as_str());
    // A character that would end the reference early keeps the original text.
    (!text.contains(['"', '\'', '(', ')', ' '])).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rebase(css: &str) -> String {
        let limits = ResourceLimits::browsing();
        let sheet = ParsedUrl::parse("https://cdn.test/assets/site.css", &limits).unwrap();
        rebase_css_urls(css, &sheet, &limits)
    }

    #[test]
    fn relative_references_resolve_against_the_stylesheet() {
        assert_eq!(
            rebase("@font-face { src: url(font.woff2) }"),
            "@font-face { src: url(https://cdn.test/assets/font.woff2) }"
        );
        assert_eq!(
            rebase("a { background: URL( '../i/a.png' ) }"),
            "a { background: URL( 'https://cdn.test/i/a.png' ) }"
        );
        assert_eq!(
            rebase("a{b:url(\"/x.png\")}"),
            "a{b:url(\"https://cdn.test/x.png\")}"
        );
    }

    #[test]
    fn other_references_and_text_are_kept() {
        for css in [
            "a{b:url(data:image/png;base64,AA==)}",
            "a{b:url(https://other.test/a.png)}",
            "a{b:url(#mask)}",
            "a{content:\"url(a.png)\"}",
            "/* url(a.png) */ a{}",
            "a{b:blur(2px)} c{d:url()}",
            "a{b:url(",
            "a{b:url('",
            "á{content:'ç'}",
        ] {
            assert_eq!(rebase(css), css);
        }
    }
}
