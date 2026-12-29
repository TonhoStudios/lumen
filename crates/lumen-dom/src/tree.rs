#![forbid(unsafe_code)]

//! Arena-backed DOM tree representation and iterative traversal helpers.

use std::collections::HashMap;

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::interner::{Atom, StringInterner};

mod changes;
mod document_elements;
pub use changes::{DetailedDomChanges, DomChangeEntry, DomChanges};
pub use document_elements::DocumentElement;
mod collect;
mod cssom;
mod shadow;

pub use shadow::SHADOW_ROOT_TAG;

/// 2D RGBA8 pixel backing store and minimal drawing state for an HTML `<canvas>` element.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasSurface {
    pub width: u32,
    pub height: u32,
    pub rgba_pixels: Vec<u8>,
    pub fill_style: String,
    pub fill_rgba: [u8; 4],
    pub stroke_style: String,
    pub stroke_rgba: [u8; 4],
    pub line_width: f32,
    pub ops_count: usize,
    pub subpaths: Vec<Vec<(f32, f32)>>,
    pub circles: Vec<(f32, f32, f32)>,
}

impl CanvasSurface {
    /// Allocates a transparent RGBA8 surface with `width x height` pixels.
    #[must_use]
    pub fn new(width: u32, height: u32, byte_len: usize) -> Self {
        Self {
            width,
            height,
            rgba_pixels: vec![0; byte_len],
            fill_style: "#000000".to_string(),
            fill_rgba: [0, 0, 0, 255],
            stroke_style: "#000000".to_string(),
            stroke_rgba: [0, 0, 0, 255],
            line_width: 1.0,
            ops_count: 0,
            subpaths: Vec::new(),
            circles: Vec::new(),
        }
    }

    fn blend_px(&mut self, x: u32, y: u32, color: [u8; 4]) {
        if x >= self.width || y >= self.height || color[3] == 0 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        if idx + 4 > self.rgba_pixels.len() {
            return;
        }
        if color[3] == 255 {
            self.rgba_pixels[idx..idx + 4].copy_from_slice(&color);
            return;
        }
        let sa = f32::from(color[3]) / 255.0;
        let inv = 1.0 - sa;
        let da = f32::from(self.rgba_pixels[idx + 3]) / 255.0;
        let out_a = sa + da * inv;
        if out_a <= 1e-6 {
            self.rgba_pixels[idx..idx + 4].fill(0);
            return;
        }
        for (c, &src_ch) in color.iter().enumerate().take(3) {
            let src_c = f32::from(src_ch) * sa;
            let dst_c = f32::from(self.rgba_pixels[idx + c]) * da * inv;
            self.rgba_pixels[idx + c] = ((src_c + dst_c) / out_a).round().clamp(0.0, 255.0) as u8;
        }
        self.rgba_pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    fn normalize_bounds(&self, x: f32, y: f32, w: f32, h: f32) -> Option<(u32, u32, u32, u32)> {
        if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
            return None;
        }
        let x0 = x.min(x + w).floor().max(0.0).min(self.width as f32) as u32;
        let x1 = x.max(x + w).ceil().max(0.0).min(self.width as f32) as u32;
        let y0 = y.min(y + h).floor().max(0.0).min(self.height as f32) as u32;
        let y1 = y.max(y + h).ceil().max(0.0).min(self.height as f32) as u32;
        if x0 < x1 && y0 < y1 {
            Some((x0, y0, x1, y1))
        } else {
            None
        }
    }

    /// Clears a rectangular region to transparent black (`rgba(0, 0, 0, 0)`).
    pub fn clear_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let Some((x0, y0, x1, y1)) = self.normalize_bounds(x, y, w, h) else {
            return;
        };
        let row_bytes = ((x1 - x0) as usize) * 4;
        for py in y0..y1 {
            let start = ((py as usize) * (self.width as usize) + (x0 as usize)) * 4;
            if start + row_bytes <= self.rgba_pixels.len() {
                self.rgba_pixels[start..start + row_bytes].fill(0);
            }
        }
    }

    /// Fills a rectangle using `fill_rgba`.
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let Some((x0, y0, x1, y1)) = self.normalize_bounds(x, y, w, h) else {
            return;
        };
        let color = self.fill_rgba;
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_px(px, py, color);
            }
        }
    }

    /// Strokes a rectangular perimeter using `stroke_rgba` and `line_width`.
    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
            return;
        }
        let lw = if self.line_width.is_finite() && self.line_width > 0.0 {
            self.line_width.min(64.0)
        } else {
            1.0
        };
        let half = lw * 0.5;
        let rx0 = x.min(x + w);
        let rx1 = x.max(x + w);
        let ry0 = y.min(y + h);
        let ry1 = y.max(y + h);
        let color = self.stroke_rgba;
        let mut paint_bar = |bx: f32, by: f32, bw: f32, bh: f32| {
            if let Some((px0, py0, px1, py1)) = self.normalize_bounds(bx, by, bw, bh) {
                for py in py0..py1 {
                    for px in px0..px1 {
                        self.blend_px(px, py, color);
                    }
                }
            }
        };
        paint_bar(rx0 - half, ry0 - half, (rx1 - rx0) + lw, lw);
        paint_bar(rx0 - half, ry1 - half, (rx1 - rx0) + lw, lw);
        paint_bar(rx0 - half, ry0 + half, lw, (ry1 - ry0 - lw).max(0.0));
        paint_bar(rx1 - half, ry0 + half, lw, (ry1 - ry0 - lw).max(0.0));
    }

    /// Resets the current path and circle lists.
    pub fn begin_path(&mut self) {
        self.subpaths.clear();
        self.circles.clear();
    }

    /// Starts a new path subpath at `(x, y)`.
    pub fn move_to(&mut self, x: f32, y: f32) {
        if x.is_finite() && y.is_finite() && self.subpaths.len() < 1024 {
            self.subpaths.push(vec![(x, y)]);
        }
    }

    /// Connects the active subpath to `(x, y)`.
    pub fn line_to(&mut self, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        if let Some(last) = self.subpaths.last_mut() {
            if last.len() < 2048 {
                last.push((x, y));
            }
        } else {
            self.move_to(x, y);
        }
    }

    /// Appends a circular arc centered at `(cx, cy)` with radius `r`.
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, _start_angle: f32, _end_angle: f32) {
        if cx.is_finite() && cy.is_finite() && r.is_finite() && r > 0.0 && self.circles.len() < 512
        {
            self.circles.push((cx, cy, r));
        }
    }

    /// Fills all recorded polygon subpaths (even-odd) and circular arcs using `fill_rgba`.
    pub fn fill_path(&mut self) {
        let color = self.fill_rgba;
        let circles = self.circles.clone();
        for (cx, cy, r) in circles {
            let Some((x0, y0, x1, y1)) =
                self.normalize_bounds(cx - r - 1.0, cy - r - 1.0, 2.0 * r + 2.0, 2.0 * r + 2.0)
            else {
                continue;
            };
            let r_sq = r * r;
            for py in y0..y1 {
                let dy = (py as f32 + 0.5) - cy;
                for px in x0..x1 {
                    let dx = (px as f32 + 0.5) - cx;
                    if dx * dx + dy * dy <= r_sq {
                        self.blend_px(px, py, color);
                    }
                }
            }
        }

        let subpaths = self.subpaths.clone();
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        let mut any_poly = false;
        for poly in &subpaths {
            if poly.len() < 3 {
                continue;
            }
            any_poly = true;
            for &(px, py) in poly {
                min_x = min_x.min(px);
                min_y = min_y.min(py);
                max_x = max_x.max(px);
                max_y = max_y.max(py);
            }
        }
        if any_poly {
            if let Some((x0, y0, x1, y1)) =
                self.normalize_bounds(min_x, min_y, max_x - min_x, max_y - min_y)
            {
                let mut xs = Vec::new();
                for py in y0..y1 {
                    let sy = py as f32 + 0.5;
                    xs.clear();
                    for poly in &subpaths {
                        if poly.len() < 3 {
                            continue;
                        }
                        for i in 0..poly.len() {
                            let (ax, ay) = poly[i];
                            let (bx, by) = poly[(i + 1) % poly.len()];
                            if (ay <= sy && by > sy) || (by <= sy && ay > sy) {
                                let t = (sy - ay) / (by - ay);
                                xs.push(ax + t * (bx - ax));
                            }
                        }
                    }
                    xs.sort_by(|a, b| a.total_cmp(b));
                    for pair in xs.as_chunks::<2>().0 {
                        let sx0 = pair[0].floor().max(x0 as f32).min(x1 as f32) as u32;
                        let sx1 = pair[1].ceil().max(x0 as f32).min(x1 as f32) as u32;
                        for px in sx0..sx1 {
                            self.blend_px(px, py, color);
                        }
                    }
                }
            }
        }
    }

    /// Strokes all recorded subpaths and circular arcs using `stroke_rgba` and `line_width`.
    pub fn stroke_path(&mut self) {
        let color = self.stroke_rgba;
        let half = (if self.line_width.is_finite() && self.line_width > 0.0 {
            self.line_width.min(64.0)
        } else {
            1.0
        } * 0.5)
            .max(0.5);

        let circles = self.circles.clone();
        for (cx, cy, r) in circles {
            let inner = (r - half).max(0.0);
            let outer = r + half;
            let Some((x0, y0, x1, y1)) = self.normalize_bounds(
                cx - outer - 1.0,
                cy - outer - 1.0,
                2.0 * outer + 2.0,
                2.0 * outer + 2.0,
            ) else {
                continue;
            };
            let inner_sq = inner * inner;
            let outer_sq = outer * outer;
            for py in y0..y1 {
                let dy = (py as f32 + 0.5) - cy;
                for px in x0..x1 {
                    let dx = (px as f32 + 0.5) - cx;
                    let d2 = dx * dx + dy * dy;
                    if d2 >= inner_sq && d2 <= outer_sq {
                        self.blend_px(px, py, color);
                    }
                }
            }
        }

        let subpaths = self.subpaths.clone();
        let half_sq = half * half;
        for poly in subpaths {
            for win in poly.windows(2) {
                let (ax, ay) = win[0];
                let (bx, by) = win[1];
                let min_x = ax.min(bx) - half - 1.0;
                let min_y = ay.min(by) - half - 1.0;
                let max_x = ax.max(bx) + half + 1.0;
                let max_y = ay.max(by) + half + 1.0;
                let Some((x0, y0, x1, y1)) =
                    self.normalize_bounds(min_x, min_y, max_x - min_x, max_y - min_y)
                else {
                    continue;
                };
                let vx = bx - ax;
                let vy = by - ay;
                let seg_len_sq = vx * vx + vy * vy;
                for py in y0..y1 {
                    let sy = py as f32 + 0.5;
                    for px in x0..x1 {
                        let sx = px as f32 + 0.5;
                        let t = if seg_len_sq > 1e-6 {
                            (((sx - ax) * vx + (sy - ay) * vy) / seg_len_sq).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let dx = sx - (ax + t * vx);
                        let dy = sy - (ay + t * vy);
                        if dx * dx + dy * dy <= half_sq {
                            self.blend_px(px, py, color);
                        }
                    }
                }
            }
        }
    }

    /// Renders compact deterministic glyph blocks representing `text` near `(x, y)`.
    pub fn fill_text_bars(&mut self, text: &str, x: f32, y: f32, max_width: Option<f32>) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let limit_w = max_width
            .filter(|w| w.is_finite() && *w > 0.0)
            .unwrap_or(self.width as f32);
        let mut cursor_x = x;
        for ch in text.chars() {
            if cursor_x - x + 5.0 > limit_w {
                break;
            }
            if !ch.is_whitespace() {
                self.fill_rect(cursor_x, (y - 7.0).max(0.0), 4.0, 7.0);
            }
            cursor_x += 6.0;
        }
    }
}

/// Arena index identifying a node within a [`Document`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// Normalized HTML element attribute storing an interned name and string value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub name: Atom,
    pub value: String,
}

/// Element-specific metadata attached to [`NodeKind::Element`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementData {
    pub tag_name: Atom,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attributes: Vec<Attribute>,
    pub inline_style: Option<String>,
}

impl ElementData {
    /// Returns `true` if `class_name` is present in the element's `class` token list.
    #[must_use]
    pub fn has_class(&self, class_name: &str) -> bool {
        !class_name.is_empty() && self.classes.iter().any(|c| c == class_name)
    }

    /// Looks up the value of attribute `name` (ASCII case-insensitive).
    #[must_use]
    pub fn attr_value(&self, interner: &StringInterner, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attr| interner.resolve(attr.name).eq_ignore_ascii_case(name))
            .map(|attr| attr.value.as_str())
    }
}

/// Discriminant for nodes stored in the DOM arena.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Element(ElementData),
    Text(String),
    Comment(String),
}

/// Single intrusive-linked node inside [`Document`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: NodeId,
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub depth: u16,
}

/// Stylesheet origin discovered in a DOM tree in document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StylesheetSource {
    /// Inline CSS content inside a `<style>` element.
    Inline(String),
    /// External CSS URL reference inside `<link rel="stylesheet" href="...">`.
    ExternalHref(String),
}

/// Script origin discovered in a DOM tree in document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptSource {
    /// Inline JavaScript source inside a `<script>` element.
    Inline(String),
    /// External JavaScript URL reference inside `<script src="...">`.
    External(String),
}

/// Arena-backed DOM document enforcing [`ResourceLimits`] without recursive drops.
#[derive(Debug, Clone)]
pub struct Document {
    limits: ResourceLimits,
    interner: StringInterner,
    nodes: Vec<Node>,
    root: NodeId,
    canvases: HashMap<NodeId, CanvasSurface>,
    layout_rects: HashMap<NodeId, (f32, f32, f32, f32)>,
    /// Where the elements that CSS transforms change show; empty for nearly every page.
    transformed_rects: HashMap<NodeId, (f32, f32, f32, f32)>,
    /// Shadow root attached to each host element.
    shadow_roots: HashMap<NodeId, NodeId>,
    /// Host of each shadow root.
    shadow_hosts: HashMap<NodeId, NodeId>,
    /// Slots freed by [`Document::free_unreachable_nodes`], by node index.
    freed: Vec<bool>,
    /// How many entries of `freed` are `true`.
    freed_count: usize,
    /// The rules of the sheets that scripts changed through the CSSOM.
    sheet_rules: HashMap<NodeId, cssom::SheetRules>,
    /// Total bytes of `sheet_rules`, bounded by `max_css_bytes`.
    sheet_rule_bytes: usize,
    /// The nodes whose children or attributes changed, for live lists.
    changes: DomChanges,
    style_changes: DomChanges,
    layout_changes: DomChanges,
    /// First html, head and body of the document, kept across changes that cannot alter them.
    document_elements: document_elements::DocumentElements,
    style_change_details: DetailedDomChanges,
    layout_change_details: DetailedDomChanges,
    /// The revision the recorded layout rectangles were computed for.
    laid_out_revision: Option<u64>,
    /// Grows with every change of the tree, its texts and its sheets.
    revision: u64,
    rule_edits: u64,
}

impl Document {
    /// Creates a new [`Document`] containing a single root [`NodeKind::Document`] node.
    #[must_use]
    pub fn new(limits: ResourceLimits) -> Self {
        let root = NodeId(0);
        let root_node = Node {
            id: root,
            kind: NodeKind::Document,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            depth: 0,
        };
        Self {
            limits,
            interner: StringInterner::new(),
            nodes: vec![root_node],
            root,
            canvases: HashMap::new(),
            layout_rects: HashMap::new(),
            transformed_rects: HashMap::new(),
            shadow_roots: HashMap::new(),
            shadow_hosts: HashMap::new(),
            freed: Vec::new(),
            freed_count: 0,
            sheet_rules: HashMap::new(),
            sheet_rule_bytes: 0,
            changes: DomChanges::None,
            style_changes: DomChanges::None,
            layout_changes: DomChanges::None,
            document_elements: Default::default(),
            style_change_details: DetailedDomChanges::None,
            layout_change_details: DetailedDomChanges::None,
            laid_out_revision: None,
            revision: 0,
            rule_edits: 0,
        }
    }

    /// Returns the configured [`ResourceLimits`] enforced by this document.
    #[must_use]
    pub fn limits(&self) -> &ResourceLimits {
        &self.limits
    }

    /// Returns an immutable reference to the document's [`StringInterner`].
    #[must_use]
    pub fn interner(&self) -> &StringInterner {
        &self.interner
    }

    /// Returns a mutable reference to the document's [`StringInterner`].
    pub fn interner_mut(&mut self) -> &mut StringInterner {
        &mut self.interner
    }

    /// Returns the [`NodeId`] of the root [`NodeKind::Document`] node.
    #[must_use]
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Whether both nodes exist and `ancestor` is `node` or one of its parents.
    pub fn contains(&self, ancestor: NodeId, node: NodeId) -> bool {
        if self.node(node).is_none() {
            return false;
        }
        std::iter::successors(Some(node), |id| self.node(*id).and_then(|n| n.parent))
            .take(self.node_count())
            .any(|id| id == ancestor)
    }

    /// Allocates an unattached element node, normalizing `tag` and attribute names to ASCII lowercase.
    pub fn create_element(
        &mut self,
        tag: &str,
        attrs: &[(&str, &str)],
    ) -> Result<NodeId, LumenError> {
        let raw_id = self.reserve_node_slot()?;

        if let Err(violation) = check_limit(
            LimitKind::AttributesPerElement,
            attrs.len(),
            self.limits.max_attributes_per_element,
        ) {
            return Err(record_dom_limit(violation));
        }

        let max_str = self.limits.max_string_bytes;
        validate_string_len(tag, max_str)?;
        for &(name, value) in attrs {
            validate_string_len(name, max_str)?;
            validate_string_len(value, max_str)?;
        }

        let tag_atom = intern_ascii_lowercase(&mut self.interner, tag, max_str)?;

        let mut id_attr: Option<String> = None;
        let mut classes: Vec<String> = Vec::new();
        let mut inline_style: Option<String> = None;
        let mut attributes: Vec<Attribute> = Vec::with_capacity(attrs.len());

        for &(raw_name, value) in attrs {
            let name_atom = intern_ascii_lowercase(&mut self.interner, raw_name, max_str)?;
            if attributes.iter().any(|existing| existing.name == name_atom) {
                continue;
            }

            match self.interner.resolve(name_atom) {
                "id" if !value.is_empty() => {
                    id_attr = Some(value.to_owned());
                }
                "class" => {
                    classes = value.split_whitespace().map(str::to_owned).collect();
                }
                "style" => {
                    inline_style = Some(value.to_owned());
                }
                _ => {}
            }

            attributes.push(Attribute {
                name: name_atom,
                value: value.to_owned(),
            });
        }

        let id = NodeId(raw_id);
        self.nodes.push(Node {
            id,
            kind: NodeKind::Element(ElementData {
                tag_name: tag_atom,
                id: id_attr,
                classes,
                attributes,
                inline_style,
            }),
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            depth: 0,
        });
        Ok(id)
    }

    /// Allocates an unattached text node while enforcing `max_dom_nodes` and `max_string_bytes`.
    pub fn create_text(&mut self, text: &str) -> Result<NodeId, LumenError> {
        self.create_character_node(text, NodeKind::Text)
    }

    /// Allocates an unattached comment node while enforcing `max_dom_nodes` and `max_string_bytes`.
    pub fn create_comment(&mut self, text: &str) -> Result<NodeId, LumenError> {
        self.create_character_node(text, NodeKind::Comment)
    }

    /// Appends `child` as the last child of `parent`, updating sibling links and verifying `max_dom_depth`.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), LumenError> {
        self.insert_before(parent, child, None)
    }

    /// Inserts a child before a sibling, or at the end when no sibling is given.
    /// Validates the reference, hierarchy and depth before changing any links.
    pub fn insert_before(
        &mut self,
        parent: NodeId,
        child: NodeId,
        reference: Option<NodeId>,
    ) -> Result<(), LumenError> {
        let Some(parent_node) = self.nodes.get(parent.0 as usize) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_NODE_ID",
                format!("parent node {} does not exist", parent.0),
            ));
        };
        if !matches!(parent_node.kind, NodeKind::Document | NodeKind::Element(_)) {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_PARENT_KIND",
                "only Document and Element nodes may contain children",
            ));
        }
        let parent_depth = parent_node.depth;
        if let Some(reference) = reference {
            if self.node(reference).and_then(|node| node.parent) != Some(parent) {
                return Err(lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Dom,
                    "DOM_REFERENCE_NOT_CHILD",
                    "insertBefore reference is not a child of the requested parent",
                ));
            }
            if reference == child {
                return Ok(());
            }
        }

        let Some(child_node) = self.nodes.get(child.0 as usize) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_NODE_ID",
                format!("child node {} does not exist", child.0),
            ));
        };
        if matches!(child_node.kind, NodeKind::Document) || child == self.root {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_CHILD_KIND",
                "Document root node cannot be appended as a child",
            ));
        }
        if parent == child {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "DOM_CYCLE",
                "cannot append a node as its own child",
            ));
        }

        // Prevent ancestor cycles by walking upward from `parent`.
        let mut ancestor_cursor = parent_node.parent;
        let mut steps = 0usize;
        while let Some(ancestor) = ancestor_cursor {
            if ancestor == child {
                return Err(lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Dom,
                    "DOM_CYCLE",
                    "cannot append an ancestor node under its descendant",
                ));
            }
            steps += 1;
            if steps > self.nodes.len() {
                return Err(lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Dom,
                    "DOM_CYCLE",
                    "cycle detected while walking DOM ancestors",
                ));
            }
            ancestor_cursor = self.nodes.get(ancestor.0 as usize).and_then(|n| n.parent);
        }

        let max_rel_depth = if child_node.first_child.is_none() {
            0usize
        } else {
            self.max_subtree_offset(child)
        };
        let new_child_depth_usize = (parent_depth as usize).saturating_add(1);
        let deepest_usize = new_child_depth_usize.saturating_add(max_rel_depth);
        if let Err(violation) = check_limit(
            LimitKind::DomDepth,
            deepest_usize,
            self.limits.max_dom_depth,
        ) {
            return Err(record_dom_limit(violation));
        }
        let Ok(new_child_depth) = u16::try_from(new_child_depth_usize) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                LimitKind::DomDepth.as_str(),
                "DOM depth exceeded u16::MAX",
            ));
        };
        if u16::try_from(deepest_usize).is_err() {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                LimitKind::DomDepth.as_str(),
                "DOM subtree depth exceeded u16::MAX",
            ));
        }

        self.detach_from_parent(child);
        self.invalidate_document_elements(child);
        if reference.is_none() {
            self.note_child_appended(parent, child);
        } else {
            self.note_change(parent);
        }

        let previous = match reference {
            Some(id) => self.nodes[id.0 as usize].prev_sibling,
            None => self.nodes[parent.0 as usize].last_child,
        };
        let node = &mut self.nodes[child.0 as usize];
        node.parent = Some(parent);
        node.prev_sibling = previous;
        node.next_sibling = reference;
        node.depth = new_child_depth;

        if let Some(id) = previous {
            self.nodes[id.0 as usize].next_sibling = Some(child);
        } else {
            self.nodes[parent.0 as usize].first_child = Some(child);
        }
        if let Some(id) = reference {
            self.nodes[id.0 as usize].prev_sibling = Some(child);
        } else {
            self.nodes[parent.0 as usize].last_child = Some(child);
        }

        if self.nodes[child.0 as usize].first_child.is_some() {
            self.update_subtree_depths(child, new_child_depth);
        }

        Ok(())
    }

    /// Returns an immutable reference to the node for `id`, if present.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0 as usize)
    }

    /// Returns a mutable reference to the node for `id`, if present. The node is taken to
    /// have changed.
    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        if id.0 as usize >= self.nodes.len() {
            return None;
        }
        self.note_change(id);
        self.document_elements.clear();
        self.nodes.get_mut(id.0 as usize)
    }

    /// Returns the resolved lowercase tag name for `id` if it is an element node.
    #[must_use]
    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match self.node(id)? {
            Node {
                kind: NodeKind::Element(data),
                ..
            } => Some(self.interner.resolve(data.tag_name)),
            _ => None,
        }
    }

    /// Resolves an interned [`Atom`] using the document's string interner.
    #[must_use]
    pub fn resolve_atom(&self, atom: Atom) -> &str {
        self.interner.resolve(atom)
    }

    /// Returns the direct children of `id` in document order.
    #[must_use]
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cursor = self.node(id).and_then(|n| n.first_child);
        let mut guard = 0usize;
        while let Some(child_id) = cursor {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            out.push(child_id);
            cursor = self.node(child_id).and_then(|n| n.next_sibling);
        }
        out
    }

    /// Returns direct [`NodeKind::Element`] children of `parent` in document order.
    #[must_use]
    pub fn element_children(&self, parent: NodeId) -> Vec<NodeId> {
        self.children(parent)
            .into_iter()
            .filter(|&cid| matches!(self.node(cid).map(|n| &n.kind), Some(NodeKind::Element(_))))
            .collect()
    }

    /// Returns the parent [`NodeId`] if `node_id` has a parent that is a [`NodeKind::Element`].
    #[must_use]
    pub fn parent_element(&self, node_id: NodeId) -> Option<NodeId> {
        let parent_id = self.node(node_id)?.parent?;
        match self.node(parent_id)?.kind {
            NodeKind::Element(_) => Some(parent_id),
            _ => None,
        }
    }

    /// Clears cached laid-out bounding rectangles before recording a fresh layout pass.
    pub fn clear_layout_rects(&mut self) {
        self.layout_rects.clear();
        self.transformed_rects.clear();
        self.laid_out_revision = None;
    }

    /// Notes that the recorded rectangles are all those of the document as it was at
    /// `revision`: an element without one makes no box.
    pub fn set_laid_out_revision(&mut self, revision: u64) {
        self.laid_out_revision = Some(revision);
    }

    /// Whether nothing changed since the layout whose rectangles are recorded.
    #[must_use]
    pub fn is_layout_current(&self) -> bool {
        self.laid_out_revision == Some(self.revision)
    }

    /// Records the laid-out `(x, y, width, height)` border box of `node_id`, before CSS
    /// transforms other than movements.
    pub fn set_layout_rect(&mut self, node_id: NodeId, x: f32, y: f32, width: f32, height: f32) {
        self.layout_rects
            .insert(node_id, finite_rect(x, y, width, height));
    }

    /// Records the upright `(x, y, width, height)` rectangle around where `node_id` shows, for
    /// an element that a CSS transform turns, scales or skews.
    pub fn set_transformed_rect(
        &mut self,
        node_id: NodeId,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) {
        self.transformed_rects
            .insert(node_id, finite_rect(x, y, width, height));
    }

    /// The upright rectangle around where `node_id` shows: its transformed rectangle, or else
    /// what [`Self::layout_rect_or_estimate`] gives.
    #[must_use]
    pub fn bounding_rect_or_estimate(&self, node_id: NodeId) -> (f32, f32, f32, f32) {
        match self.transformed_rects.get(&node_id) {
            Some(rect) => *rect,
            None => self.layout_rect_or_estimate(node_id),
        }
    }

    /// Returns the recorded layout bounding rectangle `(x, y, width, height)` for `node_id`, if set.
    #[must_use]
    pub fn layout_rect(&self, node_id: NodeId) -> Option<(f32, f32, f32, f32)> {
        self.layout_rects.get(&node_id).copied()
    }

    /// Returns the laid-out rectangle for `node_id`, or estimates `(left, top, width, height)`
    /// from inline style / HTML `width`/`height` attributes when layout has not run yet. In an
    /// up to date layout an element without a rectangle makes no box, so it has no size.
    #[must_use]
    pub fn layout_rect_or_estimate(&self, node_id: NodeId) -> (f32, f32, f32, f32) {
        if let Some(rect) = self.layout_rects.get(&node_id).copied() {
            return rect;
        }
        if self.is_layout_current() {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let Some(NodeKind::Element(ref data)) = self.node(node_id).map(|n| &n.kind) else {
            return (0.0, 0.0, 0.0, 0.0);
        };
        let style = data.inline_style.as_deref().unwrap_or("");
        let mut left = 0.0f32;
        let mut top = 0.0f32;
        let mut width: Option<f32> = None;
        let mut height: Option<f32> = None;

        for decl in style.split(';') {
            let Some((raw_prop, raw_val)) = decl.split_once(':') else {
                continue;
            };
            let prop = raw_prop.trim().to_ascii_lowercase();
            let val = parse_px_or_number_hint(raw_val);
            match prop.as_str() {
                "left" => {
                    if let Some(v) = val {
                        left = v;
                    }
                }
                "top" => {
                    if let Some(v) = val {
                        top = v;
                    }
                }
                "width" => {
                    if let Some(v) = val {
                        width = Some(v.max(0.0));
                    }
                }
                "height" => {
                    if let Some(v) = val {
                        height = Some(v.max(0.0));
                    }
                }
                _ => {}
            }
        }

        if width.is_none() {
            if let Some(w_attr) = data.attr_value(&self.interner, "width") {
                width = parse_px_or_number_hint(w_attr).map(|v| v.max(0.0));
            }
        }
        if height.is_none() {
            if let Some(h_attr) = data.attr_value(&self.interner, "height") {
                height = parse_px_or_number_hint(h_attr).map(|v| v.max(0.0));
            }
        }

        (left, top, width.unwrap_or(0.0), height.unwrap_or(0.0))
    }

    /// Returns all strict descendants of `root` in iterative pre-order traversal.
    #[must_use]
    pub fn descendants(&self, root: NodeId) -> Vec<NodeId> {
        if self.node(root).is_none() {
            return Vec::new();
        }
        let mut result = Vec::new();
        let mut stack = Vec::new();
        self.push_children_reversed(root, &mut stack);

        while let Some(id) = stack.pop() {
            if result.len() >= self.nodes.len() {
                break;
            }
            result.push(id);
            self.push_children_reversed(id, &mut stack);
        }

        result
    }

    /// Collects all inline `<style>` blocks and external `<link rel="stylesheet" href="...">`
    /// references in document order.
    #[must_use]
    pub fn collect_stylesheet_sources(&self) -> Vec<StylesheetSource> {
        self.stylesheet_sources_matching(|_| true)
    }

    /// Collects sheets whose nonempty media attribute matches the supplied environment.
    #[must_use]
    pub fn stylesheet_sources_matching(
        &self,
        matches: impl Fn(&str) -> bool,
    ) -> Vec<StylesheetSource> {
        self.stylesheet_sources_below(self.root, &matches)
    }

    /// Traverses descendants of `root` in document order, skipping inert subtrees
    /// (`<noscript>` when scripting is active and `<template>`).
    fn active_descendants(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.children(root).iter().copied().rev().collect();
        while let Some(id) = stack.pop() {
            out.push(id);
            let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            else {
                continue;
            };
            let tag = self.interner.resolve(data.tag_name);
            if tag.eq_ignore_ascii_case("noscript") || tag.eq_ignore_ascii_case("template") {
                continue;
            }
            for &child in self.children(id).iter().rev() {
                stack.push(child);
            }
        }
        out
    }

    /// Inline <style> blocks and stylesheet links below root (not entering shadow trees).
    fn stylesheet_sources_below(
        &self,
        root: NodeId,
        matches: &impl Fn(&str) -> bool,
    ) -> Vec<StylesheetSource> {
        let ids: std::sync::Arc<[NodeId]> = match self.document_elements.sheet_nodes() {
            Some(ids) if root == self.root => ids,
            _ => {
                let ids: std::sync::Arc<[NodeId]> = self
                    .active_descendants(root)
                    .into_iter()
                    .filter(|&id| {
                        self.tag_name(id).is_some_and(|tag| {
                            tag.eq_ignore_ascii_case("style") || tag.eq_ignore_ascii_case("link")
                        })
                    })
                    .collect();
                if root == self.root {
                    self.document_elements
                        .set_sheets(std::sync::Arc::clone(&ids));
                }
                ids
            }
        };
        let mut sources = Vec::new();
        for &id in ids.iter() {
            let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            else {
                continue;
            };
            let tag = self.interner.resolve(data.tag_name);
            if (tag.eq_ignore_ascii_case("style") || tag.eq_ignore_ascii_case("link"))
                && data
                    .attr_value(&self.interner, "media")
                    .is_some_and(|query| !query.trim().is_empty() && !matches(query))
            {
                continue;
            }
            if tag.eq_ignore_ascii_case("style") {
                let css = self.style_element_css(id);
                if !css.is_empty() {
                    sources.push(StylesheetSource::Inline(css));
                }
            } else if tag.eq_ignore_ascii_case("link") {
                let is_stylesheet = data.attr_value(&self.interner, "rel").is_some_and(|rel| {
                    rel.split_whitespace()
                        .any(|token| token.eq_ignore_ascii_case("stylesheet"))
                });
                if !is_stylesheet {
                    continue;
                }
                if let Some(href) = data
                    .attr_value(&self.interner, "href")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    sources.push(match self.changed_sheet_css(id) {
                        Some(css) => StylesheetSource::Inline(css),
                        None => StylesheetSource::ExternalHref(href.to_string()),
                    });
                }
            }
        }
        sources
    }

    /// Collects the concatenated text contents of every `<style>` element in document order.
    #[must_use]
    pub fn collect_style_texts(&self) -> Vec<String> {
        self.collect_stylesheet_sources()
            .into_iter()
            .filter_map(|source| match source {
                StylesheetSource::Inline(css) => Some(css),
                StylesheetSource::ExternalHref(_) => None,
            })
            .collect()
    }

    /// Collects non-empty trimmed `src` attribute values from `<img>` elements in document order.
    #[must_use]
    pub fn collect_image_srcs(&self) -> Vec<String> {
        let mut srcs = Vec::new();
        for id in self.descendants(self.root) {
            let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            else {
                continue;
            };
            if !self
                .interner
                .resolve(data.tag_name)
                .eq_ignore_ascii_case("img")
            {
                continue;
            }
            if let Some(src) = data
                .attr_value(&self.interner, "src")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                srcs.push(src.to_string());
            }
        }
        srcs
    }

    /// Collects executable inline `<script>` source strings in document order, skipping `<script>`
    /// tags with non-empty `src` attributes or explicit non-JavaScript MIME types.
    #[must_use]
    pub fn collect_script_texts(&self) -> Vec<String> {
        self.collect_script_sources()
            .into_iter()
            .filter_map(|source| match source {
                ScriptSource::Inline(code) => Some(code),
                ScriptSource::External(_) => None,
            })
            .collect()
    }

    /// Collects executable `<script>` descriptors (both inline and `<script src="...">`) in
    /// document order, skipping explicit non-JavaScript MIME types.
    #[must_use]
    pub fn collect_script_sources(&self) -> Vec<ScriptSource> {
        self.collect_script_elements()
            .into_iter()
            .map(|(_, source)| source)
            .collect()
    }

    /// Whether a script is only for browsers without modules (`<script nomodule>`). Most are
    /// polyfills, which would replace what the engine has.
    #[must_use]
    pub fn is_fallback_script(&self, script: NodeId) -> bool {
        !self.is_module_script(script) && self.get_attribute(script, "nomodule").is_some()
    }

    #[must_use]
    pub fn is_module_script(&self, script: NodeId) -> bool {
        self.get_attribute(script, "type")
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("module"))
    }

    /// Like [`Self::collect_script_sources`], with the `<script>` element of each source, so the
    /// host can expose it as `document.currentScript` while it runs.
    #[must_use]
    pub fn collect_script_elements(&self) -> Vec<(NodeId, ScriptSource)> {
        let mut scripts = Vec::new();
        for id in self.active_descendants(self.root) {
            let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            else {
                continue;
            };
            if !self
                .interner
                .resolve(data.tag_name)
                .eq_ignore_ascii_case("script")
            {
                continue;
            }
            let mime_ok = match data.attr_value(&self.interner, "type") {
                None => true,
                Some(raw_type) => {
                    let trimmed = raw_type.trim();
                    trimmed.is_empty()
                        || trimmed.eq_ignore_ascii_case("text/javascript")
                        || trimmed.eq_ignore_ascii_case("application/javascript")
                        || trimmed.eq_ignore_ascii_case("javascript")
                        || trimmed.eq_ignore_ascii_case("module")
                }
            };
            if !mime_ok || self.is_fallback_script(id) {
                continue;
            }
            if let Some(src) = data
                .attr_value(&self.interner, "src")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                scripts.push((id, ScriptSource::External(src.to_string())));
                continue;
            }
            let code = self.collect_text_children(id);
            if !code.is_empty() {
                scripts.push((id, ScriptSource::Inline(code)));
            }
        }
        scripts
    }

    /// Returns concatenated text contents of `id` (`Text` value or descendant `Text` nodes in
    /// document order).
    #[must_use]
    pub fn text_content(&self, id: NodeId) -> String {
        let Some(node) = self.node(id) else {
            return String::new();
        };
        if let NodeKind::Text(ref text) | NodeKind::Comment(ref text) = node.kind {
            return text.clone();
        }
        let mut out = String::new();
        for desc_id in self.descendants(id) {
            if let Some(Node {
                kind: NodeKind::Text(ref text),
                ..
            }) = self.node(desc_id)
            {
                out.push_str(text);
            }
        }
        out
    }

    /// Current textarea text, including literal whitespace and the legacy value-attribute fallback.
    pub fn textarea_value(&self, id: NodeId) -> String {
        let text = self.text_content(id);
        if text.is_empty() {
            self.get_attribute(id, "value").unwrap_or("").to_owned()
        } else {
            text
        }
    }

    /// Writes the live value and clears an obsolete fallback when the field becomes empty.
    pub fn set_textarea_value(&mut self, id: NodeId, value: &str) -> Result<(), LumenError> {
        self.set_text_content(id, value)?;
        if value.is_empty() {
            self.remove_attribute(id, "value")?;
        }
        Ok(())
    }

    /// Replaces the text contents of `id` (`Text` or `Element`) while enforcing `max_string_bytes`
    /// and reusing an existing direct `Text` child slot when available.
    pub fn set_text_content(&mut self, id: NodeId, text: &str) -> Result<(), LumenError> {
        validate_string_len(text, self.limits.max_string_bytes)?;
        let Some(node) = self.node(id) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_NODE_ID",
                format!("node {} does not exist", id.0),
            ));
        };
        match node.kind {
            NodeKind::Text(_) | NodeKind::Comment(_) => {
                self.revision += 1;
                if let Some(Node {
                    kind: NodeKind::Text(ref mut buf) | NodeKind::Comment(ref mut buf),
                    ..
                }) = self.node_mut(id)
                {
                    *buf = text.to_owned();
                }
                Ok(())
            }
            NodeKind::Element(_) => {
                let children = self.children(id);
                let mut reusable_text_id: Option<NodeId> = None;
                for child_id in children {
                    if reusable_text_id.is_none()
                        && matches!(
                            self.node(child_id).map(|n| &n.kind),
                            Some(NodeKind::Text(_))
                        )
                    {
                        reusable_text_id = Some(child_id);
                    }
                    self.detach_from_parent(child_id);
                }
                if !text.is_empty() {
                    if let Some(tid) = reusable_text_id {
                        if let Some(Node {
                            kind: NodeKind::Text(ref mut buf),
                            ..
                        }) = self.node_mut(tid)
                        {
                            *buf = text.to_owned();
                        }
                        self.append_child(id, tid)?;
                    } else {
                        let tid = self.create_text(text)?;
                        self.append_child(id, tid)?;
                    }
                }
                Ok(())
            }
            NodeKind::Document => Ok(()),
        }
    }

    /// Looks up attribute `name` (ASCII case-insensitive) on element `id`.
    #[must_use]
    pub fn get_attribute(&self, id: NodeId, name: &str) -> Option<&str> {
        let Node {
            kind: NodeKind::Element(data),
            ..
        } = self.node(id)?
        else {
            return None;
        };
        data.attr_value(&self.interner, name)
    }

    /// Sets or inserts attribute `raw_name` to `value` on element `id`, keeping `id`, `classes`,
    /// and `inline_style` synchronized while enforcing `max_string_bytes` and
    /// `max_attributes_per_element`.
    pub fn set_attribute(
        &mut self,
        id: NodeId,
        raw_name: &str,
        value: &str,
    ) -> Result<(), LumenError> {
        let max_str = self.limits.max_string_bytes;
        let max_attrs = self.limits.max_attributes_per_element;
        validate_string_len(raw_name, max_str)?;
        validate_string_len(value, max_str)?;
        if !matches!(self.node(id).map(|n| &n.kind), Some(NodeKind::Element(_))) {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "INVALID_NODE_KIND",
                format!("cannot set attribute on non-element node {}", id.0),
            ));
        }
        let name_atom = intern_ascii_lowercase(&mut self.interner, raw_name, max_str)?;
        self.note_change(id);
        let Some(Node {
            kind: NodeKind::Element(ref mut data),
            ..
        }) = self.nodes.get_mut(id.0 as usize)
        else {
            return Ok(());
        };
        if let Some(existing) = data
            .attributes
            .iter_mut()
            .find(|attr| attr.name == name_atom)
        {
            existing.value = value.to_owned();
        } else {
            if let Err(violation) = check_limit(
                LimitKind::AttributesPerElement,
                data.attributes.len().saturating_add(1),
                max_attrs,
            ) {
                return Err(record_dom_limit(violation));
            }
            data.attributes.push(Attribute {
                name: name_atom,
                value: value.to_owned(),
            });
        }
        if raw_name.eq_ignore_ascii_case("id") {
            data.id = if value.is_empty() {
                None
            } else {
                Some(value.to_owned())
            };
        } else if raw_name.eq_ignore_ascii_case("class") {
            data.classes = value.split_whitespace().map(str::to_owned).collect();
        } else if raw_name.eq_ignore_ascii_case("style") {
            data.inline_style = Some(value.to_owned());
        }
        Ok(())
    }

    /// Removes attribute `raw_name` (ASCII case-insensitive) from element `id`, synchronizing
    /// `id`, `classes`, and `inline_style`.
    pub fn remove_attribute(&mut self, id: NodeId, raw_name: &str) -> Result<bool, LumenError> {
        let Some(Node {
            kind: NodeKind::Element(ref mut data),
            ..
        }) = self.nodes.get_mut(id.0 as usize)
        else {
            return Ok(false);
        };
        let interner = &self.interner;
        let before = data.attributes.len();
        data.attributes
            .retain(|attr| !interner.resolve(attr.name).eq_ignore_ascii_case(raw_name));
        let removed = data.attributes.len() != before;
        if removed {
            if raw_name.eq_ignore_ascii_case("id") {
                data.id = None;
            } else if raw_name.eq_ignore_ascii_case("class") {
                data.classes.clear();
            } else if raw_name.eq_ignore_ascii_case("style") {
                data.inline_style = None;
            }
            self.note_change(id);
        }
        Ok(removed)
    }

    /// Detaches `child` from `parent` if `parent` is currently its parent, returning `Ok(true)` if
    /// removed.
    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> Result<bool, LumenError> {
        if self.node(child).and_then(|n| n.parent) != Some(parent) {
            return Ok(false);
        }
        self.detach_from_parent(child);
        Ok(true)
    }

    /// Returns `true` if element `id` has `class_name` in its `class` token list.
    #[must_use]
    pub fn has_class(&self, id: NodeId, class_name: &str) -> bool {
        let Some(Node {
            kind: NodeKind::Element(data),
            ..
        }) = self.node(id)
        else {
            return false;
        };
        data.has_class(class_name)
    }

    /// Adds `class_name` to element `id`'s class list if absent, returning `Ok(true)` if modified.
    pub fn add_class(&mut self, id: NodeId, class_name: &str) -> Result<bool, LumenError> {
        let trimmed = class_name.trim();
        if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
            return Ok(false);
        }
        let Some(Node {
            kind: NodeKind::Element(data),
            ..
        }) = self.node(id)
        else {
            return Ok(false);
        };
        if data.has_class(trimmed) {
            return Ok(false);
        }
        let mut next = data.classes.clone();
        next.push(trimmed.to_owned());
        let joined = next.join(" ");
        self.set_attribute(id, "class", &joined)?;
        Ok(true)
    }

    /// Removes `class_name` from element `id`'s class list if present, returning `Ok(true)` if
    /// modified.
    pub fn remove_class(&mut self, id: NodeId, class_name: &str) -> Result<bool, LumenError> {
        let trimmed = class_name.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let Some(Node {
            kind: NodeKind::Element(data),
            ..
        }) = self.node(id)
        else {
            return Ok(false);
        };
        if !data.has_class(trimmed) {
            return Ok(false);
        }
        let next: Vec<String> = data
            .classes
            .iter()
            .filter(|c| c.as_str() != trimmed)
            .cloned()
            .collect();
        if next.is_empty() {
            let _ = self.remove_attribute(id, "class")?;
        } else {
            let joined = next.join(" ");
            self.set_attribute(id, "class", &joined)?;
        }
        Ok(true)
    }

    /// Toggles `class_name` on element `id`, returning `Ok(true)` if the class is now present.
    pub fn toggle_class(&mut self, id: NodeId, class_name: &str) -> Result<bool, LumenError> {
        if self.has_class(id, class_name.trim()) {
            let _ = self.remove_class(id, class_name)?;
            Ok(false)
        } else {
            self.add_class(id, class_name)
        }
    }

    /// Reads inline CSS property `prop` (camelCase or kebab-case) from element `id`.
    #[must_use]
    pub fn get_inline_style_property(&self, id: NodeId, prop: &str) -> Option<String> {
        let Node {
            kind: NodeKind::Element(data),
            ..
        } = self.node(id)?
        else {
            return None;
        };
        let raw_style = data.inline_style.as_deref()?;
        let target = camel_to_kebab(prop);
        let mut found: Option<String> = None;
        for decl in raw_style.split(';') {
            let Some((k, v)) = decl.split_once(':') else {
                continue;
            };
            if k.trim().eq_ignore_ascii_case(&target) {
                found = Some(v.trim().to_owned());
            }
        }
        found
    }

    /// Sets (or removes if empty) inline CSS property `prop` (camelCase or kebab-case) on element
    /// `id`, updating both `ElementData::inline_style` and the `"style"` attribute cleanly within
    /// `max_string_bytes`.
    pub fn set_inline_style_property(
        &mut self,
        id: NodeId,
        prop: &str,
        value: &str,
    ) -> Result<(), LumenError> {
        let Some(Node {
            kind: NodeKind::Element(data),
            ..
        }) = self.node(id)
        else {
            return Ok(());
        };
        let target = camel_to_kebab(prop);
        if target.is_empty() {
            return Ok(());
        }
        let val_trimmed = value.trim();
        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut replaced = false;
        let mut found = 0usize;
        let mut same = false;

        if let Some(raw_style) = data.inline_style.as_deref() {
            for decl in raw_style.split(';') {
                let Some((k, v)) = decl.split_once(':') else {
                    continue;
                };
                let k_trim = k.trim();
                let v_trim = v.trim();
                if k_trim.is_empty() {
                    continue;
                }
                if k_trim.eq_ignore_ascii_case(&target) {
                    found += 1;
                    same = v_trim == val_trimmed;
                    if !val_trimmed.is_empty() && !replaced {
                        pairs.push((target.clone(), val_trimmed.to_owned()));
                        replaced = true;
                    }
                } else {
                    pairs.push((k_trim.to_owned(), v_trim.to_owned()));
                }
            }
        }
        // A write that changes nothing leaves the document as it is, so its layout stays
        // current: clearing an absent property or setting the value it already has.
        if (found == 0 && val_trimmed.is_empty()) || (found == 1 && same && !val_trimmed.is_empty())
        {
            return Ok(());
        }
        if !replaced && !val_trimmed.is_empty() {
            pairs.push((target, val_trimmed.to_owned()));
        }

        if pairs.is_empty() {
            if self.get_attribute(id, "style").is_some() {
                let _ = self.remove_attribute(id, "style")?;
            }
            return Ok(());
        }
        let mut out = String::new();
        for (idx, (k, v)) in pairs.into_iter().enumerate() {
            if idx > 0 {
                out.push_str("; ");
            }
            out.push_str(&k);
            out.push_str(": ");
            out.push_str(&v);
        }
        if self.get_attribute(id, "style") == Some(out.as_str()) {
            return Ok(());
        }
        self.set_attribute(id, "style", &out)
    }

    fn collect_text_children(&self, id: NodeId) -> String {
        let mut text_buf = String::new();
        for child_id in self.children(id) {
            if let Some(Node {
                kind: NodeKind::Text(text),
                ..
            }) = self.node(child_id)
            {
                text_buf.push_str(text);
            }
        }
        text_buf
    }

    /// Returns the total number of allocated nodes in this document (including the root and
    /// nodes freed by [`Self::free_unreachable_nodes`]): the bound of every [`NodeId`].
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the first element in document order whose `id` attribute matches `id_attr`.
    #[must_use]
    pub fn get_element_by_id(&self, id_attr: &str) -> Option<NodeId> {
        if id_attr.is_empty() {
            return None;
        }
        for id in self.descendants(self.root) {
            if let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            {
                if data.id.as_deref() == Some(id_attr) {
                    return Some(id);
                }
            }
        }
        None
    }

    /// Returns all elements in document order matching `tag` (ASCII case-insensitive).
    #[must_use]
    pub fn elements_by_tag_name(&self, tag: &str) -> Vec<NodeId> {
        if tag.is_empty() {
            return Vec::new();
        }
        let lowered = if tag.bytes().any(|b| b.is_ascii_uppercase()) {
            Some(tag.to_ascii_lowercase())
        } else {
            None
        };
        let canonical = lowered.as_deref().unwrap_or(tag);
        let target_atom = self.interner.lookup(canonical);

        let mut matches = Vec::new();
        for id in self.descendants(self.root) {
            if let Some(Node {
                kind: NodeKind::Element(data),
                ..
            }) = self.node(id)
            {
                let is_match = match target_atom {
                    Some(atom) if data.tag_name == atom => true,
                    _ => self
                        .interner
                        .resolve(data.tag_name)
                        .eq_ignore_ascii_case(tag),
                };
                if is_match {
                    matches.push(id);
                }
            }
        }
        matches
    }

    fn reserve_node_slot(&mut self) -> Result<u32, LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::DomNodes,
            self.live_node_count().saturating_add(1),
            self.limits.max_dom_nodes,
        ) {
            return Err(record_dom_limit(violation));
        }
        let Ok(raw_id) = u32::try_from(self.nodes.len()) else {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Dom,
                "DOM_NODE_ID_OVERFLOW",
                "DOM node arena exceeded u32::MAX",
            ));
        };
        Ok(raw_id)
    }

    fn create_character_node(
        &mut self,
        text: &str,
        make_kind: fn(String) -> NodeKind,
    ) -> Result<NodeId, LumenError> {
        let raw_id = self.reserve_node_slot()?;
        validate_string_len(text, self.limits.max_string_bytes)?;

        let id = NodeId(raw_id);
        self.nodes.push(Node {
            id,
            kind: make_kind(text.to_owned()),
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            depth: 0,
        });
        Ok(id)
    }

    fn detach_from_parent(&mut self, child: NodeId) {
        let Some(child_node) = self.nodes.get(child.0 as usize) else {
            return;
        };
        let Some(old_parent) = child_node.parent else {
            return;
        };
        let prev = child_node.prev_sibling;
        let next = child_node.next_sibling;
        self.note_change(old_parent);
        self.invalidate_document_elements(child);

        if let Some(prev_id) = prev {
            self.nodes[prev_id.0 as usize].next_sibling = next;
        } else {
            self.nodes[old_parent.0 as usize].first_child = next;
        }
        if let Some(next_id) = next {
            self.nodes[next_id.0 as usize].prev_sibling = prev;
        } else {
            self.nodes[old_parent.0 as usize].last_child = prev;
        }

        let child_mut = &mut self.nodes[child.0 as usize];
        child_mut.parent = None;
        child_mut.prev_sibling = None;
        child_mut.next_sibling = None;
    }

    fn max_subtree_offset(&self, root: NodeId) -> usize {
        let mut max_offset = 0usize;
        let mut stack = vec![(root, 0usize)];
        let mut guard = 0usize;
        while let Some((id, offset)) = stack.pop() {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            if offset > max_offset {
                max_offset = offset;
            }
            let mut cursor = self.nodes.get(id.0 as usize).and_then(|n| n.first_child);
            let mut sibling_guard = 0usize;
            while let Some(child_id) = cursor {
                sibling_guard += 1;
                if sibling_guard > self.nodes.len() {
                    break;
                }
                stack.push((child_id, offset.saturating_add(1)));
                cursor = self
                    .nodes
                    .get(child_id.0 as usize)
                    .and_then(|n| n.next_sibling);
            }
        }
        max_offset
    }

    fn update_subtree_depths(&mut self, root: NodeId, root_depth: u16) {
        let mut stack = Vec::new();
        let mut cursor = self.nodes.get(root.0 as usize).and_then(|n| n.first_child);
        let mut init_guard = 0usize;
        while let Some(child_id) = cursor {
            init_guard += 1;
            if init_guard > self.nodes.len() {
                break;
            }
            stack.push((child_id, root_depth.saturating_add(1)));
            cursor = self
                .nodes
                .get(child_id.0 as usize)
                .and_then(|n| n.next_sibling);
        }

        let mut guard = 0usize;
        while let Some((id, depth)) = stack.pop() {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            if let Some(node) = self.nodes.get_mut(id.0 as usize) {
                node.depth = depth;
            }
            let mut child_cursor = self.nodes.get(id.0 as usize).and_then(|n| n.first_child);
            let mut child_guard = 0usize;
            while let Some(sub_id) = child_cursor {
                child_guard += 1;
                if child_guard > self.nodes.len() {
                    break;
                }
                stack.push((sub_id, depth.saturating_add(1)));
                child_cursor = self
                    .nodes
                    .get(sub_id.0 as usize)
                    .and_then(|n| n.next_sibling);
            }
        }
    }

    fn push_children_reversed(&self, parent: NodeId, stack: &mut Vec<NodeId>) {
        let mut cursor = self.nodes.get(parent.0 as usize).and_then(|n| n.last_child);
        let mut guard = 0usize;
        while let Some(child_id) = cursor {
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            stack.push(child_id);
            cursor = self
                .nodes
                .get(child_id.0 as usize)
                .and_then(|n| n.prev_sibling);
        }
    }

    /// Returns HTML `(width, height)` attributes for a `<canvas>` element, defaulting to `(300, 150)`.
    #[must_use]
    pub fn canvas_dimensions(&self, node_id: NodeId) -> (u32, u32) {
        let parse_dim = |raw: Option<&str>, fallback: u32| -> u32 {
            let Some(text) = raw else {
                return fallback;
            };
            let trimmed = text.trim();
            let digits = if trimmed.len() >= 2
                && trimmed.is_char_boundary(trimmed.len() - 2)
                && trimmed[trimmed.len() - 2..].eq_ignore_ascii_case("px")
            {
                &trimmed[..trimmed.len() - 2]
            } else {
                trimmed
            };
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return fallback;
            }
            digits
                .parse::<u32>()
                .ok()
                .filter(|&v| v > 0)
                .unwrap_or(fallback)
        };
        let w = parse_dim(self.get_attribute(node_id, "width"), 300);
        let h = parse_dim(self.get_attribute(node_id, "height"), 150);
        (w, h)
    }

    /// Returns a read-only reference to the backing RGBA surface for a `<canvas>` element, if allocated.
    #[must_use]
    pub fn canvas_surface(&self, node_id: NodeId) -> Option<&CanvasSurface> {
        self.canvases.get(&node_id)
    }

    /// Ensures a bounded [`CanvasSurface`] exists (and matches current `<canvas>` width/height attributes).
    pub fn ensure_canvas_surface(
        &mut self,
        node_id: NodeId,
    ) -> Result<&mut CanvasSurface, LumenError> {
        let (w, h) = self.canvas_dimensions(node_id);
        let byte_len = self
            .limits
            .validate_image_dimensions(w, h)
            .map_err(record_dom_limit)?;

        if !self.canvases.contains_key(&node_id) {
            if let Err(violation) = check_limit(
                LimitKind::CanvasElements,
                self.canvases.len().saturating_add(1),
                self.limits.max_canvas_elements,
            ) {
                return Err(record_dom_limit(violation));
            }
            self.canvases
                .insert(node_id, CanvasSurface::new(w, h, byte_len));
        }

        let surface = self
            .canvases
            .get_mut(&node_id)
            .expect("canvas surface inserted above");
        if surface.width != w || surface.height != h {
            *surface = CanvasSurface::new(w, h, byte_len);
        }
        Ok(surface)
    }

    /// Increments the frame drawing operation counter on a `<canvas>` surface within
    /// `max_canvas_ops_per_frame`.
    pub fn step_canvas_op(&mut self, node_id: NodeId) -> Result<&mut CanvasSurface, LumenError> {
        let max_ops = self.limits.max_canvas_ops_per_frame;
        let surface = self.ensure_canvas_surface(node_id)?;
        let next = surface.ops_count.saturating_add(1);
        if let Err(violation) = check_limit(LimitKind::CanvasOpsPerFrame, next, max_ops) {
            return Err(record_dom_limit(violation));
        }
        surface.ops_count = next;
        Ok(surface)
    }
}

fn validate_string_len(s: &str, max_bytes: usize) -> Result<(), LumenError> {
    if let Err(violation) = check_limit(LimitKind::StringBytes, s.len(), max_bytes) {
        return Err(record_dom_limit(violation));
    }
    Ok(())
}

fn intern_ascii_lowercase(
    interner: &mut StringInterner,
    raw: &str,
    max_bytes: usize,
) -> Result<Atom, LumenError> {
    if raw.bytes().any(|b| b.is_ascii_uppercase()) {
        interner.intern(&raw.to_ascii_lowercase(), max_bytes)
    } else {
        interner.intern(raw, max_bytes)
    }
}

fn record_dom_limit(violation: lumen_limits::LimitViolation) -> LumenError {
    lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Dom,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

fn camel_to_kebab(prop: &str) -> String {
    let trimmed = prop.trim();
    if trimmed.starts_with("--") {
        return trimmed.to_owned();
    }
    let mut out = String::with_capacity(trimmed.len() + 4);
    for ch in trimmed.chars() {
        if ch.is_ascii_uppercase() {
            if !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// `(x, y, width, height)` with zeros in place of what is not a finite size or place.
fn finite_rect(x: f32, y: f32, width: f32, height: f32) -> (f32, f32, f32, f32) {
    let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
    (
        finite(x),
        finite(y),
        finite(width).max(0.0),
        finite(height).max(0.0),
    )
}

fn parse_px_or_number_hint(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let num_str = if trimmed.len() >= 2
        && trimmed.is_char_boundary(trimmed.len() - 2)
        && trimmed[trimmed.len() - 2..].eq_ignore_ascii_case("px")
    {
        trimmed[..trimmed.len() - 2].trim()
    } else {
        trimmed
    };
    let val = num_str.parse::<f32>().ok()?;
    if val.is_finite() {
        Some(val)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_links_siblings_classes_id_and_inline_style() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        assert_eq!(doc.node_count(), 1);
        assert_eq!(doc.node(root).expect("root exists").depth, 0);

        let div = doc
            .create_element(
                "DIV",
                &[
                    ("ID", "hero"),
                    ("CLASS", "card  primary\trounded"),
                    ("STYLE", "color: red; padding: 8px"),
                    ("data-role", "banner"),
                    ("data-role", "ignored-dup"),
                ],
            )
            .expect("create div");
        doc.append_child(root, div).expect("append div");

        let p = doc.create_element("p", &[]).expect("create p");
        let text = doc.create_text("Hello DOM").expect("create text");
        let comment = doc.create_comment("note").expect("create comment");

        doc.append_child(div, p).expect("append p");
        doc.append_child(p, text).expect("append text");
        doc.append_child(div, comment).expect("append comment");

        assert_eq!(doc.tag_name(div), Some("div"));
        assert_eq!(doc.tag_name(text), None);
        assert_eq!(doc.children(div), vec![p, comment]);
        assert_eq!(doc.descendants(root), vec![div, p, text, comment]);
        assert_eq!(doc.get_element_by_id("hero"), Some(div));
        assert_eq!(doc.get_element_by_id("missing"), None);
        assert_eq!(doc.get_element_by_id(""), None);
        assert_eq!(doc.elements_by_tag_name("DIV"), vec![div]);
        assert_eq!(doc.elements_by_tag_name("p"), vec![p]);

        let div_node = doc.node(div).expect("div node");
        assert_eq!(div_node.depth, 1);
        assert_eq!(doc.node(p).expect("p node").depth, 2);
        assert_eq!(doc.node(text).expect("text node").depth, 3);

        let NodeKind::Element(ref data) = div_node.kind else {
            panic!("expected element node");
        };
        assert_eq!(doc.resolve_atom(data.tag_name), "div");
        assert_eq!(data.id.as_deref(), Some("hero"));
        assert_eq!(data.classes, vec!["card", "primary", "rounded"]);
        assert_eq!(
            data.inline_style.as_deref(),
            Some("color: red; padding: 8px")
        );
        assert!(data.has_class("primary"));
        assert!(!data.has_class("secondary"));
        assert!(!data.has_class(""));
        assert_eq!(data.attr_value(doc.interner(), "DATA-ROLE"), Some("banner"));
        assert_eq!(data.attr_value(doc.interner(), "missing"), None);
    }

    #[test]
    fn collect_style_texts_gathers_all_style_elements_in_order() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let head = doc.create_element("head", &[]).expect("head");
        let s1 = doc.create_element("STYLE", &[]).expect("s1");
        let t1 = doc.create_text("h1 { color: red; }").expect("t1");
        let body = doc.create_element("body", &[]).expect("body");
        let s2 = doc.create_element("style", &[]).expect("s2");
        let t2a = doc.create_text("p { ").expect("t2a");
        let t2b = doc.create_text("margin: 0; }").expect("t2b");
        let s3 = doc.create_element("style", &[]).expect("empty style");

        doc.append_child(root, head).expect("append head");
        doc.append_child(head, s1).expect("append s1");
        doc.append_child(s1, t1).expect("append t1");
        doc.append_child(root, body).expect("append body");
        doc.append_child(body, s2).expect("append s2");
        doc.append_child(s2, t2a).expect("append t2a");
        doc.append_child(s2, t2b).expect("append t2b");
        doc.append_child(body, s3).expect("append s3");

        assert_eq!(
            doc.collect_style_texts(),
            vec![
                "h1 { color: red; }".to_string(),
                "p { margin: 0; }".to_string(),
            ]
        );
    }

    #[test]
    fn enforces_node_attribute_string_and_depth_limits() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("dom_limits");
        let limits = ResourceLimits {
            max_dom_nodes: 4,
            max_dom_depth: 2,
            max_attributes_per_element: 2,
            max_string_bytes: 10,
            ..ResourceLimits::strict_for_tests()
        };
        let mut doc = Document::new(limits);
        let root = doc.root();

        let err_attrs = doc
            .create_element("div", &[("a", "1"), ("b", "2"), ("c", "3")])
            .expect_err("too many attributes");
        assert_eq!(err_attrs.code, LimitKind::AttributesPerElement.as_str());

        let err_str = doc
            .create_text("more than 10 bytes!")
            .expect_err("oversized text");
        assert_eq!(err_str.code, LimitKind::StringBytes.as_str());

        let n1 = doc.create_element("div", &[]).expect("node 2");
        let n2 = doc.create_element("div", &[]).expect("node 3");
        let n3 = doc.create_element("div", &[]).expect("node 4");
        assert_eq!(doc.node_count(), 4);

        let err_nodes = doc.create_element("div", &[]).expect_err("max nodes");
        assert_eq!(err_nodes.code, LimitKind::DomNodes.as_str());

        doc.append_child(root, n1).expect("depth 1");
        doc.append_child(n1, n2).expect("depth 2");
        let err_depth = doc
            .append_child(n2, n3)
            .expect_err("depth 3 exceeds limit 2");
        assert_eq!(err_depth.code, LimitKind::DomDepth.as_str());
    }

    #[test]
    fn reparenting_and_cycle_rejection_preserve_tree_invariants() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("dom_cycles");
        let limits = ResourceLimits {
            max_dom_depth: 3,
            ..ResourceLimits::strict_for_tests()
        };
        let mut doc = Document::new(limits);
        let root = doc.root();

        let a = doc.create_element("div", &[("id", "a")]).expect("a");
        let b = doc.create_element("div", &[("id", "b")]).expect("b");
        let c = doc.create_element("div", &[("id", "c")]).expect("c");
        let d = doc.create_element("div", &[("id", "d")]).expect("d");

        doc.append_child(root, a).expect("root -> a");
        doc.append_child(root, b).expect("root -> b");
        doc.append_child(b, c).expect("b -> c");
        doc.append_child(c, d).expect("c -> d (depth 3)");

        assert_eq!(doc.children(root), vec![a, b]);
        assert!(doc.append_child(a, a).is_err());
        assert!(doc.append_child(d, b).is_err());

        // Moving subtree b -> c -> d under a would put d at depth 4 (> max_dom_depth 3).
        assert!(doc.append_child(a, b).is_err());
        assert_eq!(doc.children(root), vec![a, b]);

        // Moving leaf d under a succeeds and detaches d from c.
        doc.append_child(a, d).expect("a -> d");
        assert_eq!(doc.children(c), Vec::<NodeId>::new());
        assert_eq!(doc.children(a), vec![d]);
        assert_eq!(doc.node(d).expect("d").depth, 2);
    }

    #[test]
    fn deep_tree_and_over_ten_thousand_nodes_traverse_without_stack_overflow() {
        let limits = ResourceLimits {
            max_dom_nodes: 12_000,
            max_dom_depth: 12_000,
            ..ResourceLimits::default()
        };
        let mut doc = Document::new(limits);
        let mut parent = doc.root();

        for _ in 0..10_500 {
            let el = doc.create_element("div", &[]).expect("create node");
            doc.append_child(parent, el).expect("append node");
            parent = el;
        }

        assert_eq!(doc.node_count(), 10_501);
        let all = doc.descendants(doc.root());
        assert_eq!(all.len(), 10_500);
        assert_eq!(doc.node(parent).expect("leaf").depth, 10_500);
    }

    #[test]
    fn collect_stylesheet_sources_preserves_order_and_filters_links() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let head = doc.create_element("head", &[]).expect("head");
        let body = doc.create_element("body", &[]).expect("body");

        let link_icon = doc
            .create_element("link", &[("rel", "icon"), ("href", "favicon.ico")])
            .expect("icon");
        let link_first = doc
            .create_element("link", &[("rel", "stylesheet"), ("href", "reset.css")])
            .expect("link_first");
        let style_one = doc.create_element("STYLE", &[]).expect("style_one");
        let style_one_text = doc.create_text("body { margin: 0; }").expect("t1");
        let link_alt_sheet = doc
            .create_element(
                "LINK",
                &[("REL", "alternate StyleSheet"), ("HREF", "  /dark.css \t")],
            )
            .expect("link_alt_sheet");
        let link_alt_only = doc
            .create_element("link", &[("rel", "alternate"), ("href", "alt.html")])
            .expect("link_alt_only");
        let link_substring_rel = doc
            .create_element("link", &[("rel", "stylesheets"), ("href", "bad.css")])
            .expect("link_substring_rel");
        let link_missing_href = doc
            .create_element("link", &[("rel", "stylesheet")])
            .expect("link_missing_href");
        let link_empty_href = doc
            .create_element("link", &[("rel", "stylesheet"), ("href", "  \n ")])
            .expect("link_empty_href");
        let link_missing_rel = doc
            .create_element("link", &[("href", "norel.css")])
            .expect("link_missing_rel");

        let style_empty = doc.create_element("style", &[]).expect("style_empty");
        let style_two = doc.create_element("style", &[]).expect("style_two");
        let style_two_a = doc.create_text("p { ").expect("t2a");
        let style_two_b = doc.create_text("color: red; }").expect("t2b");
        let link_in_body = doc
            .create_element(
                "link",
                &[("rel", "stylesheet alternate"), ("href", "body.css")],
            )
            .expect("link_in_body");

        doc.append_child(root, head).expect("append head");
        doc.append_child(head, link_icon).expect("append icon");
        doc.append_child(head, link_first)
            .expect("append link_first");
        doc.append_child(head, style_one).expect("append style_one");
        doc.append_child(style_one, style_one_text).expect("t1");
        doc.append_child(head, link_alt_sheet)
            .expect("append link_alt_sheet");
        doc.append_child(head, link_alt_only)
            .expect("append link_alt_only");
        doc.append_child(head, link_substring_rel)
            .expect("append link_substring_rel");
        doc.append_child(head, link_missing_href)
            .expect("append link_missing_href");
        doc.append_child(head, link_empty_href)
            .expect("append link_empty_href");
        doc.append_child(head, link_missing_rel)
            .expect("append link_missing_rel");

        doc.append_child(root, body).expect("append body");
        doc.append_child(body, style_empty)
            .expect("append style_empty");
        doc.append_child(body, style_two).expect("append style_two");
        doc.append_child(style_two, style_two_a).expect("t2a");
        doc.append_child(style_two, style_two_b).expect("t2b");
        doc.append_child(body, link_in_body)
            .expect("append link_in_body");

        assert_eq!(
            doc.collect_stylesheet_sources(),
            vec![
                StylesheetSource::ExternalHref("reset.css".to_string()),
                StylesheetSource::Inline("body { margin: 0; }".to_string()),
                StylesheetSource::ExternalHref("/dark.css".to_string()),
                StylesheetSource::Inline("p { color: red; }".to_string()),
                StylesheetSource::ExternalHref("body.css".to_string()),
            ]
        );
        assert_eq!(
            doc.collect_style_texts(),
            vec![
                "body { margin: 0; }".to_string(),
                "p { color: red; }".to_string(),
            ]
        );
    }

    #[test]
    fn collect_stylesheet_sources_and_scripts_skip_noscript_and_template() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let head = doc.create_element("head", &[]).unwrap();
        let noscript = doc.create_element("noscript", &[]).unwrap();
        let ns_style = doc.create_element("style", &[]).unwrap();
        let ns_css = doc.create_text("body { display: none; }").unwrap();
        let ns_script = doc.create_element("script", &[]).unwrap();
        let ns_js = doc.create_text("window.ranNoscript = true;").unwrap();
        let template = doc.create_element("template", &[]).unwrap();
        let tpl_style = doc.create_element("style", &[]).unwrap();
        let tpl_css = doc.create_text("body { color: red; }").unwrap();
        let active_style = doc.create_element("style", &[]).unwrap();
        let active_css = doc.create_text("body { margin: 0; }").unwrap();

        doc.append_child(root, head).unwrap();
        doc.append_child(head, noscript).unwrap();
        doc.append_child(noscript, ns_style).unwrap();
        doc.append_child(ns_style, ns_css).unwrap();
        doc.append_child(noscript, ns_script).unwrap();
        doc.append_child(ns_script, ns_js).unwrap();
        doc.append_child(head, template).unwrap();
        doc.append_child(template, tpl_style).unwrap();
        doc.append_child(tpl_style, tpl_css).unwrap();
        doc.append_child(head, active_style).unwrap();
        doc.append_child(active_style, active_css).unwrap();

        assert_eq!(
            doc.collect_stylesheet_sources(),
            vec![StylesheetSource::Inline("body { margin: 0; }".to_string())]
        );
        assert!(doc.collect_script_sources().is_empty());
    }

    #[test]
    fn collect_image_srcs_extracts_trimmed_non_empty_src_in_order() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let body = doc.create_element("body", &[]).expect("body");
        let div = doc
            .create_element("div", &[("src", "ignored-div.png")])
            .expect("div");
        let img1 = doc
            .create_element("img", &[("src", "hero.png")])
            .expect("img1");
        let img_missing = doc
            .create_element("img", &[("alt", "no src")])
            .expect("img_missing");
        let img_empty = doc
            .create_element("img", &[("src", "   \t\n")])
            .expect("img_empty");
        let img2 = doc
            .create_element("IMG", &[("SRC", "  /assets/Banner.SVG  ")])
            .expect("img2");
        let img3 = doc
            .create_element("img", &[("src", "footer.webp")])
            .expect("img3");

        doc.append_child(root, body).expect("append body");
        doc.append_child(body, img1).expect("append img1");
        doc.append_child(body, div).expect("append div");
        doc.append_child(div, img_missing)
            .expect("append img_missing");
        doc.append_child(div, img_empty).expect("append img_empty");
        doc.append_child(div, img2).expect("append img2");
        doc.append_child(body, img3).expect("append img3");

        assert_eq!(
            doc.collect_image_srcs(),
            vec![
                "hero.png".to_string(),
                "/assets/Banner.SVG".to_string(),
                "footer.webp".to_string(),
            ]
        );
    }

    #[test]
    fn unchanged_inline_style_writes_keep_the_revision() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let el = doc.create_element("div", &[]).expect("div");
        doc.append_child(doc.root(), el).expect("append");
        let start = doc.revision();
        doc.set_laid_out_revision(start);
        doc.set_inline_style_property(el, "transition", "")
            .expect("clear absent");
        assert_eq!(doc.revision(), start);
        assert!(doc.is_layout_current());
        assert_eq!(doc.get_attribute(el, "style"), None);

        doc.set_inline_style_property(el, "color", "red")
            .expect("set color");
        let styled = doc.revision();
        assert!(styled > start);
        doc.set_laid_out_revision(styled);
        doc.set_inline_style_property(el, "color", " red ")
            .expect("same color");
        doc.set_inline_style_property(el, "transform", "")
            .expect("clear other");
        assert_eq!(doc.revision(), styled);
        assert!(doc.is_layout_current());

        doc.set_attribute(el, "style", "color:red;")
            .expect("raw style");
        let raw = doc.revision();
        doc.set_inline_style_property(el, "color", "red")
            .expect("same raw color");
        assert_eq!(doc.revision(), raw);

        doc.set_inline_style_property(el, "color", "")
            .expect("clear color");
        assert!(doc.revision() > raw);
        assert_eq!(doc.get_attribute(el, "style"), None);
    }

    #[test]
    fn supports_safe_dom_mutations_classlist_inline_style_and_script_collection() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let body = doc.create_element("body", &[]).expect("body");
        let s1 = doc.create_element("script", &[]).expect("s1");
        let t1 = doc.create_text("let a = 1;").expect("t1");
        let s_ext = doc
            .create_element("script", &[("src", "app.js")])
            .expect("s_ext");
        let t_ext = doc.create_text("ignored();").expect("t_ext");
        let s_json = doc
            .create_element("script", &[("type", "application/json")])
            .expect("s_json");
        let t_json = doc.create_text("{\"a\":1}").expect("t_json");
        let box_el = doc
            .create_element("div", &[("id", "card"), ("class", "alpha beta")])
            .expect("box");

        doc.append_child(root, body).expect("append body");
        doc.append_child(body, s1).expect("append s1");
        doc.append_child(s1, t1).expect("append t1");
        doc.append_child(body, s_ext).expect("append s_ext");
        doc.append_child(s_ext, t_ext).expect("append t_ext");
        doc.append_child(body, s_json).expect("append s_json");
        doc.append_child(s_json, t_json).expect("append t_json");
        doc.append_child(body, box_el).expect("append box");

        assert_eq!(doc.collect_script_texts(), vec!["let a = 1;".to_string()]);

        let before_nodes = doc.node_count();
        doc.set_text_content(box_el, "Initial").expect("set text 1");
        let after_first = doc.node_count();
        assert_eq!(after_first, before_nodes + 1);
        doc.set_text_content(box_el, "Updated").expect("set text 2");
        assert_eq!(
            doc.node_count(),
            after_first,
            "repeated set_text_content should reuse detached text node"
        );
        assert_eq!(doc.text_content(box_el), "Updated");

        assert!(doc.has_class(box_el, "alpha"));
        assert!(doc.add_class(box_el, "gamma").expect("add class"));
        assert!(!doc.add_class(box_el, "gamma").expect("dup add class"));
        assert!(doc.remove_class(box_el, "beta").expect("remove class"));
        assert!(!doc.toggle_class(box_el, "alpha").expect("toggle off"));
        assert!(doc.toggle_class(box_el, "alpha").expect("toggle on"));
        assert_eq!(doc.get_attribute(box_el, "CLASS"), Some("gamma alpha"));

        doc.set_inline_style_property(box_el, "backgroundColor", "#16a34a")
            .expect("set bg");
        doc.set_inline_style_property(box_el, "font-size", "18px")
            .expect("set font-size");
        assert_eq!(
            doc.get_inline_style_property(box_el, "background-color")
                .as_deref(),
            Some("#16a34a")
        );
        doc.set_inline_style_property(box_el, "backgroundColor", "")
            .expect("clear bg");
        assert_eq!(
            doc.get_inline_style_property(box_el, "background-color"),
            None
        );
        assert_eq!(doc.get_attribute(box_el, "style"), Some("font-size: 18px"));

        assert!(doc.remove_attribute(box_el, "id").expect("remove id"));
        assert_eq!(doc.get_element_by_id("card"), None);
        assert!(doc.remove_child(body, box_el).expect("remove child"));
        assert!(!doc.children(body).contains(&box_el));
    }

    #[test]
    fn supports_canvas_surface_drawing_resizing_and_limits() {
        let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("dom_canvas_surface");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let canvas = doc
            .create_element("canvas", &[("width", "40"), ("height", "20")])
            .expect("canvas");
        doc.append_child(doc.root(), canvas).expect("append");
        assert_eq!(doc.canvas_dimensions(canvas), (40, 20));

        {
            let surf = doc.step_canvas_op(canvas).expect("op 1");
            surf.fill_rgba = [0x16, 0xa3, 0x4a, 255];
            surf.fill_rect(2.0, 2.0, 10.0, 10.0);
            surf.stroke_rgba = [0xff, 0x00, 0x00, 255];
            surf.line_width = 2.0;
            surf.stroke_rect(20.0, 4.0, 12.0, 12.0);
            surf.clear_rect(4.0, 4.0, 4.0, 4.0);
        }
        let s = doc.canvas_surface(canvas).expect("surface");
        let px_filled = &s.rgba_pixels[((2 * 40 + 2) * 4)..((2 * 40 + 2) * 4 + 4)];
        assert_eq!(px_filled, &[0x16, 0xa3, 0x4a, 255]);
        let px_cleared = &s.rgba_pixels[((5 * 40 + 5) * 4)..((5 * 40 + 5) * 4 + 4)];
        assert_eq!(px_cleared, &[0, 0, 0, 0]);

        // Changing canvas width resets surface cleanly.
        doc.set_attribute(canvas, "width", "24").expect("resize");
        let resized = doc.ensure_canvas_surface(canvas).expect("ensure resized");
        assert_eq!(resized.width, 24);
        assert_eq!(resized.height, 20);
        assert_eq!(resized.rgba_pixels.len(), 24 * 20 * 4);
        assert!(resized.rgba_pixels.iter().all(|&b| b == 0));

        // Exceeding max_canvas_ops_per_frame fails closed with CANVAS_OPS_PER_FRAME.
        for _ in 0..limits.max_canvas_ops_per_frame {
            doc.step_canvas_op(canvas).expect("within op cap");
        }
        let err = doc.step_canvas_op(canvas).expect_err("op cap exceeded");
        assert_eq!(err.code, LimitKind::CanvasOpsPerFrame.as_str());
    }

    #[test]
    fn supports_element_children_parent_element_and_layout_rects() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let parent = doc
            .create_element(
                "div",
                &[("style", "left: 12px; top: 8px; width: 100px; height: 40px")],
            )
            .expect("parent");
        let txt = doc.create_text("hi").expect("text");
        let child_a = doc.create_element("span", &[("width", "30")]).expect("a");
        let comment = doc.create_comment("skip").expect("comment");
        let child_b = doc.create_element("svg", &[("height", "25")]).expect("b");

        doc.append_child(root, parent).expect("append parent");
        doc.append_child(parent, txt).expect("append txt");
        doc.append_child(parent, child_a).expect("append a");
        doc.append_child(parent, comment).expect("append comment");
        doc.append_child(parent, child_b).expect("append b");

        assert_eq!(doc.parent_element(parent), None);
        assert_eq!(doc.parent_element(child_a), Some(parent));
        assert_eq!(doc.element_children(parent), vec![child_a, child_b]);
        assert_eq!(
            doc.layout_rect_or_estimate(parent),
            (12.0, 8.0, 100.0, 40.0)
        );
        assert_eq!(doc.layout_rect_or_estimate(child_a), (0.0, 0.0, 30.0, 0.0));
        assert_eq!(doc.layout_rect_or_estimate(child_b), (0.0, 0.0, 0.0, 25.0));

        doc.set_layout_rect(child_a, 15.0, 22.0, 48.0, 18.0);
        assert_eq!(doc.layout_rect(child_a), Some((15.0, 22.0, 48.0, 18.0)));
        assert_eq!(
            doc.layout_rect_or_estimate(child_a),
            (15.0, 22.0, 48.0, 18.0)
        );
        assert_eq!(
            doc.bounding_rect_or_estimate(child_a),
            (15.0, 22.0, 48.0, 18.0)
        );
        doc.set_transformed_rect(child_a, 30.0, f32::NAN, 18.0, -48.0);
        assert_eq!(
            doc.bounding_rect_or_estimate(child_a),
            (30.0, 0.0, 18.0, 0.0)
        );
        assert_eq!(doc.layout_rect(child_a), Some((15.0, 22.0, 48.0, 18.0)));

        doc.clear_layout_rects();
        assert_eq!(doc.layout_rect(child_a), None);
        assert_eq!(
            doc.bounding_rect_or_estimate(child_a),
            doc.layout_rect_or_estimate(child_a)
        );
    }

    #[test]
    fn collects_inline_and_external_script_sources_in_document_order() {
        let mut doc = Document::new(ResourceLimits::strict_for_tests());
        let root = doc.root();
        let head = doc.create_element("head", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let s1 = doc
            .create_element("script", &[("src", "  app.js  ")])
            .unwrap();
        let s2 = doc.create_element("script", &[]).unwrap();
        let s2_txt = doc.create_text("window.x = 1;").unwrap();
        let s3 = doc
            .create_element("script", &[("type", "application/json")])
            .unwrap();
        let s3_txt = doc.create_text("{}").unwrap();
        let s4 = doc
            .create_element("script", &[("type", "module"), ("src", "mod.js")])
            .unwrap();

        doc.append_child(root, head).unwrap();
        doc.append_child(root, body).unwrap();
        doc.append_child(head, s1).unwrap();
        doc.append_child(body, s2).unwrap();
        doc.append_child(s2, s2_txt).unwrap();
        doc.append_child(body, s3).unwrap();
        doc.append_child(s3, s3_txt).unwrap();
        doc.append_child(body, s4).unwrap();

        assert_eq!(
            doc.collect_script_sources(),
            vec![
                ScriptSource::External("app.js".to_string()),
                ScriptSource::Inline("window.x = 1;".to_string()),
                ScriptSource::External("mod.js".to_string()),
            ]
        );
        assert_eq!(
            doc.collect_script_texts(),
            vec!["window.x = 1;".to_string()]
        );
    }
}
