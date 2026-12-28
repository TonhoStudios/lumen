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
    PreparedSheets, Stylesheet,
};
use lumen_dom::Document;
use lumen_error::LumenError;
use lumen_font::FontRegistry;
use lumen_layout::{LayoutImage, LayoutInteractionState, PageInputs, ViewportScroll};
use lumen_limits::ResourceLimits;

use crate::container_queries::{settle_document_styles, LayoutInputs};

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
    allowance: Allowance,
}

impl ScriptLayout {
    pub fn new(inputs: ScriptLayoutInputs) -> Self {
        Self {
            inputs,
            sheets: Vec::new(),
            sheets_of: None,
            sheet_pool: crate::SheetPool::new(),
            prepared: None,
            styled: None,
            allowance: Allowance::new(Instant::now()),
        }
    }

    /// Replaces what the page is laid out with, keeping what was computed for it.
    pub fn update(&mut self, inputs: ScriptLayoutInputs) {
        self.inputs = inputs;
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
            let registry = crate::build_font_registry(&self.sheets, files, limits, &mut ignored);
            self.inputs.fonts = PageFonts::Registry(registry);
        }
    }

    fn lay_out(
        &mut self,
        doc: &mut Document,
        external: &HashMap<String, String>,
    ) -> Result<ContainerSizes, LumenError> {
        self.update_sheets(doc, external);
        let changes = doc.take_layout_changes();
        let prepared = Arc::clone(
            self.prepared
                .get_or_insert_with(|| Arc::new(PreparedSheets::new(&self.sheets))),
        );
        let inputs = &self.inputs;
        let limits = &inputs.limits;
        let state = &inputs.css_state;
        let styles = match self.styled.take() {
            Some((styles, before)) => {
                lumen_css::restyle_prepared(
                    doc,
                    &self.sheets,
                    &prepared,
                    styles,
                    &before,
                    state,
                    &changes,
                    limits,
                )?
                .styles
            }
            None => {
                lumen_css::compute_styles_prepared(doc, &self.sheets, &prepared, state, limits)?
            }
        };
        let fallback;
        let fonts = match &inputs.fonts {
            PageFonts::Registry(registry) => registry,
            PageFonts::Files(_) => {
                fallback = FontRegistry::new(crate::cached_builtin_font().clone());
                &fallback
            }
        };
        let (styles, settled) = settle_document_styles(
            doc,
            &self.sheets,
            state,
            styles,
            &LayoutInputs {
                fonts,
                images: &inputs.images,
                layout_state: &inputs.layout_state,
                viewport: inputs.viewport,
                scroll: inputs.scroll,
                prepared: Some(&prepared),
            },
            limits,
        )?;
        let state = settled.unwrap_or_else(|| state.clone());
        let mut layout_state = inputs.layout_state.clone();
        layout_state.pseudo_styles = lumen_css::compute_pseudo_styles_prepared(
            doc,
            &self.sheets,
            &prepared,
            &styles,
            &state,
            limits,
        )?;
        let page = lumen_layout::measure_page(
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
        crate::record_layout_rects(doc, &page, doc.revision());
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
}
