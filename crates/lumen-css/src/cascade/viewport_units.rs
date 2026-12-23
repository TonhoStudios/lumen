//! Viewport-percentage lengths (`vw`, `vh`, `vi`, `vb`, `vmin`, `vmax` and their `s`, `l` and
//! `d` variants).
//!
//! Their computed value is an absolute length, so the cascade rewrites them as pixels before it
//! reads a declaration. `calc()`, `min()`, `max()` and `clamp()` then compare exact lengths. Lumen
//! has no browser toolbars that come and go, so the small, large and dynamic viewports are the
//! same.

use crate::types::MediaContext;

/// The value with every viewport length turned into `px`, or `None` when it holds none.
/// Strings and `url()` arguments are left untouched.
pub(crate) fn substitute(value: &str, viewport: &MediaContext) -> Option<String> {
    let bytes = value.as_bytes();
    if !bytes.iter().any(|b| b.eq_ignore_ascii_case(&b'v')) {
        return None;
    }
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'"' | b'\'') => i = skip_string(bytes, i + 1, quote),
            b'\\' => i += 2,
            b'(' if is_url_function(bytes, i) => i = skip_url(bytes, i + 1),
            _ if starts_number(bytes, i) => {
                let start = sign_start(bytes, i);
                let (number_end, unit_end) = scan_dimension(bytes, i);
                let unit = &value[number_end..unit_end];
                let factor = viewport_factor(unit, viewport);
                match (factor, value[start..number_end].parse::<f64>()) {
                    (Some(factor), Ok(number)) if (number * factor).is_finite() => {
                        out.push_str(&value[copied..start]);
                        out.push_str(&format!("{}px", (number * factor) as f32));
                        copied = unit_end;
                    }
                    _ => {}
                }
                i = unit_end.max(i + 1);
            }
            _ => i += 1,
        }
    }
    if copied == 0 {
        return None;
    }
    out.push_str(&value[copied..]);
    Some(out)
}

/// Pixels in one unit, for the viewport units.
fn viewport_factor(unit: &str, viewport: &MediaContext) -> Option<f64> {
    let width = f64::from(viewport.viewport_width) / 100.0;
    let height = f64::from(viewport.viewport_height) / 100.0;
    let unit = unit.to_ascii_lowercase();
    let base = unit
        .strip_prefix(['s', 'l', 'd'])
        .filter(|rest| rest.starts_with('v'))
        .unwrap_or(&unit);
    Some(match base {
        // Horizontal writing: the inline axis is the width, the block axis the height.
        "vw" | "vi" => width,
        "vh" | "vb" => height,
        "vmin" => width.min(height),
        "vmax" => width.max(height),
        _ => return None,
    })
}

const fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'\\') || b >= 0x80
}

/// A number starts here and is not the tail of a name, a hash or another number.
fn starts_number(bytes: &[u8], i: usize) -> bool {
    let digit_at = |j: usize| bytes.get(j).is_some_and(u8::is_ascii_digit);
    if !(digit_at(i) || (bytes[i] == b'.' && digit_at(i + 1))) {
        return false;
    }
    let mut before = i;
    if before > 0 && matches!(bytes[before - 1], b'+' | b'-') {
        before -= 1;
    }
    before == 0 || !(is_ident_byte(bytes[before - 1]) || matches!(bytes[before - 1], b'#' | b'.'))
}

/// Where the number that starts at `i` begins, its sign included.
fn sign_start(bytes: &[u8], i: usize) -> usize {
    if i > 0 && matches!(bytes[i - 1], b'+' | b'-') {
        i - 1
    } else {
        i
    }
}

/// The end of the number that starts at `i`, then the end of its unit.
fn scan_dimension(bytes: &[u8], mut i: usize) -> (usize, usize) {
    let digits = |mut j: usize| {
        while bytes.get(j).is_some_and(u8::is_ascii_digit) {
            j += 1;
        }
        j
    };
    i = digits(i);
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i = digits(i + 1);
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(i + 1), Some(b'+' | b'-')));
        if bytes.get(i + 1 + sign).is_some_and(u8::is_ascii_digit) {
            i = digits(i + 1 + sign);
        }
    }
    let mut end = i;
    while bytes.get(end).is_some_and(|b| is_ident_byte(*b)) {
        end += 1;
    }
    (i, end)
}

fn skip_string(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == quote => return i + 1,
            _ => i += 1,
        }
    }
    i
}

fn is_url_function(bytes: &[u8], paren: usize) -> bool {
    paren >= 3
        && bytes[paren - 3..paren].eq_ignore_ascii_case(b"url")
        && (paren == 3 || !is_ident_byte(bytes[paren - 4]))
}

fn skip_url(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'"' | b'\'') => i = skip_string(bytes, i + 1, quote),
            b'\\' => i += 2,
            b')' => return i + 1,
            _ => i += 1,
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::substitute;
    use crate::types::MediaContext;

    fn sub(value: &str) -> Option<String> {
        substitute(value, &MediaContext::new(1280, 800))
    }

    #[test]
    fn viewport_lengths_become_pixels() {
        assert_eq!(sub("50vw").as_deref(), Some("640px"));
        assert_eq!(
            sub("-10VH .5vmin 1e1vmax").as_deref(),
            Some("-80px 4px 128px")
        );
        assert_eq!(
            sub("100dvh 100svw 1lvmin 2vi 3vb").as_deref(),
            Some("800px 1280px 8px 25.6px 24px")
        );
        assert_eq!(
            sub("max(1rem,calc(50vw - 720px + 1rem))").as_deref(),
            Some("max(1rem,calc(640px - 720px + 1rem))")
        );
    }

    #[test]
    fn names_strings_and_urls_keep_their_text() {
        for value in [
            "10px",
            "--gap-2vw",
            "a1vw",
            "#1vw",
            "url(img-10vw.png)",
            "url( \"x 2vw\" )",
            "'3vw'",
            "10vwx",
            "1.2.3vw",
        ] {
            assert_eq!(sub(value), None, "{value}");
        }
        assert_eq!(sub("url(a.png) 10vw").as_deref(), Some("url(a.png) 128px"));
    }
}
