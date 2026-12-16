//! Where the items of a grid go: lines, spans, named areas and automatic placement.

use std::ops::Range;
use std::sync::Arc;

use lumen_css::{ComputedStyle, GridLine, GridLineNames, GridPlacement};

use crate::tree::BudgetTracker;

/// The tracks an item covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cell {
    pub rows: Range<usize>,
    pub columns: Range<usize>,
}

#[derive(Debug, Default)]
pub(crate) struct Placed {
    /// The cells of the items, in their order. Shorter than the items when the budget ran out.
    pub cells: Vec<Cell>,
    pub columns: usize,
}

/// What an item says about one axis: its first track, if it names one, and how many it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wanted {
    start: Option<usize>,
    span: usize,
}

impl Wanted {
    const ONE: Self = Self {
        start: None,
        span: 1,
    };

    /// Lines count from the end when they are negative; the ones before the grid are its first.
    fn resolve(placement: GridPlacement, explicit: usize, budget: &mut BudgetTracker) -> Self {
        let max = budget.max_grid_tracks().max(1);
        let line = |line: i32| {
            let index = usize::try_from(line.unsigned_abs()).unwrap_or(usize::MAX);
            if line > 0 {
                index - 1
            } else {
                (explicit + 1).saturating_sub(index)
            }
        };
        let (start, span) = match (placement.start, placement.end) {
            (GridLine::Line(start), GridLine::Line(end)) => {
                let (start, end) = (line(start), line(end));
                (Some(start.min(end)), start.abs_diff(end).max(1))
            }
            (GridLine::Line(start), GridLine::Span(span)) => (Some(line(start)), usize::from(span)),
            (GridLine::Line(start), GridLine::Auto) => (Some(line(start)), 1),
            (GridLine::Span(span), GridLine::Line(end)) => {
                let span = usize::from(span);
                (Some(line(end).saturating_sub(span)), span)
            }
            (GridLine::Auto, GridLine::Line(end)) => (Some(line(end).saturating_sub(1)), 1),
            (GridLine::Span(span), _) | (GridLine::Auto, GridLine::Span(span)) => {
                (None, usize::from(span))
            }
            (GridLine::Auto, GridLine::Auto) => (None, 1),
        };
        let start = start.map(|start| {
            if start >= max {
                budget.check_grid_tracks(start.saturating_add(1));
            }
            start.min(max - 1)
        });
        let room = max - start.unwrap_or(0);
        if span > room {
            budget.check_grid_tracks(start.unwrap_or(0).saturating_add(span));
        }
        Self {
            start,
            span: span.clamp(1, room),
        }
    }
}

/// The lines of one axis that have a name.
struct Named<'a> {
    /// Of `grid-template-areas`.
    areas: Vec<(&'a str, &'a Range<usize>)>,
    lines: &'a [(Arc<str>, usize)],
    /// The lines after `repeated` are `added` tracks further than the template says: the ones
    /// `repeat(auto-fill, …)` adds.
    repeated: usize,
    added: usize,
}

impl Named<'_> {
    fn line(&self, name: &str) -> Option<usize> {
        let (_, line) = self.lines.iter().find(|(held, _)| **held == *name)?;
        let added = if *line >= self.repeated {
            self.added
        } else {
            0
        };
        Some(line + added)
    }

    /// The line a side called `name` is at: the side of an area, or a line.
    fn side(&self, name: &str, end: bool) -> Option<usize> {
        let of_area = |name: &str, end: bool| {
            let (_, tracks) = self.areas.iter().find(|(held, _)| *held == name)?;
            Some(if end { tracks.end } else { tracks.start })
        };
        of_area(name, end)
            .or_else(|| self.line(&format!("{name}{}", if end { "-end" } else { "-start" })))
            .or_else(|| self.line(name))
            .or_else(|| of_area(name.strip_suffix("-start")?, false))
            .or_else(|| of_area(name.strip_suffix("-end")?, true))
    }

    /// `placement` with the sides that have a name at their lines.
    fn place(&self, placement: GridPlacement, names: &[Option<Arc<str>>; 2]) -> GridPlacement {
        let side = |line, name: &Option<Arc<str>>, end| {
            let found = name.as_deref().and_then(|name| self.side(name, end));
            found.map_or(line, |line| {
                GridLine::Line(i32::try_from(line).map_or(i32::MAX, |line| line.saturating_add(1)))
            })
        };
        GridPlacement {
            start: side(placement.start, &names[0], false),
            end: side(placement.end, &names[1], true),
        }
    }
}

/// The cells that are taken, by position along the flow and across it.
#[derive(Default)]
struct Taken(Vec<Vec<bool>>);

impl Taken {
    fn is_free(&self, along: &Range<usize>, across: &Range<usize>) -> bool {
        self.0
            .iter()
            .take(along.end)
            .skip(along.start)
            .all(|line| !line.iter().take(across.end).skip(across.start).any(|t| *t))
    }

    fn take(&mut self, along: &Range<usize>, across: &Range<usize>) {
        if self.0.len() < along.end {
            self.0.resize_with(along.end, Vec::new);
        }
        for line in &mut self.0[along.clone()] {
            if line.len() < across.end {
                line.resize(across.end, false);
            }
            line[across.clone()].fill(true);
        }
    }
}

/// Places `items` (`None` for text) in the grid `style` describes, which has `columns` tracks in
/// its template.
pub(crate) fn place(
    style: &ComputedStyle,
    items: &[Option<&ComputedStyle>],
    columns: usize,
    budget: &mut BudgetTracker,
) -> Placed {
    let max = budget.max_grid_tracks();
    if max == 0 {
        return Placed::default();
    }
    let areas = style.grid_template_areas.as_deref();
    let held = style.grid_template_columns.len();
    let in_template = |names: &'_ GridLineNames| names.clone().unwrap_or_else(|| Arc::from([]));
    let (column_names, row_names) = (
        in_template(&style.grid_column_names),
        in_template(&style.grid_row_names),
    );
    let areas_of = |rows: bool| {
        let all = areas.map_or(&[][..], |areas| &areas.areas);
        let tracks = all
            .iter()
            .map(|area| (&*area.name, if rows { &area.rows } else { &area.columns }));
        tracks.collect::<Vec<_>>()
    };
    let named_columns = Named {
        areas: areas_of(false),
        lines: &column_names,
        repeated: style
            .grid_auto_repeat
            .as_ref()
            .map_or(usize::MAX, |repeat| repeat.tracks.end),
        added: columns.saturating_sub(held),
    };
    let named_rows = Named {
        areas: areas_of(true),
        lines: &row_names,
        repeated: usize::MAX,
        added: 0,
    };
    let columns = columns.max(areas.map_or(0, |areas| areas.columns)).min(max);
    let rows = style
        .grid_template_rows
        .len()
        .max(areas.map_or(0, |areas| areas.rows))
        .min(max);
    let by_column = style.grid_auto_flow.column;

    // Along the flow, then across it: rows and columns, or the other way around.
    let wanted: Vec<(Wanted, Wanted)> = items
        .iter()
        .map(|item| {
            let Some(item) = item else {
                return (Wanted::ONE, Wanted::ONE);
            };
            let names = &item.grid_named_lines;
            let row = named_rows.place(item.grid_row, &names.row);
            let column = named_columns.place(item.grid_column, &names.column);
            let row = Wanted::resolve(row, rows, budget);
            let column = Wanted::resolve(column, columns, budget);
            if by_column {
                (column, row)
            } else {
                (row, column)
            }
        })
        .collect();

    // How many tracks there are across the flow.
    let explicit = if by_column { rows } else { columns };
    let mut breadth = wanted
        .iter()
        .map(|(_, across)| across.start.unwrap_or(0) + across.span)
        .fold(explicit.max(1), usize::max)
        .min(max);

    let mut taken = Taken::default();
    let mut cells: Vec<Option<(Range<usize>, Range<usize>)>> = vec![None; items.len()];
    // Items with both lines go first, then the ones with a line along the flow, then the others.
    for (cell, (along, across)) in cells.iter_mut().zip(&wanted) {
        if let (Some(along_start), Some(across_start)) = (along.start, across.start) {
            let along = along_start..along_start + along.span;
            let across = across_start..across_start + across.span;
            if !budget.try_step() {
                break;
            }
            taken.take(&along, &across);
            *cell = Some((along, across));
        }
    }
    for (cell, (along, across)) in cells.iter_mut().zip(&wanted) {
        if let (Some(start), None) = (along.start, across.start) {
            let along = start..start + along.span;
            let free = (0..=max - across.span).find(|start| {
                budget.try_step() && taken.is_free(&along, &(*start..start + across.span))
            });
            let Some(start) = free else {
                budget.check_grid_tracks(max.saturating_add(1));
                continue;
            };
            let across = start..start + across.span;
            breadth = breadth.max(across.end);
            taken.take(&along, &across);
            *cell = Some((along, across));
        }
    }
    let mut cursor = (0, 0);
    for (cell, (along, across)) in cells.iter_mut().zip(&wanted) {
        if along.start.is_some() {
            continue;
        }
        if style.grid_auto_flow.dense {
            cursor = (0, 0);
        }
        let (mut line, mut from) = cursor;
        if let Some(start) = across.start {
            line += usize::from(start < from);
            from = start;
        }
        let found = loop {
            if line + along.span > max {
                budget.check_grid_tracks(line + along.span);
                break None;
            }
            let last = across.start.unwrap_or(breadth - across.span);
            let lines = line..line + along.span;
            let free = (from..=last).find(|start| {
                budget.try_step() && taken.is_free(&lines, &(*start..start + across.span))
            });
            if let Some(start) = free {
                break Some((lines, start..start + across.span));
            }
            if budget.is_exhausted() {
                break None;
            }
            line += 1;
            from = across.start.unwrap_or(0);
        };
        let Some((along, across)) = found else {
            break;
        };
        cursor = (along.start, across.end);
        taken.take(&along, &across);
        *cell = Some((along, across));
    }

    // An item that did not fit, and the ones after it, are left out.
    let cells: Vec<Cell> = cells
        .into_iter()
        .map_while(|cell| cell)
        .map(|(along, across)| {
            if by_column {
                Cell {
                    rows: across,
                    columns: along,
                }
            } else {
                Cell {
                    rows: along,
                    columns: across,
                }
            }
        })
        .collect();
    let used = cells.iter().map(|cell| cell.columns.end).max().unwrap_or(0);
    Placed {
        columns: columns.max(used).max(1),
        cells,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_css::{compute_styles, parse_stylesheet};
    use lumen_html::parse_html;
    use lumen_limits::ResourceLimits;

    /// Places `<i>` elements with these styles; each is `row,column,rows,columns`.
    fn placed(grid: &str, items: &[&str]) -> Vec<String> {
        let limits = ResourceLimits::strict_for_tests();
        let items: String = items
            .iter()
            .map(|item| format!("<i style=\"{item}\"></i>"))
            .collect();
        let html = format!("<div style='{grid}'>{items}</div>");
        let doc = parse_html(&html, &limits).unwrap().document;
        let sheet = parse_stylesheet("", &limits).unwrap();
        let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
        let of = |tag: &str| {
            doc.elements_by_tag_name(tag)
                .into_iter()
                .map(|node| &styles[node.0 as usize])
                .collect::<Vec<_>>()
        };
        let grid = of("div")[0];
        let items: Vec<_> = of("i").into_iter().map(Some).collect();
        let mut budget = BudgetTracker::new(&limits);
        let columns = grid.grid_template_columns.len();
        place(grid, &items, columns, &mut budget)
            .cells
            .into_iter()
            .map(|Cell { rows, columns }| {
                format!(
                    "{},{},{},{}",
                    rows.start,
                    columns.start,
                    rows.len(),
                    columns.len()
                )
            })
            .collect()
    }

    const THREE: &str = "display: grid; grid-template-columns: 1fr 1fr 1fr";

    #[test]
    fn lines_decide_where_items_go() {
        let items = [
            "grid-column: 2 / 4",
            "grid-column: 1 / -1",
            "grid-area: 1 / 1",
            "grid-column: -2",
        ];
        assert_eq!(
            placed(THREE, &items),
            ["0,1,1,2", "1,0,1,3", "0,0,1,1", "2,2,1,1"]
        );
    }

    #[test]
    fn items_with_lines_may_overlap() {
        let items = ["grid-area: 1/1", "grid-area: 1/1"];
        assert_eq!(placed("display: grid", &items), ["0,0,1,1", "0,0,1,1"]);
    }

    #[test]
    fn automatic_items_fill_the_free_cells() {
        let items = ["grid-area: 1/2", "", "", "grid-column: span 2", ""];
        assert_eq!(
            placed(THREE, &items),
            ["0,1,1,1", "0,0,1,1", "0,2,1,1", "1,0,1,2", "1,2,1,1"]
        );
        let items = ["", "grid-column: span 3", ""];
        assert_eq!(placed(THREE, &items)[2], "2,0,1,1");
        assert_eq!(
            placed(&format!("{THREE}; grid-auto-flow: dense"), &items)[2],
            "0,1,1,1"
        );
    }

    #[test]
    fn items_can_flow_by_column() {
        let grid = "display: grid; grid-auto-flow: column";
        assert_eq!(placed(grid, &["", ""]), ["0,0,1,1", "0,1,1,1"]);
        let grid = "display: grid; grid-auto-flow: column; grid-template-rows: 1fr 1fr";
        assert_eq!(placed(grid, &["", "", ""])[2], "0,1,1,1");
    }

    #[test]
    fn named_areas_hold_their_items() {
        let grid = "display: grid; grid-template-areas: \"top top\" \"side main\"";
        let items = ["grid-area: main", "grid-area: top", "grid-area: none-such"];
        assert_eq!(placed(grid, &items), ["1,1,1,1", "0,0,1,2", "1,0,1,1"]);
    }

    #[test]
    fn huge_lines_stay_within_the_limit() {
        let max = ResourceLimits::strict_for_tests().max_grid_tracks;
        let items = [
            "grid-column: 2000000000",
            "grid-row: -2000000000 / 2000000000",
        ];
        let cells = placed(THREE, &items);
        assert_eq!(cells[0], format!("0,{},1,1", max - 1));
        assert!(cells[1].starts_with("0,0,"));
    }
}
