//! How boxes are aligned and placed in flex and grid containers: `align-*`, `justify-*`,
//! `place-*`, `order`, and the properties of grids.

use std::sync::Arc;

use lumen_limits::ResourceLimits;

use super::{
    grid_lines, grid_shorthand, grid_tracks, set_slot_winner, set_winner, CascadeWinners,
    CascadedValue, Priority, PropertyId,
};
use crate::parser::split_top_level_whitespace;
use crate::types::{AlignItems, ComputedStyle, GridArea, GridAreas, GridAutoFlow, JustifyContent};

/// `grid-template-areas` or the name of a line; `None` is the initial value.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Named<T> {
    Inherit,
    Value(Option<T>),
}

impl<T> Named<T> {
    /// The value for `inherit`, or else for `initial`.
    pub(super) fn of_keyword(keyword: CascadedValue) -> Self {
        if matches!(keyword, CascadedValue::Inherit) {
            Self::Inherit
        } else {
            Self::Value(None)
        }
    }
}

/// Applies a declaration of one of the properties of this module. Returns whether it is one.
pub(super) fn apply(
    prop: &str,
    val: &str,
    limits: &ResourceLimits,
    limit_logged: &mut bool,
    priority: Priority,
    cascade: &mut CascadeWinners,
) -> bool {
    let max_span = u16::try_from(limits.max_grid_tracks)
        .unwrap_or(u16::MAX)
        .max(1);
    if grid_lines::apply(prop, val, max_span, priority, cascade)
        || grid_tracks::apply(prop, val, limits, limit_logged, priority, cascade)
    {
        return true;
    }
    if matches!(prop, "grid" | "grid-template") {
        for (longer, value) in grid_shorthand::expand(prop, val).unwrap_or_default() {
            apply(longer, &value, limits, limit_logged, priority, cascade);
        }
        return true;
    }
    let winners = &mut cascade.props;
    let lower = val.to_ascii_lowercase();
    let mut set = |property, value: Option<CascadedValue>| {
        if let Some(value) = value {
            set_winner(winners, property, priority, value);
        }
    };
    let items = |text: &str| parse_alignment(text).map(CascadedValue::AlignItems);
    let own = |text: &str| match text {
        "auto" => Some(CascadedValue::AlignSelf(None)),
        _ => parse_alignment(text).map(|value| CascadedValue::AlignSelf(Some(value))),
    };
    let content = |text: &str| parse_distribution(text).map(CascadedValue::JustifyContent);
    match prop {
        "align-items" => set(PropertyId::AlignItems, items(&lower)),
        "justify-items" => set(PropertyId::JustifyItems, items(&lower)),
        "align-self" => set(PropertyId::AlignSelf, own(&lower)),
        "justify-self" => set(PropertyId::JustifySelf, own(&lower)),
        "justify-content" => set(PropertyId::JustifyContent, content(&lower)),
        "align-content" => set(PropertyId::AlignContent, content(&lower)),
        "place-items" => {
            if let Some((align, justify)) = pair(&lower) {
                set(PropertyId::AlignItems, items(align));
                set(PropertyId::JustifyItems, items(justify));
            }
        }
        "place-self" => {
            if let Some((align, justify)) = pair(&lower) {
                set(PropertyId::AlignSelf, own(align));
                set(PropertyId::JustifySelf, own(justify));
            }
        }
        "place-content" => {
            if let Some((align, justify)) = pair(&lower) {
                set(PropertyId::AlignContent, content(align));
                set(PropertyId::JustifyContent, content(justify));
            }
        }
        "order" => set(
            PropertyId::Order,
            lower.parse().ok().map(CascadedValue::Order),
        ),
        "grid-auto-flow" => set(
            PropertyId::GridAutoFlow,
            parse_auto_flow(&lower).map(CascadedValue::GridAutoFlow),
        ),
        "grid-template-areas" => {
            if let Some(areas) = parse_areas(val, limits.max_grid_tracks) {
                let value = Named::Value(areas.map(Arc::new));
                set_slot_winner(&mut cascade.grid_template_areas, priority, value);
            }
        }
        _ => return false,
    }
    true
}

/// Applies `inherit` (or, when `inherit` is false, `initial`) to a property of this module.
pub(super) fn apply_keyword(
    prop: &str,
    keyword: CascadedValue,
    priority: Priority,
    cascade: &mut CascadeWinners,
) -> bool {
    if grid_lines::apply_keyword(prop, keyword, priority, cascade)
        || grid_tracks::apply_keyword(prop, keyword, priority, cascade)
    {
        return true;
    }
    if matches!(prop, "grid" | "grid-template") {
        let template: &[&str] = &[
            "grid-template-rows",
            "grid-template-columns",
            "grid-template-areas",
        ];
        let automatic: &[&str] = &["grid-auto-rows", "grid-auto-columns", "grid-auto-flow"];
        let others = if prop == "grid" { automatic } else { &[] };
        for longer in template.iter().chain(others) {
            apply_keyword(longer, keyword, priority, cascade);
        }
        return true;
    }
    let properties: &[PropertyId] = match prop {
        "align-items" => &[PropertyId::AlignItems],
        "justify-items" => &[PropertyId::JustifyItems],
        "align-self" => &[PropertyId::AlignSelf],
        "justify-self" => &[PropertyId::JustifySelf],
        "justify-content" => &[PropertyId::JustifyContent],
        "align-content" => &[PropertyId::AlignContent],
        "place-content" => &[PropertyId::AlignContent, PropertyId::JustifyContent],
        "place-items" => &[PropertyId::AlignItems, PropertyId::JustifyItems],
        "place-self" => &[PropertyId::AlignSelf, PropertyId::JustifySelf],
        "order" => &[PropertyId::Order],
        "grid-auto-flow" => &[PropertyId::GridAutoFlow],
        "grid-template-areas" => &[],
        _ => return false,
    };
    for property in properties {
        set_winner(&mut cascade.props, *property, priority, keyword);
    }
    if prop == "grid-template-areas" {
        let value = Named::of_keyword(keyword);
        set_slot_winner(&mut cascade.grid_template_areas, priority, value);
    }
    true
}

/// Gives `style` the winning values of the properties of this module.
pub(super) fn resolve(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    cascade: &CascadeWinners,
    max_span: u16,
) {
    let winners = &cascade.props;
    let winner = |property: PropertyId| winners[property as usize].map(|(_, value)| value);
    let items = |property, inherited, initial| match winner(property) {
        Some(CascadedValue::Inherit) => inherited,
        Some(CascadedValue::AlignItems(value)) => value,
        _ => initial,
    };
    let own = |property, inherited| match winner(property) {
        Some(CascadedValue::Inherit) => inherited,
        Some(CascadedValue::AlignSelf(value)) => value,
        _ => None,
    };
    style.align_items = items(
        PropertyId::AlignItems,
        parent.align_items,
        AlignItems::Stretch,
    );
    style.justify_items = items(
        PropertyId::JustifyItems,
        parent.justify_items,
        AlignItems::Stretch,
    );
    style.align_self = own(PropertyId::AlignSelf, parent.align_self);
    style.justify_self = own(PropertyId::JustifySelf, parent.justify_self);
    let content = |property, inherited| match winner(property) {
        Some(CascadedValue::Inherit) => inherited,
        Some(CascadedValue::JustifyContent(value)) => value,
        _ => JustifyContent::Normal,
    };
    style.justify_content = content(PropertyId::JustifyContent, parent.justify_content);
    style.align_content = content(PropertyId::AlignContent, parent.align_content);
    style.order = match winner(PropertyId::Order) {
        Some(CascadedValue::Inherit) => parent.order,
        Some(CascadedValue::Order(value)) => value,
        _ => 0,
    };
    style.grid_auto_flow = match winner(PropertyId::GridAutoFlow) {
        Some(CascadedValue::Inherit) => parent.grid_auto_flow,
        Some(CascadedValue::GridAutoFlow(value)) => value,
        _ => GridAutoFlow::default(),
    };
    grid_lines::resolve(style, parent, cascade, max_span);
    style.grid_template_areas = match &cascade.grid_template_areas {
        Some((_, Named::Inherit)) => parent.grid_template_areas.clone(),
        Some((_, Named::Value(areas))) => areas.clone(),
        None => None,
    };
}

/// The two values of `place-*`; one value stands for both.
fn pair(text: &str) -> Option<(&str, &str)> {
    match split_top_level_whitespace(text)[..] {
        [one] => Some((one, one)),
        [first, second] => Some((first, second)),
        _ => None,
    }
}

fn parse_alignment(text: &str) -> Option<AlignItems> {
    let text = text
        .trim_start_matches("safe ")
        .trim_start_matches("unsafe ")
        .trim();
    match text {
        "stretch" | "normal" => Some(AlignItems::Stretch),
        // Baselines are not computed; their boxes start at the same edge.
        "flex-start" | "start" | "self-start" | "left" | "baseline" | "first baseline" => {
            Some(AlignItems::FlexStart)
        }
        "center" => Some(AlignItems::Center),
        "flex-end" | "end" | "self-end" | "right" | "last baseline" => Some(AlignItems::FlexEnd),
        _ => None,
    }
}

fn parse_distribution(text: &str) -> Option<JustifyContent> {
    let text = text
        .trim_start_matches("safe ")
        .trim_start_matches("unsafe ")
        .trim();
    match text {
        "normal" | "stretch" => Some(JustifyContent::Normal),
        "flex-start" | "start" | "left" | "baseline" => Some(JustifyContent::FlexStart),
        "center" => Some(JustifyContent::Center),
        "flex-end" | "end" | "right" => Some(JustifyContent::FlexEnd),
        "space-between" => Some(JustifyContent::SpaceBetween),
        "space-around" => Some(JustifyContent::SpaceAround),
        "space-evenly" => Some(JustifyContent::SpaceEvenly),
        _ => None,
    }
}

fn parse_auto_flow(text: &str) -> Option<GridAutoFlow> {
    let mut flow = GridAutoFlow::default();
    for word in text.split_whitespace() {
        match word {
            "row" => {}
            "column" => flow.column = true,
            "dense" => flow.dense = true,
            _ => return None,
        }
    }
    (!text.trim().is_empty()).then_some(flow)
}

/// The areas of `"head head" "side main"`. `Some(None)` is `none`; `None` is not valid.
fn parse_areas(val: &str, max_tracks: usize) -> Option<Option<GridAreas>> {
    if val.trim().eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let mut result = GridAreas::default();
    for text in split_top_level_whitespace(val) {
        let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let row = text.strip_prefix(quote)?.strip_suffix(quote)?;
        let cells: Vec<&str> = row.split_whitespace().collect();
        if cells.is_empty()
            || (result.rows > 0 && cells.len() != result.columns)
            || cells.len() > max_tracks
            || result.rows >= max_tracks
        {
            return None;
        }
        result.columns = cells.len();
        for (column, name) in cells.into_iter().enumerate() {
            if name.chars().all(|c| c == '.') {
                continue;
            }
            match result.areas.iter_mut().find(|area| &*area.name == name) {
                Some(area) => {
                    area.columns.start = area.columns.start.min(column);
                    area.columns.end = area.columns.end.max(column + 1);
                    area.rows.end = result.rows + 1;
                }
                None => result.areas.push(GridArea {
                    name: Arc::from(name),
                    rows: result.rows..result.rows + 1,
                    columns: column..column + 1,
                }),
            }
        }
        result.rows += 1;
    }
    (result.rows > 0).then_some(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_span_the_cells_with_their_name() {
        let areas = parse_areas("\"head head\" 'side main' \". main\"", 16)
            .unwrap()
            .unwrap();
        assert_eq!((areas.rows, areas.columns), (3, 2));
        let find = |name: &str| areas.find(name).unwrap();
        assert_eq!(find("head").columns, 0..2);
        assert_eq!(find("main").rows, 1..3);
        assert_eq!(find("main").columns, 1..2);
        assert!(areas.find(".").is_none());
    }

    #[test]
    fn malformed_areas_are_not_valid() {
        for value in ["", "a b", "\"a b\" \"c\"", "\"\"", "\"a", "\"a b c\""] {
            assert!(parse_areas(value, 2).is_none(), "{value}");
        }
        assert_eq!(parse_areas("none", 2), Some(None));
    }

    #[test]
    fn alignments_have_aliases() {
        assert_eq!(parse_alignment("safe center"), Some(AlignItems::Center));
        assert_eq!(parse_alignment("normal"), Some(AlignItems::Stretch));
        assert_eq!(parse_alignment("middle"), None);
        assert_eq!(pair("center"), Some(("center", "center")));
        assert_eq!(pair("a b c"), None);
        assert!(parse_auto_flow("column dense").is_some_and(|f| f.column && f.dense));
        assert!(parse_auto_flow("").is_none());
    }
}
