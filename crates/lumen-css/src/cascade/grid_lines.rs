//! The lines items of grids go between: `grid-column`, `grid-row`, their sides and `grid-area`.

use std::num::IntErrorKind;
use std::sync::Arc;

use super::placement::Named;
use super::{set_slot_winner, set_winner, CascadeWinners, CascadedValue, Priority, PropertyId};
use crate::parser::split_top_level_whitespace;
use crate::types::{ComputedStyle, GridLine, GridNamedLines, GridPlacement};

/// The sides, in the order of `grid-area` and of `CascadeWinners::grid_lines`.
const SIDES: [PropertyId; 4] = [
    PropertyId::GridRowStart,
    PropertyId::GridColumnStart,
    PropertyId::GridRowEnd,
    PropertyId::GridColumnEnd,
];

/// What a declaration says about a side.
#[derive(Debug, Clone, PartialEq)]
enum Side {
    Line(GridLine),
    Name(Arc<str>),
}

/// Which sides the property `prop` sets.
fn sides_of(prop: &str) -> Option<&'static [usize]> {
    Some(match prop {
        "grid-area" => &[0, 1, 2, 3],
        "grid-row" => &[0, 2],
        "grid-column" => &[1, 3],
        "grid-row-start" => &[0],
        "grid-column-start" => &[1],
        "grid-row-end" => &[2],
        "grid-column-end" => &[3],
        _ => return None,
    })
}

/// Applies a declaration of one of these properties. Returns whether it is one.
pub(super) fn apply(
    prop: &str,
    val: &str,
    max_span: u16,
    priority: Priority,
    cascade: &mut CascadeWinners,
) -> bool {
    let Some(sides) = sides_of(prop) else {
        return false;
    };
    let Some(values) = parse(val, sides.len(), max_span) else {
        return true;
    };
    for (side, value) in sides.iter().zip(values) {
        let (line, name) = match value {
            Side::Line(line) => (line, None),
            Side::Name(name) => (GridLine::Auto, Some(name)),
        };
        let line = CascadedValue::GridLine(line);
        set_winner(&mut cascade.props, SIDES[*side], priority, line);
        let name = Named::Value(name);
        set_slot_winner(&mut cascade.grid_lines[*side], priority, name);
    }
    true
}

/// Applies `inherit` or `initial` to one of these properties. Returns whether it is one.
pub(super) fn apply_keyword(
    prop: &str,
    keyword: CascadedValue,
    priority: Priority,
    cascade: &mut CascadeWinners,
) -> bool {
    let Some(sides) = sides_of(prop) else {
        return false;
    };
    for side in sides {
        set_winner(&mut cascade.props, SIDES[*side], priority, keyword);
        let name = Named::of_keyword(keyword);
        set_slot_winner(&mut cascade.grid_lines[*side], priority, name);
    }
    true
}

pub(super) fn resolve(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    cascade: &CascadeWinners,
    max_span: u16,
) {
    let line = |side: usize, inherited| match cascade.props[SIDES[side] as usize] {
        Some((_, CascadedValue::Inherit)) => inherited,
        Some((_, CascadedValue::GridLine(GridLine::Span(span)))) => {
            GridLine::Span(span.clamp(1, max_span))
        }
        Some((_, CascadedValue::GridLine(value))) => value,
        _ => GridLine::Auto,
    };
    let name = |side: usize, inherited: &Option<Arc<str>>| match &cascade.grid_lines[side] {
        Some((_, Named::Inherit)) => inherited.clone(),
        Some((_, Named::Value(name))) => name.clone(),
        None => None,
    };
    style.grid_row = GridPlacement {
        start: line(0, parent.grid_row.start),
        end: line(2, parent.grid_row.end),
    };
    style.grid_column = GridPlacement {
        start: line(1, parent.grid_column.start),
        end: line(3, parent.grid_column.end),
    };
    let names = &parent.grid_named_lines;
    style.grid_named_lines = GridNamedLines {
        row: [name(0, &names.row[0]), name(2, &names.row[1])],
        column: [name(1, &names.column[0]), name(3, &names.column[1])],
    };
}

/// The values of `count` sides, given with `/` between them. A side that is left out has the
/// name of the one across from it, or is `auto`.
fn parse(val: &str, count: usize, max_span: u16) -> Option<Vec<Side>> {
    let mut sides = val
        .split('/')
        .map(|part| parse_side(part, max_span))
        .collect::<Option<Vec<Side>>>()?;
    if sides.len() > count {
        return None;
    }
    while sides.len() < count {
        // Of the four sides of an area, the column's start follows the row's, and the ends
        // follow the starts.
        let across = sides.len().saturating_sub(2);
        sides.push(match &sides[across] {
            name @ Side::Name(_) => name.clone(),
            Side::Line(_) => Side::Line(GridLine::Auto),
        });
    }
    Some(sides)
}

fn parse_side(text: &str, max_span: u16) -> Option<Side> {
    let line = match split_top_level_whitespace(text)[..] {
        [auto] if auto.eq_ignore_ascii_case("auto") => GridLine::Auto,
        [name] if is_name(name) => return Some(Side::Name(Arc::from(name))),
        [number] => GridLine::Line(parse_number(number)?),
        [span, count] | [count, span] if span.eq_ignore_ascii_case("span") => {
            GridLine::Span(parse_span(count, max_span)?)
        }
        // Lines with the same name are not told apart: the first one is taken.
        [name, number] if is_name(name) && parse_number(number).is_some() => {
            return Some(Side::Name(Arc::from(name)));
        }
        [number, name] if is_name(name) && parse_number(number).is_some() => {
            return Some(Side::Name(Arc::from(name)));
        }
        _ => return None,
    };
    Some(Side::Line(line))
}

/// Whether `text` can name a line or an area.
pub(super) fn is_name(text: &str) -> bool {
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii();
    text.chars().next().is_some_and(|c| !c.is_ascii_digit())
        && text.chars().all(allowed)
        && !text.eq_ignore_ascii_case("auto")
        && !text.eq_ignore_ascii_case("span")
        && text.parse::<f64>().is_err()
}

fn parse_number(text: &str) -> Option<i32> {
    match text.parse::<i32>() {
        Ok(0) => None,
        Ok(number) => Some(number),
        Err(err) => match err.kind() {
            IntErrorKind::PosOverflow => Some(i32::MAX),
            IntErrorKind::NegOverflow => Some(i32::MIN),
            _ => None,
        },
    }
}

fn parse_span(text: &str, max_span: u16) -> Option<u16> {
    let digits = text.strip_prefix('+').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match digits.parse::<u32>() {
        Ok(0) => None,
        Ok(count) => Some(count.clamp(1, u32::from(max_span)) as u16),
        Err(_) => Some(max_span),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> Side {
        Side::Name(Arc::from(text))
    }

    #[test]
    fn sides_left_out_take_the_name_across() {
        let auto = Side::Line(GridLine::Auto);
        let line = |number| Side::Line(GridLine::Line(number));
        assert_eq!(parse("main", 4, 9), Some(vec![name("main"); 4]));
        assert_eq!(parse("main", 2, 9), Some(vec![name("main"); 2]));
        assert_eq!(parse("1 / -1", 2, 9), Some(vec![line(1), line(-1)]));
        assert_eq!(
            parse("2 / side", 4, 9),
            Some(vec![line(2), name("side"), auto.clone(), name("side")])
        );
        assert_eq!(parse("3", 2, 9), Some(vec![line(3), auto]));
        assert_eq!(parse("col 2", 1, 9), Some(vec![name("col")]));
    }

    #[test]
    fn spans_on_both_sides_are_valid() {
        // CSS Grid keeps both; layout ignores the end span.
        let span = |n| Side::Line(GridLine::Span(n));
        assert_eq!(
            parse("span 12/span 12", 2, 16),
            Some(vec![span(12), span(12)])
        );
        assert_eq!(parse("span 1 / span 2", 2, 9), Some(vec![span(1), span(2)]));
    }

    #[test]
    fn malformed_sides_are_not_valid() {
        for text in ["", "0", "1 / 2 / 3", "span 0", "a b", "1 /"] {
            assert!(parse(text, 2, 9).is_none(), "{text}");
        }
        assert_eq!(parse_span("99999999999", 9), Some(9));
    }

    #[test]
    fn names_are_not_numbers_or_keywords() {
        assert!(is_name("main-2") && is_name("-"));
        for text in ["2", "auto", "span", "-1", "a b", ""] {
            assert!(!is_name(text), "{text}");
        }
    }
}
