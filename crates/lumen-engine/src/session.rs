#![forbid(unsafe_code)]

//! Stateful navigation, local asset resolution, scrolling, and window event driving.

mod activation;
mod animated;
mod embedded;
mod image_events;
mod retained;
mod text_area;
mod window_loop;
use crate::script_layout::{PageFonts, ScriptLayout, ScriptLayoutInputs};
use crate::script_thread::with_script_stack;
use crate::text_edit::Selection;
use crate::trace;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use lumen_css::{
    apply_keyframes_at_progress, evaluate_animation_progress, ColorRgba, ComputedStyle,
    CssAnimationSpec, Dimension, IndividualTransform, InteractionState as CssInteractionState,
    KeyframesRule, MediaContext, PseudoElement, Stylesheet,
};
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_font::FontRegistry;
use lumen_ipc::{HostToContent, IpcChannel};
use lumen_layout::{
    build_accessibility_tree, AccessibilityTree, HitTestResult, LayoutImage,
    LayoutInteractionState, LayoutTree, PaintCache, RetainedLayout, ViewportScroll,
};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use lumen_net::referrer::{Referrer, ReferrerPolicy};
use lumen_net::{CancellationToken, CookieJar, HttpCache, ParsedUrl, UrlScheme};
use lumen_script::{forms, ScriptContext, ScriptEvent, ScriptEventKind, ScriptValue};
use lumen_window::{CursorIcon, KeyCode, MouseButton, WindowBackend, WindowEvent};

use crate::net_loader::{
    has_http_scheme, has_non_http_blocked_scheme, load_assets_for_parsed_url_with_cookies,
    load_assets_from_local_path, resolve_safe_local_path, FrameImages, ImageState,
    LoadedPageAssets, NavigationRequest,
};
use crate::{
    collect_keyframes_by_name, location_href_for_url, origin_for_url,
    populate_document_layout_rects, propagate_text_animation_styles,
    render_document_pipeline_with_backend_and_storage_and_net,
    render_existing_document_with_backend_and_styles, root_element_font_size, CompositorStats,
    RenderOptions, RenderOutput, TileCompositor,
};

#[derive(Debug, Clone)]
struct ActiveTransition {
    node_id: NodeId,
    property: String,
    start_style: ComputedStyle,
    end_style: ComputedStyle,
    elapsed_ms: u64,
    duration_ms: u64,
}

#[derive(Debug, Clone)]
struct ActiveAnimation {
    node_id: NodeId,
    spec: CssAnimationSpec,
    elapsed_ms: u64,
    finished: bool,
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    label: String,
    base_url: Option<ParsedUrl>,
    file_path: Option<PathBuf>,
    base_dir: Option<PathBuf>,
    html: String,
    external_stylesheets: HashMap<String, String>,
    external_scripts: HashMap<String, String>,
    images: HashMap<String, LayoutImage>,
    web_fonts: HashMap<String, Vec<u8>>,
    image_state: ImageState,
    subresource_warnings: Vec<LumenError>,
    scroll: ViewportScroll,
    focused_node: Option<NodeId>,
    selections: HashMap<NodeId, Selection>,
    form_values: HashMap<NodeId, String>,
    checked_overrides: HashMap<NodeId, bool>,
    select_values: HashMap<NodeId, String>,
    container_scrolls: HashMap<NodeId, ViewportScroll>,
}

/// What a frame computed from its base styles (before animations and transitions), for
/// a next frame whose base styles do not change.
#[derive(Debug)]
struct FrameStyles {
    /// The `::before` and `::after` styles the frame drew.
    pseudo_styles: HashMap<(NodeId, PseudoElement), ComputedStyle>,
    /// The elements whose style animations or transitions changed in that frame, sorted.
    styled_nodes: Vec<NodeId>,
    /// How many images the base styles were settled with (container queries may depend
    /// on their sizes).
    images: usize,
}

/// Interactive single-tab browsing session supporting local HTML files, HTTP/HTTPS URLs,
/// virtual pages, external `<link rel="stylesheet">` CSS, embedded images, bounded history
/// (`back`/`forward`), cooperative load cancellation, scrolling, form interaction, focus
/// management, accessibility export, and link hit-testing.
#[derive(Debug)]
pub struct NavigatorSession {
    embedded: bool,
    pending_navigation: String,
    /// The referrer policy of the link behind `pending_navigation`.
    pending_policy: ReferrerPolicy,
    options: RenderOptions,
    root_dir: Option<PathBuf>,
    base_dir: Option<PathBuf>,
    base_url: Option<ParsedUrl>,
    current_path: Option<PathBuf>,
    current_label: String,
    current_html: String,
    current_doc: Option<Document>,
    script_ctx: Option<ScriptContext>,
    local_storage_snapshot: HashMap<String, Vec<(String, String)>>,
    cookie_jar: Arc<Mutex<CookieJar>>,
    http_cache: Arc<Mutex<HttpCache>>,
    last_computed_styles: Vec<ComputedStyle>,
    last_css_state: Option<CssInteractionState>,
    /// The container sizes of the last frame, where the next one starts settling
    /// `@container` rules.
    container_sizes: lumen_css::ContainerSizes,
    active_transitions: Vec<ActiveTransition>,
    keyframes_by_name: HashMap<String, KeyframesRule>,
    active_animations: Vec<ActiveAnimation>,
    cached_stylesheets: Option<(u32, u32, Vec<Stylesheet>, Vec<LumenError>)>,
    /// The layers and rule index of `cached_stylesheets`, made at the first restyle that needs
    /// them and kept until the sheets change.
    prepared_sheets: Option<std::sync::Arc<lumen_css::PreparedSheets>>,
    document_warnings: Vec<LumenError>,
    external_stylesheets: HashMap<String, String>,
    external_scripts: HashMap<String, String>,
    images: HashMap<String, LayoutImage>,
    web_fonts: HashMap<String, Vec<u8>>,
    web_font_registry: Option<FontRegistry>,
    image_state: ImageState,
    /// The source each `<img>` last fired `load` or `error` for.
    told_images: HashMap<NodeId, String>,
    /// Whether the page or its images may have changed since `<img>` elements were last told.
    images_unsettled: bool,
    /// The key of each source of the cached sheets, and of each sheet its key and warnings
    /// (see `crate::parse_document_stylesheets_reusing`).
    sheet_keys: Vec<u64>,
    sheet_sources: Vec<(u64, Vec<LumenError>)>,
    /// Whether scripts changed the document since its sheet sources were last compared.
    sheets_may_have_changed: bool,
    /// What the last frame computed that a next frame with the same base styles keeps.
    frame_styles: Option<FrameStyles>,
    subresource_warnings: Vec<LumenError>,
    scroll: ViewportScroll,
    /// The part of the last scroll steps smaller than a pixel, not applied yet.
    scroll_rest: (f32, f32),
    focused_node: Option<NodeId>,
    hovered_node: Option<NodeId>,
    active_node: Option<NodeId>,
    has_hover_rules: bool,
    has_active_rules: bool,
    has_transition_rules: bool,
    layout_rects_dirty: bool,
    /// The revision of the document the last frame drew.
    frame_revision: u64,
    /// Lays the page out for scripts that measure it between frames.
    script_layout: Option<Arc<Mutex<ScriptLayout>>>,
    selections: HashMap<NodeId, Selection>,
    form_values: HashMap<NodeId, String>,
    checked_overrides: HashMap<NodeId, bool>,
    select_values: HashMap<NodeId, String>,
    container_scrolls: HashMap<NodeId, ViewportScroll>,
    cursor: CursorIcon,
    pointer_pos: (f32, f32),
    close_requested: bool,
    active_cancel: CancellationToken,
    next_request_id: u64,
    /// Pages that scripts loaded since the last click or key of the user.
    script_navigations: u32,
    /// Addresses scripts asked for and that failed to load since the last input of the user.
    failed_script_navigations: Vec<String>,
    /// Whether the user clicked or typed in this page.
    page_had_input: bool,
    /// Guards against recursive `follow_page_requests` when a loaded page immediately redirects.
    following_page_requests: bool,
    /// Whether `fetch()` and async `XMLHttpRequest` run on background workers instead of blocking.
    interactive_fetch: bool,
    virtual_pages: HashMap<String, String>,
    virtual_images: HashMap<String, HashMap<String, LayoutImage>>,
    back_stack: Vec<HistoryEntry>,
    forward_stack: Vec<HistoryEntry>,
    compositor: TileCompositor,
    /// The last frame's styles with its animations and transitions applied.
    animated_styles: animated::AnimatedStyles,
    /// Pixels painting computed for the frames of the current page.
    paint_cache: PaintCache,
    /// The last frame's layout, drawn again by a frame that only scrolls.
    retained_frame: Option<retained::RetainedFrame>,
    last_output: Option<RenderOutput>,
}

impl NavigatorSession {
    /// Creates an empty navigation session configured with `options`.
    #[must_use]
    pub fn new(options: RenderOptions) -> Self {
        Self {
            options,
            embedded: false,
            pending_navigation: String::new(),
            pending_policy: ReferrerPolicy::default(),
            root_dir: None,
            base_dir: None,
            base_url: None,
            current_path: None,
            current_label: String::new(),
            current_html: String::new(),
            current_doc: None,
            script_ctx: None,
            local_storage_snapshot: HashMap::new(),
            cookie_jar: Arc::new(Mutex::new(CookieJar::new())),
            http_cache: Arc::new(Mutex::new(HttpCache::new())),
            last_computed_styles: Vec::new(),
            last_css_state: None,
            container_sizes: lumen_css::ContainerSizes::default(),
            active_transitions: Vec::new(),
            keyframes_by_name: HashMap::new(),
            active_animations: Vec::new(),
            cached_stylesheets: None,
            prepared_sheets: None,
            document_warnings: Vec::new(),
            external_stylesheets: HashMap::new(),
            external_scripts: HashMap::new(),
            images: HashMap::new(),
            web_fonts: HashMap::new(),
            web_font_registry: None,
            image_state: Default::default(),
            told_images: HashMap::new(),
            images_unsettled: false,
            frame_styles: None,
            sheet_keys: Vec::new(),
            sheet_sources: Vec::new(),
            sheets_may_have_changed: false,
            subresource_warnings: Vec::new(),
            scroll: ViewportScroll::default(),
            scroll_rest: (0.0, 0.0),
            focused_node: None,
            hovered_node: None,
            active_node: None,
            has_hover_rules: false,
            has_active_rules: false,
            has_transition_rules: false,
            layout_rects_dirty: false,
            frame_revision: 0,
            script_layout: None,
            selections: HashMap::new(),
            form_values: HashMap::new(),
            checked_overrides: HashMap::new(),
            select_values: HashMap::new(),
            container_scrolls: HashMap::new(),
            cursor: CursorIcon::Default,
            pointer_pos: (0.0, 0.0),
            close_requested: false,
            active_cancel: CancellationToken::new(),
            next_request_id: 1,
            script_navigations: 0,
            failed_script_navigations: Vec::new(),
            page_had_input: false,
            following_page_requests: false,
            interactive_fetch: false,
            virtual_pages: HashMap::new(),
            virtual_images: HashMap::new(),
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            compositor: TileCompositor::new(),
            animated_styles: animated::AnimatedStyles::default(),
            paint_cache: PaintCache::default(),
            retained_frame: None,
            last_output: None,
        }
    }

    /// Returns a clone of the cooperative cancellation token associated with the active load.
    #[must_use]
    pub fn active_cancellation_token(&self) -> CancellationToken {
        self.active_cancel.clone()
    }

    /// Cancels any active navigation or subresource fetches and rotates the session token
    /// so subsequent loads start uncancelled.
    pub fn cancel_active_loads(&mut self) {
        self.active_cancel.cancel();
        self.active_cancel = CancellationToken::new();
    }

    /// Registers an in-memory HTML document reachable by `href` during link navigation.
    pub fn register_virtual_page(&mut self, href: impl Into<String>, html: impl Into<String>) {
        self.virtual_pages.insert(href.into(), html.into());
    }

    /// Registers in-memory decoded images associated with a virtual page `href`.
    pub fn register_virtual_page_images(
        &mut self,
        href: impl Into<String>,
        images: HashMap<String, LayoutImage>,
    ) {
        self.virtual_images.insert(href.into(), images);
    }

    /// Loads an HTML document and pre-decoded image map directly into the session.
    pub fn load_html_with_images(
        &mut self,
        html: &str,
        images: HashMap<String, LayoutImage>,
    ) -> Result<&RenderOutput, LumenError> {
        self.cancel_active_loads();
        self.load_entry_internal(
            HistoryEntry {
                label: "memory://document".to_string(),
                base_url: None,
                file_path: None,
                base_dir: None,
                html: html.to_string(),
                external_stylesheets: HashMap::new(),
                external_scripts: HashMap::new(),
                images,
                web_fonts: HashMap::new(),
                image_state: Default::default(),
                subresource_warnings: Vec::new(),
                scroll: ViewportScroll::default(),
                focused_node: None,
                selections: HashMap::new(),
                form_values: HashMap::new(),
                checked_overrides: HashMap::new(),
                select_values: HashMap::new(),
                container_scrolls: HashMap::new(),
            },
            !self.embedded,
            !self.embedded,
        )
    }

    /// Loads a local HTML file from disk, resolves relative `<link rel="stylesheet">` CSS
    /// and `<img>` assets within the allowed directory subtree, and renders the initial frame.
    pub fn load_file(&mut self, path: impl AsRef<Path>) -> Result<&RenderOutput, LumenError> {
        self.cancel_active_loads();
        let cancel = self.active_cancel.clone();
        let assets = load_assets_from_local_path(
            path.as_ref(),
            self.root_dir.as_deref(),
            &cancel,
            &mut self.next_request_id,
            &self.options,
            crate::net_loader::ImageMode::Decode,
        )?;
        if self.root_dir.is_none() {
            self.root_dir = assets.base_dir.clone();
        }
        let entry = entry_from_assets(assets);
        self.load_entry_internal(entry, true, true)
    }

    /// Navigates the session to an `http://`, `https://`, or `file://` URL, loading ordered
    /// `<link rel="stylesheet">` CSS and `<img>` subresources over `HostToNet`/`NetToHost` IPC.
    pub fn load_url(&mut self, url: &str) -> Result<&RenderOutput, LumenError> {
        self.cancel_active_loads();
        let cancel = self.active_cancel.clone();
        let parsed = ParsedUrl::parse(url, &self.options.limits)?;
        self.load_parsed_url_internal(&parsed, NavigationRequest::default(), &cancel, true, true)
    }

    /// Navigates the session to `url` while observing a caller-provided [`CancellationToken`].
    pub fn load_url_with_cancel(
        &mut self,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<&RenderOutput, LumenError> {
        self.active_cancel.cancel();
        self.active_cancel = cancel.clone();
        let parsed = ParsedUrl::parse(url, &self.options.limits)?;
        self.load_parsed_url_internal(&parsed, NavigationRequest::default(), cancel, true, true)
    }

    /// Scrolls the viewport by `(delta_x, delta_y)` clamped to document bounds and re-renders.
    pub fn scroll_by(&mut self, delta_x: f32, delta_y: f32) -> Result<&RenderOutput, LumenError> {
        self.scroll_by_inner(delta_x, delta_y, true)
    }

    /// Updates viewport dimensions, clamps current scroll offsets, and re-renders.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<&RenderOutput, LumenError> {
        self.options.width = width;
        self.options.height = height;
        if let Some(ctx) = self.script_ctx.as_mut() {
            ctx.set_viewport_size(width, height);
        }
        self.clamp_scroll();
        self.render_current_internal(true, true)
    }

    /// Performs hit-testing at viewport coordinates `(viewport_x, viewport_y)`, updating
    /// the active `:hover` node and [`CursorIcon`] (`Pointer` over `<a href="...">`, `Default` otherwise).
    #[must_use]
    pub fn handle_pointer_move(
        &mut self,
        viewport_x: f32,
        viewport_y: f32,
    ) -> Option<HitTestResult> {
        self.pointer_pos = (viewport_x, viewport_y);
        let prev_hovered = self.hovered_node;
        let hit = self.hit_test_viewport(viewport_x, viewport_y);
        let next_hovered = hit.as_ref().map(|h| h.node_id);
        self.hovered_node = next_hovered;
        if prev_hovered != next_hovered {
            if let Some(old_id) = prev_hovered {
                self.mark_node_dirty(old_id);
            }
            if let Some(new_id) = next_hovered {
                self.mark_node_dirty(new_id);
            }
        }
        self.cursor = if hit.as_ref().and_then(|h| h.link_href.as_ref()).is_some() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        };
        hit
    }

    /// Handles a primary mouse click at viewport coordinates `(viewport_x, viewport_y)`.
    /// Dispatches a bubbling DOM `click` event, focuses/toggles interactive form controls,
    /// navigates `<a href="...">` links unless `event.preventDefault()` was called, and re-renders
    /// when DOM or focus state changes.
    pub fn handle_click(&mut self, viewport_x: f32, viewport_y: f32) -> Result<bool, LumenError> {
        self.handle_click_inner(viewport_x, viewport_y, true)
    }

    /// Executes inline or ad-hoc JavaScript `source` against the live loaded document and
    /// re-renders when the script mutates DOM structure, attributes, classes, or inline styles.
    pub fn eval_script(&mut self, source: &str) -> Result<ScriptValue, LumenError> {
        self.ensure_layout_rects_synced();
        let origin = self.document_origin(self.base_url.as_ref());
        let (value, dom_mutated) = {
            let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut())
            else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Engine,
                    "NO_DOCUMENT_LOADED",
                    "no document loaded in navigation session",
                ));
            };
            ctx.set_origin(&origin);
            ctx.set_viewport_size(self.options.width, self.options.height);
            ctx.clear_dom_mutated();
            let eval_res =
                with_script_stack(ctx, "eval_script", |ctx| ctx.eval_script(doc, source))
                    .and_then(|result| result);
            self.local_storage_snapshot = ctx.local_storage_snapshot();
            let mutated = ctx.dom_mutated();
            ctx.clear_dom_mutated();
            (eval_res, mutated)
        };
        if source.contains(":hover") {
            self.has_hover_rules = true;
        }
        if source.contains(":active") {
            self.has_active_rules = true;
        }
        if dom_mutated {
            self.document_mutated();
            let _ = self.render_current_internal(!self.embedded, true)?;
            self.fire_image_events(!self.embedded)?;
        }
        self.follow_page_requests(!self.embedded, false)?;
        value
    }

    /// Dispatches a synthetic DOM event of `kind` targeting `target` and re-renders when event
    /// listeners mutate the live DOM. Returns `true` if `preventDefault()` was not called.
    pub fn dispatch_dom_event(
        &mut self,
        target: NodeId,
        kind: ScriptEventKind,
        key: Option<&str>,
    ) -> Result<bool, LumenError> {
        self.ensure_layout_rects_synced();
        let origin = self.document_origin(self.base_url.as_ref());
        let (default_prevented, dom_mutated) = {
            let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut())
            else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Engine,
                    "NO_DOCUMENT_LOADED",
                    "no document loaded in navigation session",
                ));
            };
            ctx.set_origin(&origin);
            ctx.set_viewport_size(self.options.width, self.options.height);
            ctx.clear_dom_mutated();
            let event = ScriptEvent {
                kind,
                target,
                key: key.map(str::to_owned),
                value: None,
            };
            let dispatch_res =
                with_script_stack(ctx, "a DOM event", |ctx| ctx.dispatch_event(doc, &event))
                    .and_then(|result| result);
            self.local_storage_snapshot = ctx.local_storage_snapshot();
            let mutated = ctx.dom_mutated();
            ctx.clear_dom_mutated();
            (dispatch_res, mutated)
        };
        if dom_mutated {
            self.document_mutated();
            let _ = self.render_current_internal(true, true)?;
        }
        self.follow_page_requests(true, false)?;
        default_prevented.map(|prevented| !prevented)
    }

    /// Returns messages emitted via `console.log`/`console.warn`/`console.error` in the active
    /// page's script context.
    #[must_use]
    pub fn console_logs(&self) -> &[String] {
        self.script_ctx
            .as_ref()
            .map_or(&[], ScriptContext::console_logs)
    }

    /// Returns tile cache statistics recorded by [`TileCompositor`] on the most recent render.
    #[must_use]
    pub const fn compositor_stats(&self) -> CompositorStats {
        self.compositor.last_stats()
    }

    /// Returns explicit damage rectangles currently queued for the next compositor paint.
    #[must_use]
    pub fn compositor_pending_damage(&self) -> &[lumen_display::Rect] {
        self.compositor.pending_damage()
    }

    /// Records the laid-out viewport bounds of `node_id` as a compositor dirty rectangle.
    ///
    /// Adds a small safety margin for borders, shadows, and focus rings.
    pub(crate) fn mark_node_dirty(&mut self, node_id: NodeId) {
        let Some(output) = self.last_output.as_ref() else {
            return;
        };
        let Some(lbox) = output.layout_tree.find_by_node(node_id) else {
            return;
        };
        let transformed = output.layout_tree.transformed_bounds();
        let r = transformed
            .iter()
            .find(|(node, _)| *node == node_id)
            .map_or(lbox.geometry.border_rect, |(_, bounds)| *bounds);
        if !r.x.is_finite()
            || !r.y.is_finite()
            || !r.width.is_finite()
            || !r.height.is_finite()
            || r.width <= 0.0
            || r.height <= 0.0
        {
            return;
        }
        let pad = 4.0_f32;
        let rect = lumen_display::Rect::new(
            r.x - self.scroll.scroll_x - pad,
            r.y - self.scroll.scroll_y - pad,
            r.width + pad * 2.0,
            r.height + pad * 2.0,
        );
        self.compositor.mark_dirty_rect(rect);
    }

    /// Returns the number of queued `setTimeout` / `requestAnimationFrame` callbacks in the active
    /// page's script context.
    #[must_use]
    pub fn pending_timer_count(&self) -> usize {
        self.script_ctx
            .as_ref()
            .map_or(0, ScriptContext::pending_timer_count)
    }

    fn pending_frame_work(&self) -> bool {
        self.pending_timer_count() > 0
            || self.has_pending_fetches()
            || self
                .script_ctx
                .as_ref()
                .is_some_and(ScriptContext::has_pending_intersections)
    }

    /// Runs `fetch()` and async `XMLHttpRequest` on bounded background workers instead of
    /// blocking script execution.
    pub fn enable_interactive_fetch(&mut self) {
        self.interactive_fetch = true;
        if let Some(ctx) = self.script_ctx.as_mut() {
            ctx.enable_interactive_fetch(|| {
                crate::sandbox::enforce_network_reachable("interactive script fetch")
            });
        }
    }

    /// Whether a live script request still needs a window tick to settle.
    pub fn has_pending_fetches(&self) -> bool {
        self.script_ctx
            .as_ref()
            .is_some_and(ScriptContext::has_pending_fetches)
    }

    /// Returns the number of active (in-progress) CSS transitions tracked by this session.
    #[must_use]
    pub fn active_transition_count(&self) -> usize {
        self.active_transitions
            .iter()
            .filter(|tr| tr.elapsed_ms < tr.duration_ms)
            .count()
    }

    /// Returns the number of active (unfinished) CSS `@keyframes` animations tracked by this session.
    #[must_use]
    pub fn active_animation_count(&self) -> usize {
        self.active_animations
            .iter()
            .filter(|anim| !anim.finished)
            .count()
    }

    /// Advances virtual script timer time, active CSS transitions, and active CSS `@keyframes`
    /// animations by `delta_ms`, executes ready `setTimeout` / `requestAnimationFrame` callbacks,
    /// and re-renders when the DOM or any transition/animation progressed.
    pub fn tick_timers(&mut self, delta_ms: u64) -> Result<usize, LumenError> {
        let origin = self.document_origin(self.base_url.as_ref());
        if self.current_doc.is_none() || self.script_ctx.is_none() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        }

        if self.pending_frame_work() {
            self.ensure_layout_rects_synced();
        }
        let transition_progressed =
            advance_active_transitions(&mut self.active_transitions, delta_ms);
        let animation_progressed = advance_active_animations(&mut self.active_animations, delta_ms);
        let (fired, dom_mutated) = {
            let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut())
            else {
                unreachable!();
            };
            ctx.set_origin(&origin);
            ctx.set_viewport_size(self.options.width, self.options.height);
            ctx.clear_dom_mutated();
            let tick_res = with_script_stack(ctx, "timers", |ctx| ctx.tick_timers(doc, delta_ms))
                .and_then(|result| result);
            self.local_storage_snapshot = ctx.local_storage_snapshot();
            let mutated = ctx.dom_mutated();
            ctx.clear_dom_mutated();
            (tick_res, mutated)
        };
        if dom_mutated || transition_progressed || animation_progressed {
            if dom_mutated {
                self.document_mutated();
            }
            let _ = self.render_current_internal(true, dom_mutated)?;
            self.prune_finished_transitions();
        }
        self.follow_page_requests(true, false)?;
        fired
    }

    /// Advances virtual script timer time and active CSS transitions/animations for `total_ms`
    /// in `step_ms` increments, performing a single layout, rasterization, and PNG encode at the
    /// end if anything progressed. Returns any non-fatal timer errors encountered along the way.
    pub fn settle_timers(
        &mut self,
        total_ms: u64,
        step_ms: u64,
    ) -> Result<Vec<LumenError>, LumenError> {
        // Share the large script stack across virtual frames and fetch polls. Each
        // tick still enters its own task with a fresh fuel and stack budget.
        if total_ms > step_ms.max(1) && crate::script_thread::remaining_script_stack().is_none() {
            return crate::script_thread::run_on_script_stack("settling page timers", || {
                self.settle_on_current_thread(total_ms, step_ms)
            })?;
        }
        self.settle_on_current_thread(total_ms, step_ms)
    }

    fn settle_on_current_thread(
        &mut self,
        total_ms: u64,
        step_ms: u64,
    ) -> Result<Vec<LumenError>, LumenError> {
        let mut origin = self.document_origin(self.base_url.as_ref());
        if self.current_doc.is_none() || self.script_ctx.is_none() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        }

        let step = step_ms.max(1);
        let mut elapsed = 0u64;
        let mut any_dom_mutated = false;
        let mut any_visual_progressed = false;
        let mut warnings = Vec::new();

        while elapsed < total_ms {
            let delta = step.min(total_ms - elapsed);
            elapsed += delta;

            let frame_started = Instant::now();
            let has_pending = self.pending_frame_work();
            if has_pending {
                self.ensure_layout_rects_synced();
            }
            let transition_progressed =
                advance_active_transitions(&mut self.active_transitions, delta);
            let animation_progressed =
                advance_active_animations(&mut self.active_animations, delta);

            let (tick_res, mutated) = {
                let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut())
                else {
                    unreachable!();
                };
                ctx.set_origin(&origin);
                ctx.set_viewport_size(self.options.width, self.options.height);
                ctx.clear_dom_mutated();
                let tick_res = with_script_stack(ctx, "timers", |ctx| ctx.tick_timers(doc, delta))
                    .and_then(|result| result);
                self.local_storage_snapshot = ctx.local_storage_snapshot();
                let mutated = ctx.dom_mutated();
                ctx.clear_dom_mutated();
                (tick_res, mutated)
            };

            trace!(
                "frame at {elapsed} ms: {:?} callbacks in {:.1} ms (mutated={mutated}, error={})",
                tick_res.as_ref().ok(),
                frame_started.elapsed().as_secs_f64() * 1000.0,
                tick_res.is_err()
            );

            if let Err(err) = tick_res {
                warnings.push(err);
            }
            if mutated {
                self.document_mutated();
                any_dom_mutated = true;
            }
            if mutated || transition_progressed || animation_progressed {
                any_visual_progressed = true;
            }
            if self.has_page_requests() && self.follow_page_requests(true, false)? {
                // The rest of the time belongs to the new page.
                origin = self.document_origin(self.base_url.as_ref());
                any_dom_mutated = false;
                any_visual_progressed = false;
            }
        }

        // If background `fetch()` / async `XMLHttpRequest` calls are still in flight, give them
        // a bounded wall-clock window to finish and deliver their callbacks.
        if self.has_pending_fetches() {
            let deadline = Instant::now() + std::time::Duration::from_millis(total_ms.min(1500));
            while self.has_pending_fetches() && Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
                let (tick_res, mutated) = {
                    let (Some(doc), Some(ctx)) =
                        (self.current_doc.as_mut(), self.script_ctx.as_mut())
                    else {
                        break;
                    };
                    ctx.set_origin(&origin);
                    ctx.set_viewport_size(self.options.width, self.options.height);
                    ctx.clear_dom_mutated();
                    let tick_res = with_script_stack(ctx, "timers", |ctx| ctx.tick_timers(doc, 0))
                        .and_then(|result| result);
                    self.local_storage_snapshot = ctx.local_storage_snapshot();
                    let mutated = ctx.dom_mutated();
                    ctx.clear_dom_mutated();
                    (tick_res, mutated)
                };
                if let Err(err) = tick_res {
                    warnings.push(err);
                }
                if mutated {
                    self.document_mutated();
                    any_dom_mutated = true;
                    any_visual_progressed = true;
                }
                if self.has_page_requests() && self.follow_page_requests(true, false)? {
                    origin = self.document_origin(self.base_url.as_ref());
                    any_dom_mutated = false;
                    any_visual_progressed = false;
                }
            }
        }

        if any_visual_progressed {
            let _ = self.render_current_internal(true, any_dom_mutated)?;
            self.prune_finished_transitions();
        }
        self.fire_image_events(true)?;
        self.follow_page_requests(true, false)?;
        Ok(warnings)
    }

    /// Registers an offline or host-fetched response for `fetch(url)` inside the active page's
    /// sandboxed script context within URL, body, and subresource limits.
    pub fn register_fetch_response(
        &mut self,
        url: &str,
        status: u16,
        body: &str,
    ) -> Result<(), LumenError> {
        let Some(ctx) = self.script_ctx.as_mut() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        };
        ctx.register_fetch_response(url, status, body)
    }

    /// Returns the currently focused [`NodeId`], if any.
    #[must_use]
    pub const fn focused_node(&self) -> Option<NodeId> {
        self.focused_node
    }

    /// Returns the currently hovered [`NodeId`], if any.
    #[must_use]
    pub const fn hovered_node(&self) -> Option<NodeId> {
        self.hovered_node
    }

    /// Moves focus explicitly to `node_id` (or clears focus when `None`), dispatching
    /// `HostToContent::FocusNode` over IPC, firing DOM `focus` when targeting an element, and re-rendering.
    pub fn focus_node(&mut self, node_id: Option<NodeId>) -> Result<bool, LumenError> {
        let valid_target = match (node_id, self.current_doc.as_ref()) {
            (Some(id), Some(doc)) if doc.is_connected(id) && is_focusable_element(doc, id) => {
                Some(id)
            }
            (Some(_), _) => return Ok(false),
            (None, _) => None,
        };
        if self.focused_node == valid_target {
            return Ok(false);
        }
        self.dispatch_ipc_control(&HostToContent::FocusNode {
            node_id: valid_target.map(|id| id.0),
        })?;
        let prev_focused = self.focused_node;
        self.focused_node = valid_target;
        if let Some(old_id) = prev_focused {
            self.mark_node_dirty(old_id);
        }
        if let Some(new_id) = valid_target {
            self.mark_node_dirty(new_id);
        }
        if let Some(target) = valid_target {
            let _ = self.dispatch_ui_event(&ScriptEvent {
                kind: ScriptEventKind::Focus,
                target,
                key: None,
                value: None,
            });
        }
        let _ = self.render_current_internal(false, true)?;
        Ok(true)
    }

    /// Cycles keyboard focus through interactive elements (`<a href>`, `<button>`, `<input>`,
    /// `<textarea>`) in document order, returning the newly focused [`NodeId`].
    pub fn cycle_focus(&mut self, backwards: bool) -> Result<Option<NodeId>, LumenError> {
        let changed = self.cycle_focus_inner(backwards)?;
        if changed {
            let _ = self.render_current_internal(false, true)?;
        }
        Ok(self.focused_node)
    }

    /// Returns the current text value of `<input>` or `<textarea>` `node_id`, if present.
    #[must_use]
    pub fn input_value(&self, node_id: NodeId) -> Option<String> {
        if self.is_textarea(node_id) {
            return self
                .current_doc
                .as_ref()
                .map(|doc| doc.textarea_value(node_id));
        }
        if let Some(val) = self.form_values.get(&node_id) {
            return Some(val.clone());
        }
        let doc = self.current_doc.as_ref()?;
        initial_control_text(doc, node_id)
    }

    /// Returns whether checkbox `<input type="checkbox">` or radio `<input type="radio">`
    /// `node_id` is currently checked.
    #[must_use]
    pub fn is_checkbox_checked(&self, node_id: NodeId) -> bool {
        if let Some(&override_val) = self.checked_overrides.get(&node_id) {
            return override_val;
        }
        self.current_doc
            .as_ref()
            .is_some_and(|doc| CssInteractionState::default().is_checked(doc, node_id))
    }

    /// Returns whether radio `<input type="radio">` `node_id` is currently checked.
    #[must_use]
    pub fn is_radio_checked(&self, node_id: NodeId) -> bool {
        self.is_checkbox_checked(node_id)
    }

    /// Returns the currently selected option value (or text) of `<select>` `node_id`, if present.
    #[must_use]
    pub fn selected_value(&self, node_id: NodeId) -> Option<String> {
        if let Some(val) = self.select_values.get(&node_id) {
            return Some(val.clone());
        }
        let doc = self.current_doc.as_ref()?;
        initial_select_value(doc, node_id)
    }

    /// Exports a bounded [`AccessibilityTree`] for the currently loaded document and layout.
    #[must_use]
    pub fn accessibility_tree(&self) -> AccessibilityTree {
        let (Some(doc), Some(output)) = (&self.current_doc, &self.last_output) else {
            return AccessibilityTree::default();
        };
        let state = self.layout_interaction_state(HashMap::new());
        build_accessibility_tree(doc, &output.layout_tree, &state, &self.options.limits)
    }

    /// Navigates to the previous page in the back stack, returning `Ok(false)` if empty.
    pub fn back(&mut self) -> Result<bool, LumenError> {
        let Some(target) = self.back_stack.pop() else {
            return Ok(false);
        };
        if let Some(current) = self.snapshot_current() {
            push_bounded_history(
                &mut self.forward_stack,
                current,
                self.options.limits.max_history_entries,
            );
        }
        let _ = self.render_entry(target, true)?;
        Ok(true)
    }

    /// Navigates to the next page in the forward stack, returning `Ok(false)` if empty.
    pub fn forward(&mut self) -> Result<bool, LumenError> {
        let Some(target) = self.forward_stack.pop() else {
            return Ok(false);
        };
        if let Some(current) = self.snapshot_current() {
            push_bounded_history(
                &mut self.back_stack,
                current,
                self.options.limits.max_history_entries,
            );
        }
        let _ = self.render_entry(target, true)?;
        Ok(true)
    }

    /// Polls events from `window`, updates scroll/cursor/resize/navigation state, advances
    /// active CSS transitions, active `@keyframes` animations, and timers by `16 ms`, and
    /// presents updated frames back to `window`. Returns the number of events handled.
    pub fn drive_window<W: WindowBackend>(&mut self, window: &mut W) -> Result<usize, LumenError> {
        let events = window.poll_events()?;
        let handled = events.len();
        let (dirty, cursor_changed) = self.window_step(events)?;
        self.present_changes(window, dirty, cursor_changed)?;
        Ok(handled)
    }

    fn window_step(&mut self, events: Vec<WindowEvent>) -> Result<(bool, bool), LumenError> {
        if let Some(ctx) = self.script_ctx.as_mut() {
            ctx.enable_interactive_fetch(|| {
                crate::sandbox::enforce_network_reachable("interactive script fetch")
            });
        }
        self.process_events(events, 16)
    }

    fn present_changes(
        &self,
        window: &mut impl WindowBackend,
        dirty: bool,
        cursor_changed: bool,
    ) -> Result<(), LumenError> {
        if dirty {
            if let Some(output) = &self.last_output {
                window.present(&output.framebuffer)?;
                window.set_title(&self.window_title())?;
            }
        }
        if cursor_changed {
            window.set_cursor(self.cursor)?;
        }
        Ok(())
    }

    fn process_events(
        &mut self,
        events: Vec<WindowEvent>,
        delta_ms: u64,
    ) -> Result<(bool, bool), LumenError> {
        if events.is_empty() && self.window_idle() {
            return Ok((false, false));
        }

        let mut transition_progressed =
            advance_active_transitions(&mut self.active_transitions, delta_ms);
        let mut animation_progressed =
            advance_active_animations(&mut self.active_animations, delta_ms);
        let mut dirty_present = false;
        let mut needs_rerender = false;
        let mut sync_transitions = false;
        let mut cursor_changed = false;

        for event in events {
            match event {
                WindowEvent::CloseRequested => {
                    self.close_requested = true;
                    break;
                }
                WindowEvent::Resize { width, height } => {
                    if width > 0 && height > 0 {
                        self.options.width = width;
                        self.options.height = height;
                        if let Some(ctx) = self.script_ctx.as_mut() {
                            ctx.set_viewport_size(width, height);
                        }
                        self.clamp_scroll();
                        let _ = self.render_current_internal(false, true)?;
                        needs_rerender = false;
                        sync_transitions = false;
                        transition_progressed = false;
                        animation_progressed = false;
                        dirty_present = true;
                    }
                }
                WindowEvent::Scroll { delta_x, delta_y } => {
                    if self.apply_scroll_delta(delta_x, delta_y) {
                        needs_rerender = true;
                    }
                }
                WindowEvent::MouseMove { x, y } => {
                    let prev_cursor = self.cursor;
                    let prev_hover = self.hovered_node;
                    let _ = self.handle_pointer_move(x, y);
                    if self.cursor != prev_cursor {
                        cursor_changed = true;
                    }
                    if self.hovered_node != prev_hover && self.has_hover_rules {
                        needs_rerender = true;
                        sync_transitions = true;
                    }
                }
                WindowEvent::MouseDown { x, y, button } => match button {
                    MouseButton::Left => {
                        let prev_focus = self.focused_node;
                        let prev_active = self.active_node;
                        self.active_node = self.hit_test_viewport(x, y).map(|h| h.node_id);
                        if self.handle_click_inner(x, y, false)? || prev_focus != self.focused_node
                        {
                            needs_rerender = false;
                            sync_transitions = false;
                            transition_progressed = false;
                            animation_progressed = false;
                            dirty_present = true;
                        } else if self.active_node != prev_active && self.has_active_rules {
                            needs_rerender = true;
                            sync_transitions = true;
                        }
                    }
                    MouseButton::Back => {
                        if self.back_inner(false)? {
                            needs_rerender = false;
                            sync_transitions = false;
                            transition_progressed = false;
                            animation_progressed = false;
                            dirty_present = true;
                        }
                    }
                    MouseButton::Forward => {
                        if self.forward_inner(false)? {
                            needs_rerender = false;
                            sync_transitions = false;
                            transition_progressed = false;
                            animation_progressed = false;
                            dirty_present = true;
                        }
                    }
                    MouseButton::Right | MouseButton::Middle => {}
                },
                WindowEvent::MouseUp { button, .. } => {
                    if button == MouseButton::Left
                        && self.active_node.take().is_some()
                        && self.has_active_rules
                    {
                        needs_rerender = true;
                        sync_transitions = true;
                    }
                }
                WindowEvent::NavigateBack => {
                    if self.back_inner(false)? {
                        needs_rerender = false;
                        sync_transitions = false;
                        transition_progressed = false;
                        animation_progressed = false;
                        dirty_present = true;
                    }
                }
                WindowEvent::NavigateForward => {
                    if self.forward_inner(false)? {
                        needs_rerender = false;
                        sync_transitions = false;
                        transition_progressed = false;
                        animation_progressed = false;
                        dirty_present = true;
                    }
                }
                WindowEvent::KeyDown { key, .. } | WindowEvent::ModifiedKeyDown { key, .. } => {
                    let alt = matches!(event, WindowEvent::KeyDown { alt: true, .. });
                    let shift = matches!(event, WindowEvent::ModifiedKeyDown { shift: true, .. });
                    let control =
                        matches!(event, WindowEvent::ModifiedKeyDown { control: true, .. });
                    self.note_user_input();
                    if let Some(ctx) = self.script_ctx.as_mut() {
                        ctx.note_user_activation();
                    }
                    if let Some(target) = self
                        .focused_node
                        .or_else(|| self.current_doc.as_ref().map(Document::root))
                    {
                        let (allow_default, key_mutated) = self.dispatch_ui_event(&ScriptEvent {
                            kind: ScriptEventKind::KeyDown,
                            target,
                            key: Some(key_code_name(key).to_string()),
                            value: None,
                        });
                        if key_mutated {
                            needs_rerender = true;
                            sync_transitions = true;
                        }
                        if !allow_default {
                            continue;
                        }
                    }
                    if !alt && self.handle_textarea_key(key, shift, control)? {
                        needs_rerender = true;
                        sync_transitions = true;
                        continue;
                    }
                    let page_step = (self.options.height as f32 * 0.85).max(40.0);
                    match key {
                        KeyCode::Down => {
                            if self.is_focused_select() {
                                if self.step_focused_select(1) {
                                    needs_rerender = true;
                                    sync_transitions = true;
                                }
                            } else if self.apply_scroll_delta(0.0, 40.0) {
                                needs_rerender = true;
                            }
                        }
                        KeyCode::Up => {
                            if self.is_focused_select() {
                                if self.step_focused_select(-1) {
                                    needs_rerender = true;
                                    sync_transitions = true;
                                }
                            } else if self.apply_scroll_delta(0.0, -40.0) {
                                needs_rerender = true;
                            }
                        }
                        KeyCode::PageDown => {
                            if self.apply_scroll_delta(0.0, page_step) {
                                needs_rerender = true;
                            }
                        }
                        KeyCode::PageUp => {
                            if self.apply_scroll_delta(0.0, -page_step) {
                                needs_rerender = true;
                            }
                        }
                        KeyCode::Home => {
                            let prev = self.scroll;
                            self.scroll.scroll_y = 0.0;
                            self.scroll.scroll_x = 0.0;
                            if self.scroll != prev {
                                needs_rerender = true;
                            }
                        }
                        KeyCode::End => {
                            let prev = self.scroll;
                            self.scroll.scroll_y = self.max_scroll_y();
                            if self.scroll != prev {
                                needs_rerender = true;
                            }
                        }
                        KeyCode::Left if alt => {
                            if self.back_inner(false)? {
                                needs_rerender = false;
                                sync_transitions = false;
                                transition_progressed = false;
                                animation_progressed = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Right if alt => {
                            if self.forward_inner(false)? {
                                needs_rerender = false;
                                sync_transitions = false;
                                transition_progressed = false;
                                animation_progressed = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Tab => {
                            let _ = self.dispatch_ipc_control(&HostToContent::KeyInput {
                                key_code: 9,
                                shift: false,
                                alt,
                            });
                            if self.cycle_focus_inner(false)? {
                                needs_rerender = true;
                                sync_transitions = true;
                            }
                        }
                        KeyCode::Enter => {
                            let _ = self.dispatch_ipc_control(&HostToContent::KeyInput {
                                key_code: 13,
                                shift: false,
                                alt,
                            });
                            if self.activate_focused_control(false, false)? {
                                needs_rerender = false;
                                sync_transitions = false;
                                transition_progressed = false;
                                animation_progressed = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Space => {
                            if self.is_focused_editable_text() {
                                if self.append_text_char(' ') {
                                    needs_rerender = true;
                                    sync_transitions = true;
                                }
                            } else if self.activate_focused_control(true, false)? {
                                needs_rerender = false;
                                sync_transitions = false;
                                transition_progressed = false;
                                animation_progressed = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Backspace => {
                            if self.is_focused_editable_text() {
                                if self.backspace_focused_text() {
                                    if let Some(fid) = self.focused_node {
                                        self.mark_node_dirty(fid);
                                    }
                                    needs_rerender = true;
                                    sync_transitions = true;
                                }
                            } else if self.back_inner(false)? {
                                needs_rerender = false;
                                sync_transitions = false;
                                transition_progressed = false;
                                animation_progressed = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Left | KeyCode::Right | KeyCode::Escape | KeyCode::Delete => {}
                    }
                }
                WindowEvent::TextInput { ch } => {
                    if self.is_focused_editable_text() && !ch.is_control() {
                        let _ = self.dispatch_ipc_control(&HostToContent::TextInput {
                            text: ch.to_string(),
                        });
                        let changed = if self.focused_node.is_some_and(|id| self.is_textarea(id)) {
                            self.edit_textarea(Some(ch), None)?
                        } else {
                            self.append_text_char(ch)
                        };
                        if changed {
                            if let Some(fid) = self.focused_node {
                                self.mark_node_dirty(fid);
                            }
                            needs_rerender = true;
                            sync_transitions = true;
                        }
                    }
                }
                WindowEvent::FocusChanged { focused: false } if self.embedded => {
                    self.active_node = None;
                    self.focused_node = None;
                    needs_rerender = true;
                    sync_transitions = true;
                }
                WindowEvent::FocusChanged { .. } => {}
            }
        }

        if let Some(ctx) = self.script_ctx.as_mut() {
            ctx.set_intersection_scroll(self.scroll.scroll_x, self.scroll.scroll_y);
        }
        if self.pending_frame_work() {
            self.ensure_layout_rects_synced();
            let origin = self.document_origin(self.base_url.as_ref());
            if let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) {
                ctx.set_origin(&origin);
                ctx.set_viewport_size(self.options.width, self.options.height);
                ctx.clear_dom_mutated();
                let started = Instant::now();
                let ticked = with_script_stack(ctx, "timers", |ctx| ctx.tick_timers(doc, delta_ms))
                    .and_then(|result| result);
                trace!(
                    "tick of {delta_ms} ms: {:?} callbacks in {:.1} ms (error={:?})",
                    ticked.as_ref().ok(),
                    started.elapsed().as_secs_f64() * 1000.0,
                    ticked
                        .as_ref()
                        .err()
                        .map(|e| format!("{}: {}", e.code, e.message))
                );
                match ticked {
                    Ok(_) => {}
                    Err(err) => {
                        if self.document_warnings.len() < 256 {
                            self.document_warnings.push(err);
                        }
                    }
                }
                self.local_storage_snapshot = ctx.local_storage_snapshot();
                if ctx.dom_mutated() {
                    ctx.clear_dom_mutated();
                    self.document_mutated();
                    needs_rerender = true;
                    sync_transitions = true;
                }
            }
        }

        if self.has_page_requests() && self.follow_page_requests(false, false)? {
            needs_rerender = false;
            transition_progressed = false;
            animation_progressed = false;
            dirty_present = true;
        }
        if transition_progressed {
            let nodes: Vec<NodeId> = self.active_transitions.iter().map(|t| t.node_id).collect();
            for node_id in nodes {
                self.mark_node_dirty(node_id);
            }
        }
        if animation_progressed {
            let nodes: Vec<NodeId> = self.active_animations.iter().map(|a| a.node_id).collect();
            for node_id in nodes {
                self.mark_node_dirty(node_id);
            }
        }
        if needs_rerender || transition_progressed || animation_progressed {
            let _ = self.render_current_internal(false, sync_transitions)?;
            dirty_present = true;
        }
        if self.fire_image_events(false)? {
            dirty_present = true;
        }
        self.prune_finished_transitions();

        if dirty_present {
            let (px, py) = self.pointer_pos;
            let prev_cursor = self.cursor;
            let _ = self.handle_pointer_move(px, py);
            if self.cursor != prev_cursor {
                cursor_changed = true;
            }
        }
        Ok((dirty_present, cursor_changed))
    }

    /// Returns `true` if a `WindowEvent::CloseRequested` was observed by `drive_window`.
    #[must_use]
    pub const fn close_requested(&self) -> bool {
        self.close_requested
    }

    /// Returns the most recently rendered output, if any document has been loaded.
    #[must_use]
    pub fn last_output(&self) -> Option<&RenderOutput> {
        self.last_output.as_ref()
    }

    /// Ends the session and transfers its final frame without copying the layout,
    /// display list, framebuffer or encoded image.
    #[must_use]
    pub fn into_last_output(self) -> Option<RenderOutput> {
        self.last_output
    }

    /// Returns the active scroll offset.
    #[must_use]
    pub const fn scroll(&self) -> ViewportScroll {
        self.scroll
    }

    /// Returns the active cursor icon computed from pointer hit-testing.
    #[must_use]
    pub const fn cursor(&self) -> CursorIcon {
        self.cursor
    }

    /// Returns the number of pages currently stored in the back stack.
    #[must_use]
    pub fn back_len(&self) -> usize {
        self.back_stack.len()
    }

    /// Returns the number of pages currently stored in the forward stack.
    #[must_use]
    pub fn forward_len(&self) -> usize {
        self.forward_stack.len()
    }

    /// Returns the active page label/title for the window title bar.
    #[must_use]
    pub fn current_label(&self) -> &str {
        &self.current_label
    }

    /// Returns active render options.
    #[must_use]
    pub const fn options(&self) -> &RenderOptions {
        &self.options
    }

    fn window_title(&self) -> String {
        if self.current_label.is_empty() {
            "Lumen".to_string()
        } else {
            format!("Lumen — {}", self.current_label)
        }
    }

    fn hit_test_viewport(&self, viewport_x: f32, viewport_y: f32) -> Option<HitTestResult> {
        if !viewport_x.is_finite() || !viewport_y.is_finite() {
            return None;
        }
        let doc = self.current_doc.as_ref()?;
        let output = self.last_output.as_ref()?;
        output
            .layout_tree
            .hit_test_viewport(doc, self.scroll, viewport_x, viewport_y)
    }

    fn apply_scroll_delta(&mut self, delta_x: f32, delta_y: f32) -> bool {
        let prev = self.scroll;
        // The viewport moves by whole pixels, so content that only scrolled is drawn the same
        // and the compositor reuses it. What a small step leaves over (a precise touchpad
        // sends fractions of a pixel) waits for the next one.
        let step = |offset: &mut f32, rest: &mut f32, delta: f32| {
            if delta.is_finite() {
                let target = *offset + *rest + delta;
                *offset = target.round();
                *rest = target - *offset;
            }
        };
        step(&mut self.scroll.scroll_x, &mut self.scroll_rest.0, delta_x);
        step(&mut self.scroll.scroll_y, &mut self.scroll_rest.1, delta_y);
        let unclamped = self.scroll;
        self.clamp_scroll();
        // At an edge, what was left over is dropped.
        if self.scroll.scroll_x != unclamped.scroll_x {
            self.scroll_rest.0 = 0.0;
        }
        if self.scroll.scroll_y != unclamped.scroll_y {
            self.scroll_rest.1 = 0.0;
        }
        self.scroll != prev
    }

    fn scroll_by_inner(
        &mut self,
        delta_x: f32,
        delta_y: f32,
        include_png: bool,
    ) -> Result<&RenderOutput, LumenError> {
        let _ = self.apply_scroll_delta(delta_x, delta_y);
        self.render_current(include_png)
    }

    fn max_scroll_x(&self) -> f32 {
        let Some(output) = &self.last_output else {
            return 0.0;
        };
        (output.layout_tree.content_width - self.options.width as f32).max(0.0)
    }

    fn max_scroll_y(&self) -> f32 {
        let Some(output) = &self.last_output else {
            return 0.0;
        };
        (output.layout_tree.content_height - self.options.height as f32).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        let max_x = self.max_scroll_x();
        let max_y = self.max_scroll_y();
        self.scroll.scroll_x = self.scroll.scroll_x.clamp(0.0, max_x);
        self.scroll.scroll_y = self.scroll.scroll_y.clamp(0.0, max_y);
        if let Some(ctx) = self.script_ctx.as_mut() {
            ctx.set_intersection_scroll(self.scroll.scroll_x, self.scroll.scroll_y);
        }
    }

    /// The origin of the current page, as the starter of a navigation.
    fn initiator_origin(&self) -> String {
        self.base_url
            .as_ref()
            .filter(|url| url.scheme() != UrlScheme::File)
            .map_or_else(|| "null".into(), ParsedUrl::origin_string)
    }

    /// Keeps `self.base_url` and `self.image_state.network` aligned with `location.href` when
    /// scripts update the URL via `history.pushState`/`replaceState`/`go` within the same origin.
    fn sync_script_location(&mut self) {
        let Some(ctx) = self.script_ctx.as_ref() else {
            return;
        };
        let href = ctx.location_href();
        self.image_state
            .sync_document_url(href, &self.options.limits);
        let Some(current) = self.base_url.as_ref() else {
            return;
        };
        if current.as_str() == href || !crate::net_loader::has_http_scheme(href) {
            return;
        }
        if let Ok(parsed) = ParsedUrl::parse(href, &self.options.limits) {
            if parsed.origin_string() == current.origin_string() {
                self.base_url = Some(parsed);
            }
        }
    }

    /// The current page as the referrer of a navigation it starts, if it has a web address.
    fn page_referrer(&self, policy: ReferrerPolicy) -> Option<Referrer> {
        let base = self
            .base_url
            .clone()
            .filter(|url| url.scheme() != UrlScheme::File)?;
        let source = self
            .script_ctx
            .as_ref()
            .map(ScriptContext::location_href)
            .filter(|href| crate::net_loader::has_http_scheme(href))
            .and_then(|href| ParsedUrl::parse(href, &self.options.limits).ok())
            .filter(|parsed| parsed.origin_string() == base.origin_string())
            .unwrap_or(base);
        Some(Referrer { source, policy })
    }

    /// How much of the page's address the server of a navigation may see: what the link or form
    /// says, or else the policy of the page.
    fn navigation_policy(&self, own: Option<ReferrerPolicy>) -> ReferrerPolicy {
        own.unwrap_or_else(|| {
            self.current_doc
                .as_ref()
                .map(|doc| self.image_state.referrer_policy(doc))
                .unwrap_or_default()
        })
    }

    /// Follows a link of the current page to `href`, telling its server what `policy` allows.
    fn navigate_href_with_png(
        &mut self,
        href: &str,
        policy: ReferrerPolicy,
        by_user: bool,
        include_png: bool,
    ) -> Result<(), LumenError> {
        if self.embedded {
            if let Some(base) = &self.base_url {
                let target = base.resolve(href.trim(), &self.options.limits)?;
                if matches!(target.scheme(), UrlScheme::Http | UrlScheme::Https) {
                    self.pending_navigation = target.as_str().to_owned();
                    self.pending_policy = policy;
                    return Ok(());
                }
            }
            self.check_navigation_allowed()?;
        }
        let trimmed = href.trim();
        if trimmed.is_empty() {
            return Ok(());
        }

        self.cancel_active_loads();

        if let Some(html) = self.virtual_pages.get(trimmed).cloned() {
            let images = self
                .virtual_images
                .get(trimmed)
                .cloned()
                .unwrap_or_default();
            let entry = HistoryEntry {
                label: trimmed.to_string(),
                base_url: None,
                file_path: None,
                base_dir: self.base_dir.clone(),
                html,
                external_stylesheets: HashMap::new(),
                external_scripts: HashMap::new(),
                images,
                web_fonts: HashMap::new(),
                image_state: Default::default(),
                subresource_warnings: Vec::new(),
                scroll: ViewportScroll::default(),
                focused_node: None,
                selections: HashMap::new(),
                form_values: HashMap::new(),
                checked_overrides: HashMap::new(),
                select_values: HashMap::new(),
                container_scrolls: HashMap::new(),
            };
            let _ = self.load_entry_internal(entry, true, include_png)?;
            return Ok(());
        }

        if has_non_http_blocked_scheme(trimmed) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NAVIGATION_SCHEME_BLOCKED",
                "unsupported link scheme blocked by navigation policy",
            ));
        }

        if let Some(base_url) = self.base_url.clone() {
            let target = base_url.resolve(trimmed, &self.options.limits)?;
            let cancel = self.active_cancel.clone();
            let request = self.link_request(policy, by_user);
            let _ = self.load_parsed_url_internal(&target, request, &cancel, true, include_png)?;
            return Ok(());
        }

        if has_http_scheme(trimmed) {
            let target = ParsedUrl::parse(trimmed, &self.options.limits)?;
            let cancel = self.active_cancel.clone();
            let request = self.link_request(policy, by_user);
            let _ = self.load_parsed_url_internal(&target, request, &cancel, true, include_png)?;
            return Ok(());
        }

        if trimmed.to_ascii_lowercase().starts_with("file://") {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NAVIGATION_SCHEME_BLOCKED",
                "file:// link target blocked outside local file context",
            ));
        }

        let Some(base_dir) = self.base_dir.clone() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NAVIGATION_TARGET_NOT_FOUND",
                "link target does not exist in virtual pages or local base directory",
            ));
        };

        let target_path = resolve_safe_local_path(&base_dir, self.root_dir.as_deref(), trimmed)?;
        let cancel = self.active_cancel.clone();
        let assets = load_assets_from_local_path(
            &target_path,
            self.root_dir.as_deref(),
            &cancel,
            &mut self.next_request_id,
            &self.options,
            crate::net_loader::ImageMode::Decode,
        )?;
        let entry = entry_from_assets(assets);
        let _ = self.load_entry_internal(entry, true, include_png)?;
        Ok(())
    }

    fn link_request(&self, policy: ReferrerPolicy, by_user: bool) -> NavigationRequest<'static> {
        NavigationRequest {
            initiator: Some(self.initiator_origin()),
            user_activated: by_user,
            referrer: self.page_referrer(policy),
            ..NavigationRequest::default()
        }
    }

    fn load_parsed_url_internal(
        &mut self,
        target: &ParsedUrl,
        request: NavigationRequest<'_>,
        cancel: &CancellationToken,
        record_history: bool,
        include_png: bool,
    ) -> Result<&RenderOutput, LumenError> {
        let root_guard = if target.scheme() == UrlScheme::File {
            self.root_dir.as_deref()
        } else {
            None
        };
        let assets = load_assets_for_parsed_url_with_cookies(
            target,
            request,
            root_guard,
            cancel,
            &mut self.next_request_id,
            &self.options,
            Some(&self.cookie_jar),
        )?;
        if target.scheme() == UrlScheme::File && self.root_dir.is_none() {
            self.root_dir = assets.base_dir.clone();
        }
        let entry = entry_from_assets(assets);
        self.load_entry_internal(entry, record_history, include_png)
    }

    fn back_inner(&mut self, include_png: bool) -> Result<bool, LumenError> {
        self.cancel_active_loads();
        let Some(target) = self.back_stack.pop() else {
            return Ok(false);
        };
        if let Some(current) = self.snapshot_current() {
            push_bounded_history(
                &mut self.forward_stack,
                current,
                self.options.limits.max_history_entries,
            );
        }
        let _ = self.render_entry(target, include_png)?;
        Ok(true)
    }

    fn forward_inner(&mut self, include_png: bool) -> Result<bool, LumenError> {
        self.cancel_active_loads();
        let Some(target) = self.forward_stack.pop() else {
            return Ok(false);
        };
        if let Some(current) = self.snapshot_current() {
            push_bounded_history(
                &mut self.back_stack,
                current,
                self.options.limits.max_history_entries,
            );
        }
        let _ = self.render_entry(target, include_png)?;
        Ok(true)
    }

    fn snapshot_current(&self) -> Option<HistoryEntry> {
        self.last_output.as_ref()?;
        Some(HistoryEntry {
            label: self.current_label.clone(),
            base_url: self.base_url.clone(),
            file_path: self.current_path.clone(),
            base_dir: self.base_dir.clone(),
            html: self.current_html.clone(),
            external_stylesheets: self.external_stylesheets.clone(),
            external_scripts: self.external_scripts.clone(),
            images: self.images.clone(),
            web_fonts: self.web_fonts.clone(),
            image_state: self.image_state.clone(),
            subresource_warnings: self.subresource_warnings.clone(),
            scroll: self.scroll,
            focused_node: self.focused_node,
            selections: self.selections.clone(),
            form_values: self
                .form_values
                .iter()
                .map(|(id, v)| {
                    (
                        *id,
                        if self.is_textarea(*id) {
                            self.current_doc.as_ref().unwrap().textarea_value(*id)
                        } else {
                            v.clone()
                        },
                    )
                })
                .collect(),
            checked_overrides: self.checked_overrides.clone(),
            select_values: self.select_values.clone(),
            container_scrolls: self.container_scrolls.clone(),
        })
    }

    fn load_entry_internal(
        &mut self,
        entry: HistoryEntry,
        record_history: bool,
        include_png: bool,
    ) -> Result<&RenderOutput, LumenError> {
        if record_history {
            if let Some(prev) = self.snapshot_current() {
                push_bounded_history(
                    &mut self.back_stack,
                    prev,
                    self.options.limits.max_history_entries,
                );
            }
            self.forward_stack.clear();
        }
        self.render_entry(entry, include_png)
    }

    fn render_entry(
        &mut self,
        mut entry: HistoryEntry,
        include_png: bool,
    ) -> Result<&RenderOutput, LumenError> {
        let origin = self.document_origin(entry.base_url.as_ref());
        let location_href = if self.embedded && entry.base_url.is_none() {
            "about:blank"
        } else {
            location_href_for_url(entry.base_url.as_ref())
        }
        .to_string();
        let mut css_state = build_css_interaction_state(
            entry.focused_node,
            None,
            None,
            &entry.checked_overrides,
            MediaContext::new(self.options.width, self.options.height),
        );
        let layout_state = LayoutInteractionState {
            focused_node: entry.focused_node,
            text_selection: entry
                .focused_node
                .and_then(|id| entry.selections.get(&id))
                .map(|s| (s.anchor, s.caret)),
            text_values: entry.form_values.clone(),
            checked_overrides: entry.checked_overrides.clone(),
            select_values: entry.select_values.clone(),
            scroll_offsets: entry.container_scrolls.clone(),
            pseudo_styles: HashMap::new(),
        };
        let session_storage = self
            .script_ctx
            .as_ref()
            .map(ScriptContext::session_storage_snapshot);
        let res = render_document_pipeline_with_backend_and_storage_and_net(
            &entry.html,
            &entry.external_stylesheets,
            &entry.external_scripts,
            FrameImages::Live {
                images: &mut entry.images,
                state: &mut entry.image_state,
                cancel: &self.active_cancel,
                next_id: &mut self.next_request_id,
            },
            &entry.web_fonts,
            &entry.subresource_warnings,
            entry.scroll,
            &css_state,
            &layout_state,
            Some(origin.as_str()),
            Some(location_href.as_str()),
            Some(crate::WebStorage {
                local: &self.local_storage_snapshot,
                session: session_storage.as_ref(),
            }),
            Some(Arc::clone(&self.cookie_jar)),
            Some(Arc::clone(&self.http_cache)),
            &self.options,
            self.interactive_fetch,
            include_png,
            &mut embedded::SessionPaint((!self.embedded).then_some(&mut self.compositor)),
        )?;
        css_state.containers = res.containers.clone();
        self.container_sizes = res.containers;
        entry.external_stylesheets.extend(res.inserted_stylesheets);
        let output = res.output;
        let mut doc = res.document;
        self.frame_revision = doc.revision();
        // The styles were computed for the document as parsed; what history restores below
        // is computed again in the next frame.
        doc.take_style_changes();
        for (id, value) in &entry.form_values {
            if doc.tag_name(*id) == Some("textarea") {
                doc.set_textarea_value(*id, value)?;
            } else if doc.tag_name(*id) == Some("input") {
                doc.set_attribute(*id, "value", value)?;
            }
        }
        for (id, checked) in &entry.checked_overrides {
            if *checked {
                doc.set_attribute(*id, "checked", "")?;
            } else {
                doc.remove_attribute(*id, "checked")?;
            }
        }
        for (id, value) in &entry.select_values {
            doc.set_attribute(*id, "value", value)?;
            for option in collect_select_options(&doc, *id) {
                if option.value == *value {
                    doc.set_attribute(option.node_id, "selected", "")?;
                } else {
                    doc.remove_attribute(option.node_id, "selected")?;
                }
            }
        }
        let script_ctx = res.script_ctx;
        let styles = res.styles;
        let stylesheets = res.stylesheets;
        let font_registry = res.font_registry;
        self.local_storage_snapshot = script_ctx.local_storage_snapshot();
        self.active_transitions.clear();
        self.has_transition_rules = stylesheets_have_transitions(&stylesheets, &doc)
            || styles.iter().any(|s| !s.transitions.is_empty());
        self.keyframes_by_name = collect_keyframes_by_name(&stylesheets);
        self.active_animations.clear();
        self.document_warnings = output.warnings.clone();
        if !self.keyframes_by_name.is_empty() && styles.iter().any(|s| !s.animations.is_empty()) {
            sync_active_animations(
                &doc,
                &styles,
                &self.keyframes_by_name,
                &mut self.active_animations,
                &mut self.document_warnings,
                self.options.limits.max_active_animations,
                false,
            );
        }
        // Scripts now get a layout with the page's state in the session.
        self.layout_rects_dirty = true;
        self.script_layout = None;
        let media = MediaContext::new(self.options.width, self.options.height);
        self.sheet_keys = crate::stylesheet_source_keys(&doc, &entry.external_stylesheets, &media);
        // Each sheet parsed from one source; when one did not parse, their order no longer
        // tells which is which, and changed sheets parse again from scratch.
        self.sheet_sources = if self.sheet_keys.len() == stylesheets.len() {
            self.sheet_keys
                .iter()
                .map(|&key| (key, Vec::new()))
                .collect()
        } else {
            Vec::new()
        };
        self.sheets_may_have_changed = false;
        self.prepared_sheets = None;
        self.cached_stylesheets = Some((
            self.options.width,
            self.options.height,
            stylesheets,
            Vec::new(),
        ));
        self.last_computed_styles = styles;
        self.last_css_state = Some(css_state);
        self.frame_styles = None;
        self.forget_frames();
        self.current_label = entry.label;
        self.base_url = entry.base_url;
        self.current_path = entry.file_path;
        self.base_dir = entry.base_dir;
        self.has_hover_rules = entry.html.contains(":hover")
            || entry
                .external_stylesheets
                .values()
                .any(|css| css.contains(":hover"));
        self.has_active_rules = entry.html.contains(":active")
            || entry
                .external_stylesheets
                .values()
                .any(|css| css.contains(":active"));
        self.current_html = entry.html;
        self.external_stylesheets = entry.external_stylesheets;
        self.external_scripts = entry.external_scripts;
        self.images = entry.images;
        self.image_state = entry.image_state;
        self.told_images.clear();
        self.images_unsettled = true;
        self.web_fonts = entry.web_fonts;
        self.web_font_registry = Some(font_registry);
        self.subresource_warnings = entry.subresource_warnings;
        self.scroll = entry.scroll;
        self.focused_node = entry.focused_node;
        self.hovered_node = None;
        self.active_node = None;
        self.selections = entry.selections;
        self.form_values = entry.form_values;
        self.checked_overrides = entry.checked_overrides;
        self.select_values = entry.select_values;
        self.container_scrolls = entry.container_scrolls;
        self.current_doc = Some(doc);
        self.script_ctx = Some(script_ctx);
        self.sync_script_location();
        self.page_had_input = false;
        self.last_output = Some(output);
        // Sheets that the page's scripts inserted while it loaded style it from the first frame.
        if self
            .script_ctx
            .as_ref()
            .is_some_and(ScriptContext::has_inserted_stylesheets)
        {
            self.render_current(include_png)?;
        }
        self.clamp_scroll();
        self.fire_image_events(include_png)?;
        if !self.following_page_requests && self.has_page_requests() {
            self.following_page_requests = true;
            let result = (|| -> Result<(), LumenError> {
                while self.has_page_requests() {
                    if !self.follow_page_requests(include_png, false)? {
                        break;
                    }
                }
                Ok(())
            })();
            self.following_page_requests = false;
            result?;
        }
        Ok(self
            .last_output
            .as_ref()
            .expect("last_output was just populated"))
    }

    /// Drops what the frames of the last page kept for the next ones.
    fn forget_frames(&mut self) {
        self.animated_styles = animated::AnimatedStyles::default();
        self.paint_cache = PaintCache::default();
        self.retained_frame = None;
    }

    fn render_current(&mut self, include_png: bool) -> Result<&RenderOutput, LumenError> {
        self.render_current_internal(include_png, false)
    }

    fn render_current_internal(
        &mut self,
        include_png: bool,
        sync_transitions: bool,
    ) -> Result<&RenderOutput, LumenError> {
        self.images_unsettled = true;
        if self.current_doc.is_none() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        }
        self.sync_script_location();
        if self.adopt_inserted_stylesheets() {
            self.sheets_may_have_changed = true;
        }

        let same_viewport = self
            .cached_stylesheets
            .as_ref()
            .is_some_and(|(w, h, _, _)| *w == self.options.width && *h == self.options.height);
        let media = MediaContext::new(self.options.width, self.options.height);
        // Sheets whose sources did not change are kept; a changed source parses again and
        // the unchanged ones are taken from what was parsed before.
        let mut pool = crate::SheetPool::new();
        if std::mem::take(&mut self.sheets_may_have_changed) && same_viewport {
            let doc = self
                .current_doc
                .as_ref()
                .expect("checked current_doc is Some");
            let keys = crate::stylesheet_source_keys(doc, &self.external_stylesheets, &media);
            if keys == self.sheet_keys {
                if !self.has_transition_rules {
                    self.has_transition_rules = stylesheets_have_transitions(&[], doc);
                }
            } else if let Some((_, _, sheets, _)) = self.cached_stylesheets.take() {
                self.prepared_sheets = None;
                if sheets.len() == self.sheet_sources.len() {
                    for (sheet, (key, warnings)) in sheets
                        .into_iter()
                        .zip(std::mem::take(&mut self.sheet_sources))
                    {
                        pool.entry(key).or_default().push((sheet, warnings));
                    }
                }
            }
        }

        let needs_parse = match self.cached_stylesheets.as_ref() {
            Some((w, h, _, _)) => *w != self.options.width || *h != self.options.height,
            None => true,
        };
        if needs_parse {
            let doc = self
                .current_doc
                .as_ref()
                .expect("checked current_doc is Some");
            let parse_t0 = Instant::now();
            let mut css_warnings = Vec::new();
            let parsed = crate::parse_document_stylesheets_reusing(
                doc,
                &self.external_stylesheets,
                &media,
                &self.options.limits,
                &mut css_warnings,
                &mut pool,
            );
            self.sheet_keys = parsed.keys;
            self.sheet_sources = parsed.sources;
            let sheets = parsed.sheets;
            let sheets_have_transitions = stylesheets_have_transitions(&sheets, doc);
            self.keyframes_by_name = collect_keyframes_by_name(&sheets);
            let mut font_warnings = Vec::new();
            let mut failed_fonts = std::collections::HashSet::new();
            let cache = crate::web_fonts::decode_cache_after(
                self.web_font_registry.as_ref(),
                &self.options.limits,
            );
            let reg = crate::web_fonts::build_cached_font_registry(
                &sheets,
                &self.web_fonts,
                &self.options.limits,
                &mut font_warnings,
                &mut failed_fonts,
                &cache,
                crate::web_fonts::FontLoading::OnDemand,
            );
            for src in failed_fonts {
                self.web_fonts.remove(&src);
            }
            css_warnings.extend(font_warnings);
            self.web_font_registry = Some(reg);
            trace!(
                "frame stylesheets parsed: {:.1} ms",
                parse_t0.elapsed().as_secs_f64() * 1000.0
            );
            self.prepared_sheets = None;
            self.cached_stylesheets = Some((
                self.options.width,
                self.options.height,
                sheets,
                css_warnings,
            ));
            self.has_transition_rules = sheets_have_transitions;
        }

        let mut css_state = self.css_interaction_state();
        let mut layout_state = self.layout_interaction_state(HashMap::new());
        let dom_changes = self
            .current_doc
            .as_mut()
            .map(Document::take_style_change_details)
            .unwrap_or_default();
        let phase_t0 = Instant::now();
        let images_before;
        let frame_styled_nodes;
        let viewport = (self.options.width, self.options.height);
        // The last frame's layout, when this frame draws it again, and its tree.
        let mut retained_layout: Option<RetainedLayout>;
        let mut previous_tree: Option<LayoutTree> = None;

        let rendered = {
            let doc = self
                .current_doc
                .as_ref()
                .expect("checked current_doc is Some");
            let (_, _, sheets, css_warnings) = self
                .cached_stylesheets
                .as_ref()
                .expect("cached_stylesheets populated above");
            // The base styles (before animations and transitions) depend on the document, the
            // interaction state, the sheets, the viewport and, through container queries, the
            // images; not on the scroll offset or the time. A frame where none of them changed,
            // such as one that only scrolls or advances animations, keeps the base styles of
            // the last frame and the container sizes they were settled with.
            let keep_base = !needs_parse
                && dom_changes == lumen_dom::DetailedDomChanges::None
                && !sync_transitions
                && self.last_computed_styles.len() == doc.node_count()
                && self.last_css_state.as_ref() == Some(&css_state)
                && self
                    .frame_styles
                    .as_ref()
                    .is_some_and(|kept| kept.images == self.images.len());
            // Which elements the base styles of this frame were computed again for.
            let mut base_scope = lumen_css::RestyleScope::None;
            let prepared = self
                .prepared_sheets
                .get_or_insert_with(|| std::sync::Arc::new(lumen_css::PreparedSheets::new(sheets)))
                .clone();
            if !keep_base {
                let restyled = match self.last_css_state.as_ref() {
                    Some(prev_state)
                        if !needs_parse && self.last_computed_styles.len() <= doc.node_count() =>
                    {
                        // Transitions start from the styles before the change, so those stay
                        // until they are compared.
                        let prev_styles = if sync_transitions
                            && (self.has_transition_rules || !self.active_transitions.is_empty())
                        {
                            self.last_computed_styles.clone()
                        } else {
                            std::mem::take(&mut self.last_computed_styles)
                        };
                        lumen_css::restyle_prepared_detailed(
                            doc,
                            sheets,
                            &prepared,
                            prev_styles,
                            prev_state,
                            &css_state,
                            &dom_changes,
                            &self.options.limits,
                        )?
                    }
                    _ => lumen_css::Restyle {
                        styles: lumen_css::compute_styles_prepared(
                            doc,
                            sheets,
                            &prepared,
                            &css_state,
                            &self.options.limits,
                        )?,
                        scope: lumen_css::RestyleScope::All,
                    },
                };
                base_scope = restyled.scope;
                let new_styles = restyled.styles;
                let new_styles = if lumen_css::sheets_have_container_queries(sheets) {
                    // Start from the sizes of the last frame: when they still hold, one layout
                    // confirms them.
                    let fallback;
                    let fonts = match self.web_font_registry.as_ref() {
                        Some(reg) => reg,
                        None => {
                            fallback = FontRegistry::new(crate::cached_builtin_font().clone());
                            &fallback
                        }
                    };
                    let (styles, settled) = crate::container_queries::settle_document_styles(
                        doc,
                        sheets,
                        &css_state,
                        new_styles,
                        &crate::container_queries::LayoutInputs {
                            fonts,
                            images: &self.images,
                            layout_state: &layout_state,
                            viewport: (self.options.width, self.options.height),
                            scroll: self.scroll,
                            prepared: Some(&prepared),
                        },
                        &self.options.limits,
                    )?;
                    if let Some(state) = settled {
                        if state.containers != css_state.containers {
                            // New container sizes computed every style again.
                            base_scope = lumen_css::RestyleScope::All;
                        }
                        self.container_sizes = state.containers.clone();
                        css_state = state;
                    }
                    styles
                } else {
                    new_styles
                };

                if (sync_transitions || needs_parse)
                    && (!self.keyframes_by_name.is_empty() || !self.active_animations.is_empty())
                {
                    sync_active_animations(
                        doc,
                        &new_styles,
                        &self.keyframes_by_name,
                        &mut self.active_animations,
                        &mut self.document_warnings,
                        self.options.limits.max_active_animations,
                        true,
                    );
                }

                if sync_transitions
                    && (self.has_transition_rules || !self.active_transitions.is_empty())
                {
                    sync_transitions_from_styles(
                        doc,
                        new_styles,
                        &mut self.last_computed_styles,
                        &mut self.active_transitions,
                        &mut self.document_warnings,
                        self.options.limits.max_active_transitions,
                    );
                } else {
                    self.last_computed_styles = new_styles;
                }
            }
            let base_styles: &[ComputedStyle] = &self.last_computed_styles;
            if !keep_base {
                self.animated_styles.invalidate();
            }
            let animating = !self.active_transitions.is_empty()
                || (!self.active_animations.is_empty() && !self.keyframes_by_name.is_empty());
            let (animations, transitions) = (&self.active_animations, &self.active_transitions);
            let (keyframes, limits) = (&self.keyframes_by_name, &self.options.limits);
            let animated_frame =
                self.animated_styles
                    .update(base_styles, animating, |styles, touched| {
                        if !animations.is_empty() {
                            let root_font_size = root_element_font_size(doc, base_styles);
                            apply_active_animations_in_place(
                                doc,
                                styles,
                                root_font_size,
                                keyframes,
                                animations,
                                limits,
                                touched,
                            );
                        }
                        apply_active_transitions_in_place(doc, styles, transitions, touched);
                    });
            let styles_slice: &[ComputedStyle] = if animated_frame.animated {
                self.animated_styles.styles()
            } else {
                base_styles
            };
            // Animations and transitions change the style of their own element (and of its
            // text), so only these elements can have pseudo-elements that differ from the
            // base styles.
            let mut styled_nodes: Vec<NodeId> = Vec::new();
            if animated_frame.animated {
                styled_nodes.extend(self.active_animations.iter().map(|a| a.node_id));
                styled_nodes.extend(self.active_transitions.iter().map(|t| t.node_id));
                styled_nodes.sort_unstable();
                styled_nodes.dedup();
            }
            // The elements whose animated style may differ from what the last frame drew: those
            // animated then or now.
            let mut restyled_nodes = styled_nodes.clone();
            if let Some(kept) = self.frame_styles.as_ref() {
                restyled_nodes.extend_from_slice(&kept.styled_nodes);
                restyled_nodes.sort_unstable();
                restyled_nodes.dedup();
            }
            let reusable = self
                .frame_styles
                .take()
                .filter(|_| !needs_parse && base_scope != lumen_css::RestyleScope::All);
            layout_state.pseudo_styles = match reusable {
                Some(kept) => {
                    // The last frame's pseudo-elements hold, except those of elements that
                    // were animated then or are now, and those whose base style was computed
                    // again.
                    let mut pseudo = kept.pseudo_styles;
                    let mut redo = kept.styled_nodes;
                    redo.extend_from_slice(&styled_nodes);
                    if let lumen_css::RestyleScope::Nodes(nodes) = &base_scope {
                        redo.extend_from_slice(nodes);
                        // Elements the document no longer holds lose theirs.
                        pseudo.retain(|(id, _), _| doc.is_connected(*id));
                    }
                    redo.sort_unstable();
                    redo.dedup();
                    if !redo.is_empty() {
                        pseudo.retain(|(id, _), _| redo.binary_search(id).is_err());
                        pseudo.extend(lumen_css::compute_pseudo_styles_for_nodes_prepared(
                            doc,
                            sheets,
                            &prepared,
                            styles_slice,
                            &css_state,
                            &self.options.limits,
                            &redo,
                        )?);
                    }
                    pseudo
                }
                None => lumen_css::compute_pseudo_styles_prepared(
                    doc,
                    sheets,
                    &prepared,
                    styles_slice,
                    &css_state,
                    &self.options.limits,
                )?,
            };
            images_before = self.images.len();
            frame_styled_nodes = styled_nodes;
            trace!(
                "frame styles ({}): {:.1} ms",
                match &base_scope {
                    _ if keep_base => "kept".to_string(),
                    lumen_css::RestyleScope::None => "unchanged".to_string(),
                    lumen_css::RestyleScope::Nodes(nodes) =>
                        format!("{} elements computed", nodes.len()),
                    lumen_css::RestyleScope::All => "all computed".to_string(),
                },
                phase_t0.elapsed().as_secs_f64() * 1000.0
            );
            FrameImages::Live {
                images: &mut self.images,
                state: &mut self.image_state,
                cancel: &self.active_cancel,
                next_id: &mut self.next_request_id,
            }
            .refresh(
                doc,
                styles_slice,
                &layout_state,
                &self.options,
                Some(&self.cookie_jar),
                &mut self.document_warnings,
            )?;
            let mut combined_warnings;
            let warnings_slice: &[LumenError] = if css_warnings.is_empty() {
                &self.document_warnings
            } else {
                combined_warnings = self.document_warnings.clone();
                combined_warnings.extend(css_warnings.iter().cloned());
                &combined_warnings
            };

            let fallback_registry;
            let font_registry = match self.web_font_registry.as_ref() {
                Some(reg) => reg,
                None => {
                    fallback_registry = FontRegistry::new(crate::cached_builtin_font().clone());
                    &fallback_registry
                }
            };
            trace!(
                "frame images: {:.1} ms",
                phase_t0.elapsed().as_secs_f64() * 1000.0
            );
            // The layout depends on the document, the styles, the interaction state, the
            // viewport, the fonts (which change only with the sheets) and the image sizes; a
            // frame where none of them changed only draws the last one at the new offset.
            // Animations of nothing but `opacity` (fades) change no size or position.
            let fades_only = self
                .active_transitions
                .iter()
                .all(|t| is_opacity(&t.property))
                && self
                    .active_animations
                    .iter()
                    .filter(|a| !a.finished)
                    .all(|a| {
                        self.keyframes_by_name
                            .get(&a.spec.name)
                            .is_some_and(|keyframes| {
                                keyframes
                                    .stops
                                    .iter()
                                    .flat_map(|stop| &stop.declarations)
                                    .all(|decl| {
                                        is_opacity(&decl.property)
                                            || decl
                                                .property
                                                .eq_ignore_ascii_case("animation-timing-function")
                                    })
                            })
                    });
            retained_layout = self
                .retained_frame
                .take()
                .filter(|kept| {
                    keep_base
                        && (!animated_frame.changed || fades_only)
                        && kept.holds_for(&layout_state, &self.images, viewport)
                })
                .map(|kept| kept.layout);
            if retained_layout.is_some() {
                previous_tree = self
                    .last_output
                    .as_mut()
                    .map(|output| std::mem::take(&mut output.layout_tree));
            }
            if animated_frame.changed {
                // A fade draws the kept layout with the opacity of this frame.
                let faded = match (previous_tree.as_mut(), retained_layout.as_mut()) {
                    (Some(tree), Some(layout)) => {
                        lumen_layout::restyle_opacity(tree, layout, styles_slice, &restyled_nodes)
                    }
                    _ => false,
                };
                if !faded {
                    retained_layout = None;
                    if let (Some(tree), Some(output)) =
                        (previous_tree.take(), self.last_output.as_mut())
                    {
                        output.layout_tree = tree;
                    }
                }
            }
            render_existing_document_with_backend_and_styles(
                doc,
                styles_slice,
                font_registry,
                &self.images,
                warnings_slice,
                self.scroll,
                &layout_state,
                &self.options,
                include_png,
                &mut embedded::SessionPaint((!self.embedded).then_some(&mut self.compositor)),
                Some(crate::frame_layout::FrameLayout {
                    cache: &mut self.paint_cache,
                    retained: &mut retained_layout,
                    previous_tree: &mut previous_tree,
                }),
            )
        };
        // A frame that failed leaves the last one in place.
        if let (Some(tree), Some(output)) = (previous_tree.take(), self.last_output.as_mut()) {
            output.layout_tree = tree;
        }
        let output = rendered?;
        self.retained_frame = retained_layout.map(|layout| {
            retained::RetainedFrame::new(layout, &layout_state, &self.images, viewport)
        });

        // Keep what the next frame may reuse. The base styles were settled with the images
        // there were before this frame fetched more.
        self.frame_styles = Some(FrameStyles {
            pseudo_styles: std::mem::take(&mut layout_state.pseudo_styles),
            styled_nodes: frame_styled_nodes,
            images: images_before,
        });
        self.last_css_state = Some(css_state);
        self.layout_rects_dirty = true;
        self.frame_revision = self.current_doc.as_ref().map_or(0, Document::revision);
        self.last_output = Some(output);
        Ok(self
            .last_output
            .as_ref()
            .expect("last_output was just populated"))
    }

    fn prune_finished_transitions(&mut self) {
        self.active_transitions
            .retain(|tr| tr.elapsed_ms < tr.duration_ms);
    }

    fn css_interaction_state(&self) -> CssInteractionState {
        let mut state = build_css_interaction_state(
            self.focused_node,
            self.hovered_node,
            self.active_node,
            &self.checked_overrides,
            MediaContext::new(self.options.width, self.options.height),
        );
        state.containers = self.container_sizes.clone();
        state
    }

    fn layout_interaction_state(
        &self,
        pseudo_styles: HashMap<(NodeId, PseudoElement), ComputedStyle>,
    ) -> LayoutInteractionState {
        LayoutInteractionState {
            focused_node: self.focused_node,
            text_selection: self
                .focused_node
                .and_then(|id| self.selections.get(&id))
                .map(|s| (s.anchor, s.caret)),
            text_values: self
                .form_values
                .iter()
                .filter(|(id, _)| !self.is_textarea(**id))
                .map(|(id, v)| (*id, v.clone()))
                .collect(),
            checked_overrides: self.checked_overrides.clone(),
            select_values: self.select_values.clone(),
            scroll_offsets: self.container_scrolls.clone(),
            pseudo_styles,
        }
    }

    fn dispatch_ipc_control(&self, msg: &HostToContent) -> Result<(), LumenError> {
        crate::with_content_os_ipc_pair(self.options.limits, |host, content| {
            host.send(msg)?;
            let _ = content.recv()?;
            Ok(())
        })
    }

    fn find_enclosing_focusable_control(&self, start: NodeId) -> Option<NodeId> {
        let doc = self.current_doc.as_ref()?;
        let mut cursor = Some(start);
        let max_steps = doc.node_count();
        for _ in 0..=max_steps {
            let cur = cursor?;
            if is_form_control_focusable(doc, cur) {
                return Some(cur);
            }
            cursor = doc.node(cur).and_then(|n| n.parent);
        }
        None
    }

    fn ensure_layout_rects_synced(&mut self) {
        if !self.layout_rects_dirty {
            return;
        }
        if let (Some(doc), Some(output)) = (self.current_doc.as_mut(), self.last_output.as_ref()) {
            populate_document_layout_rects(doc, &output.layout_tree, self.frame_revision);
        }
        let inputs = ScriptLayoutInputs {
            fonts: PageFonts::Registry(match self.web_font_registry.as_ref() {
                Some(registry) => registry.clone(),
                None => FontRegistry::new(crate::cached_builtin_font().clone()),
            }),
            images: self.images.clone(),
            css_state: self.css_interaction_state(),
            layout_state: self.layout_interaction_state(HashMap::new()),
            viewport: (self.options.width, self.options.height),
            scroll: self.scroll,
            limits: self.options.limits,
        };
        let kept = self.script_layout.take();
        let layout = match kept.as_ref().and_then(|kept| kept.lock().ok()) {
            Some(mut layout) => {
                layout.update(inputs);
                kept.clone()
            }
            None => Some(Arc::new(Mutex::new(ScriptLayout::new(inputs)))),
        };
        self.script_layout = layout;
        if let Some(ctx) = self.script_ctx.as_mut() {
            ctx.set_container_sizes(self.container_sizes.clone());
            if let Some(layout) = self.script_layout.clone() {
                ctx.set_page_layout(layout);
            }
        }
        self.layout_rects_dirty = false;
    }

    /// Takes the sheets that scripts loaded for inserted `<link rel="stylesheet">` elements,
    /// with their `url()`s made absolute. Returns whether there was any.
    fn adopt_inserted_stylesheets(&mut self) -> bool {
        let Some(ctx) = self.script_ctx.as_mut() else {
            return false;
        };
        let sheets = ctx.take_inserted_stylesheets();
        if sheets.is_empty() {
            return false;
        }
        let limits = self.options.limits;
        for (href, css) in sheets {
            let css = match self
                .base_url
                .as_ref()
                .map(|base| base.resolve(&href, &limits))
            {
                Some(Ok(sheet_url)) => {
                    let rebased = crate::css_urls::rebase_css_urls(&css, &sheet_url, &limits);
                    self.image_state
                        .remember_style_referrers(&rebased, &sheet_url, &limits);
                    rebased
                }
                _ => css,
            };
            self.external_stylesheets.insert(href, css);
        }
        ctx.set_external_stylesheets(&self.external_stylesheets);
        true
    }

    fn document_mutated(&mut self) {
        // The next frame compares the sheet sources and computes again the styles of the
        // elements that changed (the document records them).
        self.sheets_may_have_changed = true;
        let Some(doc) = self.current_doc.as_ref() else {
            return;
        };
        for (id, checked) in &mut self.checked_overrides {
            *checked = doc.get_attribute(*id, "checked").is_some();
        }
        self.hovered_node = self.hovered_node.filter(|id| doc.is_connected(*id));
        self.active_node = self.active_node.filter(|id| doc.is_connected(*id));
        if self
            .focused_node
            .is_some_and(|id| !doc.is_connected(id) || !is_focusable_element(doc, id))
        {
            self.focused_node = None;
            let _ = self.dispatch_ipc_control(&HostToContent::FocusNode { node_id: None });
        }
    }

    fn dispatch_ui_event(&mut self, event: &ScriptEvent) -> (bool, bool) {
        let handled = match (self.script_ctx.as_ref(), self.current_doc.as_ref()) {
            (Some(ctx), Some(doc)) => ctx.may_handle(doc, event),
            _ => false,
        };
        if !handled {
            return (true, false);
        }
        self.ensure_layout_rects_synced();
        let origin = self.document_origin(self.base_url.as_ref());
        let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) else {
            return (true, false);
        };
        ctx.set_origin(&origin);
        ctx.set_viewport_size(self.options.width, self.options.height);
        ctx.clear_dom_mutated();
        let not_prevented =
            match with_script_stack(ctx, "an input event", |ctx| ctx.dispatch_event(doc, event))
                .and_then(|result| result)
            {
                Ok(default_prevented) => !default_prevented,
                Err(err) => {
                    if self.document_warnings.len() < 256 {
                        self.document_warnings.push(err);
                    }
                    true
                }
            };
        self.local_storage_snapshot = ctx.local_storage_snapshot();
        let mutated = ctx.dom_mutated();
        ctx.clear_dom_mutated();
        if mutated {
            self.document_mutated();
        }
        (not_prevented, mutated)
    }

    fn handle_click_inner(
        &mut self,
        viewport_x: f32,
        viewport_y: f32,
        include_png: bool,
    ) -> Result<bool, LumenError> {
        let Some(hit) = self.hit_test_viewport(viewport_x, viewport_y) else {
            if self.focused_node.take().is_some() {
                let _ = self.render_current_internal(include_png, true)?;
            }
            return Ok(false);
        };
        let doc = self
            .current_doc
            .as_ref()
            .expect("hit test requires document");
        let target = if doc.tag_name(hit.node_id).is_some() {
            hit.node_id
        } else {
            doc.parent_element(hit.node_id).unwrap_or(hit.node_id)
        };
        self.note_user_input();
        let control = self.find_enclosing_focusable_control(target);
        let blurred = control.is_none() && self.focused_node.take().is_some();
        if let Some(control) = control {
            self.focus_clicked(control);
        }
        let (outcome, mutated) = self.click_node(target);
        if let Some(control) = outcome.label_control {
            self.focus_clicked(control);
        }
        let is_select = |id: &NodeId| {
            self.current_doc.as_ref().is_some_and(|doc| {
                doc.is_connected(*id)
                    && is_select_element(doc, *id)
                    && is_form_control_focusable(doc, *id)
            })
        };
        if let Some(select) = control.filter(|id| !outcome.prevented && is_select(id)) {
            let _ = self.step_select_and_notify(select, 1);
        }
        if self.follow_page_requests(include_png, true)? {
            return Ok(true);
        }
        let changed = control.is_some() || mutated || outcome.activated;
        if changed || blurred {
            let _ = self.render_current_internal(include_png, true)?;
        }
        Ok(changed)
    }

    /// Gives the focus to the control `id` that the user clicked, or whose label.
    fn focus_clicked(&mut self, id: NodeId) {
        let focusable = self
            .current_doc
            .as_ref()
            .is_some_and(|doc| doc.is_connected(id) && is_form_control_focusable(doc, id));
        if !focusable {
            return;
        }
        let previous = self.focused_node.replace(id);
        let _ = self.dispatch_ipc_control(&HostToContent::FocusNode {
            node_id: Some(id.0),
        });
        if previous != Some(id) {
            let _ = self.dispatch_ui_event(&ScriptEvent {
                kind: ScriptEventKind::Focus,
                target: id,
                key: None,
                value: None,
            });
        }
    }

    fn is_focused_select(&self) -> bool {
        let (Some(doc), Some(focused)) = (&self.current_doc, self.focused_node) else {
            return false;
        };
        is_select_element(doc, focused)
    }

    fn step_focused_select(&mut self, delta: isize) -> bool {
        let Some(focused) = self.focused_node else {
            return false;
        };
        self.step_select_and_notify(focused, delta)
    }

    fn step_select_and_notify(&mut self, control_id: NodeId, delta: isize) -> bool {
        let options = match self.current_doc.as_ref() {
            Some(doc) if is_select_element(doc, control_id) => {
                collect_select_options(doc, control_id)
            }
            _ => return false,
        };
        if options.is_empty() {
            return false;
        }
        let current_val = self.select_values.get(&control_id).cloned().or_else(|| {
            self.current_doc
                .as_ref()
                .and_then(|doc| initial_select_value_from_options(doc, control_id, &options))
        });
        let cur_idx = current_val
            .as_deref()
            .and_then(|cur| options.iter().position(|opt| opt.value == cur))
            .or_else(|| options.iter().position(|opt| opt.initially_selected))
            .unwrap_or(0);
        let len = options.len() as isize;
        let next_idx = ((cur_idx as isize + delta).rem_euclid(len)) as usize;
        let next_opt_id = options[next_idx].node_id;
        let next_val = options[next_idx].value.clone();

        self.select_values.insert(control_id, next_val.clone());
        if let Some(doc) = self.current_doc.as_mut() {
            let _ = doc.set_attribute(control_id, "value", &next_val);
            for opt in &options {
                if opt.node_id == next_opt_id {
                    let _ = doc.set_attribute(opt.node_id, "selected", "");
                } else {
                    let _ = doc.remove_attribute(opt.node_id, "selected");
                }
            }
        }
        if let Some(ctx) = self.script_ctx.as_mut() {
            let nodes = options.iter().map(|option| option.node_id);
            ctx.forget_selection(std::iter::once(control_id).chain(nodes));
        }
        let _ = self.dispatch_ui_event(&ScriptEvent {
            kind: ScriptEventKind::Input,
            target: control_id,
            key: None,
            value: Some(next_val.clone()),
        });
        let _ = self.dispatch_ui_event(&ScriptEvent {
            kind: ScriptEventKind::Change,
            target: control_id,
            key: None,
            value: Some(next_val),
        });
        true
    }

    fn cycle_focus_inner(&mut self, backwards: bool) -> Result<bool, LumenError> {
        let Some(doc) = &self.current_doc else {
            return Ok(false);
        };
        let mut candidates = Vec::new();
        for id in doc.descendants(doc.root()) {
            if is_focusable_element(doc, id) {
                candidates.push(id);
            }
        }
        if candidates.is_empty() {
            return Ok(false);
        }
        let next_idx = match self
            .focused_node
            .and_then(|cur| candidates.iter().position(|&id| id == cur))
        {
            None if backwards => candidates.len() - 1,
            None => 0,
            Some(idx) if backwards => idx.checked_sub(1).unwrap_or(candidates.len() - 1),
            Some(idx) => (idx + 1) % candidates.len(),
        };
        let next = Some(candidates[next_idx]);
        let changed = self.focused_node != next;
        self.focused_node = next;
        self.dispatch_ipc_control(&HostToContent::FocusNode {
            node_id: next.map(|id| id.0),
        })?;
        if changed {
            if let Some(target) = next {
                let _ = self.dispatch_ui_event(&ScriptEvent {
                    kind: ScriptEventKind::Focus,
                    target,
                    key: None,
                    value: None,
                });
            }
        }
        Ok(changed)
    }

    fn is_focused_editable_text(&self) -> bool {
        let (Some(doc), Some(focused)) = (&self.current_doc, self.focused_node) else {
            return false;
        };
        is_editable_text_control(doc, focused)
    }

    fn sync_focused_text_change(&mut self, focused: NodeId, updated: &str) {
        if let Some(doc) = self.current_doc.as_mut() {
            if doc
                .tag_name(focused)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("textarea"))
            {
                let _ = doc.set_text_content(focused, updated);
            } else {
                let _ = doc.set_attribute(focused, "value", updated);
            }
        }
        let _ = self.dispatch_ui_event(&ScriptEvent {
            kind: ScriptEventKind::Input,
            target: focused,
            key: None,
            value: Some(updated.to_string()),
        });
    }

    fn append_text_char(&mut self, ch: char) -> bool {
        let (Some(doc), Some(focused)) = (&self.current_doc, self.focused_node) else {
            return false;
        };
        if !is_editable_text_control(doc, focused) {
            return false;
        }
        let entry = self
            .form_values
            .entry(focused)
            .or_insert_with(|| initial_control_text(doc, focused).unwrap_or_default());
        let next_len = entry.len().saturating_add(ch.len_utf8());
        if let Err(violation) = check_limit(
            LimitKind::FormTextBytes,
            next_len,
            self.options.limits.max_form_text_bytes,
        ) {
            let _ = record(
                ErrorTier::Medium,
                Subsystem::Engine,
                violation.kind.as_str(),
                violation.to_string(),
            );
            return false;
        }
        entry.push(ch);
        let updated = entry.clone();
        self.sync_focused_text_change(focused, &updated);
        true
    }

    fn backspace_focused_text(&mut self) -> bool {
        let (Some(doc), Some(focused)) = (&self.current_doc, self.focused_node) else {
            return false;
        };
        if !is_editable_text_control(doc, focused) {
            return false;
        }
        let entry = self
            .form_values
            .entry(focused)
            .or_insert_with(|| initial_control_text(doc, focused).unwrap_or_default());
        if entry.pop().is_some() {
            let updated = entry.clone();
            self.sync_focused_text_change(focused, &updated);
            true
        } else {
            false
        }
    }

    fn activate_focused_control(
        &mut self,
        is_space: bool,
        include_png: bool,
    ) -> Result<bool, LumenError> {
        let (Some(doc), Some(focused)) = (&self.current_doc, self.focused_node) else {
            return Ok(false);
        };
        let kind = doc.get_attribute(focused, "type").unwrap_or("").trim();
        let clickable = match doc.tag_name(focused) {
            Some("button") => true,
            Some("input") => ["submit", "image", "reset", "button", "checkbox", "radio"]
                .iter()
                .any(|name| kind.eq_ignore_ascii_case(name)),
            _ => {
                forms::details_of(doc, focused).is_some()
                    || (!is_space && link_href_on_element(doc, focused).is_some())
            }
        };
        if clickable {
            return self.press_node(focused, include_png);
        }
        if is_select_element(doc, focused) {
            if self.step_select_and_notify(focused, 1) {
                let _ = self.render_current_internal(include_png, true)?;
                return Ok(true);
            }
            return Ok(false);
        }
        if !is_space
            && doc.tag_name(focused) == Some("input")
            && is_editable_text_control(doc, focused)
        {
            if let Some(form) = forms::form_owner(doc, focused) {
                return self.submit_implicitly(form, include_png);
            }
        }
        Ok(false)
    }
}

fn build_css_interaction_state(
    focused_node: Option<NodeId>,
    hovered_node: Option<NodeId>,
    active_node: Option<NodeId>,
    checked_overrides: &HashMap<NodeId, bool>,
    viewport: MediaContext,
) -> CssInteractionState {
    let mut active_checked = Vec::new();
    let mut active_unchecked = Vec::new();
    for (&node_id, &checked) in checked_overrides {
        if checked {
            active_checked.push(node_id);
        } else {
            active_unchecked.push(node_id);
        }
    }
    CssInteractionState {
        focused_node,
        hovered_node,
        active_node,
        active_checked,
        active_unchecked,
        viewport,
        containers: lumen_css::ContainerSizes::default(),
    }
}

fn is_focusable_element(doc: &Document, id: NodeId) -> bool {
    is_form_control_focusable(doc, id)
        || link_href_on_element(doc, id).is_some()
        || forms::details_of(doc, id).is_some()
}

fn is_form_control_focusable(doc: &Document, id: NodeId) -> bool {
    let candidate = match doc.tag_name(id) {
        Some("button" | "textarea" | "select") => true,
        Some("input") => !doc
            .get_attribute(id, "type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("hidden")),
        _ => false,
    };
    candidate && !forms::is_disabled(doc, id)
}

fn is_select_element(doc: &Document, id: NodeId) -> bool {
    doc.tag_name(id)
        .is_some_and(|t| t.eq_ignore_ascii_case("select"))
}

fn is_editable_text_control(doc: &Document, id: NodeId) -> bool {
    let Some(NodeKind::Element(el)) = doc.node(id).map(|n| &n.kind) else {
        return false;
    };
    if el.attr_value(doc.interner(), "disabled").is_some() {
        return false;
    }
    let Some(tag) = doc.tag_name(id) else {
        return false;
    };
    if tag.eq_ignore_ascii_case("textarea") {
        return true;
    }
    if tag.eq_ignore_ascii_case("input") {
        let kind = el
            .attr_value(doc.interner(), "type")
            .map_or("text", str::trim);
        return !kind.eq_ignore_ascii_case("checkbox")
            && !kind.eq_ignore_ascii_case("radio")
            && !kind.eq_ignore_ascii_case("button")
            && !kind.eq_ignore_ascii_case("submit")
            && !kind.eq_ignore_ascii_case("reset")
            && !kind.eq_ignore_ascii_case("hidden");
    }
    false
}

struct SelectOptionItem {
    node_id: NodeId,
    value: String,
    initially_selected: bool,
}

fn collect_select_options(doc: &Document, select_id: NodeId) -> Vec<SelectOptionItem> {
    let mut out = Vec::new();
    for id in doc.descendants(select_id) {
        if id == select_id {
            continue;
        }
        if !doc
            .tag_name(id)
            .is_some_and(|t| t.eq_ignore_ascii_case("option"))
        {
            continue;
        }
        let Some(NodeKind::Element(el)) = doc.node(id).map(|n| &n.kind) else {
            continue;
        };
        if el.attr_value(doc.interner(), "disabled").is_some() {
            continue;
        }
        let mut text = String::new();
        for child_id in doc.children(id) {
            if let Some(NodeKind::Text(s)) = doc.node(child_id).map(|n| &n.kind) {
                text.push_str(s);
            }
        }
        let value = match el.attr_value(doc.interner(), "value") {
            Some(v) => v.to_owned(),
            None => text.trim().to_owned(),
        };
        let initially_selected = el.attr_value(doc.interner(), "selected").is_some();
        out.push(SelectOptionItem {
            node_id: id,
            value,
            initially_selected,
        });
    }
    out
}

fn initial_select_value_from_options(
    doc: &Document,
    select_id: NodeId,
    options: &[SelectOptionItem],
) -> Option<String> {
    if let Some(NodeKind::Element(el)) = doc.node(select_id).map(|n| &n.kind) {
        if let Some(attr_val) = el.attr_value(doc.interner(), "value") {
            if !attr_val.is_empty() && options.iter().any(|opt| opt.value == attr_val) {
                return Some(attr_val.to_owned());
            }
        }
    }
    options
        .iter()
        .find(|opt| opt.initially_selected)
        .or_else(|| options.first())
        .map(|opt| opt.value.clone())
}

fn initial_select_value(doc: &Document, select_id: NodeId) -> Option<String> {
    if !is_select_element(doc, select_id) {
        return None;
    }
    let options = collect_select_options(doc, select_id);
    initial_select_value_from_options(doc, select_id, &options)
}

fn link_href_on_element(doc: &Document, id: NodeId) -> Option<String> {
    let tag = doc.tag_name(id)?;
    if !tag.eq_ignore_ascii_case("a") {
        return None;
    }
    let NodeKind::Element(el) = &doc.node(id)?.kind else {
        return None;
    };
    let href = el.attr_value(doc.interner(), "href")?;
    if href.trim().is_empty() {
        None
    } else {
        Some(href.to_owned())
    }
}

fn initial_control_text(doc: &Document, id: NodeId) -> Option<String> {
    let tag = doc.tag_name(id)?;
    let NodeKind::Element(el) = &doc.node(id)?.kind else {
        return None;
    };
    if tag.eq_ignore_ascii_case("input") {
        return Some(
            el.attr_value(doc.interner(), "value")
                .unwrap_or("")
                .to_owned(),
        );
    }
    if tag.eq_ignore_ascii_case("textarea") {
        let mut text = String::new();
        for child_id in doc.children(id) {
            if let Some(NodeKind::Text(s)) = doc.node(child_id).map(|n| &n.kind) {
                text.push_str(s);
            }
        }
        return Some(text);
    }
    None
}

fn entry_from_assets(assets: LoadedPageAssets) -> HistoryEntry {
    HistoryEntry {
        label: assets.label,
        base_url: assets.base_url,
        file_path: assets.file_path,
        base_dir: assets.base_dir,
        html: assets.html,
        external_stylesheets: assets.external_stylesheets,
        external_scripts: assets.external_scripts,
        images: assets.images,
        web_fonts: assets.web_fonts,
        image_state: assets.image_state,
        subresource_warnings: assets.subresource_warnings,
        scroll: ViewportScroll::default(),
        focused_node: None,
        selections: HashMap::new(),
        form_values: HashMap::new(),
        checked_overrides: HashMap::new(),
        select_values: HashMap::new(),
        container_scrolls: HashMap::new(),
    }
}

fn push_bounded_history(stack: &mut Vec<HistoryEntry>, entry: HistoryEntry, max_entries: usize) {
    if max_entries == 0 {
        return;
    }
    while stack.len() >= max_entries {
        stack.remove(0);
    }
    stack.push(entry);
}

fn key_code_name(key: KeyCode) -> &'static str {
    match key {
        KeyCode::Up => "ArrowUp",
        KeyCode::Down => "ArrowDown",
        KeyCode::Left => "ArrowLeft",
        KeyCode::Right => "ArrowRight",
        KeyCode::PageUp => "PageUp",
        KeyCode::PageDown => "PageDown",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::Tab => "Tab",
        KeyCode::Enter => "Enter",
        KeyCode::Space => " ",
        KeyCode::Backspace => "Backspace",
        KeyCode::Delete => "Delete",
        KeyCode::Escape => "Escape",
    }
}

fn advance_active_animations(animations: &mut [ActiveAnimation], delta_ms: u64) -> bool {
    if delta_ms == 0 {
        return false;
    }
    let mut progressed = false;
    for anim in animations {
        if !anim.finished {
            anim.elapsed_ms = anim.elapsed_ms.saturating_add(delta_ms);
            if let Some((_, finished)) = evaluate_animation_progress(&anim.spec, anim.elapsed_ms) {
                anim.finished = finished;
            } else {
                anim.finished = true;
            }
            progressed = true;
        }
    }
    progressed
}

fn sync_active_animations(
    doc: &Document,
    styles: &[ComputedStyle],
    keyframes_by_name: &HashMap<String, KeyframesRule>,
    active_animations: &mut Vec<ActiveAnimation>,
    document_warnings: &mut Vec<LumenError>,
    max_active_animations: usize,
    emit_warnings: bool,
) {
    if keyframes_by_name.is_empty() {
        active_animations.clear();
        return;
    }
    let mut prev = std::mem::take(active_animations);
    let mut candidates: Vec<(NodeId, &CssAnimationSpec, Option<ActiveAnimation>, bool)> =
        Vec::new();

    for node_id in doc.descendants(doc.root()) {
        let Some(style) = styles.get(node_id.0 as usize) else {
            continue;
        };
        for spec in &style.animations {
            if !keyframes_by_name.contains_key(&spec.name) {
                continue;
            }
            let Some((_, initial_finished)) = evaluate_animation_progress(spec, 0) else {
                continue;
            };
            let existing = prev
                .iter()
                .position(|item| item.node_id == node_id && item.spec == *spec)
                .map(|idx| prev.swap_remove(idx));
            candidates.push((node_id, spec, existing, initial_finished));
        }
    }

    let mut active_count = candidates
        .iter()
        .filter(|(_, _, existing, _)| existing.as_ref().is_some_and(|a| !a.finished))
        .count();
    let mut limit_logged = false;

    for (node_id, spec, existing, initial_finished) in candidates {
        if let Some(anim) = existing {
            active_animations.push(anim);
            continue;
        }
        if !initial_finished {
            let next_count = active_count.saturating_add(1);
            if let Err(violation) = check_limit(
                LimitKind::ActiveAnimations,
                next_count,
                max_active_animations,
            ) {
                if emit_warnings && !limit_logged {
                    limit_logged = true;
                    let err = record(
                        ErrorTier::Medium,
                        Subsystem::Engine,
                        violation.kind.as_str(),
                        violation.to_string(),
                    );
                    if document_warnings.len() < 256 {
                        document_warnings.push(err);
                    }
                }
                continue;
            }
            active_count = next_count;
        }
        active_animations.push(ActiveAnimation {
            node_id,
            spec: spec.clone(),
            elapsed_ms: 0,
            finished: initial_finished,
        });
    }
}

/// Writes into `styles` the values of the active animations, pushing into `touched` each
/// entry written. `root_font_size` resolves `rem` lengths of the keyframes.
fn apply_active_animations_in_place(
    doc: &Document,
    styles: &mut [ComputedStyle],
    root_font_size: f32,
    keyframes_by_name: &HashMap<String, KeyframesRule>,
    active_animations: &[ActiveAnimation],
    limits: &ResourceLimits,
    touched: &mut Vec<usize>,
) {
    if keyframes_by_name.is_empty() {
        return;
    }
    for anim in active_animations {
        let Some(rule) = keyframes_by_name.get(&anim.spec.name) else {
            continue;
        };
        let Some((progress, _finished)) = evaluate_animation_progress(&anim.spec, anim.elapsed_ms)
        else {
            continue;
        };
        let idx = anim.node_id.0 as usize;
        let Some(current_style) = styles.get(idx) else {
            continue;
        };
        styles[idx] =
            apply_keyframes_at_progress(current_style, rule, progress, root_font_size, limits);
        touched.push(idx);
        propagate_text_animation_styles(doc, styles, anim.node_id);
        push_text_children(doc, anim.node_id, touched);
    }
}

/// Pushes into `touched` the text children of `node_id`, whose style follows its own.
fn push_text_children(doc: &Document, node_id: NodeId, touched: &mut Vec<usize>) {
    touched.extend(
        doc.children(node_id)
            .into_iter()
            .filter(|&child| matches!(doc.node(child).map(|n| &n.kind), Some(NodeKind::Text(_))))
            .map(|child| child.0 as usize),
    );
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if h.len() < n.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn stylesheets_have_transitions(sheets: &[Stylesheet], doc: &Document) -> bool {
    if sheets.iter().any(|sheet| {
        sheet.rules.iter().any(|rule| {
            rule.declarations.iter().any(|decl| {
                let p = decl.property.as_bytes();
                p.len() >= 10 && p[..10].eq_ignore_ascii_case(b"transition")
            })
        })
    }) {
        return true;
    }
    for id in doc.descendants(doc.root()) {
        if let Some(NodeKind::Element(el)) = doc.node(id).map(|n| &n.kind) {
            if el
                .inline_style
                .as_deref()
                .is_some_and(|inline| contains_ascii_ignore_case(inline, "transition"))
            {
                return true;
            }
        }
    }
    false
}

fn advance_active_transitions(transitions: &mut [ActiveTransition], delta_ms: u64) -> bool {
    if delta_ms == 0 {
        return false;
    }
    let mut progressed = false;
    for tr in transitions {
        if tr.elapsed_ms < tr.duration_ms {
            tr.elapsed_ms = tr.elapsed_ms.saturating_add(delta_ms);
            progressed = true;
        }
    }
    progressed
}

fn is_supported_transition_property(prop: &str) -> bool {
    matches!(
        prop,
        "all"
            | "opacity"
            | "width"
            | "height"
            | "background-color"
            | "color"
            | "transform"
            | "translate"
            | "rotate"
            | "scale"
    )
}

fn transition_property_changed(prop: &str, a: &ComputedStyle, b: &ComputedStyle) -> bool {
    match prop {
        "opacity" => (a.opacity - b.opacity).abs() > 1e-4,
        "width" => a.width != b.width,
        "height" => a.height != b.height,
        "background-color" => a.background_color != b.background_color,
        "color" => a.color != b.color,
        "transform" => a.transform != b.transform,
        "translate" | "rotate" | "scale" => {
            IndividualTransform::from_property(prop).is_some_and(|property| {
                a.individual_transforms.get(property) != b.individual_transforms.get(property)
            })
        }
        "all" => {
            (a.opacity - b.opacity).abs() > 1e-4
                || a.width != b.width
                || a.height != b.height
                || a.background_color != b.background_color
                || a.color != b.color
                || a.transform != b.transform
                || a.individual_transforms != b.individual_transforms
        }
        _ => false,
    }
}

fn sync_transitions_from_styles(
    doc: &Document,
    new_styles: Vec<ComputedStyle>,
    last_computed_styles: &mut Vec<ComputedStyle>,
    active_transitions: &mut Vec<ActiveTransition>,
    document_warnings: &mut Vec<LumenError>,
    max_active_transitions: usize,
) {
    active_transitions.retain(|tr| tr.elapsed_ms < tr.duration_ms);
    if active_transitions.is_empty() && !new_styles.iter().any(|s| !s.transitions.is_empty()) {
        *last_computed_styles = new_styles;
        return;
    }

    let prev_effective = if active_transitions.is_empty() {
        None
    } else {
        Some(apply_active_transitions(
            doc,
            last_computed_styles,
            active_transitions,
        ))
    };

    let mut limit_logged = false;
    for node_id in doc.descendants(doc.root()) {
        let idx = node_id.0 as usize;
        let Some(new_style) = new_styles.get(idx) else {
            continue;
        };
        let Some(prev_target) = last_computed_styles.get(idx) else {
            continue;
        };
        if new_style.transitions.is_empty() {
            active_transitions.retain(|tr| {
                !(tr.node_id == node_id
                    && transition_property_changed(&tr.property, prev_target, new_style))
            });
            continue;
        }
        let start_snapshot = prev_effective
            .as_ref()
            .and_then(|v| v.get(idx))
            .unwrap_or(prev_target);

        for spec in &new_style.transitions {
            if spec.duration_ms == 0 || !is_supported_transition_property(&spec.property) {
                continue;
            }
            if !transition_property_changed(&spec.property, prev_target, new_style) {
                continue;
            }
            if let Some(existing) = active_transitions
                .iter_mut()
                .find(|tr| tr.node_id == node_id && tr.property == spec.property)
            {
                existing.start_style = start_snapshot.clone();
                existing.end_style = new_style.clone();
                existing.elapsed_ms = 0;
                existing.duration_ms = spec.duration_ms;
            } else {
                let active_count = active_transitions
                    .iter()
                    .filter(|tr| tr.elapsed_ms < tr.duration_ms)
                    .count();
                if let Err(violation) = check_limit(
                    LimitKind::ActiveTransitions,
                    active_count.saturating_add(1),
                    max_active_transitions,
                ) {
                    if !limit_logged {
                        limit_logged = true;
                        let err = record(
                            ErrorTier::Medium,
                            Subsystem::Engine,
                            violation.kind.as_str(),
                            violation.to_string(),
                        );
                        if document_warnings.len() < 256 {
                            document_warnings.push(err);
                        }
                    }
                    continue;
                }
                active_transitions.push(ActiveTransition {
                    node_id,
                    property: spec.property.clone(),
                    start_style: start_snapshot.clone(),
                    end_style: new_style.clone(),
                    elapsed_ms: 0,
                    duration_ms: spec.duration_ms,
                });
            }
        }
    }

    *last_computed_styles = new_styles;
}

/// `base_styles` with the active transitions applied.
fn apply_active_transitions(
    doc: &Document,
    base_styles: &[ComputedStyle],
    active_transitions: &[ActiveTransition],
) -> Vec<ComputedStyle> {
    let mut out = base_styles.to_vec();
    apply_active_transitions_in_place(doc, &mut out, active_transitions, &mut Vec::new());
    out
}

/// Writes into `styles` the values of the active transitions, pushing into `touched` each
/// entry written.
fn apply_active_transitions_in_place(
    doc: &Document,
    styles: &mut [ComputedStyle],
    active_transitions: &[ActiveTransition],
    touched: &mut Vec<usize>,
) {
    for tr in active_transitions {
        if tr.elapsed_ms < tr.duration_ms && tr.duration_ms > 0 {
            let t = (tr.elapsed_ms as f32 / tr.duration_ms as f32).clamp(0.0, 1.0);
            let idx = tr.node_id.0 as usize;
            let Some(target) = styles.get_mut(idx) else {
                continue;
            };
            apply_transition_interpolation(target, &tr.property, &tr.start_style, &tr.end_style, t);
            touched.push(idx);
            if tr.property == "color" || tr.property == "all" {
                let interpolated_color = target.color;
                for child_id in doc.children(tr.node_id) {
                    if matches!(doc.node(child_id).map(|n| &n.kind), Some(NodeKind::Text(_))) {
                        if let Some(child_style) = styles.get_mut(child_id.0 as usize) {
                            child_style.color = interpolated_color;
                            touched.push(child_id.0 as usize);
                        }
                    }
                }
            }
        }
    }
}

fn apply_transition_interpolation(
    target: &mut ComputedStyle,
    property: &str,
    start: &ComputedStyle,
    end: &ComputedStyle,
    t: f32,
) {
    match property {
        "opacity" => {
            target.opacity = lerp_f32(start.opacity, end.opacity, t).clamp(0.0, 1.0);
        }
        "width" => {
            target.width = lerp_dimension(start.width, end.width, t);
        }
        "height" => {
            target.height = lerp_dimension(start.height, end.height, t);
        }
        "background-color" => {
            target.background_color = lerp_color(start.background_color, end.background_color, t);
        }
        "color" => {
            target.color = lerp_color(start.color, end.color, t);
            target.color_alt = target.color;
        }
        "translate" | "rotate" | "scale" => {
            if let Some(part) = IndividualTransform::from_property(property) {
                move_individual_transform(target, part, start, end, t);
            }
        }
        "transform" => {
            target.transform = start.transform.interpolate(&end.transform, t);
        }
        "all" => {
            target.opacity = lerp_f32(start.opacity, end.opacity, t).clamp(0.0, 1.0);
            target.width = lerp_dimension(start.width, end.width, t);
            target.height = lerp_dimension(start.height, end.height, t);
            target.background_color = lerp_color(start.background_color, end.background_color, t);
            target.color = lerp_color(start.color, end.color, t);
            target.color_alt = target.color;
            target.transform = start.transform.interpolate(&end.transform, t);
            for part in IndividualTransform::ALL {
                move_individual_transform(target, part, start, end, t);
            }
        }
        _ => {}
    }
}

/// Gives `target` the `part` a fraction `t` of the way from `start` to `end`.
fn move_individual_transform(
    target: &mut ComputedStyle,
    part: IndividualTransform,
    start: &ComputedStyle,
    end: &ComputedStyle,
    t: f32,
) {
    let from = start.individual_transforms.get(part);
    let value = from.interpolate(end.individual_transforms.get(part), t);
    target.individual_transforms.set(part, value);
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    if a.is_finite() && b.is_finite() {
        a + (b - a) * t
    } else if t < 0.5 {
        a
    } else {
        b
    }
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn lerp_color(a: ColorRgba, b: ColorRgba, t: f32) -> ColorRgba {
    ColorRgba::rgba(
        lerp_u8(a.r, b.r, t),
        lerp_u8(a.g, b.g, t),
        lerp_u8(a.b, b.b, t),
        lerp_u8(a.a, b.a, t),
    )
}

fn lerp_dimension(a: Dimension, b: Dimension, t: f32) -> Dimension {
    match (a, b) {
        (Dimension::Px(sa), Dimension::Px(sb)) => Dimension::Px(lerp_f32(sa, sb, t).max(0.0)),
        (Dimension::Percent(sa), Dimension::Percent(sb)) => {
            Dimension::Percent(lerp_f32(sa, sb, t).max(0.0))
        }
        _ => {
            if t < 0.5 {
                a
            } else {
                b
            }
        }
    }
}

/// Whether a CSS property name is `opacity`.
fn is_opacity(property: &str) -> bool {
    property.trim().eq_ignore_ascii_case("opacity")
}
