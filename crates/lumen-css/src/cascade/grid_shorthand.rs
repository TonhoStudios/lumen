//! `grid-template` and `grid`, as the longer properties they stand for.

use crate::parser::split_top_level_whitespace;

type Longer = Vec<(&'static str, String)>;

/// The properties `prop: val` sets and their values. `None` when the value is not valid.
pub(super) fn expand(prop: &str, val: &str) -> Option<Longer> {
    let mut set = Longer::new();
    if prop == "grid" {
        set.push(("grid-auto-flow", "row".to_owned()));
        set.push(("grid-auto-rows", "auto".to_owned()));
        set.push(("grid-auto-columns", "auto".to_owned()));
    }
    let (rows, columns) = split_at_slash(val);
    let rows = rows.trim();
    let columns = columns.map(str::trim);
    if let Some(columns) = columns {
        if rows.is_empty() || columns.is_empty() || split_at_slash(columns).1.is_some() {
            return None;
        }
        if prop == "grid" {
            if let Some((dense, sizes)) = auto_flow(rows) {
                let flow = if dense { "row dense" } else { "row" };
                set.push(("grid-auto-flow", flow.to_owned()));
                set.push(("grid-auto-rows", sizes));
                push_template(&mut set, "none", columns, "none");
                return Some(set);
            }
            if let Some((dense, sizes)) = auto_flow(columns) {
                let flow = if dense { "column dense" } else { "column" };
                set.push(("grid-auto-flow", flow.to_owned()));
                set.push(("grid-auto-columns", sizes));
                push_template(&mut set, rows, "none", "none");
                return Some(set);
            }
        }
    }
    if rows.contains(['"', '\'']) {
        let (rows, areas) = rows_with_areas(rows)?;
        push_template(&mut set, &rows, columns.unwrap_or("none"), &areas);
    } else if let Some(columns) = columns {
        push_template(&mut set, rows, columns, "none");
    } else if rows.eq_ignore_ascii_case("none") {
        push_template(&mut set, "none", "none", "none");
    } else {
        return None;
    }
    Some(set)
}

fn push_template(set: &mut Longer, rows: &str, columns: &str, areas: &str) {
    set.push(("grid-template-rows", rows.to_owned()));
    set.push(("grid-template-columns", columns.to_owned()));
    set.push(("grid-template-areas", areas.to_owned()));
}

/// Splits at the first `/` that is not in quotes, brackets or parentheses.
fn split_at_slash(text: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    let mut quote = None;
    for (index, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth = depth.saturating_sub(1),
            (None, '/') if depth == 0 => return (&text[..index], Some(&text[index + 1..])),
            _ => {}
        }
    }
    (text, None)
}

/// `auto-flow dense? sizes?`: whether it is dense, and the sizes.
fn auto_flow(text: &str) -> Option<(bool, String)> {
    let mut flows = false;
    let mut dense = false;
    let mut sizes = Vec::new();
    for word in split_top_level_whitespace(text) {
        if word.eq_ignore_ascii_case("auto-flow") {
            flows = true;
        } else if word.eq_ignore_ascii_case("dense") {
            dense = true;
        } else {
            sizes.push(word);
        }
    }
    if sizes.is_empty() {
        sizes.push("auto");
    }
    flows.then(|| (dense, sizes.join(" ")))
}

/// `[name]? "areas" size? [name]?`, repeated: the rows, and the areas alone.
fn rows_with_areas(text: &str) -> Option<(String, String)> {
    let mut rows: Vec<&str> = Vec::new();
    let mut areas: Vec<&str> = Vec::new();
    // Whether the last row has no size yet.
    let mut waiting = false;
    for word in split_top_level_whitespace(text) {
        if word.starts_with(['"', '\'']) {
            if waiting {
                rows.push("auto");
            }
            areas.push(word);
            waiting = true;
        } else if word.starts_with('[') {
            if waiting {
                rows.push("auto");
                waiting = false;
            }
            rows.push(word);
        } else if waiting {
            rows.push(word);
            waiting = false;
        } else {
            return None;
        }
    }
    if waiting {
        rows.push("auto");
    }
    Some((rows.join(" "), areas.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(prop: &str, val: &str) -> String {
        let Some(set) = expand(prop, val) else {
            return "invalid".to_owned();
        };
        let shown: Vec<String> = set
            .iter()
            .map(|(name, value)| format!("{}: {value}", name.trim_start_matches("grid-")))
            .collect();
        shown.join("; ")
    }

    #[test]
    fn templates_have_rows_columns_and_areas() {
        assert_eq!(
            expanded("grid-template", "1fr 2fr / repeat(2, [a] 1fr)"),
            "template-rows: 1fr 2fr; template-columns: repeat(2, [a] 1fr); template-areas: none"
        );
        assert_eq!(
            expanded("grid-template", "[top] 'a a' 40px 'b c' [end] / 1fr auto"),
            "template-rows: [top] 40px auto [end]; template-columns: 1fr auto; \
             template-areas: 'a a' 'b c'"
        );
    }

    #[test]
    fn grid_sets_the_automatic_tracks() {
        assert_eq!(
            expanded("grid", "auto-flow dense 10px / 1fr 1fr"),
            "auto-flow: row; auto-rows: auto; auto-columns: auto; auto-flow: row dense; \
             auto-rows: 10px; template-rows: none; template-columns: 1fr 1fr; template-areas: none"
        );
        assert!(expanded("grid", "100px / auto-flow").contains("auto-flow: column;"));
    }

    #[test]
    fn malformed_values_are_not_valid() {
        for value in [
            "",
            "1fr",
            "1fr / ",
            "/ 1fr",
            "1fr / 1fr / 1fr",
            "'a' 1fr 2fr",
        ] {
            assert_eq!(expanded("grid-template", value), "invalid", "{value}");
        }
    }
}
