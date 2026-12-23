//! `<mask>`: a drawing whose brightness, or alpha, decides how much of an element shows.

use lumen_dom::NodeId;

use super::geometry::{length, Affine, Point};
use super::path::rectangle;
use super::raster::{add_to_mask, Canvas, FillRule, Mask};
use super::style::ShapeStyle;
use super::{bounds_of, in_pixels, tolerance_under, Place, Scene};

impl Scene<'_> {
    /// Narrows `place` to what the `<mask>` called `id` shows of the element `masked`.
    pub(super) fn mask_by(&mut self, id: &str, masked: NodeId, place: &mut Place) {
        let Some(mask) = self.element_with_id(id) else {
            return;
        };
        let is_mask = self
            .doc
            .tag_name(mask)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("mask"));
        // A mask that masks its own content is left out there.
        if !is_mask || self.clips_left == 0 || self.reused.contains(&mask) {
            return;
        }
        self.clips_left -= 1;
        let bounds = self.shape_bounds(masked, place);
        let mut inner = Place {
            clip: self.mask_region(mask, bounds, place),
            ..place.clone()
        };
        if self.attribute(mask, "maskContentUnits") == Some("objectBoundingBox") {
            // The box of a group is not known here, so such a mask of a group is left out.
            let Some(bounds) = bounds else {
                return;
            };
            inner.transform = inner.transform.then_inner(from_unit_box(bounds));
            inner.view = (1.0, 1.0);
        }
        let (width, height) = (self.canvas.width, self.canvas.height);
        let outside = std::mem::replace(&mut self.canvas, Canvas::new(width, height));
        let style = ShapeStyle::default().of_child(self.styles, mask);
        self.reused.push(mask);
        self.children(mask, &style, &inner);
        self.reused.pop();
        let drawn = std::mem::replace(&mut self.canvas, outside);
        let by_alpha = self
            .styles
            .property(mask, "mask-type")
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("alpha"));
        place.narrow(Mask(
            drawn
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| shown_by(pixel, by_alpha))
                .collect(),
        ));
    }

    /// The box around the shape `node` in user units, or `None` for a group.
    fn shape_bounds(&mut self, node: NodeId, place: &Place) -> Option<(Point, Point)> {
        let tag = self.doc.tag_name(node)?.to_ascii_lowercase();
        let outline = self.outline(node, &tag, place, tolerance_under(place.transform))?;
        Some(bounds_of(&outline))
    }

    /// The rectangle `mask` is drawn in: by default the box of the element and a tenth more on
    /// each side. `None`, for no edges, when it depends on the box of a group.
    fn mask_region(
        &mut self,
        mask: NodeId,
        bounds: Option<(Point, Point)>,
        place: &Place,
    ) -> Option<std::rc::Rc<Mask>> {
        let in_user_units = self.attribute(mask, "maskUnits") == Some("userSpaceOnUse");
        let (transform, whole) = if in_user_units {
            (place.transform, place.view)
        } else {
            (
                place.transform.then_inner(from_unit_box(bounds?)),
                (1.0, 1.0),
            )
        };
        let part = |name: &str, whole: f32, otherwise: f32| {
            self.attribute(mask, name)
                .and_then(|text| length(text, whole))
                .unwrap_or(otherwise * whole)
        };
        let at = (part("x", whole.0, -0.1), part("y", whole.1, -0.1));
        let size = (
            part("width", whole.0, 1.2).max(0.0),
            part("height", whole.1, 1.2).max(0.0),
        );
        let (width, height) = (self.canvas.width, self.canvas.height);
        let mut region = Mask(vec![0.0; width * height]);
        if size.0 > 0.0 && size.1 > 0.0 {
            let outline = rectangle(at, size, (0.0, 0.0), tolerance_under(transform));
            let polygons = in_pixels(
                outline.contours.iter().map(|contour| &contour.points),
                transform,
            );
            add_to_mask(&mut region, &polygons, FillRule::NonZero, width, height);
        }
        Some(std::rc::Rc::new(region))
    }
}

/// From a unit square to the box with these corners.
fn from_unit_box((low, high): (Point, Point)) -> Affine {
    Affine::translate(low.0, low.1).then_inner(Affine::scale(high.0 - low.0, high.1 - low.1))
}

/// How much shows through a pixel of a mask, given as straight-alpha RGBA.
fn shown_by(pixel: &[u8], by_alpha: bool) -> f32 {
    let part = |index: usize| {
        pixel
            .get(index)
            .map_or(0.0, |value| f32::from(*value) / 255.0)
    };
    if by_alpha {
        return part(3);
    }
    (0.2125 * part(0) + 0.7154 * part(1) + 0.0721 * part(2)) * part(3)
}
