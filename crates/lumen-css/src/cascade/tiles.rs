//! Shared background and mask geometry. Percentages stay unresolved until paint.
use super::{
    parse_length, parse_non_negative_length, set_slot_winner, split_top_level_whitespace,
    CssLength, Dimension, Priority,
};
use crate::types::{TilePlacement, TileSize};

type Slot<T> = Option<(Priority, Option<T>)>;

#[derive(Default)]
pub(super) struct Winners {
    size: Slot<TileSize<CssLength>>,
    position: Slot<(CssLength, CssLength)>,
    repeat: Slot<(bool, bool)>,
}

impl Winners {
    pub(super) fn reset(&mut self, prop: &str, p: Priority, inherit: bool) {
        if prop == "background" || prop.ends_with("-size") {
            set_slot_winner(
                &mut self.size,
                p,
                (!inherit).then_some(TileSize::Explicit(CssLength::Auto, CssLength::Auto)),
            );
        }
        if prop == "background" || prop.ends_with("-position") {
            set_slot_winner(
                &mut self.position,
                p,
                (!inherit).then_some((CssLength::Percent(0.0), CssLength::Percent(0.0))),
            );
        }
        if prop == "background" || prop.ends_with("-repeat") {
            set_slot_winner(&mut self.repeat, p, (!inherit).then_some((true, true)));
        }
    }

    pub(super) fn apply(&mut self, prop: &str, raw: &str, p: Priority) {
        let lower = raw.to_ascii_lowercase();
        let tokens = split_top_level_whitespace(&lower);
        let parts = tokens.as_slice();
        if prop.ends_with("-size") {
            let size = match parts {
                ["cover"] => TileSize::Cover,
                ["contain"] => TileSize::Contain,
                [x] | [x, _] => {
                    let Some(x) = parse_non_negative_length(x, true) else {
                        return;
                    };
                    let Some(y) = parse_non_negative_length(parts.get(1).unwrap_or(&"auto"), true)
                    else {
                        return;
                    };
                    TileSize::Explicit(x, y)
                }
                _ => return,
            };
            set_slot_winner(&mut self.size, p, Some(size));
        } else if prop.ends_with("-position") {
            if let Some(pos) = position(parts) {
                set_slot_winner(&mut self.position, p, Some(pos));
            }
        } else {
            let repeat = match parts {
                ["repeat-x"] | ["repeat", "no-repeat"] => (true, false),
                ["repeat-y"] | ["no-repeat", "repeat"] => (false, true),
                ["repeat"] | ["repeat", "repeat"] => (true, true),
                ["no-repeat"] | ["no-repeat", "no-repeat"] => (false, false),
                _ => return,
            };
            set_slot_winner(&mut self.repeat, p, Some(repeat));
        }
    }

    pub(super) fn resolve(&self, parent: TilePlacement, fs: f32, root: f32) -> TilePlacement {
        let dim = |v: CssLength| v.resolve_dimension(fs, root).unwrap_or(Dimension::Px(0.0));
        let default = TilePlacement::default();
        TilePlacement {
            size: match self.size {
                None => default.size,
                Some((_, None)) => parent.size,
                Some((_, Some(TileSize::Cover))) => TileSize::Cover,
                Some((_, Some(TileSize::Contain))) => TileSize::Contain,
                Some((_, Some(TileSize::Explicit(x, y)))) => TileSize::Explicit(dim(x), dim(y)),
            },
            position: match self.position {
                None => default.position,
                Some((_, None)) => parent.position,
                Some((_, Some((x, y)))) => (dim(x), dim(y)),
            },
            repeat: self
                .repeat
                .map_or(default.repeat, |(_, v)| v.unwrap_or(parent.repeat)),
        }
    }
}

fn position(parts: &[&str]) -> Option<(CssLength, CssLength)> {
    let (x, y) = match parts {
        [v @ ("top" | "bottom")] => ("center", *v),
        [v] => (*v, "center"),
        [v @ ("top" | "bottom"), h @ ("left" | "right" | "center")]
        | [v @ "center", h @ ("left" | "right")] => (*h, *v),
        [x, y] => (*x, *y),
        _ => return None,
    };
    let axis = |v: &str, start: &str, end: &str| {
        if v == start {
            Some(CssLength::Percent(0.0))
        } else if v == end {
            Some(CssLength::Percent(100.0))
        } else if v == "center" {
            Some(CssLength::Percent(50.0))
        } else {
            parse_length(v, false)
        }
    };
    Some((axis(x, "left", "right")?, axis(y, "top", "bottom")?))
}
