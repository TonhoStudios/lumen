//! Keep span contents with their backgrounds when stacking order defers a box.
use super::{InlineLine, InternalTree, LineCommand, SpanInfo};
use crate::tree::BoxContent;

pub(super) fn assign(spans: &mut [SpanInfo], ids: &[Option<usize>], tree: &InternalTree) {
    // Parents are collected before children. Plain nested spans share the
    // nearest deferred box, while normal-flow text stays in the line.
    for (idx, &id) in ids.iter().enumerate() {
        let parent = spans[idx].parent_span.and_then(|p| spans[p].layer);
        let span = &mut spans[idx];
        span.layer = parent;
        if let Some(id) = id {
            let paint = &tree.internal[id].paint;
            if paint.is_positioned || crate::paint::creates_stacking_context(paint) {
                span.layer = Some(id);
                span.owns_layer = true;
                // The box now applies opacity to the entire group.
                span.opacity = 1.0;
            }
        }
    }
}

pub(super) fn route(
    tree: &mut InternalTree,
    layer: Option<usize>,
    commands: &mut Vec<LineCommand>,
    start: usize,
) {
    let Some(idx) = layer else { return };
    if commands.len() == start {
        return;
    }
    let contents = &mut tree.internal[idx].contents;
    if let Some(BoxContent::InlineLines(lines)) = contents.last_mut() {
        if let Some(line) = lines.last_mut() {
            line.commands.extend(commands.drain(start..));
            return;
        }
    }
    contents.push(BoxContent::InlineLines(vec![InlineLine {
        commands: commands.split_off(start),
    }]));
}
