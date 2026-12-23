//! Reads the rules of a sheet: style rules with the rules nested in them, conditional groups
//! and cascade layers.

use super::*;
use crate::types::RegisteredProperty;

/// The most characters a nested selector may have once its parent is written into it, as a
/// multiple of the limit for one selector. A chain of `&&` doubles in size at each level.
const MAX_NESTED_SELECTOR_FACTOR: usize = 4;

pub(super) struct SheetParser<'a> {
    media: &'a MediaContext,
    limits: &'a ResourceLimits,
    rule_budget: BudgetCounter,
    keyframes_budget: BudgetCounter,
    font_face_budget: BudgetCounter,
    unknown_seen: HashSet<String>,
    sheet: Stylesheet,
    anonymous_layers: usize,
}

/// Where a rule is read: inside which layer, in how many groups and under which parent rule.
#[derive(Clone, Copy)]
struct Place<'a> {
    layer: Option<usize>,
    /// The `@container` the rule is in.
    container: Option<u32>,
    depth: usize,
    /// The selector list of the style rule around this one, which `&` stands for.
    parent: Option<&'a str>,
}

impl<'a> SheetParser<'a> {
    pub(super) fn new(media: &'a MediaContext, limits: &'a ResourceLimits) -> Self {
        Self {
            media,
            limits,
            rule_budget: BudgetCounter::new(LimitKind::CssRules, limits.max_css_rules),
            keyframes_budget: BudgetCounter::new(
                LimitKind::KeyframesRules,
                limits.max_keyframes_rules,
            ),
            font_face_budget: BudgetCounter::new(LimitKind::WebFonts, limits.max_web_fonts),
            unknown_seen: HashSet::new(),
            sheet: Stylesheet::default(),
            anonymous_layers: 0,
        }
    }

    pub(super) fn parse(mut self, src: &str) -> Result<Stylesheet, LumenError> {
        let place = Place {
            layer: None,
            container: None,
            depth: 0,
            parent: None,
        };
        self.rules(src, place)?;
        Ok(self.sheet)
    }

    /// Keeps the result of reading one rule, or notes why the rule was dropped.
    fn unless_dropped<T>(
        &mut self,
        result: Result<T, LumenError>,
    ) -> Result<Option<T>, LumenError> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(err) if is_per_rule_limit(&err) => {
                self.sheet.dropped_rules.push(err);
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    /// Reads the rules in `src`. Inside a style rule, declarations may stand between them.
    fn rules(&mut self, src: &str, place: Place<'_>) -> Result<(), LumenError> {
        let mut pos = 0usize;
        // Declarations of the parent rule read since the last nested rule.
        let mut declarations = String::new();
        loop {
            pos = skip_ws_and_semicolons(src, pos);
            let Some(ch) = src[pos..].chars().next() else {
                break;
            };
            // Recover gracefully from stray closing braces at top level.
            if ch == '}' {
                pos += 1;
                continue;
            }
            if ch == '@' {
                self.own_declarations(&mut declarations, place)?;
                pos = self.at_rule(src, pos + 1, place)?;
                continue;
            }
            let (prelude, sep, after) = read_until_brace_or_semicolon_or_close(src, pos);
            if sep == Some('{') && place.parent.is_some() && is_custom_property(prelude) {
                // `--name: { ... }` is a declaration.
                let (_, after_block) = read_balanced_block(src, after);
                let (_, _, end) = read_until_brace_or_semicolon_or_close(src, after_block);
                declarations.push_str(src[pos..end].trim_end_matches(';'));
                declarations.push(';');
                pos = end;
                continue;
            }
            pos = after;
            match sep {
                Some('{') => {
                    let (block, after_block) = read_balanced_block(src, pos);
                    pos = after_block;
                    self.own_declarations(&mut declarations, place)?;
                    self.style_rule(prelude, block, place)?;
                }
                _ if place.parent.is_some() => {
                    declarations.push_str(prelude);
                    declarations.push(';');
                }
                // A statement without a block at the top level is malformed: skip it.
                Some(_) => {}
                None => break,
            }
        }
        self.own_declarations(&mut declarations, place)
    }

    /// Adds the declarations written directly in the parent rule, as a rule of their own.
    fn own_declarations(
        &mut self,
        declarations: &mut String,
        place: Place<'_>,
    ) -> Result<(), LumenError> {
        let text = std::mem::take(declarations);
        match place.parent {
            Some(parent) if !text.is_empty() => self.plain_rule(parent, &text, place),
            _ => Ok(()),
        }
    }

    fn style_rule(
        &mut self,
        prelude: &str,
        block: &str,
        place: Place<'_>,
    ) -> Result<(), LumenError> {
        let nested;
        let selector = match place.parent {
            None => prelude.trim(),
            Some(parent) => {
                let most = self.limits.max_string_bytes * MAX_NESTED_SELECTOR_FACTOR;
                let Some(joined) = nest_selector(parent, prelude, most) else {
                    return Ok(());
                };
                nested = joined;
                nested.as_str()
            }
        };
        if !block.contains('{') {
            return self.plain_rule(selector, block, place);
        }
        if place.depth >= MAX_MEDIA_NESTING_DEPTH {
            return Ok(());
        }
        self.rules(
            block,
            Place {
                parent: Some(selector),
                depth: place.depth + 1,
                ..place
            },
        )
    }

    /// Adds one rule whose block has declarations only.
    fn plain_rule(
        &mut self,
        selector: &str,
        block: &str,
        place: Place<'_>,
    ) -> Result<(), LumenError> {
        let parsed = parse_selector_list(selector, self.limits);
        let Some(selectors) = self.unless_dropped(parsed)? else {
            return Ok(());
        };
        if selectors.is_empty() {
            return Ok(());
        }
        self.rule_budget.step().map_err(limit_error)?;
        let parsed = parse_declarations_block(block, self.limits, &mut self.unknown_seen);
        if let Some(declarations) = self.unless_dropped(parsed)? {
            self.sheet.rules.push(Rule {
                selectors,
                declarations,
                layer: place.layer,
                container: place.container,
            });
        }
        Ok(())
    }

    /// Reads the at-rule whose name starts at `start`; returns where the next rule starts.
    fn at_rule(&mut self, src: &str, start: usize, place: Place<'_>) -> Result<usize, LumenError> {
        let (name, after_name) = read_at_rule_name(src, start);
        let (prelude, sep, after_prelude) = read_until_brace_or_semicolon(src, after_name);
        let name = name.to_ascii_lowercase();
        if sep != Some('{') {
            if name == "layer" {
                for layer in prelude.split(',') {
                    let _index = self.layer(layer, place);
                }
            }
            return Ok(after_prelude);
        }
        let (block, after_block) = read_balanced_block(src, after_prelude);
        let mut inner = Place {
            depth: place.depth + 1,
            ..place
        };
        match name.as_str() {
            "media" | "supports" | "layer" | "container"
                if place.depth >= MAX_MEDIA_NESTING_DEPTH => {}
            "media" if is_active_media_query(prelude, self.media) => self.rules(block, inner)?,
            "supports" if is_active_supports_query(prelude, self.limits, 0) => {
                self.rules(block, inner)?;
            }
            "layer" => {
                inner.layer = self.layer(prelude, place);
                self.rules(block, inner)?;
            }
            "container" => {
                if let Some(query) = self.container_query(prelude, place) {
                    inner.container = Some(query);
                    self.rules(block, inner)?;
                }
            }
            "keyframes" | "-webkit-keyframes" => {
                let parsed = parse_keyframes_rule(
                    prelude,
                    block,
                    self.limits,
                    &mut self.keyframes_budget,
                    &mut self.unknown_seen,
                );
                if let Some(Some(rule)) = self.unless_dropped(parsed)? {
                    self.sheet.keyframes.push(rule);
                }
            }
            "font-face" => {
                let parsed = parse_font_face_rule(block, self.limits, &mut self.font_face_budget);
                if let Some(Some(rule)) = self.unless_dropped(parsed)? {
                    self.sheet.font_faces.push(rule);
                }
            }
            "property" => self.property(prelude, block)?,
            _ => {}
        }
        Ok(after_block)
    }

    /// Reads an `@property` rule. One without `syntax` or `inherits`, or without an initial
    /// value that stands on its own, is left out.
    fn property(&mut self, prelude: &str, block: &str) -> Result<(), LumenError> {
        let name = prelude.trim();
        let valid = name.len() > 2
            && name.starts_with("--")
            && !name.contains(|c: char| c.is_whitespace() || c == ',')
            && name.len() <= self.limits.max_string_bytes;
        if !valid {
            return Ok(());
        }
        let (mut syntax, mut inherits, mut initial) = (None, None, None);
        for part in split_top_level_semicolons(block) {
            let Some((descriptor, value)) = part.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match descriptor.trim().to_ascii_lowercase().as_str() {
                "syntax" => syntax = Some(value.trim_matches(['"', '\'']).trim()),
                "inherits" => inherits = value.to_ascii_lowercase().parse::<bool>().ok(),
                "initial-value" => initial = Some(value),
                _ => {}
            }
        }
        let (Some(syntax), Some(inherits)) = (syntax, inherits) else {
            return Ok(());
        };
        let usable = match initial {
            None => syntax == "*",
            Some(value) => {
                value.len() <= self.limits.max_string_bytes
                    && !crate::cascade::contains_var_call(value)
            }
        };
        if !usable {
            return Ok(());
        }
        self.rule_budget.step().map_err(limit_error)?;
        self.sheet.registered.push(RegisteredProperty {
            name: name.to_owned(),
            inherits,
            initial: initial.map(str::to_owned),
        });
        Ok(())
    }

    /// Stores the `@container` prelude `[<name>] <condition>` and gives its index. `None`
    /// when it is malformed or too long, or the sheet already has as many queries as rules
    /// are allowed: the rules inside are then left out.
    fn container_query(&mut self, prelude: &str, place: Place<'_>) -> Option<u32> {
        let prelude = prelude.trim();
        if prelude.len() > self.limits.max_string_bytes
            || self.sheet.container_queries.len() >= self.limits.max_css_rules
        {
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Css,
                "CSS_CONTAINER_QUERY_LIMIT",
                format!(
                    "@container rule left out: its condition is {} bytes (limit {}) or the sheet                      has {} container queries (limit {})",
                    prelude.len(),
                    self.limits.max_string_bytes,
                    self.sheet.container_queries.len(),
                    self.limits.max_css_rules
                ),
            );
            return None;
        }
        let first_end = prelude
            .find(|c: char| c.is_ascii_whitespace() || c == '(')
            .unwrap_or(prelude.len());
        let first = &prelude[..first_end];
        let is_name = !first.is_empty()
            && !first.eq_ignore_ascii_case("not")
            && !prelude[first_end..].starts_with('(')
            && first
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            && !first.starts_with(|c: char| c.is_ascii_digit());
        let (name, condition) = if is_name {
            // Names are case-sensitive, as in `container-name`.
            if ["none", "and", "or"]
                .iter()
                .any(|reserved| first.eq_ignore_ascii_case(reserved))
            {
                return None;
            }
            (Some(Box::from(first)), prelude[first_end..].trim())
        } else {
            (None, prelude)
        };
        if condition.is_empty() {
            return None;
        }
        let index = u32::try_from(self.sheet.container_queries.len()).ok()?;
        self.sheet.container_queries.push(ContainerQuery {
            name,
            condition: condition.to_ascii_lowercase().into_boxed_str(),
            parent: place.container,
        });
        Some(index)
    }

    /// The index of the layer `name` inside the layer of `place`, in the order layers are first
    /// named. An empty name makes a layer nothing else can add to.
    fn layer(&mut self, name: &str, place: Place<'_>) -> Option<usize> {
        let name = name.trim();
        let own = if name.is_empty() {
            self.anonymous_layers += 1;
            format!("{ANONYMOUS_LAYER}{}", self.anonymous_layers)
        } else {
            name.to_string()
        };
        let full = match place.layer.and_then(|index| self.sheet.layers.get(index)) {
            Some(outer) => format!("{outer}.{own}"),
            None => own,
        };
        if let Some(known) = self.sheet.layers.iter().position(|layer| *layer == full) {
            return Some(known);
        }
        // More layers than rules are allowed can hold nothing.
        if self.sheet.layers.len() >= self.limits.max_css_rules {
            return None;
        }
        self.sheet.layers.push(full);
        Some(self.sheet.layers.len() - 1)
    }
}

fn is_custom_property(prelude: &str) -> bool {
    prelude.starts_with("--")
        && prelude
            .split_once(':')
            .is_some_and(|(name, _)| !name.trim_end().contains(char::is_whitespace))
}

/// Writes the parent selector list into a nested one: `&` stands for the parent, and a selector
/// without it describes a descendant. `None` when the result passes `most` bytes.
fn nest_selector(parent: &str, nested: &str, most: usize) -> Option<String> {
    let parts = split_selector_list(parent);
    // One selector can be written in place of a leading `&`; a list needs `:is()`, which also
    // gives every match the specificity of the list's most specific selector.
    let simple = parts.len() == 1;
    let list = format!(":is({})", parent.trim());
    let mut out = String::new();
    for (index, raw) in split_selector_list(nested).into_iter().enumerate() {
        let part = raw.trim();
        if index > 0 {
            out.push_str(", ");
        }
        let references = parent_references(part);
        if references.is_empty() {
            out.push_str(if simple { parent.trim() } else { &list });
            out.push(' ');
            out.push_str(part);
        } else {
            let mut from = 0;
            for at in references {
                out.push_str(&part[from..at]);
                out.push_str(if simple && at == 0 {
                    parent.trim()
                } else {
                    &list
                });
                from = at + 1;
                if out.len() > most {
                    return None;
                }
            }
            out.push_str(&part[from..]);
        }
        if out.len() > most {
            return None;
        }
    }
    Some(out)
}

/// The positions of `&` in `selector`, outside strings and escapes.
fn parent_references(selector: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    for (at, ch) in selector.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if quote == Some(ch) {
            quote = None;
        } else if quote.is_some() {
        } else if matches!(ch, '"' | '\'') {
            quote = Some(ch);
        } else if ch == '&' {
            found.push(at);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(css: &str) -> Vec<(String, String)> {
        let sheet = parse_stylesheet(css, &ResourceLimits::strict_for_tests()).unwrap();
        sheet
            .rules
            .iter()
            .map(|rule| {
                let specificity = rule.selectors.iter().map(|s| s.specificity()).max();
                let declared: Vec<_> = rule
                    .declarations
                    .iter()
                    .map(|d| format!("{}:{}", d.property, d.value))
                    .collect();
                (format!("{specificity:?}"), declared.join(";"))
            })
            .collect()
    }

    #[test]
    fn nested_rules_are_the_same_as_the_rules_written_out() {
        let nested = "a { color: red; &:hover { color: blue } .b, > i { width: 1px } \
            @media (min-width: 1px) { height: 2px; .c & { height: 3px } } width: 4px }";
        let flat = "a { color: red } a:hover { color: blue } a .b, a > i { width: 1px } \
            a { height: 2px } .c a { height: 3px } a { width: 4px }";
        assert_eq!(rules(nested), rules(flat));
    }

    #[test]
    fn a_parent_list_gives_nested_rules_its_highest_specificity() {
        let sheet = parse_stylesheet(
            "#x, p { & b { width: 1px } }",
            &ResourceLimits::strict_for_tests(),
        )
        .unwrap();
        let specificity = sheet.rules[0].selectors[0].specificity();
        assert_eq!(specificity, crate::types::Specificity::new(1, 0, 1));
    }

    #[test]
    fn nesting_that_doubles_the_selector_at_each_level_stops_at_the_limit() {
        let css = format!("{}width:1px{}", "&& { ".repeat(40), "}".repeat(40));
        let css = format!("a {{ {css} }}");
        let sheet = parse_stylesheet(&css, &ResourceLimits::strict_for_tests()).unwrap();
        assert!(sheet.rules.is_empty());
    }

    #[test]
    fn ampersands_in_strings_and_custom_property_blocks_are_not_nesting() {
        assert_eq!(
            rules("a { [title='x&y'] { width: 1px } --theme: { color: red }; height: 2px }").len(),
            2
        );
    }

    #[test]
    fn escaped_braces_and_quotes_do_not_end_a_selector() {
        assert_eq!(rules(r".a\{ { width: 1px } .b\' { width: 2px }").len(), 2);
    }

    #[test]
    fn an_invalid_selector_drops_its_whole_rule_only() {
        let found = rules("_:-ms-fullscreen, a { width: 1px } a::-webkit-x, b { width: 2px }");
        assert_eq!(found.len(), 1);
    }
}
