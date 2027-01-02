use super::*;

fn spans(pattern: &str, flags: &str, text: &str) -> Vec<(usize, usize)> {
    regex_find_matches(pattern, flags, text, 0, DEFAULT_REGEX_STEPS)
        .unwrap()
        .0
        .into_iter()
        .map(|groups| groups[0].unwrap())
        .collect()
}

#[test]
fn numeric_escapes_obey_class_boundaries_capture_count_and_unicode_mode() {
    assert_eq!(
        spans(
            r"[\001-\010\013\014\016-\037\]-\177]+",
            "g",
            "\0\x01\x08\t\n\x0b\x0c\r\x1f ]\x7f"
        ),
        [(1, 3), (5, 7), (8, 9), (10, 12)]
    );
    assert_eq!(spans(r"^\377\400\8\9$", "", "ÿ 089"), [(0, 5)]);
    assert_eq!(spans(r"^(a)\1[\1]\11$", "", "aa\x01\t"), [(0, 4)]);
    assert_eq!(spans(r"^\1(a)\1\0$", "u", "aa\0"), [(0, 3)]);
    for flags in ["u", "v"] {
        for pattern in [r"[\1]", r"\01", r"\9", r"[\08]", r"[\177]"] {
            assert!(matches!(
                regex_validate(pattern, flags),
                Err(RegexError::Syntax(_))
            ));
        }
    }
    assert!(regex_validate(r"[\177-\1]", "").is_err());
    assert!(regex_validate(r"[\01", "").is_err());
}

#[test]
fn scan_ranges_respect_line_breaks_word_boundaries_and_start_positions() {
    let s = "xx\nxAx";
    assert_eq!(spans("(?=.*a)x", "gi", s), [(3, 4)]);
    assert_eq!(spans("(?=.*a)x", "gis", s), [(0, 1), (1, 2), (3, 4)]);
    assert_eq!(spans("(?!.*a)x", "gi", s), [(0, 1), (1, 2), (5, 6)]);
    assert_eq!(spans(r"(?=.*\nx)x", "g", s), [(0, 1), (1, 2)]);
    assert_eq!(
        spans(r"(?=.*\bgo\b).", "g", "a go gone"),
        [(0, 1), (1, 2), (2, 3)]
    );
    assert_eq!(spans("(?=.*$)", "g", "😀a"), [(0, 0), (1, 1), (2, 2)]);
}

#[test]
fn backtracking_keeps_capture_state_and_respects_the_fuel_limit() {
    assert_eq!(spans(r"([ab])(?=.*\1)", "g", "aba"), [(0, 1)]);
    assert_eq!(spans(r"(?=.*(a))\1", "g", "aba"), [(0, 1), (2, 3)]);
    assert_eq!(spans(r"(\w{2,4})a", "g", "aaaaa aaa"), [(0, 5), (6, 9)]);
    assert_eq!(spans("a{2,4}?a", "g", "aaaaaa"), [(0, 3), (3, 6)]);
    assert_eq!(spans("x{3,5}", "g", "xx"), []);
    assert_eq!(spans("😀+😀", "g", "😀😀😀"), [(0, 3)]);
    assert_eq!(
        regex_captures_at("(a+)+b", "", &"a".repeat(100), 0, DEFAULT_REGEX_STEPS),
        Err(RegexError::Budget)
    );
}

#[test]
fn lookahead_cache_has_a_fixed_bound_and_falls_back_after_it() {
    let pattern = "(?=.*x)".repeat(usize::from(MAX_LOOK_SCANS) + 1) + "x";
    assert_eq!(spans(&pattern, "g", "xyx"), [(0, 1), (2, 3)]);
    assert!(size_of::<Option<LookScan>>() * usize::from(MAX_LOOK_SCANS) <= 640);
}
