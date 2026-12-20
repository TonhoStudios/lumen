//! Rectangular clip regions. Legacy rect coordinates are measured from
//! the top left, while inset distances refer to the four respective edges.
use super::*;

pub(super) type Slot = Option<(Priority, Value)>;

pub(super) enum Value {
    Inherit,
    Clear,
    Edges([CssLength; 4]),
}

fn parse(value: &str, legacy: bool) -> Option<Value> {
    let (clear, prefix) = if legacy {
        ("auto", "rect(")
    } else {
        ("none", "inset(")
    };
    if value == clear {
        return Some(Value::Clear);
    }
    let args = value.strip_prefix(prefix)?.strip_suffix(')')?;
    if find_matching_paren(value, prefix.len() - 1) != Some(value.len() - 1) {
        return None;
    }
    if !legacy {
        return parse_four_sides(args, |s| parse_length(s, false)).map(Value::Edges);
    }
    let mut tokens = crate::parser::split_top_level_commas(args);
    if tokens.len() == 1 {
        tokens = split_top_level_whitespace(args);
    }
    if tokens.len() != 4 {
        return None;
    }
    let mut edges = [CssLength::Auto; 4];
    for (edge, token) in edges.iter_mut().zip(tokens) {
        *edge = parse_length(token.trim(), true)?;
        if *edge != CssLength::Auto {
            edge.resolve_px(1.0, 1.0)?;
        }
    }
    Some(Value::Edges(edges))
}

fn slot<'a>(w: &'a mut CascadeWinners, prop: &str) -> &'a mut Slot {
    if prop == "clip" {
        &mut w.clip
    } else {
        &mut w.clip_path
    }
}

pub(super) fn reset(w: &mut CascadeWinners, prop: &str, inherit: bool, priority: Priority) {
    set_slot_winner(
        slot(w, prop),
        priority,
        if inherit {
            Value::Inherit
        } else {
            Value::Clear
        },
    );
}

pub(super) fn apply(w: &mut CascadeWinners, prop: &str, value: &str, priority: Priority) {
    if let Some(parsed) = parse(value, prop == "clip") {
        set_slot_winner(slot(w, prop), priority, parsed);
    } else {
        let (code, msg) = if prop == "clip" {
            (
                "CSS_CLIP_UNSUPPORTED",
                "clip expects auto or rect with four lengths or auto edges",
            )
        } else {
            (
                "CSS_CLIP_PATH_UNSUPPORTED",
                "clip-path expects none or a rectangular inset",
            )
        };
        let _ = lumen_error::record(ErrorTier::Low, Subsystem::Css, code, msg);
    }
}

pub(super) fn resolve(
    slot: &Slot,
    parent: &Option<Arc<AutoEdges>>,
    em: f32,
    rem: f32,
) -> Option<Arc<AutoEdges>> {
    match slot.as_ref()?.1 {
        Value::Inherit => parent.clone(),
        Value::Clear => None,
        Value::Edges(edges) => {
            let [top, right, bottom, left] = edges.map(|e| e.resolve_dimension(em, rem));
            match (top, right, bottom, left) {
                (Some(top), Some(right), Some(bottom), Some(left)) => Some(Arc::new(AutoEdges {
                    top,
                    right,
                    bottom,
                    left,
                })),
                _ => {
                    let _ = lumen_error::record(
                        ErrorTier::Low,
                        Subsystem::Css,
                        "CSS_CLIP_RANGE",
                        "Clip length outside the supported range",
                    );
                    None
                }
            }
        }
    }
}
