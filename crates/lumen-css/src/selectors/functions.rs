//! Reads pseudo-classes and pseudo-elements, with the selector lists inside them.

use super::parse::{
    is_css_whitespace, limit_error, parse_complex, parse_nth_child, split_top_level_commas,
};
use super::*;

/// Pseudo-classes of states no element of Lumen is ever in.
const NEVER: &[&str] = &[
    "-webkit-autofill",
    "-webkit-full-screen",
    "active-view-transition",
    "autofill",
    "blank",
    "buffering",
    "current",
    "fullscreen",
    "future",
    "in-range",
    "indeterminate",
    "modal",
    "muted",
    "out-of-range",
    "past",
    "paused",
    "picture-in-picture",
    "playing",
    "popover-open",
    "seeking",
    "stalled",
    "target",
    "target-current",
    "target-within",
    "user-invalid",
    "user-valid",
    "visited",
    "volume-locked",
];

/// Pseudo-elements Lumen knows but does not draw.
const UNDRAWN: &[&str] = &[
    "backdrop",
    "checkmark",
    "column",
    "cue",
    "cue-region",
    "details-content",
    "file-selector-button",
    "first-letter",
    "first-line",
    "grammar-error",
    "highlight",
    "marker",
    "part",
    "picker",
    "picker-icon",
    "scroll-button",
    "scroll-marker",
    "scroll-marker-group",
    "selection",
    "spelling-error",
    "target-text",
    "view-transition",
    "view-transition-group",
    "view-transition-image-pair",
    "view-transition-new",
    "view-transition-old",
];

/// Pseudo-elements that may be written with one colon.
pub(super) const ONE_COLON_ELEMENTS: &[&str] = &["after", "before", "first-letter", "first-line"];

/// Reads the functional parts of a selector `nesting_depth` functions deep.
#[derive(Clone, Copy)]
pub(super) struct Functions<'l> {
    pub limits: &'l ResourceLimits,
    pub nesting_depth: usize,
}

/// How the list inside a functional pseudo-class is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// One invalid selector makes the whole list invalid.
    Strict,
    /// Invalid selectors are left out (`:is()`, `:where()`).
    Forgiving,
    /// Strict, and each selector may start with a combinator (`:has(> img)`).
    Relative,
}

impl Functions<'_> {
    /// Adds `::name` or `::name(argument)`. `false` when there is no such pseudo-element.
    pub(super) fn pseudo_element(
        self,
        compound: &mut CompoundSelector,
        name: &str,
        argument: Option<&str>,
    ) -> Result<bool, LumenError> {
        match (name, argument) {
            ("before" | "after", None) => {
                if compound.pseudo_element.is_some() {
                    compound.unmatchable = true;
                } else if name == "before" {
                    compound.pseudo_element = Some(PseudoElement::Before);
                } else {
                    compound.pseudo_element = Some(PseudoElement::After);
                }
            }
            ("placeholder" | "-webkit-input-placeholder", None) => {
                if compound.pseudo_element.is_some() {
                    compound.unmatchable = true;
                }
                compound.pseudo_element = Some(PseudoElement::Placeholder);
            }
            ("slotted", Some(inner)) => {
                let Some(list) = self.list(inner, Reading::Strict)? else {
                    return Ok(false);
                };
                compound.slotted = Some(list);
            }
            ("part", Some(inner)) => {
                let names: Vec<String> =
                    inner.split_ascii_whitespace().map(str::to_owned).collect();
                let valid = |name: &String| {
                    name.chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii())
                };
                if names.is_empty() || !names.iter().all(valid) {
                    return Ok(false);
                }
                if compound.part.is_some() || compound.pseudo_element.is_some() {
                    compound.unmatchable = true;
                }
                compound.part = Some(names);
            }
            _ if name.starts_with("-webkit-") || UNDRAWN.contains(&name) => {
                compound.unmatchable = true;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Adds `:name` or `:name(argument)`. `false` when there is no such pseudo-class or its
    /// argument is invalid.
    pub(super) fn pseudo_class(
        self,
        compound: &mut CompoundSelector,
        name: &str,
        argument: Option<&str>,
    ) -> Result<bool, LumenError> {
        if let Some(inner) = argument {
            let Some(pseudo) = self.function(name, inner)? else {
                return Ok(false);
            };
            compound.pseudo_classes.push(pseudo);
            return Ok(true);
        }
        let pseudo = match name {
            "root" => {
                compound.is_root = true;
                return Ok(true);
            }
            "host" => PseudoClass::Host(Vec::new()),
            "first-child" => PseudoClass::FirstChild,
            "last-child" => PseudoClass::LastChild,
            "only-child" => PseudoClass::OnlyChild,
            "first-of-type" => only_of_type(false),
            "last-of-type" => only_of_type(true),
            "only-of-type" => PseudoClass::Not(vec![
                // Not the only one: another of the type comes before or after it.
                other_of_type(false),
                other_of_type(true),
            ]),
            "empty" => PseudoClass::Empty,
            "focus" | "focus-visible" => PseudoClass::Focus,
            "focus-within" => PseudoClass::FocusWithin,
            "hover" => PseudoClass::Hover,
            "active" => PseudoClass::Active,
            "checked" | "default" => PseudoClass::Checked,
            "disabled" => PseudoClass::Disabled,
            "enabled" => PseudoClass::Enabled,
            "required" => PseudoClass::Required,
            "optional" => PseudoClass::Optional,
            "read-only" => PseudoClass::ReadOnly,
            "read-write" => PseudoClass::ReadWrite,
            "placeholder-shown" => PseudoClass::PlaceholderShown,
            "valid" => PseudoClass::Valid,
            "invalid" => PseudoClass::Invalid,
            "open" => PseudoClass::Open,
            "scope" => PseudoClass::Scope,
            // Scripts have run when Lumen draws, so no element waits for its definition.
            "defined" => PseudoClass::Always,
            "link" | "any-link" | "-webkit-any-link" => PseudoClass::AnyLink,
            _ if NEVER.contains(&name) => PseudoClass::Never,
            _ => return Ok(false),
        };
        compound.pseudo_classes.push(pseudo);
        Ok(true)
    }

    fn function(self, name: &str, inner: &str) -> Result<Option<PseudoClass>, LumenError> {
        Ok(match name {
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                let of_type = name.ends_with("of-type");
                let (position, of) = match split_nth_of(inner) {
                    Some(_) if of_type => return Ok(None),
                    Some((position, list)) => match self.list(list, Reading::Strict)? {
                        Some(of) => (position, of),
                        None => return Ok(None),
                    },
                    None => (inner, Vec::new()),
                };
                parse_nth_child(position).map(|(a, b)| {
                    PseudoClass::Nth(Box::new(Nth {
                        a,
                        b,
                        of_type,
                        from_end: name.starts_with("nth-last"),
                        of,
                    }))
                })
            }
            "not" => self.list(inner, Reading::Strict)?.map(PseudoClass::Not),
            "is" | "matches" | "-webkit-any" => {
                self.list(inner, Reading::Forgiving)?.map(PseudoClass::Is)
            }
            "where" => self
                .list(inner, Reading::Forgiving)?
                .map(PseudoClass::Where),
            "has" => self.list(inner, Reading::Relative)?.map(PseudoClass::Has),
            "host" => self.list(inner, Reading::Strict)?.map(PseudoClass::Host),
            "host-context" => self
                .list(inner, Reading::Strict)?
                .map(PseudoClass::HostContext),
            "lang" => {
                let ranges: Vec<String> = inner
                    .split(',')
                    .map(|range| range.trim().trim_matches(['"', '\'']).to_string())
                    .collect();
                ranges
                    .iter()
                    .all(|range| !range.is_empty())
                    .then_some(PseudoClass::Lang(ranges))
            }
            "dir" => Some(PseudoClass::Dir {
                rtl: inner.trim().eq_ignore_ascii_case("rtl"),
            }),
            "state" | "active-view-transition-type" => Some(PseudoClass::Never),
            _ => None,
        })
    }

    /// Reads the selector list of a functional pseudo-class; `None` when it is invalid.
    fn list(self, inner: &str, reading: Reading) -> Result<Option<Vec<Selector>>, LumenError> {
        let limits = self.limits;
        let next_depth = self.nesting_depth.saturating_add(1);
        check_limit(
            LimitKind::SelectorNestingDepth,
            next_depth,
            limits.max_selector_nesting_depth,
        )
        .map_err(limit_error)?;
        if inner.trim().is_empty() {
            return Ok(None);
        }
        let forgiving = reading == Reading::Forgiving;
        let raw_parts = split_top_level_commas(inner);
        let mut budget =
            BudgetCounter::new(LimitKind::SelectorsPerRule, limits.max_selectors_per_rule);
        let mut selectors = Vec::with_capacity(raw_parts.len());
        for raw in raw_parts {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                if forgiving {
                    continue;
                }
                return Ok(None);
            }
            budget.step().map_err(limit_error)?;
            check_limit(
                LimitKind::StringBytes,
                trimmed.len(),
                limits.max_string_bytes,
            )
            .map_err(limit_error)?;
            let relative = reading == Reading::Relative;
            let usable = parse_complex(trimmed, limits, next_depth, relative)?.filter(|sel| {
                sel.pseudo_element.is_none() && sel.parts.iter().all(|p| !p.compound.unmatchable)
            });
            match usable {
                Some(selector) => selectors.push(selector),
                None if forgiving => {}
                None => return Ok(None),
            }
        }
        Ok((forgiving || !selectors.is_empty()).then_some(selectors))
    }
}

/// `:first-of-type`, or `:last-of-type` counting `from_end`.
fn only_of_type(from_end: bool) -> PseudoClass {
    PseudoClass::Nth(Box::new(Nth {
        a: 0,
        b: 1,
        of_type: true,
        from_end,
        of: Vec::new(),
    }))
}

/// An element with another of its type before it, or after it counting `from_end`. An element
/// without a parent element also matches: structural pseudo-classes never pick it.
fn other_of_type(from_end: bool) -> Selector {
    let first = Selector::from_pseudo_class(only_of_type(from_end));
    Selector::from_pseudo_class(PseudoClass::Not(vec![first]))
}

/// Splits `2n+1 of .item` into its position and its selector list.
fn split_nth_of(inner: &str) -> Option<(&str, &str)> {
    let lower = inner.to_ascii_lowercase();
    let (at, _) = lower.match_indices("of").find(|(at, _)| {
        lower[..*at].ends_with(is_css_whitespace)
            && lower[at + 2..].starts_with(|ch| is_css_whitespace(ch) || ".#:[*".contains(ch))
    })?;
    Some((&inner[..at], &inner[at + 2..]))
}
