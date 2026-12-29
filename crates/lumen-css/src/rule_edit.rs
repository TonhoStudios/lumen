//! Edits the text of a rule for scripts that write to `rule.style` and `rule.selectorText`.
//!
//! Only what is written changes: the other declarations stay as they are, also values Lumen
//! does not support and fallbacks written before them, and so do the rules nested in the rule.
//! What a script writes is checked, so a value cannot end its declaration or its rule.

use crate::parser::{
    accepts_value, split_first_top_level_colon, split_top_level_semicolons, strip_css_comments,
};
use crate::rule_text::{
    nested_rules_end, split_declarations, split_rules, DeclarationText, RuleText,
};

/// Whether `name` is one of the properties the shorthand `short` sets.
fn is_longhand_of(name: &str, short: &str) -> bool {
    let Some(part) = name
        .strip_prefix(short)
        .and_then(|rest| rest.strip_prefix('-'))
    else {
        return false;
    };
    match short {
        "animation" | "list-style" | "margin" | "overflow" | "padding" | "transition" => true,
        "background" => part != "blend-mode",
        "border" => !part.ends_with("radius") && !matches!(part, "collapse" | "spacing"),
        "flex" => matches!(part, "grow" | "shrink" | "basis"),
        "outline" => part != "offset",
        _ => false,
    }
}

/// A part of a rule's body, as it was written.
struct Part<'a> {
    /// The property of a declaration, `None` for nested rules.
    name: Option<String>,
    text: std::borrow::Cow<'a, str>,
}

fn parts(body: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    for piece in split_top_level_semicolons(body) {
        let mut piece = piece.trim();
        if !piece.starts_with("--") {
            let (nested, rest) = piece.split_at(nested_rules_end(piece));
            if !nested.is_empty() {
                parts.push(Part {
                    name: None,
                    text: nested.into(),
                });
            }
            piece = rest.trim();
        }
        if let Some((name, _)) = split_first_top_level_colon(piece) {
            parts.push(Part {
                name: Some(property_name(name.trim())),
                text: piece.into(),
            });
        } else if piece.starts_with('@') {
            parts.push(Part {
                name: None,
                text: format!("{piece};").into(),
            });
        }
    }
    parts
}

fn property_name(name: &str) -> String {
    if name.starts_with("--") {
        name.to_owned()
    } else {
        name.to_ascii_lowercase()
    }
}

fn join(prelude: &str, parts: &[Part<'_>]) -> String {
    let mut rule = format!("{prelude} {{");
    for part in parts {
        rule.push(' ');
        rule.push_str(&part.text);
        if part.name.is_some() {
            rule.push(';');
        }
    }
    rule.push_str(" }");
    rule
}

fn declaration_text(name: &str, value: &str, important: bool) -> String {
    let priority = if important { " !important" } else { "" };
    format!("{name}: {}{priority}", value.trim())
}

/// Whether two properties may set the same thing, as `margin` and `margin-top` do.
fn may_overlap(a: &str, b: &str) -> bool {
    let family = |name: &str| {
        let family = name.split('-').next().unwrap_or_default();
        if family == "line" { "font" } else { family }.to_owned()
    };
    a == "all" || b == "all" || family(a) == family(b)
}

/// Whether `name` can be written as a property: an identifier without escapes.
fn is_property_name(name: &str) -> bool {
    !name.starts_with(|ch: char| ch.is_ascii_digit())
        && !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') || !ch.is_ascii())
}

/// Whether `value` is one value: with its strings and brackets closed, and nothing that ends
/// the declaration or makes it important.
fn is_value(name: &str, value: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut open = Vec::new();
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if chars.next().is_none() {
                return false;
            }
            continue;
        }
        if let Some(end) = quote {
            if ch == '\n' {
                return false;
            }
            if ch == end {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '/' if chars.peek() == Some(&'*') => return false,
            '(' => open.push(')'),
            '[' => open.push(']'),
            '{' if name.starts_with("--") => open.push('}'),
            '{' => return false,
            ')' | ']' | '}' if open.pop() != Some(ch) => return false,
            ';' | '!' if open.is_empty() => return false,
            _ => {}
        }
    }
    quote.is_none() && open.is_empty() && !value.trim().is_empty()
}

/// `rule` with the property `name` set to `value`, or `None` when they are not valid, which
/// leaves the rule as it was.
#[must_use]
pub fn with_declaration(rule: &str, name: &str, value: &str, important: bool) -> Option<String> {
    let name = property_name(name);
    if !is_property_name(&name) || !is_value(&name, value) || !accepts_value(&name, value) {
        return None;
    }
    let rule = RuleText::new(rule);
    let mut parts = parts(rule.body?);
    let declares =
        |part: &Part<'_>, test: &dyn Fn(&str) -> bool| part.name.as_deref().is_some_and(test);
    let old = parts
        .iter()
        .rposition(|part| declares(part, &|known| known == name));
    // It keeps its place unless a later declaration would win over it.
    let place = old.filter(|&at| {
        !parts[at + 1..]
            .iter()
            .any(|part| declares(part, &|later| may_overlap(later, &name)))
    });
    let new = Part {
        text: declaration_text(&name, value, important).into(),
        name: Some(name.clone()),
    };
    let replaced =
        |part: &Part<'_>| declares(part, &|known| known == name || is_longhand_of(known, &name));
    let place = match place {
        Some(at) => parts[..at].iter().filter(|part| !replaced(part)).count(),
        // After the last declaration, before the rules nested after it.
        None => {
            let after = parts
                .iter()
                .rposition(|part| part.name.is_some())
                .map_or(0, |at| at + 1);
            parts[..after].iter().filter(|part| !replaced(part)).count()
        }
    };
    parts.retain(|part| !replaced(part));
    parts.insert(place, new);
    Some(join(rule.prelude, &parts))
}

/// `rule` without the property `name`, or `None` when it does not set it.
#[must_use]
pub fn without_declaration(rule: &str, name: &str) -> Option<String> {
    let name = property_name(name);
    let rule = RuleText::new(rule);
    let mut parts = parts(rule.body?);
    let before = parts.len();
    parts.retain(|part| {
        !part
            .name
            .as_deref()
            .is_some_and(|known| known == name || is_longhand_of(known, &name))
    });
    (parts.len() < before).then(|| join(rule.prelude, &parts))
}

/// `rule` with the declarations of `text` in place of its own. Those that are not valid are
/// left out.
#[must_use]
pub fn with_declarations(rule: &str, text: &str) -> Option<String> {
    let rule = RuleText::new(rule);
    let text = strip_css_comments(text);
    let valid = |found: &DeclarationText| {
        is_property_name(&found.name)
            && is_value(&found.name, &found.value)
            && accepts_value(&found.name, &found.value)
    };
    let mut new: Vec<Part<'_>> = split_declarations(&text)
        .into_iter()
        .filter(valid)
        .map(|found| Part {
            text: declaration_text(&found.name, &found.value, found.important).into(),
            name: Some(found.name),
        })
        .collect();
    new.extend(
        parts(rule.body?)
            .into_iter()
            .filter(|part| part.name.is_none()),
    );
    Some(join(rule.prelude, &new))
}

/// The declarations of an inline `style` block as `cssText` gives them: `name: value;`, one
/// after the other. Those that are not well formed are left out; the others stay as they
/// would in the `style` attribute.
#[must_use]
pub fn declaration_block(text: &str) -> String {
    let text = strip_css_comments(text);
    let mut block = String::new();
    for found in split_declarations(&text) {
        if !is_property_name(&found.name) || !is_value(&found.name, &found.value) {
            continue;
        }
        if !block.is_empty() {
            block.push(' ');
        }
        block.push_str(&declaration_text(
            &found.name,
            &found.value,
            found.important,
        ));
        block.push(';');
    }
    block
}

/// `rule` with another selector list, which the caller has parsed. `None` when it would not
/// end where the rule's body starts.
#[must_use]
pub fn with_prelude(rule: &str, prelude: &str) -> Option<String> {
    if !is_value("", prelude) {
        return None;
    }
    let body = RuleText::new(rule).body?;
    Some(format!("{} {{ {body} }}", prelude.trim()))
}

/// The rule at `path` in the group rule `rule`: the place of a rule inside it, then of one inside that, and
/// so on.
#[must_use]
pub fn inner_rule(rule: &str, path: &[usize]) -> Option<String> {
    let mut found = rule.to_owned();
    for &at in path {
        let wanted = at.checked_add(1)?;
        if !found.starts_with('@') {
            return None;
        }
        found = split_rules(RuleText::new(&found).body?, wanted)
            .into_iter()
            .nth(at)?;
    }
    Some(found)
}

/// `rule` with `new` in place of the rule at `path` in it.
#[must_use]
pub fn with_inner_rule(rule: &str, path: &[usize], new: String) -> Option<String> {
    let mut new = new;
    for depth in (0..path.len()).rev() {
        let outer = inner_rule(rule, &path[..depth])?;
        let outer = RuleText::new(&outer);
        let mut rules = split_rules(outer.body?, usize::MAX);
        *rules.get_mut(path[depth])? = new;
        new = format!("{} {{ {} }}", outer.prelude, rules.join(" "));
    }
    Some(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(rule: &str, name: &str, value: &str) -> String {
        with_declaration(rule, name, value, false).unwrap_or_else(|| "refused".into())
    }

    #[test]
    fn a_declaration_changes_and_the_rest_stays() {
        let rule =
            "a { color: red; display: -ms-grid; display: grid; &:hover { top: 1px } left: 0 }";
        assert_eq!(
            set(rule, "COLOR", " blue "),
            "a { color: blue; display: -ms-grid; display: grid; &:hover { top: 1px } left: 0; }"
        );
        assert_eq!(
            set("a { top: 0; &:hover { top: 1px } }", "width", "1px"),
            "a { top: 0; width: 1px; &:hover { top: 1px } }"
        );
        assert_eq!(set("a{}", "--Gap", "{x: y}"), "a { --Gap: {x: y}; }");
        assert_eq!(
            with_declaration("a { top: 0 }", "top", "1px", true).as_deref(),
            Some("a { top: 1px !important; }")
        );
        assert_eq!(
            without_declaration("a { top: 0; TOP: 1px; left: 0 }", "top").as_deref(),
            Some("a { left: 0; }")
        );
        assert_eq!(without_declaration("a { top: 0 }", "left"), None);
    }

    #[test]
    fn what_is_written_wins_over_what_was_there() {
        assert_eq!(
            set(
                "a { margin-top: 1px; margin: 2px; top: 0 }",
                "margin-top",
                "3px"
            ),
            "a { margin: 2px; top: 0; margin-top: 3px; }"
        );
        assert_eq!(
            set("a { margin: 1px; margin-top: 2px }", "margin", "3px"),
            "a { margin: 3px; }"
        );
    }

    #[test]
    fn values_cannot_leave_their_declaration() {
        for value in [
            "red; top: 0",
            "red } b { color: red",
            "red !important",
            "url(a",
            "'a",
            "a)",
            "red /* a",
            "{a}",
            "red\\",
            "notacolor",
            "",
        ] {
            assert_eq!(set("a {}", "color", value), "refused", "{value}");
        }
        for name in ["", "0", "a b", "a:b", "a}"] {
            assert_eq!(set("a {}", name, "red"), "refused", "{name}");
        }
        assert_eq!(
            set("a {}", "content", "\"}; !\""),
            "a { content: \"}; !\"; }"
        );
        assert_eq!(
            with_declarations(
                "a { left: 0; b { top: 0 } }",
                "color: red; /* ; */ top: }; width: 1px !important; x"
            )
            .as_deref(),
            Some("a { color: red; width: 1px !important; b { top: 0 } }")
        );
    }

    #[test]
    fn rules_inside_a_rule_change_in_place() {
        let rule = "@media print { a { top: 0 } @supports (top: 0) { b {} c { left: 0 } } }";
        let inner = inner_rule(rule, &[1, 1]).unwrap();
        assert_eq!(inner, "c { left: 0 }");
        let new = with_prelude(&inner, " d ").unwrap();
        assert_eq!(
            with_inner_rule(rule, &[1, 1], new).as_deref(),
            Some("@media print { a { top: 0 } @supports (top: 0) { b {} d { left: 0 } } }")
        );
        assert_eq!(with_prelude(&inner, "d { } e"), None);
        assert_eq!(with_inner_rule(rule, &[4], String::new()), None);
        assert_eq!(inner_rule(rule, &[0, 0]), None);
    }
}
