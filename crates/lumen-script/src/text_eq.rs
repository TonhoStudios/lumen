//! Equality for the short names the interpreter compares in linear scans.
//!
//! Variable names, instance fields and host object keys are mostly a few bytes long, and
//! minified code makes many of them the same length. Comparing such slices with `==` calls
//! `memcmp` for every candidate; this rejects most of them on their first byte first.

/// Whether `a` and `b` hold the same text.
#[inline(always)]
pub(crate) fn same_key(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    if a.as_ptr() == b.as_ptr() {
        return true;
    }
    // Most candidates of the same length differ in their first byte: settle those without
    // calling `memcmp`.
    match (a.first(), b.first()) {
        (Some(x), Some(y)) if x != y => false,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::same_key;

    #[test]
    fn compares_like_string_equality() {
        let samples = [
            "",
            "a",
            "b",
            "ab",
            "ba",
            "abcdefgh",
            "abcdefgi",
            "abcdefghi",
            "abcdefghj",
            "abcdefghijklmnop",
            "abcdefghijklmnoq",
            "abcdefghijklmnopq",
            "abcdefghijklmnopr",
            "a\0",
            "\0a",
            "é",
            "e\u{301}",
        ];
        for a in samples {
            for b in samples {
                assert_eq!(same_key(a, b), a == b, "{a:?} vs {b:?}");
                let copy = String::from(b);
                assert_eq!(same_key(a, &copy), a == b, "{a:?} vs copy of {b:?}");
            }
        }
    }
}
