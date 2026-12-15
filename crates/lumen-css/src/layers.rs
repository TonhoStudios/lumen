//! The order of cascade layers (`@layer`) across the sheets of a page.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::types::Stylesheet;

/// Starts the name of a layer that was declared without one.
pub(crate) const ANONYMOUS_LAYER: char = '<';

/// The rank of every layer: rules of a higher rank win over rules of a lower one whatever their
/// specificity, and rules outside any layer win over all of them.
#[derive(Debug, Clone, Default)]
pub(crate) struct LayerRanks {
    /// For each sheet, the rank of each of its layers.
    sheets: Vec<Vec<u32>>,
}

impl LayerRanks {
    /// The rank of presentational hints, below every layer.
    pub(crate) const LOWEST: u32 = 0;
    const UNLAYERED: u32 = u32::MAX;

    pub(crate) fn new(sheets: &[Stylesheet]) -> Self {
        if sheets.iter().all(|sheet| sheet.layers.is_empty()) {
            return Self::default();
        }
        // When each layer, or a layer around it, was first named.
        let mut first_named: HashMap<String, usize> = HashMap::new();
        let mut paths: Vec<Vec<String>> = Vec::new();
        for (index, sheet) in sheets.iter().enumerate() {
            for layer in &sheet.layers {
                let mut path = Vec::new();
                for segment in layer.split('.') {
                    let outer = path.last().map_or("", String::as_str);
                    // A layer without a name belongs to its sheet alone.
                    let full = if segment.starts_with(ANONYMOUS_LAYER) {
                        format!("{outer}.{index}{segment}")
                    } else {
                        format!("{outer}.{segment}")
                    };
                    let next = first_named.len();
                    first_named.entry(full.clone()).or_insert(next);
                    path.push(full);
                }
                paths.push(path);
            }
        }
        let mut order: Vec<&Vec<String>> = paths.iter().collect();
        order.sort_by(|a, b| compare_paths(a, b, &first_named));
        order.dedup();
        let ranks: HashMap<&Vec<String>, u32> = order.into_iter().zip(1..Self::UNLAYERED).collect();
        let mut next = paths.iter();
        Self {
            sheets: sheets
                .iter()
                .map(|sheet| {
                    next.by_ref()
                        .take(sheet.layers.len())
                        .map(|path| ranks.get(path).copied().unwrap_or(Self::LOWEST))
                        .collect()
                })
                .collect(),
        }
    }

    /// The rank of a declaration in the layer `layer` of sheet `sheet`. Layers win in the
    /// opposite order when the declaration is `!important`.
    pub(crate) fn rank(&self, sheet: usize, layer: Option<usize>, important: bool) -> u32 {
        let rank = layer
            .and_then(|layer| self.sheets.get(sheet)?.get(layer).copied())
            .unwrap_or(Self::UNLAYERED);
        if important {
            Self::UNLAYERED - rank
        } else {
            rank
        }
    }
}

fn compare_paths(a: &[String], b: &[String], first_named: &HashMap<String, usize>) -> Ordering {
    for (x, y) in a.iter().zip(b) {
        if x != y {
            return first_named.get(x).cmp(&first_named.get(y));
        }
    }
    // What a layer holds outside its inner layers wins over them.
    b.len().cmp(&a.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_limits::ResourceLimits;

    fn sheet(css: &str) -> Stylesheet {
        crate::parse_stylesheet(css, &ResourceLimits::strict_for_tests()).unwrap()
    }

    #[test]
    fn layers_rank_in_the_order_they_are_first_named_in_any_sheet() {
        let sheets = [
            sheet("@layer base, utilities;"),
            sheet("@layer utilities { a { width: 1px } } @layer base { a { width: 2px } } a { width: 3px }"),
        ];
        let ranks = LayerRanks::new(&sheets);
        let of = |index: usize, important| ranks.rank(1, sheets[1].rules[index].layer, important);
        assert!(of(0, false) > of(1, false), "utilities win over base");
        assert!(of(2, false) > of(0, false), "no layer wins over layers");
        assert!(of(1, true) > of(0, true) && of(0, true) > of(2, true));
    }

    #[test]
    fn rules_of_a_layer_win_over_its_inner_layers_and_unnamed_layers_stay_apart() {
        let sheets = [
            sheet("@layer a { @layer b { p { width: 1px } } p { width: 2px } }"),
            sheet("@layer { p { width: 3px } } @layer { p { width: 4px } }"),
        ];
        let ranks = LayerRanks::new(&sheets);
        let of =
            |sheet: usize, index: usize| ranks.rank(sheet, sheets[sheet].rules[index].layer, false);
        assert!(of(0, 0) < of(0, 1));
        assert!(of(0, 1) < of(1, 0) && of(1, 0) < of(1, 1));
    }
}
