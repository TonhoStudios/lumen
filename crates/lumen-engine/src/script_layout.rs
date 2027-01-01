//! The layout of a page while its scripts run.
//!
//! A script that changes the page and then measures an element expects the size after the
//! change: a carousel creates its list and reads its width in the same function. Frames come
//! too late for that, so the script context asks [`ScriptLayout`] for a layout when geometry
//! is read and the document has changed since the last one.
//!
//! Only styles and positions are computed; nothing is painted. The base styles are used,
//! without the running animations and transitions, which the next frame applies. A page may
//! change and measure in a loop, so the time these layouts take is limited ([`Allowance`]);
//! past the limit scripts read the last layout.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumen_css::{
    ComputedStyle, ContainerSizes, InteractionState as CssInteractionState, MediaContext,
    PreparedSheets, PseudoElement, RestyleScope, Stylesheet,
};
use lumen_dom::{Document, NodeId};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_font::{FontDecodeCache, FontRegistry};
use lumen_layout::{LayoutImage, LayoutInteractionState, PageInputs, ViewportScroll};
use lumen_limits::ResourceLimits;

use crate::container_queries::{
    measured_containers_from_page, styles_have_containers, MAX_CONTAINER_PASSES,
};

/// The most time a burst of layouts may take.
const MAX_CREDIT: f64 = 2.0;
/// The part of the time that passes which is given back for further layouts.
const REFILL: f64 = 0.25;

/// How long layouts asked for by scripts may still take: a credit that a layout uses up and
/// that comes back with time.
#[derive(Debug)]
struct Allowance {
    /// In seconds; below zero after a layout that took more than there was.
    credit: f64,
    counted_until: Instant,
}

impl Allowance {
    fn new(now: Instant) -> Self {
        Self {
            credit: MAX_CREDIT,
            counted_until: now,
        }
    }

    fn has_credit(&mut self, now: Instant) -> bool {
        let passed = now.saturating_duration_since(self.counted_until);
        self.credit = passed
            .as_secs_f64()
            .mul_add(REFILL, self.credit)
            .min(MAX_CREDIT);
        self.counted_until = now;
        self.credit > 0.0
    }

    fn spend(&mut self, time: Duration) {
        self.credit -= time.as_secs_f64();
    }
}

/// Where the fonts of the page come from.
#[derive(Debug)]
pub(crate) enum PageFonts {
    /// The files of the web fonts by address, for the `@font-face` rules of the sheets.
    Files(HashMap<String, Vec<u8>>),
    Registry(FontRegistry),
}

/// What the layout of a page depends on besides the document and its sheets.
#[derive(Debug)]
pub(crate) struct ScriptLayoutInputs {
    pub fonts: PageFonts,
    pub images: HashMap<String, LayoutImage>,
    pub css_state: CssInteractionState,
    pub layout_state: LayoutInteractionState,
    pub viewport: (u32, u32),
    pub scroll: ViewportScroll,
    pub limits: ResourceLimits,
}

/// Style and sheet state kept by [`ScriptLayout`] that the final document frame can reuse.
pub(crate) struct CachedScriptStyles {
    pub sheets: Vec<Stylesheet>,
    pub sheets_of: (Vec<u64>, (u32, u32)),
    pub prepared: Arc<PreparedSheets>,
    pub styles: Vec<ComputedStyle>,
    pub css_state: CssInteractionState,
    pub pseudo_styles: Option<HashMap<(NodeId, PseudoElement), ComputedStyle>>,
    pub last_revision: Option<u64>,
    pub font_registry: Option<FontRegistry>,
}

/// Lays the page out when a script measures it.
#[derive(Debug)]
pub(crate) struct ScriptLayout {
    inputs: ScriptLayoutInputs,
    sheets: Vec<Stylesheet>,
    /// The key of each source of `sheets`, and the viewport they were parsed for.
    sheets_of: Option<(Vec<u64>, (u32, u32))>,
    sheet_pool: crate::SheetPool,
    prepared: Option<Arc<PreparedSheets>>,
    /// The styles of the last layout and the state they were computed with.
    styled: Option<(Vec<ComputedStyle>, CssInteractionState)>,
    /// Cached pseudo-element styles from the last layout, updated incrementally when possible.
    pseudo_styles: Option<HashMap<(NodeId, PseudoElement), ComputedStyle>>,
    /// Document revision of the last completed script layout.
    last_revision: Option<u64>,
    allowance: Allowance,
    reported_stale_geometry: bool,
    font_cache: FontDecodeCache,
}

impl ScriptLayout {
    pub fn new(inputs: ScriptLayoutInputs) -> Self {
        Self {
            font_cache: FontDecodeCache::new(&inputs.limits),
            inputs,
            sheets: Vec::new(),
            sheets_of: None,
            sheet_pool: crate::SheetPool::new(),
            prepared: None,
            styled: None,
            pseudo_styles: None,
            last_revision: None,
            allowance: Allowance::new(Instant::now()),
            reported_stale_geometry: false,
        }
    }

    /// Shares the decoded fonts of the page with `cache`.
    pub fn set_font_cache(&mut self, cache: FontDecodeCache) {
        self.font_cache = cache;
    }

    /// Replaces what the page is laid out with, keeping what was computed for it.
    pub fn update(&mut self, inputs: ScriptLayoutInputs) {
        self.inputs = inputs;
    }

    /// Takes the cached sheets, prepared indexes, and computed styles for reuse by the final
    /// frame after scripts finish.
    pub fn take_cached_styles(&mut self) -> Option<CachedScriptStyles> {
        let sheets_of = self.sheets_of.take()?;
        let prepared = self.prepared.take()?;
        let (styles, css_state) = self.styled.take()?;
        let sheets = std::mem::take(&mut self.sheets);
        let pseudo_styles = self.pseudo_styles.take();
        let last_revision = self.last_revision.take();
        let font_registry = match &self.inputs.fonts {
            PageFonts::Registry(reg) => Some(reg.clone()),
            PageFonts::Files(_) => None,
        };
        Some(CachedScriptStyles {
            sheets,
            sheets_of,
            prepared,
            styles,
            css_state,
            pseudo_styles,
            last_revision,
            font_registry,
        })
    }

    fn update_sheets(&mut self, doc: &Document, external: &HashMap<String, String>) {
        let viewport = self.inputs.viewport;
        let media = MediaContext::new(viewport.0, viewport.1);
        let keys = crate::stylesheet_source_keys(doc, external, &media);
        if self
            .sheets_of
            .as_ref()
            .is_some_and(|(known, parsed_for)| *known == keys && *parsed_for == viewport)
        {
            return;
        }
        self.styled = None;
        self.prepared = None;
        self.pseudo_styles = None;
        self.last_revision = None;
        // The page's own frames report what is wrong with the sheets.
        let mut ignored = Vec::new();
        let limits = &self.inputs.limits;
        let parsed = crate::parse_document_stylesheets_reusing(
            doc,
            external,
            &media,
            limits,
            &mut ignored,
            &mut self.sheet_pool,
        );
        self.sheets = parsed.sheets;
        self.sheets_of = Some((parsed.keys, viewport));
        if let PageFonts::Files(files) = &self.inputs.fonts {
            let registry = crate::build_page_font_registry(
                &self.sheets,
                files,
                limits,
                &mut ignored,
                &self.font_cache,
            );
            self.inputs.fonts = PageFonts::Registry(registry);
        }
    }

    fn lay_out(
        &mut self,
        doc: &mut Document,
        external: &HashMap<String, String>,
    ) -> Result<ContainerSizes, LumenError> {
        self.update_sheets(doc, external);
        let changes = doc.take_layout_change_details();
        if matches!(changes, lumen_dom::DetailedDomChanges::None)
            && self.last_revision == Some(doc.revision())
            && self
                .styled
                .as_ref()
                .is_some_and(|(_, before)| *before == self.inputs.css_state)
        {
            return Ok(self.inputs.css_state.containers.clone());
        }
        let prepared = Arc::clone(
            self.prepared
                .get_or_insert_with(|| Arc::new(PreparedSheets::new(&self.sheets))),
        );
        let inputs = &self.inputs;
        let limits = &inputs.limits;
        let state = &inputs.css_state;
        let restyle = match self.styled.take() {
            Some((styles, before)) => lumen_css::restyle_prepared_detailed(
                doc,
                &self.sheets,
                &prepared,
                styles,
                &before,
                state,
                &changes,
                limits,
            )?,
            None => lumen_css::Restyle {
                styles: lumen_css::compute_styles_prepared(
                    doc,
                    &self.sheets,
                    &prepared,
                    state,
                    limits,
                )?,
                scope: RestyleScope::All,
            },
        };
        let fallback;
        let fonts = match &inputs.fonts {
            PageFonts::Registry(registry) => registry,
            PageFonts::Files(_) => {
                fallback = FontRegistry::new(crate::cached_builtin_font().clone());
                &fallback
            }
        };
        let mut styles = restyle.styles;
        let mut state = state.clone();
        let mut pseudo_styles = match (restyle.scope, self.pseudo_styles.take()) {
            (RestyleScope::None, Some(cached)) => cached,
            (RestyleScope::Nodes(nodes), Some(mut cached)) => {
                for &node in &nodes {
                    cached.remove(&(node, PseudoElement::Before));
                    cached.remove(&(node, PseudoElement::After));
                }
                cached.extend(lumen_css::compute_pseudo_styles_for_nodes_prepared(
                    doc,
                    &self.sheets,
                    &prepared,
                    &styles,
                    &state,
                    limits,
                    &nodes,
                )?);
                cached
            }
            _ => lumen_css::compute_pseudo_styles_prepared(
                doc,
                &self.sheets,
                &prepared,
                &styles,
                &state,
                limits,
            )?,
        };
        let mut layout_state = inputs.layout_state.clone();
        std::mem::swap(&mut layout_state.pseudo_styles, &mut pseudo_styles);
        let mut page = lumen_layout::measure_page(
            &PageInputs {
                doc,
                styles: &styles,
                fonts,
                images: &inputs.images,
                limits,
            },
            inputs.viewport,
            inputs.scroll,
            &layout_state,
        );
        std::mem::swap(&mut layout_state.pseudo_styles, &mut pseudo_styles);
        if lumen_css::sheets_have_container_queries(&self.sheets)
            && (!state.containers.is_empty() || styles_have_containers(&styles))
        {
            for _ in 0..MAX_CONTAINER_PASSES {
                let sizes = measured_containers_from_page(&page, &styles);
                if sizes.same_as(&state.containers) {
                    break;
                }
                state.containers = sizes;
                styles = lumen_css::compute_styles_prepared(
                    doc,
                    &self.sheets,
                    &prepared,
                    &state,
                    limits,
                )?;
                pseudo_styles = lumen_css::compute_pseudo_styles_prepared(
                    doc,
                    &self.sheets,
                    &prepared,
                    &styles,
                    &state,
                    limits,
                )?;
                std::mem::swap(&mut layout_state.pseudo_styles, &mut pseudo_styles);
                page = lumen_layout::measure_page(
                    &PageInputs {
                        doc,
                        styles: &styles,
                        fonts,
                        images: &inputs.images,
                        limits,
                    },
                    inputs.viewport,
                    inputs.scroll,
                    &layout_state,
                );
                std::mem::swap(&mut layout_state.pseudo_styles, &mut pseudo_styles);
            }
        }
        self.pseudo_styles = Some(pseudo_styles);
        let rev = doc.revision();
        crate::record_layout_rects(doc, &page, rev);
        self.last_revision = Some(rev);
        let containers = state.containers.clone();
        self.inputs.css_state.containers = containers.clone();
        self.styled = Some((styles, state));
        Ok(containers)
    }
}

impl lumen_script::PageLayout for ScriptLayout {
    fn lay_out(
        &mut self,
        doc: &mut Document,
        external_stylesheets: &HashMap<String, String>,
    ) -> Option<ContainerSizes> {
        let started = Instant::now();
        if !self.allowance.has_credit(started) {
            if !self.reported_stale_geometry {
                self.reported_stale_geometry = true;
                let _ = record(
                    ErrorTier::Medium,
                    Subsystem::Layout,
                    "SCRIPT_LAYOUT_BUDGET",
                    "synchronous layout budget exhausted; script geometry queries may use stale rectangles",
                );
            }
            return None;
        }
        let result = Self::lay_out(self, doc, external_stylesheets);
        self.allowance.spend(started.elapsed());
        crate::trace!(
            "layout for a script: {:.1} ms ({:.2} s left)",
            started.elapsed().as_secs_f64() * 1000.0,
            self.allowance.credit
        );
        result.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_geometry_is_reported_once_and_layout_can_resume() {
        let logs = lumen_error::ScopedThreadLogDir::new_temp("stale_geometry");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let mut layout = ScriptLayout::new(ScriptLayoutInputs {
            fonts: PageFonts::Files(HashMap::new()),
            images: HashMap::new(),
            css_state: CssInteractionState::default(),
            layout_state: LayoutInteractionState::default(),
            viewport: (800, 600),
            scroll: ViewportScroll::default(),
            limits,
        });
        let sheets = HashMap::new();
        layout.allowance.spend(Duration::from_secs(60));
        for _ in 0..3 {
            assert!(lumen_script::PageLayout::lay_out(&mut layout, &mut doc, &sheets).is_none());
        }
        let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
        assert_eq!(log.matches("SCRIPT_LAYOUT_BUDGET").count(), 1);
        layout.allowance = Allowance::new(Instant::now());
        assert!(lumen_script::PageLayout::lay_out(&mut layout, &mut doc, &sheets).is_some());
    }

    #[test]
    fn layouts_use_up_a_credit_that_comes_back_with_time() {
        let start = Instant::now();
        let after = |seconds: u64| start + Duration::from_secs(seconds);
        let mut allowance = Allowance::new(start);
        assert!(allowance.has_credit(start));
        allowance.spend(Duration::from_secs(3));
        assert!(!allowance.has_credit(after(1)));
        assert!(!allowance.has_credit(after(3)));
        assert!(allowance.has_credit(after(5)));
        // Waiting long gives no more than a full credit.
        assert!(allowance.has_credit(after(10_000)));
        allowance.spend(Duration::from_secs(2));
        assert!(!allowance.has_credit(after(10_000)));
    }

    #[test]
    fn script_layout_reuses_pseudo_styles_and_revision_fast_path() {
        let limits = ResourceLimits::default();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let style = doc.create_element("style", &[]).unwrap();
        let css = doc
            .create_text("p::before { content: 'hi'; display: block; width: 20px; }")
            .unwrap();
        let p1 = doc.create_element("p", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, style).unwrap();
        doc.append_child(style, css).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, p1).unwrap();

        let mut layout = ScriptLayout::new(ScriptLayoutInputs {
            fonts: PageFonts::Files(HashMap::new()),
            images: HashMap::new(),
            css_state: CssInteractionState::default(),
            layout_state: LayoutInteractionState::default(),
            viewport: (800, 600),
            scroll: ViewportScroll::default(),
            limits,
        });
        let external = HashMap::new();
        layout.lay_out(&mut doc, &external).unwrap();
        assert!(layout
            .pseudo_styles
            .as_ref()
            .is_some_and(|m| m.contains_key(&(p1, PseudoElement::Before))));
        let rev_after_first = layout.last_revision;

        // Second call with no DOM changes hits the revision fast path.
        layout.lay_out(&mut doc, &external).unwrap();
        assert_eq!(layout.last_revision, rev_after_first);

        // Appending a second <p> updates pseudo_styles incrementally for p2 while keeping p1.
        let p2 = doc.create_element("p", &[]).unwrap();
        doc.append_child(body, p2).unwrap();
        layout.lay_out(&mut doc, &external).unwrap();
        let pseudos = layout.pseudo_styles.as_ref().unwrap();
        assert!(pseudos.contains_key(&(p1, PseudoElement::Before)));
        assert!(pseudos.contains_key(&(p2, PseudoElement::Before)));
    }

    #[test]
    fn container_query_rules_preserve_pseudo_cache_and_export_cached_styles() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let style = doc.create_element("style", &[]).unwrap();
        let css = doc
            .create_text("@container (min-width: 100px) { p { color: blue; } } p::before { content: \"x\"; }")
            .unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let p1 = doc.create_element("p", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, style).unwrap();
        doc.append_child(style, css).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, p1).unwrap();

        let mut layout = ScriptLayout::new(ScriptLayoutInputs {
            fonts: PageFonts::Files(HashMap::new()),
            images: HashMap::new(),
            css_state: CssInteractionState::default(),
            layout_state: LayoutInteractionState::default(),
            viewport: (800, 600),
            scroll: ViewportScroll::default(),
            limits,
        });
        let external = HashMap::new();
        layout.lay_out(&mut doc, &external).unwrap();
        let p2 = doc.create_element("p", &[]).unwrap();
        doc.append_child(body, p2).unwrap();
        layout.lay_out(&mut doc, &external).unwrap();
        let cached = layout.take_cached_styles().expect("cached styles");
        let pseudos = cached.pseudo_styles.expect("cached pseudo styles");
        assert!(pseudos.contains_key(&(p1, PseudoElement::Before)));
        assert!(pseudos.contains_key(&(p2, PseudoElement::Before)));
        assert_eq!(cached.last_revision, Some(doc.revision()));
    }
}
