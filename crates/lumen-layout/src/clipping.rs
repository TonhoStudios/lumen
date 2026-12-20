//! Resolve once in page coordinates for both painting and pointer hit tests.
use crate::tree::{resolve_dimension, InternalTree};
use lumen_display::Rect;

pub(crate) fn resolve(tree: &mut InternalTree) {
    for (idx, data) in tree.internal.iter().enumerate() {
        let paint = &data.paint;
        if paint.clip.is_none() && paint.inset.is_none() {
            continue;
        }
        let b = tree.boxes[idx].geometry.border_rect;
        let x = |value| resolve_dimension(value, Some(b.width)).unwrap_or(0.0);
        let y = |value| resolve_dimension(value, Some(b.height)).unwrap_or(0.0);
        let mut bounds = paint.clip.as_ref().map(|edges| {
            [
                x(edges.left),
                y(edges.top),
                resolve_dimension(edges.right, Some(b.width)).unwrap_or(b.width),
                resolve_dimension(edges.bottom, Some(b.height)).unwrap_or(b.height),
            ]
        });
        if let Some(edges) = &paint.inset {
            let mut inset = [
                x(edges.left),
                y(edges.top),
                b.width - x(edges.right),
                b.height - y(edges.bottom),
            ];
            if let Some([l, t, r, d]) = bounds {
                inset = [
                    l.max(inset[0]),
                    t.max(inset[1]),
                    r.min(inset[2]),
                    d.min(inset[3]),
                ];
            }
            bounds = Some(inset);
        }
        if let Some([l, t, r, d]) = bounds {
            let rect = Rect::new(b.x + l, b.y + t, (r - l).max(0.0), (d - t).max(0.0));
            let rect = if [rect.x, rect.y, rect.width, rect.height]
                .into_iter()
                .all(f32::is_finite)
            {
                rect
            } else {
                let _ = lumen_error::record(
                    lumen_error::ErrorTier::Medium,
                    lumen_error::Subsystem::Layout,
                    "CSS_CLIP_BOUNDS",
                    "Unrepresentable clip bounds were treated as empty",
                );
                Rect::new(0.0, 0.0, 0.0, 0.0)
            };
            tree.css_clips.insert(idx, rect);
        }
    }
}
