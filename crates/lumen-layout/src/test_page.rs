//! A page laid out from its source, for tests.

use std::collections::HashMap;

use lumen_css::{compute_styles, default_ua_stylesheet, parse_stylesheet};
use lumen_display::{DisplayList, Rect};
use lumen_font::Font;
use lumen_html::parse_html;
use lumen_limits::ResourceLimits;

use crate::{layout_with_images_and_scroll, ViewportScroll};

pub(crate) struct Page {
    pub list: DisplayList,
    /// The border boxes of the elements, by id.
    pub rects: HashMap<String, Rect>,
}

impl Page {
    /// `x,y,width,height` of the element called `id`, without fractions.
    pub fn at(&self, id: &str) -> String {
        let Rect {
            x,
            y,
            width,
            height,
        } = self.rects[id];
        format!("{x:.0},{y:.0},{width:.0},{height:.0}")
    }
}

/// Lays `body` out with the rules of `css` in a window of 400 by 300.
pub(crate) fn lay_out(css: &str, body: &str) -> Page {
    let limits = ResourceLimits::strict_for_tests();
    let doc = parse_html(body, &limits).unwrap().document;
    let sheets = [
        default_ua_stylesheet().clone(),
        parse_stylesheet(css, &limits).unwrap(),
    ];
    let styles = compute_styles(&doc, &sheets, &limits).unwrap();
    let (tree, list) = layout_with_images_and_scroll(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        &HashMap::new(),
        400,
        300,
        ViewportScroll::default(),
        &limits,
    )
    .unwrap();
    let rects = doc
        .descendants(doc.root())
        .into_iter()
        .filter_map(|node| {
            let id = doc.get_attribute(node, "id")?.to_owned();
            Some((id, tree.find_by_node(node)?.geometry.border_rect))
        })
        .collect();
    Page { list, rects }
}
