//! Paths of hierarchical URLs: dot segments, escapes and Windows drive letters.

use crate::percent::{percent_encode, Component};

/// `C:` or `C|`.
pub(crate) fn is_drive(segment: &str) -> bool {
    matches!(segment.as_bytes(), [letter, b':' | b'|'] if letter.is_ascii_alphabetic())
}

/// The drive letter that starts the path of a `file:` URL.
pub(crate) fn drive_of(path: &str) -> Option<&str> {
    path.strip_prefix(['/', '\\'])?
        .split(['/', '\\'])
        .next()
        .filter(|segment| is_drive(segment))
}

fn is_single_dot(segment: &str) -> bool {
    segment == "." || segment.eq_ignore_ascii_case("%2e")
}

fn is_double_dot(segment: &str) -> bool {
    matches!(
        segment.to_ascii_lowercase().as_str(),
        ".." | ".%2e" | "%2e." | "%2e%2e"
    )
}

/// The path as it is serialized: escaped, starting with `/` and without dot segments. Empty
/// segments (`a//b`) are kept, since servers may give them a meaning.
pub(crate) fn normalize(raw: &str, special: bool, file: bool) -> String {
    let is_slash = |c: char| c == '/' || (special && c == '\\');
    let body = raw.strip_prefix(is_slash).unwrap_or(raw);
    let mut out: Vec<String> = Vec::new();
    let mut segments = body.split(is_slash).peekable();
    while let Some(segment) = segments.next() {
        let is_last = segments.peek().is_none();
        if is_double_dot(segment) {
            // The drive letter of a `file:` URL is never removed.
            if !(file && out.len() == 1 && is_drive(&out[0])) {
                out.pop();
            }
            if is_last {
                out.push(String::new());
            }
        } else if is_single_dot(segment) {
            if is_last {
                out.push(String::new());
            }
        } else if file && out.is_empty() && is_drive(segment) {
            out.push(format!("{}:", &segment[..1]));
        } else {
            out.push(percent_encode(segment, Component::Path));
        }
    }
    format!("/{}", out.join("/"))
}
