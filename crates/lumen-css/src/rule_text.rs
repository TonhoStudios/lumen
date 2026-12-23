//! Splits the text of a sheet into its rules for scripts that read it (`sheet.cssRules`).
//!
//! The parser keeps only what styles the page; scripts see every rule as it was written,
//! without comments.

use crate::parser::{
    read_until_brace_or_semicolon, split_first_top_level_colon, split_top_level_semicolons,
    strip_css_comments, strip_important,
};

/// One rule: `prelude { body }`, or a statement such as `@import url(a.css)` with no body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleText<'a> {
    /// The selector list, or the at-rule with its condition.
    pub prelude: &'a str,
    /// What is between the braces.
    pub body: Option<&'a str>,
}

impl<'a> RuleText<'a> {
    /// The parts of the text of one rule, as [`split_rules`] gives it.
    #[must_use]
    pub fn new(rule: &'a str) -> Self {
        let (prelude, end, next) = read_until_brace_or_semicolon(rule, 0);
        let body = (end == Some('{')).then(|| {
            let body = rule.get(next..).unwrap_or_default().trim();
            body.strip_suffix('}').unwrap_or(body).trim()
        });
        Self {
            prelude: prelude.trim(),
            body,
        }
    }
}

/// One declaration of a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclarationText {
    /// The property in lower case, or a custom property as it was written.
    pub name: String,
    pub value: String,
    pub important: bool,
}

/// The first `max` rules of `css` at its top level, in order. A rule the text leaves open is
/// closed, as a browser does at the end of a sheet. `@charset` is not a rule.
#[must_use]
pub fn split_rules(css: &str, max: usize) -> Vec<String> {
    let css = strip_css_comments(css);
    let mut rules = Vec::new();
    let mut rest = css.as_str();
    while rules.len() < max {
        rest = rest.trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, ';' | '}'));
        // What HTML comments leave in old sheets.
        if let Some(after) = rest
            .strip_prefix("<!--")
            .or_else(|| rest.strip_prefix("-->"))
        {
            rest = after;
            continue;
        }
        if rest.is_empty() {
            break;
        }
        let (rule, after) = next_rule(rest);
        if !rule
            .get(..8)
            .is_some_and(|head| head.eq_ignore_ascii_case("@charset"))
        {
            rules.push(rule);
        }
        rest = after;
    }
    rules
}

/// The first rule of `css` and the text after it.
fn next_rule(css: &str) -> (String, &str) {
    let statement = css.starts_with('@');
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut parens = 0usize;
    let mut depth = 0usize;
    for (at, ch) in css.char_indices() {
        let after = at + ch.len_utf8();
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if let Some(open) = quote {
            // A string ends at the line's end when it is not closed.
            if ch == open || ch == '\n' {
                quote = None;
            }
        } else {
            match ch {
                '"' | '\'' => quote = Some(ch),
                '(' => parens += 1,
                ')' => parens = parens.saturating_sub(1),
                // Braces inside parentheses belong to the value, as in `url(a}b)`.
                '{' if parens == 0 => depth += 1,
                '}' if depth > 0 && parens == 0 => {
                    depth -= 1;
                    if depth == 0 {
                        return (css[..after].to_owned(), &css[after..]);
                    }
                }
                ';' if statement && depth == 0 && parens == 0 => {
                    return (css[..after].to_owned(), &css[after..]);
                }
                _ => {}
            }
        }
    }
    let mut rule = css.trim_end().to_owned();
    if escaped {
        rule.push(' ');
    }
    rule.extend(quote);
    rule.extend(std::iter::repeat_n(')', parens));
    if depth > 0 {
        rule.extend(std::iter::repeat_n('}', depth));
    } else if statement {
        rule.push(';');
    } else {
        rule.push_str("{}");
    }
    (rule, "")
}

/// Where the rules at the start of `piece` end: after its last brace outside strings and
/// parentheses, or at 0 when there is none.
pub(crate) fn nested_rules_end(piece: &str) -> usize {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut parens = 0usize;
    let mut end = 0;
    for (at, ch) in piece.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if let Some(open) = quote {
            if ch == open || ch == '\n' {
                quote = None;
            }
        } else {
            match ch {
                '"' | '\'' => quote = Some(ch),
                '(' => parens += 1,
                ')' => parens = parens.saturating_sub(1),
                '}' if parens == 0 => end = at + 1,
                _ => {}
            }
        }
    }
    end
}

/// The declarations of a rule's body, without the rules nested in it. A property written
/// twice keeps its last value, unless only the first is `!important`.
#[must_use]
pub fn split_declarations(body: &str) -> Vec<DeclarationText> {
    let mut found: Vec<DeclarationText> = Vec::new();
    let mut places = std::collections::HashMap::new();
    for piece in split_top_level_semicolons(body) {
        let mut piece = piece.trim();
        if !piece.starts_with("--") {
            // A nested rule needs no `;` before the declaration after it.
            piece = piece
                .get(nested_rules_end(piece)..)
                .unwrap_or_default()
                .trim();
        }
        let Some((name, value)) = split_first_top_level_colon(piece) else {
            continue;
        };
        let name = name.trim();
        let (value, important) = strip_important(value);
        if name.is_empty() || value.is_empty() || name.contains(|ch: char| ch.is_whitespace()) {
            continue;
        }
        let name = if name.starts_with("--") {
            name.to_owned()
        } else {
            name.to_ascii_lowercase()
        };
        let declaration = DeclarationText {
            name,
            value: value.to_owned(),
            important,
        };
        match places.get(&declaration.name) {
            Some(&at) => {
                let earlier: &mut DeclarationText = &mut found[at];
                if important || !earlier.important {
                    *earlier = declaration;
                }
            }
            None => {
                places.insert(declaration.name.clone(), found.len());
                found.push(declaration);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheets_split_into_their_top_level_rules() {
        let css = "@charset \"utf-8\"; /* } */ @import url(a;b.css);\n\
                   a::before { content: \"}\"; } @media print { b { color: red } }\n\
                   .x\\{y{} <!-- c { background: url(d})";
        assert_eq!(
            split_rules(css, 10),
            [
                "@import url(a;b.css);",
                "a::before { content: \"}\"; }",
                "@media print { b { color: red } }",
                ".x\\{y{}",
                "c { background: url(d})}",
            ]
        );
        assert_eq!(split_rules(css, 2).len(), 2);
        assert_eq!(split_rules(" /* only a comment */ ", 10), [""; 0]);
    }

    #[test]
    fn open_rules_close_at_the_end_of_the_sheet() {
        assert_eq!(
            split_rules("@media print { a { content: 'x", 9),
            ["@media print { a { content: 'x'}}"]
        );
        assert_eq!(split_rules("@import 'a.css'", 9), ["@import 'a.css';"]);
        assert_eq!(split_rules("}} é", 9), ["é{}"]);
        assert_eq!(split_rules("a{color:red\\", 9), ["a{color:red\\ }"]);
    }

    #[test]
    fn rules_have_a_prelude_and_a_body() {
        let rule = RuleText::new("a, b:is(c) { color: red }");
        assert_eq!(
            (rule.prelude, rule.body),
            ("a, b:is(c)", Some("color: red"))
        );
        assert_eq!(RuleText::new("@import 'a.css';").body, None);
    }

    #[test]
    fn declarations_keep_their_last_value() {
        let found = split_declarations(
            "COLOR: red; color: blue; width: 1px !important; width: 2px; --Gap: {a:b}; \
             &:hover { top: 1px } background: url(a;b); content: '}'; nonsense",
        );
        let text: Vec<String> = found
            .iter()
            .map(|d| {
                format!(
                    "{}={}{}",
                    d.name,
                    d.value,
                    if d.important { "!" } else { "" }
                )
            })
            .collect();
        assert_eq!(
            text,
            [
                "color=blue",
                "width=1px!",
                "--Gap={a:b}",
                "background=url(a;b)",
                "content='}'"
            ]
        );
    }
}
