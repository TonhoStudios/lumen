#![forbid(unsafe_code)]

//! High-level embedding API orchestrating Lumen content and host pipelines.

mod container_queries;
mod css_urls;
mod data_url;
mod frame_layout;
mod net_loader;
mod view_loader;
mod web_fonts;
pub use view_loader::ViewLoader;
use web_fonts::build_page_font_registry;
mod parallel;
pub mod sandbox;
mod script_layout;
mod script_thread;
mod session;
mod text_edit;
pub mod wpt;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use lumen_css::{
    apply_keyframes_at_progress, compute_pseudo_styles_with_state, compute_styles_with_state,
    evaluate_animation_progress, parse_stylesheet_with_media, ComputedStyle,
    InteractionState as CssInteractionState, KeyframesRule, MediaContext, Stylesheet,
};
use lumen_display::{DisplayList, Framebuffer, PaintBackend};
use lumen_dom::{Document, NodeId, NodeKind, ScriptSource, StylesheetSource};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_font::{Font, FontRegistry};
#[cfg(test)]
use lumen_html::parse_html;
use lumen_html::parse_html_with_scripting;
use lumen_ipc::{os_ipc_pair, ContentToHost, HostToContent, IpcChannel, OsIpcChannel, OsIpcPair};
use lumen_layout::{LayoutImage, LayoutInteractionState, LayoutTree, MeasuredPage, ViewportScroll};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use lumen_net::{CookieJar, HttpCache, ParsedUrl, UrlScheme};
use lumen_raster_cpu::{encode_png, CpuRasterizer};

pub use lumen_css::MediaContext as CssMediaContext;
pub use lumen_layout::{AccessibilityNode, AccessibilityRole, AccessibilityTree};
pub(crate) use lumen_raster_cpu::{CompositorStats, TileCompositor};
pub use lumen_raster_cpu::{
    CompositorStats as TileCompositorStats, TileCompositor as EngineTileCompositor,
};
pub use lumen_script::{JsArray, ScriptContext, ScriptEvent, ScriptEventKind, ScriptValue};
pub use net_loader::render_url_to_png;
pub use sandbox::{
    enforce_sandbox_filesystem_access, enforce_sandbox_gpu_window_access,
    enforce_sandbox_network_access, enter_content_sandbox, is_content_sandbox_active,
    maybe_run_sandbox_worker_from_env, run_content_worker_over_streams, SandboxPolicy,
    SandboxSupervisor, ScopedSandboxGuard,
};
pub use session::NavigatorSession;
pub use wpt::{
    render_wpt_json, render_wpt_markdown, run_wpt_suite, run_wpt_suite_with_options,
    WptAreaSummary, WptCaseResult, WptSuiteReport,
};

static TEST_FONT: OnceLock<Font> = OnceLock::new();
static TRACE_ENABLED: OnceLock<bool> = OnceLock::new();

pub(crate) fn trace_enabled() -> bool {
    *TRACE_ENABLED
        .get_or_init(|| std::env::var_os("LUMEN_TRACE").is_some_and(|v| !v.is_empty() && v != "0"))
}

macro_rules! trace {
    ($($arg:tt)*) => {
        if crate::trace_enabled() {
            eprintln!("[lumen-trace] {}", format_args!($($arg)*));
        }
    };
}
pub(crate) use trace;

thread_local! {
    static CONTENT_IPC_CACHE: RefCell<Option<(ResourceLimits, OsIpcPair<HostToContent, ContentToHost>)>> =
        const { RefCell::new(None) };
}

pub(crate) fn with_content_os_ipc_pair<T>(
    limits: ResourceLimits,
    f: impl FnOnce(
        &OsIpcChannel<HostToContent, ContentToHost>,
        &OsIpcChannel<ContentToHost, HostToContent>,
    ) -> Result<T, LumenError>,
) -> Result<T, LumenError> {
    let cached = CONTENT_IPC_CACHE.with(|cell| cell.borrow_mut().take());
    let (host, content) = match cached {
        Some((cached_limits, pair)) if cached_limits == limits => pair,
        _ => os_ipc_pair::<HostToContent, ContentToHost>(limits)?,
    };
    let result = f(&host, &content);
    if result.is_ok() {
        CONTENT_IPC_CACHE.with(|cell| {
            *cell.borrow_mut() = Some((limits, (host, content)));
        });
    }
    result
}

/// Viewport dimensions and resource limits passed to [`render_html_to_png`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderOptions {
    pub width: u32,
    pub height: u32,
    pub limits: ResourceLimits,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            width: 800,
            height: 600,
            limits: ResourceLimits::browsing(),
        }
    }
}

/// Telemetry counters collected during a single end-to-end render pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderMetrics {
    pub elapsed_micros: u128,
    pub dom_nodes: usize,
    pub layout_boxes: usize,
    pub display_items: usize,
    pub positioned_glyphs: usize,
    pub ipc_frame_bytes: usize,
    pub png_bytes: usize,
    /// Whether the frame drew the last frame's layout again at a new scroll offset instead of
    /// laying the page out.
    pub layout_reused: bool,
}

/// Complete artifacts, metrics, and non-fatal warnings from rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderOutput {
    pub layout_tree: LayoutTree,
    pub display_list: DisplayList,
    pub framebuffer: Framebuffer,
    pub png_data: Vec<u8>,
    pub metrics: RenderMetrics,
    pub warnings: Vec<LumenError>,
}

/// Renders an HTML5 document into a deterministic RGBA8 framebuffer and PNG byte stream
/// using Lumen's bounded in-process host/content IPC pipeline.
pub fn render_html_to_png(html: &str, options: &RenderOptions) -> Result<RenderOutput, LumenError> {
    net_loader::render_inline(html, options)
}

/// Renders an HTML5 document with pre-decoded `images` and `scroll` offset into a
/// deterministic RGBA8 framebuffer and PNG byte stream.
pub fn render_html_with_assets(
    html: &str,
    images: &HashMap<String, LayoutImage>,
    scroll: ViewportScroll,
    options: &RenderOptions,
) -> Result<RenderOutput, LumenError> {
    let empty_styles = HashMap::new();
    let (output, _doc) =
        render_document_pipeline(html, &empty_styles, images, &[], scroll, options, true)?;
    Ok(output)
}

pub(crate) fn render_document_pipeline(
    html: &str,
    external_stylesheets: &HashMap<String, String>,
    images: &HashMap<String, LayoutImage>,
    extra_warnings: &[LumenError],
    scroll: ViewportScroll,
    options: &RenderOptions,
    include_png: bool,
) -> Result<(RenderOutput, Document), LumenError> {
    render_document_pipeline_with_origin_and_location(
        html,
        external_stylesheets,
        images,
        extra_warnings,
        scroll,
        None,
        None,
        options,
        include_png,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_document_pipeline_with_origin_and_location(
    html: &str,
    external_stylesheets: &HashMap<String, String>,
    images: &HashMap<String, LayoutImage>,
    extra_warnings: &[LumenError],
    scroll: ViewportScroll,
    origin: Option<&str>,
    location_href: Option<&str>,
    options: &RenderOptions,
    include_png: bool,
) -> Result<(RenderOutput, Document), LumenError> {
    let empty_scripts = HashMap::new();
    let empty_fonts = HashMap::new();
    render_document_pipeline_with_all_assets(
        html,
        external_stylesheets,
        &empty_scripts,
        images,
        &empty_fonts,
        extra_warnings,
        scroll,
        origin,
        location_href,
        options,
        include_png,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_document_pipeline_with_all_assets(
    html: &str,
    external_stylesheets: &HashMap<String, String>,
    external_scripts: &HashMap<String, String>,
    images: &HashMap<String, LayoutImage>,
    web_fonts: &HashMap<String, Vec<u8>>,
    extra_warnings: &[LumenError],
    scroll: ViewportScroll,
    origin: Option<&str>,
    location_href: Option<&str>,
    options: &RenderOptions,
    include_png: bool,
) -> Result<(RenderOutput, Document), LumenError> {
    let css_state = CssInteractionState {
        viewport: MediaContext::new(options.width, options.height),
        ..CssInteractionState::default()
    };
    let layout_state = LayoutInteractionState::default();
    let mut rasterizer = CpuRasterizer::new();
    let res = render_document_pipeline_with_backend_and_storage(
        html,
        external_stylesheets,
        external_scripts,
        images,
        web_fonts,
        extra_warnings,
        scroll,
        &css_state,
        &layout_state,
        origin,
        location_href,
        None,
        options,
        include_png,
        &mut rasterizer,
    )?;
    Ok((res.output, res.document))
}

fn validate_render_options(options: &RenderOptions) -> Result<(), LumenError> {
    let dim_res = options
        .limits
        .validate_framebuffer_dimensions(options.width, options.height);
    if let Err(violation) = dim_res {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Engine,
            violation.kind.as_str(),
            violation.to_string(),
        ));
    }
    if options.width == 0 || options.height == 0 {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "INVALID_VIEWPORT_DIMENSIONS",
            format!(
                "viewport dimensions must be non-zero, got {}x{}",
                options.width, options.height
            ),
        ));
    }
    Ok(())
}

struct FramePipelineData {
    layout_tree: LayoutTree,
    display_list: DisplayList,
    dom_nodes: usize,
    warnings: Vec<LumenError>,
    ipc_frame_bytes: usize,
    layout_reused: bool,
}

/// Records onto `doc`, as it was at `revision`, the border box of each laid-out element and
/// where transformed ones show, so DOM geometry queries (`getBoundingClientRect()`) observe
/// live laid-out coordinates.
pub(crate) fn record_layout_rects(doc: &mut Document, page: &MeasuredPage, revision: u64) {
    doc.clear_layout_rects();
    for (node, r) in &page.border_boxes {
        doc.set_layout_rect(*node, r.x, r.y, r.width, r.height);
    }
    for (node, r) in &page.transformed_bounds {
        doc.set_transformed_rect(*node, r.x, r.y, r.width, r.height);
    }
    doc.set_laid_out_revision(revision);
}

/// [`record_layout_rects`] for the boxes of a whole layout.
pub(crate) fn populate_document_layout_rects(
    doc: &mut Document,
    layout_tree: &LayoutTree,
    revision: u64,
) {
    let border_boxes = layout_tree
        .boxes
        .iter()
        .filter_map(|item| Some((item.node_id?, item.geometry.border_rect)))
        .collect();
    let page = MeasuredPage {
        border_boxes,
        transformed_bounds: layout_tree.transformed_bounds(),
        container_boxes: Vec::new(),
    };
    record_layout_rects(doc, &page, revision);
}

/// Apply media attributes before parsing. Scoped sheets come first so the outer
/// document wins ties against :host rules.
pub(crate) fn parse_document_stylesheets(
    doc: &Document,
    external_stylesheets: &HashMap<String, String>,
    media: &MediaContext,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
) -> Vec<Stylesheet> {
    parse_document_stylesheets_reusing(
        doc,
        external_stylesheets,
        media,
        limits,
        warnings,
        &mut SheetPool::default(),
    )
    .sheets
}

/// Parsed sheets kept by the key of their source, to take again for an unchanged source.
pub(crate) type SheetPool = HashMap<u64, Vec<(Stylesheet, Vec<LumenError>)>>;

/// The sheets of a document and what each was parsed from.
pub(crate) struct ParsedSheets {
    pub(crate) sheets: Vec<Stylesheet>,
    /// For each sheet, the key of its source and the warnings its parse gave.
    pub(crate) sources: Vec<(u64, Vec<LumenError>)>,
    /// The key of every source, including those that did not parse.
    pub(crate) keys: Vec<u64>,
}

/// The sources of the sheets that style `doc` for `media`, with the tree each belongs to.
fn document_sheet_sources<'a>(
    doc: &Document,
    external_stylesheets: &'a HashMap<String, String>,
    media: &MediaContext,
) -> Vec<(Option<usize>, std::borrow::Cow<'a, str>)> {
    let active = |query: &str| lumen_css::media_query_matches(query, media);
    let shadow = doc
        .shadow_stylesheet_sources_matching(active)
        .into_iter()
        .map(|(root, source)| (Some(root.0 as usize), source));
    let document = doc
        .stylesheet_sources_matching(active)
        .into_iter()
        .map(|source| (None, source));
    shadow
        .chain(document)
        .filter_map(|(scope, source)| match source {
            StylesheetSource::Inline(css) => Some((scope, std::borrow::Cow::Owned(css))),
            StylesheetSource::ExternalHref(href) => external_stylesheets
                .get(&href)
                .map(|css| (scope, std::borrow::Cow::Borrowed(css.as_str()))),
        })
        .collect()
}

/// What identifies a sheet source: the tree it styles and its text.
fn sheet_source_key(scope: Option<usize>, css: &str) -> u64 {
    let mut bytes = Vec::with_capacity(9);
    match scope {
        Some(root) => {
            bytes.push(1);
            bytes.extend_from_slice(&(root as u64).to_le_bytes());
        }
        None => bytes.push(0),
    }
    let head = fnv1a_64(&bytes);
    fnv1a_64(css.as_bytes()) ^ head.rotate_left(17)
}

/// The keys of the sheet sources of `doc` for `media`. Sources with the same keys as before
/// parse to the same sheets, so scripts that change the document without touching its sheets
/// need no parse.
pub(crate) fn stylesheet_source_keys(
    doc: &Document,
    external_stylesheets: &HashMap<String, String>,
    media: &MediaContext,
) -> Vec<u64> {
    document_sheet_sources(doc, external_stylesheets, media)
        .iter()
        .map(|(scope, css)| sheet_source_key(*scope, css))
        .collect()
}

/// Parses the sheets of `doc`, taking those whose source has not changed from `pool`.
pub(crate) fn parse_document_stylesheets_reusing(
    doc: &Document,
    external_stylesheets: &HashMap<String, String>,
    media: &MediaContext,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
    pool: &mut SheetPool,
) -> ParsedSheets {
    let mut parsed = ParsedSheets {
        sheets: Vec::new(),
        sources: Vec::new(),
        keys: Vec::new(),
    };
    for (scope, css) in document_sheet_sources(doc, external_stylesheets, media) {
        let key = sheet_source_key(scope, &css);
        parsed.keys.push(key);
        if let Some((sheet, sheet_warnings)) = pool.get_mut(&key).and_then(Vec::pop) {
            warnings.extend(sheet_warnings.iter().cloned());
            parsed.sheets.push(sheet);
            parsed.sources.push((key, sheet_warnings));
            continue;
        }
        match parse_stylesheet_with_media(&css, media, limits) {
            Ok(mut sheet) => {
                let sheet_warnings = std::mem::take(&mut sheet.dropped_rules);
                warnings.extend(sheet_warnings.iter().cloned());
                sheet.scope = scope;
                parsed.sheets.push(sheet);
                parsed.sources.push((key, sheet_warnings));
            }
            Err(err) => warnings.push(err),
        }
    }
    parsed
}

pub(crate) fn compute_document_styles(
    doc: &Document,
    external_stylesheets: &HashMap<String, String>,
    css_state: &CssInteractionState,
    vp_width: u32,
    vp_height: u32,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
) -> Result<(Vec<ComputedStyle>, Vec<Stylesheet>), LumenError> {
    let media = MediaContext::new(vp_width, vp_height);
    let stylesheets =
        parse_document_stylesheets(doc, external_stylesheets, &media, limits, warnings);
    let styles = compute_styles_with_state(doc, &stylesheets, css_state, limits)?;
    Ok((styles, stylesheets))
}

pub(crate) fn location_href_for_url(base_url: Option<&ParsedUrl>) -> &str {
    match base_url {
        Some(url) if matches!(url.scheme(), UrlScheme::Http | UrlScheme::Https) => url.as_str(),
        _ => "local://document/",
    }
}

pub(crate) fn origin_for_url(base_url: Option<&ParsedUrl>) -> String {
    match base_url {
        Some(url) if matches!(url.scheme(), UrlScheme::Http | UrlScheme::Https) => {
            url.origin_string()
        }
        _ => "local://document".to_string(),
    }
}

pub(crate) fn collect_keyframes_by_name(
    stylesheets: &[Stylesheet],
) -> HashMap<String, KeyframesRule> {
    let mut map = HashMap::new();
    for sheet in stylesheets {
        for rule in &sheet.keyframes {
            map.insert(rule.name.clone(), rule.clone());
        }
    }
    map
}

pub(crate) fn root_element_font_size(doc: &Document, styles: &[ComputedStyle]) -> f32 {
    for id in doc.descendants(doc.root()) {
        if doc
            .tag_name(id)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("html"))
        {
            if let Some(style) = styles.get(id.0 as usize) {
                return style.font_size;
            }
            break;
        }
    }
    16.0
}

pub(crate) fn propagate_text_animation_styles(
    doc: &Document,
    styles: &mut [ComputedStyle],
    node_id: NodeId,
) {
    let Some(parent_style) = styles.get(node_id.0 as usize) else {
        return;
    };
    let animated_color = parent_style.color;
    let animated_text_shadow = parent_style.text_shadow;
    for child_id in doc.children(node_id) {
        if matches!(doc.node(child_id).map(|n| &n.kind), Some(NodeKind::Text(_))) {
            if let Some(child_style) = styles.get_mut(child_id.0 as usize) {
                child_style.color = animated_color;
                child_style.text_shadow = animated_text_shadow;
            }
        }
    }
}

pub(crate) fn apply_initial_keyframes_in_place(
    doc: &Document,
    styles: &mut [ComputedStyle],
    keyframes_by_name: &HashMap<String, KeyframesRule>,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
) {
    if keyframes_by_name.is_empty() || !styles.iter().any(|s| !s.animations.is_empty()) {
        return;
    }
    let root_font_size = root_element_font_size(doc, styles);
    let mut active_count = 0usize;
    let mut limit_logged = false;

    for node_id in doc.descendants(doc.root()) {
        let idx = node_id.0 as usize;
        let specs = match styles.get(idx) {
            Some(s) if !s.animations.is_empty() => s.animations.clone(),
            _ => continue,
        };
        let mut updated_node = false;
        for spec in &specs {
            let Some(rule) = keyframes_by_name.get(&spec.name) else {
                continue;
            };
            let Some((progress, finished)) = evaluate_animation_progress(spec, 0) else {
                continue;
            };
            if !finished {
                let next_count = active_count.saturating_add(1);
                if let Err(violation) = check_limit(
                    LimitKind::ActiveAnimations,
                    next_count,
                    limits.max_active_animations,
                ) {
                    if !limit_logged {
                        limit_logged = true;
                        warnings.push(record(
                            ErrorTier::Medium,
                            Subsystem::Engine,
                            violation.kind.as_str(),
                            violation.to_string(),
                        ));
                    }
                    continue;
                }
                active_count = next_count;
            }
            styles[idx] =
                apply_keyframes_at_progress(&styles[idx], rule, progress, root_font_size, limits);
            updated_node = true;
        }
        if updated_node {
            propagate_text_animation_styles(doc, styles, node_id);
        }
    }
}

/// Entries of `localStorage` or `sessionStorage`, by origin.
type StorageSnapshot = HashMap<String, Vec<(String, String)>>;

/// The web storage a session carries from one page to the next.
#[derive(Clone, Copy)]
pub(crate) struct WebStorage<'a> {
    pub(crate) local: &'a StorageSnapshot,
    pub(crate) session: Option<&'a StorageSnapshot>,
}

impl<'a> WebStorage<'a> {
    const fn local(local: &'a StorageSnapshot) -> Self {
        Self {
            local,
            session: None,
        }
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_document_scripts_with_context(
    doc: &mut Document,
    may_have_scripts: bool,
    external_scripts: &HashMap<String, String>,
    external_stylesheets: &HashMap<String, String>,
    vp_width: u32,
    vp_height: u32,
    location_href: &str,
    origin: Option<&str>,
    local_storage: Option<&HashMap<String, Vec<(String, String)>>>,
    limits: &ResourceLimits,
) -> (ScriptContext, Vec<LumenError>) {
    execute_document_scripts_with_context_and_net(
        doc,
        may_have_scripts,
        external_scripts,
        external_stylesheets,
        vp_width,
        vp_height,
        location_href,
        origin,
        local_storage.map(WebStorage::local),
        None,
        None,
        Default::default(),
        "",
        None,
        false,
        limits,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_document_scripts_with_context_and_net(
    doc: &mut Document,
    may_have_scripts: bool,
    external_scripts: &HashMap<String, String>,
    external_stylesheets: &HashMap<String, String>,
    vp_width: u32,
    vp_height: u32,
    location_href: &str,
    origin: Option<&str>,
    storage: Option<WebStorage<'_>>,
    cookie_jar: Option<Arc<Mutex<CookieJar>>>,
    http_cache: Option<Arc<Mutex<HttpCache>>>,
    referrer_policy: lumen_net::referrer::ReferrerPolicy,
    document_referrer: &str,
    script_layout: Option<Arc<Mutex<script_layout::ScriptLayout>>>,
    interactive_fetch: bool,
    limits: &ResourceLimits,
) -> (ScriptContext, Vec<LumenError>) {
    let mut ctx = ScriptContext::new(*limits);
    if let Some(layout) = script_layout {
        ctx.set_page_layout(layout);
    }
    if may_have_scripts {
        ctx.set_external_stylesheets(external_stylesheets);
    }
    let effective_origin = origin.unwrap_or("local://document");
    ctx.set_origin(effective_origin);
    if let Some(storage) = storage {
        ctx.set_local_storage_snapshot(storage.local.clone());
        if let Some(session) = storage.session {
            ctx.set_session_storage_snapshot(session.clone());
        }
    }
    if crate::sandbox::network_reachable() {
        let jar = cookie_jar.unwrap_or_else(|| Arc::new(Mutex::new(CookieJar::new())));
        let cache = http_cache.unwrap_or_else(|| Arc::new(Mutex::new(HttpCache::new())));
        ctx.set_fetch_resolver(Some(net_loader::build_fetch_resolver(
            effective_origin.to_string(),
            location_href.to_string(),
            referrer_policy,
            *limits,
            Arc::clone(&jar),
            cache,
        )));
        ctx.enable_parallel_loads(|| {
            sandbox::enforce_network_reachable("scripts and style sheets of a page")
        });
        // Run live `fetch()` and async `XMLHttpRequest` on the bounded background pool during
        // initial page load too (outside the content sandbox), so independent network requests
        // overlap instead of blocking the document thread serially.
        if interactive_fetch || !crate::sandbox::is_content_sandbox_active() {
            ctx.enable_interactive_fetch(|| {
                sandbox::enforce_network_reachable("interactive script fetch")
            });
        }
        if net_loader::has_http_scheme(location_href) {
            let (reader, writer) =
                net_loader::build_cookie_bridge(location_href.to_string(), *limits, jar);
            ctx.set_cookie_bridge(reader, writer);
        }
    }
    ctx.set_viewport_size(vp_width, vp_height);
    ctx.set_location_href(location_href);
    ctx.set_document_referrer(document_referrer);
    if !may_have_scripts {
        let warnings = ctx.finish_document(doc);
        return (ctx, warnings);
    }
    let sources = doc.collect_script_elements();
    if sources.is_empty() {
        let warnings = ctx.finish_document(doc);
        return (ctx, warnings);
    }
    // Scripts run on a thread with a large stack: the parser and the recursive VM need far
    // more than the platform's default stack for large bundles and deep call chains.
    if !crate::sandbox::is_content_sandbox_active() {
        let result = crate::script_thread::run_on_script_stack("the document's scripts", || {
            ctx.set_stack_budget(crate::script_thread::SCRIPT_STACK_BUDGET);
            let (mut ctx, warnings) = run_script_batch(
                ctx,
                doc,
                sources,
                external_scripts,
                interactive_fetch,
                limits,
            );
            ctx.reset_stack_budget();
            (ctx, warnings)
        });
        return result.unwrap_or_else(|err| (ScriptContext::new(*limits), vec![err]));
    }
    // A content process already runs on the script stack.
    if let Some(budget) = crate::script_thread::remaining_script_stack() {
        ctx.set_stack_budget(budget);
    }
    let (mut ctx, warnings) = run_script_batch(
        ctx,
        doc,
        sources,
        external_scripts,
        interactive_fetch,
        limits,
    );
    ctx.reset_stack_budget();
    (ctx, warnings)
}

fn run_script_batch(
    mut ctx: ScriptContext,
    doc: &mut Document,
    sources: Vec<(NodeId, ScriptSource)>,
    external_scripts: &HashMap<String, String>,
    interactive_fetch: bool,
    limits: &ResourceLimits,
) -> (ScriptContext, Vec<LumenError>) {
    let mut warnings = Vec::new();
    let mut external_count = 0usize;
    let mut external_limit_logged = false;
    // The parser's scripts run here; only scripts inserted later run from the script context.
    ctx.mark_scripts_started(sources.iter().map(|(element, _)| *element));
    // Import maps apply to every module the document loads, so they are read first.
    for element in doc.elements_by_tag_name("script") {
        let is_import_map = doc
            .get_attribute(element, "type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("importmap"));
        if is_import_map {
            if let Err(err) = ctx.add_import_map(&doc.text_content(element)) {
                warnings.push(err);
            }
        }
    }

    // Scripts keep the number of their place in the document, not of their turn.
    let mut turns: Vec<_> = (1..).zip(sources).collect();
    turns.sort_by_key(|(_, (element, source))| script_turn(doc, *element, source));
    for (script_number, (element, source)) in turns {
        match source {
            ScriptSource::Inline(code) => {
                ctx.set_next_script_name(format!("inline script #{script_number}"));
                trace!("exec inline script #{script_number} ({} bytes)", code.len());
                let script_t0 = Instant::now();
                ctx.set_current_script_element(Some(element));
                let is_module = doc.is_module_script(element);
                let result = if is_module {
                    ctx.eval_module(doc, &code, None)
                        .map(|_| lumen_script::ScriptValue::Undefined)
                } else {
                    ctx.eval_script(doc, &code)
                };
                ctx.set_current_script_element(None);
                trace!(
                    "done inline script #{script_number} in {:.1} ms (ok={})",
                    script_t0.elapsed().as_secs_f64() * 1000.0,
                    result.is_ok()
                );
                if let Err(err) = result {
                    warnings.push(record_document_script_error(
                        &err,
                        format_args!("inline script #{script_number}"),
                    ));
                }
            }
            ScriptSource::External(src) => {
                let next = external_count.saturating_add(1);
                if let Err(violation) = check_limit(
                    LimitKind::ExternalScripts,
                    next,
                    limits.max_external_scripts,
                ) {
                    if !external_limit_logged {
                        external_limit_logged = true;
                        warnings.push(record(
                            ErrorTier::Medium,
                            Subsystem::Engine,
                            violation.kind.as_str(),
                            violation.to_string(),
                        ));
                    }
                    continue;
                }
                external_count = next;
                let reference = src.split(['?', '#']).next().unwrap_or_default();
                let source_id = fnv1a_64(reference.as_bytes());
                let Some(code) = external_scripts.get(&src) else {
                    // The loader already logged why the fetch failed or was refused; note
                    // here that the document runs on without this script.
                    warnings.push(record(
                        ErrorTier::Low,
                        Subsystem::Script,
                        "EXTERNAL_SCRIPT_SKIPPED",
                        format!(
                            "external script #{script_number} (source {source_id:016x}) was not \
                             loaded and did not run"
                        ),
                    ));
                    continue;
                };
                ctx.set_next_script_name(format!(
                    "external script #{script_number} (source {source_id:016x})"
                ));
                trace!(
                    "exec external script #{script_number} (source {source_id:016x}, {} bytes)",
                    code.len()
                );
                let script_t0 = Instant::now();
                ctx.set_current_script_element(Some(element));
                let is_module = doc.is_module_script(element);
                if !is_module {
                    ctx.set_next_script_source(&src);
                }
                let result = if is_module {
                    ctx.eval_module(doc, code, Some(&src))
                        .map(|_| lumen_script::ScriptValue::Undefined)
                } else {
                    ctx.eval_script(doc, code)
                };
                ctx.set_current_script_element(None);
                trace!(
                    "done external script #{script_number} in {:.1} ms (ok={})",
                    script_t0.elapsed().as_secs_f64() * 1000.0,
                    result.is_ok()
                );
                if let Err(err) = result {
                    warnings.push(record_document_script_error(
                        &err,
                        format_args!("external script #{script_number} (source {source_id:016x})"),
                    ));
                }
            }
        }
    }
    warnings.extend(ctx.finish_document(doc));
    if ctx.pending_timer_count() > 0 {
        if let Err(err) = ctx.tick_timers(doc, 0) {
            warnings.push(err);
        }
    }
    if ctx.pending_microtask_count() > 0 {
        if let Err(err) = ctx.drain_microtasks(doc) {
            warnings.push(err);
        }
    }
    if ctx.has_pending_fetches() {
        let settle_budget = if interactive_fetch {
            std::time::Duration::from_millis(300)
        } else {
            std::time::Duration::from_millis(2_000)
        };
        if let Err(err) = ctx.wait_for_pending_fetches(doc, settle_budget) {
            warnings.push(err);
        }
        if ctx.pending_timer_count() > 0 {
            if let Err(err) = ctx.tick_timers(doc, 0) {
                warnings.push(err);
            }
        }
    }
    (ctx, warnings)
}

/// When a script of the document runs: scripts that hold the parser first, then modules and
/// `defer` scripts, then `async` ones, each group in document order.
fn script_turn(doc: &Document, element: NodeId, source: &ScriptSource) -> u8 {
    let is_module = doc.is_module_script(element);
    if !is_module && matches!(source, ScriptSource::Inline(_)) {
        return 0;
    }
    if doc.get_attribute(element, "async").is_some() {
        2
    } else {
        u8::from(is_module || doc.get_attribute(element, "defer").is_some())
    }
}

fn record_document_script_error(error: &LumenError, source: std::fmt::Arguments<'_>) -> LumenError {
    record(
        error.tier,
        error.subsystem,
        error.code,
        format!("{source}: {}", error.message),
    )
}

#[allow(clippy::too_many_arguments)]
fn layout_and_transfer_display_list_with_styles(
    doc: &Document,
    styles: &[ComputedStyle],
    font_registry: &FontRegistry,
    images: &HashMap<String, LayoutImage>,
    mut warnings: Vec<LumenError>,
    scroll: ViewportScroll,
    layout_state: &LayoutInteractionState,
    vp_width: u32,
    vp_height: u32,
    options: &RenderOptions,
    content: &OsIpcChannel<ContentToHost, HostToContent>,
    host: &OsIpcChannel<HostToContent, ContentToHost>,
    kept: Option<frame_layout::FrameLayout<'_>>,
) -> Result<FramePipelineData, LumenError> {
    let layout_t0 = Instant::now();
    let inputs = lumen_layout::PageInputs {
        doc,
        styles,
        fonts: font_registry,
        images,
        limits: &options.limits,
    };
    let (layout_tree, display_list, work) =
        frame_layout::lay_out(&inputs, (vp_width, vp_height), scroll, layout_state, kept)?;
    web_fonts::take_font_failures(font_registry, &mut warnings);
    trace!(
        "layout ({}): {} boxes, {} items in {:.1} ms",
        match work {
            frame_layout::LayoutWork::LaidOut => "laid out",
            frame_layout::LayoutWork::Reused => "reused",
        },
        layout_tree.box_count(),
        display_list.items.len(),
        layout_t0.elapsed().as_secs_f64() * 1000.0
    );

    let transfer_t0 = Instant::now();
    let (display_list, ipc_frame_bytes) =
        frame_layout::transfer_display_list(display_list, &options.limits, content, host)?;
    trace!(
        "display list transfer: {ipc_frame_bytes} bytes in {:.1} ms",
        transfer_t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(FramePipelineData {
        layout_tree,
        display_list,
        dom_nodes: doc.live_node_count(),
        warnings,
        ipc_frame_bytes,
        layout_reused: work == frame_layout::LayoutWork::Reused,
    })
}

fn finalize_render_output_with_backend<B: PaintBackend>(
    start: Instant,
    frame: FramePipelineData,
    options: &RenderOptions,
    include_png: bool,
    backend: &mut B,
) -> Result<RenderOutput, LumenError> {
    let layout_boxes = frame.layout_tree.box_count();
    let display_items = frame.display_list.items.len();
    let positioned_glyphs = frame.display_list.glyphs.len();

    let paint_t0 = Instant::now();
    let framebuffer = backend.paint(&frame.display_list, &options.limits)?;
    trace!(
        "paint: {display_items} items in {:.1} ms",
        paint_t0.elapsed().as_secs_f64() * 1000.0
    );
    let png_data = if include_png {
        encode_png(&framebuffer)?
    } else {
        Vec::new()
    };
    let png_bytes = png_data.len();

    Ok(RenderOutput {
        layout_tree: frame.layout_tree,
        display_list: frame.display_list,
        framebuffer,
        png_data,
        metrics: RenderMetrics {
            elapsed_micros: start.elapsed().as_micros(),
            dom_nodes: frame.dom_nodes,
            layout_boxes,
            display_items,
            positioned_glyphs,
            ipc_frame_bytes: frame.ipc_frame_bytes,
            png_bytes,
            layout_reused: frame.layout_reused,
        },
        warnings: frame.warnings,
    })
}

pub(crate) struct PipelineRenderResult {
    pub output: RenderOutput,
    /// The container sizes the styles were computed with.
    pub containers: lumen_css::ContainerSizes,
    pub document: Document,
    pub script_ctx: ScriptContext,
    pub styles: Vec<ComputedStyle>,
    pub stylesheets: Vec<Stylesheet>,
    pub font_registry: FontRegistry,
    /// The sheets that scripts inserted while the page loaded, which styled it.
    pub inserted_stylesheets: Vec<(String, String)>,
}

#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) fn render_document_pipeline_with_backend_and_storage<B: PaintBackend>(
    html: &str,
    external_stylesheets: &HashMap<String, String>,
    external_scripts: &HashMap<String, String>,
    images: &HashMap<String, LayoutImage>,
    web_fonts: &HashMap<String, Vec<u8>>,
    extra_warnings: &[LumenError],
    scroll: ViewportScroll,
    css_state: &CssInteractionState,
    layout_state: &LayoutInteractionState,
    origin: Option<&str>,
    location_href: Option<&str>,
    local_storage: Option<&HashMap<String, Vec<(String, String)>>>,
    options: &RenderOptions,
    include_png: bool,
    backend: &mut B,
) -> Result<PipelineRenderResult, LumenError> {
    render_document_pipeline_with_backend_and_storage_and_net(
        html,
        external_stylesheets,
        external_scripts,
        net_loader::FrameImages::Fixed(images),
        web_fonts,
        extra_warnings,
        scroll,
        css_state,
        layout_state,
        origin,
        location_href,
        local_storage.map(WebStorage::local),
        None,
        None,
        options,
        false,
        include_png,
        backend,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_document_pipeline_with_backend_and_storage_and_net<B: PaintBackend>(
    html: &str,
    external_stylesheets: &HashMap<String, String>,
    external_scripts: &HashMap<String, String>,
    mut images: net_loader::FrameImages<'_>,
    web_fonts: &HashMap<String, Vec<u8>>,
    extra_warnings: &[LumenError],
    scroll: ViewportScroll,
    css_state: &CssInteractionState,
    layout_state: &LayoutInteractionState,
    origin: Option<&str>,
    location_href: Option<&str>,
    storage: Option<WebStorage<'_>>,
    cookie_jar: Option<Arc<Mutex<CookieJar>>>,
    http_cache: Option<Arc<Mutex<HttpCache>>>,
    options: &RenderOptions,
    interactive_fetch: bool,
    include_png: bool,
    backend: &mut B,
) -> Result<PipelineRenderResult, LumenError> {
    let start = Instant::now();
    validate_render_options(options)?;

    let mut inserted_stylesheets = Vec::new();
    let (parsed_doc, script_ctx, frame, styles, stylesheets, font_registry, containers) =
        with_content_os_ipc_pair(options.limits, |host, content| {
            host.send(&HostToContent::LoadDocument {
                html: html.to_string(),
                viewport_width: options.width,
                viewport_height: options.height,
            })?;

            let (doc_html, vp_width, vp_height) = match content.recv()? {
                HostToContent::LoadDocument {
                    html,
                    viewport_width,
                    viewport_height,
                } => (html, viewport_width, viewport_height),
                _ => {
                    return Err(record(
                        ErrorTier::High,
                        Subsystem::Engine,
                        "UNEXPECTED_IPC_MESSAGE",
                        "content endpoint expected LoadDocument message",
                    ));
                }
            };

            let mut html_out = parse_html_with_scripting(&doc_html, &options.limits, true)?;
            trace!(
                "parse_html: {} bytes, {} stylesheets, {} nodes",
                doc_html.len(),
                html_out.stylesheet_sources.len(),
                html_out.document.node_count()
            );
            let mut warnings = html_out.warnings;
            warnings.extend(extra_warnings.iter().cloned());

            let may_have_scripts = doc_html
                .as_bytes()
                .windows(7)
                .any(|w| w.eq_ignore_ascii_case(b"<script"));
            let font_cache = lumen_font::FontDecodeCache::new(&options.limits);
            let script_layout = may_have_scripts.then(|| {
                let mut layout =
                    script_layout::ScriptLayout::new(script_layout::ScriptLayoutInputs {
                        fonts: script_layout::PageFonts::Files(web_fonts.clone()),
                        images: images.get().clone(),
                        css_state: css_state.clone(),
                        layout_state: layout_state.clone(),
                        viewport: (vp_width, vp_height),
                        scroll,
                        limits: options.limits,
                    });
                layout.set_font_cache(font_cache.clone());
                Arc::new(Mutex::new(layout))
            });

            let effective_href = location_href.unwrap_or("local://document/");
            let referrer_policy = images.referrer_policy(&html_out.document);
            let scripts_t0 = Instant::now();
            let (mut script_ctx, script_warnings) = execute_document_scripts_with_context_and_net(
                &mut html_out.document,
                may_have_scripts,
                external_scripts,
                external_stylesheets,
                vp_width,
                vp_height,
                effective_href,
                origin,
                storage,
                cookie_jar.clone(),
                http_cache,
                referrer_policy,
                images.referrer(),
                script_layout.clone(),
                interactive_fetch,
                &options.limits,
            );
            trace!(
                "scripts total: {:.1} ms ({} warnings)",
                scripts_t0.elapsed().as_secs_f64() * 1000.0,
                script_warnings.len()
            );
            warnings.extend(script_warnings);
            images.sync_document_url(script_ctx.location_href(), &options.limits);

            drop(html_out.stylesheet_sources);
            script_ctx.clear_dom_mutated();

            let styles_t0 = Instant::now();
            for (href, css) in script_ctx.take_inserted_stylesheets() {
                let css = images.rebase_inserted_sheet(&href, css, effective_href, &options.limits);
                inserted_stylesheets.push((href, css));
            }
            let with_inserted;
            let external_stylesheets = if inserted_stylesheets.is_empty() {
                external_stylesheets
            } else {
                with_inserted = external_stylesheets
                    .iter()
                    .map(|(href, css)| (href.clone(), css.clone()))
                    .chain(inserted_stylesheets.iter().cloned())
                    .collect::<HashMap<_, _>>();
                script_ctx.set_external_stylesheets(&with_inserted);
                &with_inserted
            };
            let cached_script_styles = script_layout
                .and_then(|handle| handle.lock().ok().and_then(|mut l| l.take_cached_styles()));
            let media = MediaContext::new(vp_width, vp_height);
            let current_sheet_keys = cached_script_styles
                .as_ref()
                .map(|_| stylesheet_source_keys(&html_out.document, external_stylesheets, &media));
            let reuse = match (cached_script_styles, current_sheet_keys) {
                (Some(cached), Some(keys))
                    if cached.sheets_of.0 == keys
                        && cached.sheets_of.1 == (vp_width, vp_height) =>
                {
                    Some(cached)
                }
                _ => None,
            };
            let (
                styles,
                stylesheets,
                prepared,
                reused_state,
                cached_pseudo,
                cached_fonts,
                restyle_scope,
            ) = if let Some(cached) = reuse {
                let changes = html_out.document.take_layout_change_details();
                let mut target_state = css_state.clone();
                if target_state.containers.is_empty() && !cached.css_state.containers.is_empty() {
                    target_state.containers = cached.css_state.containers.clone();
                }
                let restyle = if matches!(changes, lumen_dom::DetailedDomChanges::None)
                    && cached.last_revision == Some(html_out.document.revision())
                    && cached.css_state == target_state
                {
                    lumen_css::Restyle {
                        styles: cached.styles,
                        scope: lumen_css::RestyleScope::None,
                    }
                } else {
                    lumen_css::restyle_prepared_detailed(
                        &html_out.document,
                        &cached.sheets,
                        &cached.prepared,
                        cached.styles,
                        &cached.css_state,
                        &target_state,
                        &changes,
                        &options.limits,
                    )?
                };
                (
                    restyle.styles,
                    cached.sheets,
                    cached.prepared,
                    Some(target_state),
                    cached.pseudo_styles,
                    cached.font_registry,
                    restyle.scope,
                )
            } else {
                let (styles, stylesheets) = compute_document_styles(
                    &html_out.document,
                    external_stylesheets,
                    css_state,
                    vp_width,
                    vp_height,
                    &options.limits,
                    &mut warnings,
                )?;
                let prepared = Arc::new(lumen_css::PreparedSheets::new(&stylesheets));
                (
                    styles,
                    stylesheets,
                    prepared,
                    None,
                    None,
                    None,
                    lumen_css::RestyleScope::All,
                )
            };
            trace!(
                "compute_document_styles: {:.1} ms ({} stylesheets)",
                styles_t0.elapsed().as_secs_f64() * 1000.0,
                stylesheets.len()
            );

            let font_registry = match cached_fonts {
                Some(reg) => reg,
                None => build_page_font_registry(
                    &stylesheets,
                    web_fonts,
                    &options.limits,
                    &mut warnings,
                    &font_cache,
                ),
            };
            let base_css_state = reused_state.as_ref().unwrap_or(css_state);
            let (styles, settled_state) = if matches!(restyle_scope, lumen_css::RestyleScope::None)
            {
                (styles, None)
            } else {
                container_queries::settle_document_styles(
                    &html_out.document,
                    &stylesheets,
                    base_css_state,
                    styles,
                    &container_queries::LayoutInputs {
                        fonts: &font_registry,
                        images: images.get(),
                        layout_state,
                        viewport: (vp_width, vp_height),
                        scroll,
                        prepared: Some(&prepared),
                    },
                    &options.limits,
                )?
            };
            let settled_changed = settled_state.is_some();
            let css_state = settled_state.as_ref().unwrap_or(base_css_state);

            let initial_animated_styles = if stylesheets.iter().all(|s| s.keyframes.is_empty())
                || !styles.iter().any(|s| !s.animations.is_empty())
            {
                None
            } else {
                let keyframes_by_name = collect_keyframes_by_name(&stylesheets);
                let mut animated = styles.clone();
                apply_initial_keyframes_in_place(
                    &html_out.document,
                    &mut animated,
                    &keyframes_by_name,
                    &options.limits,
                    &mut warnings,
                );
                Some(animated)
            };
            let layout_styles = initial_animated_styles.as_deref().unwrap_or(&styles);
            let pseudo_styles = match (
                settled_changed || initial_animated_styles.is_some(),
                restyle_scope,
                cached_pseudo,
            ) {
                (false, lumen_css::RestyleScope::None, Some(cached)) => cached,
                (false, lumen_css::RestyleScope::Nodes(nodes), Some(mut cached)) => {
                    for &node in &nodes {
                        cached.remove(&(node, lumen_css::PseudoElement::Before));
                        cached.remove(&(node, lumen_css::PseudoElement::After));
                    }
                    cached.extend(lumen_css::compute_pseudo_styles_for_nodes_prepared(
                        &html_out.document,
                        &stylesheets,
                        &prepared,
                        layout_styles,
                        css_state,
                        &options.limits,
                        &nodes,
                    )?);
                    cached
                }
                _ => lumen_css::compute_pseudo_styles_prepared(
                    &html_out.document,
                    &stylesheets,
                    &prepared,
                    layout_styles,
                    css_state,
                    &options.limits,
                )?,
            };
            let mut eff_layout_state = layout_state.clone();
            eff_layout_state.pseudo_styles = pseudo_styles;

            images.refresh(
                &html_out.document,
                layout_styles,
                &eff_layout_state,
                options,
                cookie_jar.as_ref(),
                &mut warnings,
            )?;
            let frame = layout_and_transfer_display_list_with_styles(
                &html_out.document,
                layout_styles,
                &font_registry,
                images.get(),
                warnings,
                scroll,
                &eff_layout_state,
                vp_width,
                vp_height,
                options,
                content,
                host,
                None,
            )?;
            if may_have_scripts || storage.is_some() {
                let revision = html_out.document.revision();
                populate_document_layout_rects(
                    &mut html_out.document,
                    &frame.layout_tree,
                    revision,
                );
                script_ctx.set_container_sizes(css_state.containers.clone());
            }

            Ok((
                html_out.document,
                script_ctx,
                frame,
                styles,
                stylesheets,
                font_registry,
                css_state.containers.clone(),
            ))
        })?;

    let output = finalize_render_output_with_backend(start, frame, options, include_png, backend)?;

    Ok(PipelineRenderResult {
        output,
        containers,
        document: parsed_doc,
        script_ctx,
        styles,
        stylesheets,
        font_registry,
        inserted_stylesheets,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_existing_document_with_backend_and_styles<B: PaintBackend>(
    doc: &Document,
    styles: &[ComputedStyle],
    font_registry: &FontRegistry,
    images: &HashMap<String, LayoutImage>,
    base_warnings: &[LumenError],
    scroll: ViewportScroll,
    layout_state: &LayoutInteractionState,
    options: &RenderOptions,
    include_png: bool,
    backend: &mut B,
    kept: Option<frame_layout::FrameLayout<'_>>,
) -> Result<RenderOutput, LumenError> {
    let start = Instant::now();
    validate_render_options(options)?;

    let frame = with_content_os_ipc_pair(options.limits, |host, content| {
        layout_and_transfer_display_list_with_styles(
            doc,
            styles,
            font_registry,
            images,
            base_warnings.to_vec(),
            scroll,
            layout_state,
            options.width,
            options.height,
            options,
            content,
            host,
            kept,
        )
    })?;

    finalize_render_output_with_backend(start, frame, options, include_png, backend)
}

#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) fn render_existing_document_with_backend<B: PaintBackend>(
    doc: &Document,
    external_stylesheets: &HashMap<String, String>,
    images: &HashMap<String, LayoutImage>,
    base_warnings: &[LumenError],
    scroll: ViewportScroll,
    css_state: &CssInteractionState,
    layout_state: &LayoutInteractionState,
    options: &RenderOptions,
    include_png: bool,
    backend: &mut B,
) -> Result<RenderOutput, LumenError> {
    let mut warnings = base_warnings.to_vec();
    let (styles, stylesheets) = compute_document_styles(
        doc,
        external_stylesheets,
        css_state,
        options.width,
        options.height,
        &options.limits,
        &mut warnings,
    )?;
    let empty_fonts = HashMap::new();
    let font_registry = build_page_font_registry(
        &stylesheets,
        &empty_fonts,
        &options.limits,
        &mut warnings,
        &lumen_font::FontDecodeCache::new(&options.limits),
    );
    let mut eff_layout_state = layout_state.clone();
    eff_layout_state.pseudo_styles =
        compute_pseudo_styles_with_state(doc, &stylesheets, &styles, css_state, &options.limits)?;
    render_existing_document_with_backend_and_styles(
        doc,
        &styles,
        &font_registry,
        images,
        &warnings,
        scroll,
        &eff_layout_state,
        options,
        include_png,
        backend,
        None,
    )
}

/// Computes the deterministic 64-bit FNV-1a hash of `bytes`.
#[must_use]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

fn cached_builtin_font() -> &'static Font {
    TEST_FONT.get_or_init(|| {
        let font = Font::builtin_test_font();
        for size in [12.0_f32, 13.0, 14.0, 16.0, 18.0, 20.0, 24.0] {
            for b in b' '..=b'~' {
                let _ = font.rasterize_char(b as char, size);
            }
        }
        font
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::ScopedThreadLogDir;
    use lumen_limits::LimitKind;
    use lumen_net::CancellationToken;
    use lumen_raster_cpu::decode_png_basic;
    use lumen_window::{HeadlessWindow, MouseButton, WindowBackend, WindowConfig, WindowEvent};

    #[test]
    fn stylesheet_media_controls_inline_and_linked_rules_in_order() {
        let _logs = ScopedThreadLogDir::new_temp("media_attributes");
        let html = r#"<style media="print, screen">div { width: 60px; height: 60px; background-color: #112233 }</style>
            <link rel="stylesheet" href="wide.css" media="(min-width: 150px)">
            <style media="print">div { background-color: red }</style>
            <link rel="stylesheet" href="paper.css" media="print">
            <style media="(broken">div { display: none }</style>
            <div></div>"#;
        let sheets = HashMap::from([
            (
                "wide.css".to_string(),
                "div { background-color: #445566 }".to_string(),
            ),
            ("paper.css".to_string(), "div { display: none }".to_string()),
        ]);
        for (width, expected) in [(120, [17, 34, 51, 255]), (150, [68, 85, 102, 255])] {
            let options = RenderOptions {
                width,
                height: 80,
                ..Default::default()
            };
            let (render, _) = render_document_pipeline(
                html,
                &sheets,
                &HashMap::new(),
                &[],
                ViewportScroll::default(),
                &options,
                false,
            )
            .unwrap();
            assert_eq!(render.framebuffer.pixel(20, 20), Some(expected));
        }
    }

    #[test]
    fn large_bundle_shares_globals_and_dom_with_later_scripts() {
        let _logs = ScopedThreadLogDir::new_temp("large_bundle");
        let limits = ResourceLimits::browsing();
        let html = "<body><script src='/large.js'></script><script>document.body.id = label;</script></body>";
        let mut doc = parse_html(html, &limits).unwrap().document;
        let bundle = " ".repeat(32768) + "var label = 'ready';";
        let scripts = HashMap::from([("/large.js".to_string(), bundle)]);
        let (_, warnings) = execute_document_scripts_with_context(
            &mut doc,
            true,
            &scripts,
            &HashMap::new(),
            320,
            240,
            "https://example.test/",
            None,
            None,
            &limits,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(doc.get_element_by_id("ready").is_some());
    }

    #[test]
    fn scripts_run_in_the_standard_order_without_fallback_scripts() {
        let _logs = ScopedThreadLogDir::new_temp("script_order");
        let limits = ResourceLimits::browsing();
        let html = "<body><script>var order = '';</script>\
            <script async src='/async.js'></script><script defer src='/defer.js'></script>\
            <script nomodule src='/old.js'></script><script type='module'>order += 'm';</script>\
            <script src='/plain.js'></script><script nomodule>order += 'n';</script>\
            <script async src='/last.js'></script>";
        let mut doc = parse_html(html, &limits).unwrap().document;
        let scripts = [
            ("/async.js", "order += 'a';"),
            ("/defer.js", "order += 'd';"),
            ("/old.js", "order += 'o';"),
            ("/plain.js", "order += 'p';"),
            ("/last.js", "document.body.id = order;"),
        ]
        .map(|(url, code)| (url.to_string(), code.to_string()));
        let (_, warnings) = execute_document_scripts_with_context(
            &mut doc,
            true,
            &HashMap::from(scripts),
            &HashMap::new(),
            320,
            240,
            "https://example.test/",
            None,
            None,
            &limits,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(doc.get_element_by_id("pdma").is_some());
    }

    #[test]
    fn missing_external_scripts_are_reported_and_later_scripts_still_run() {
        let _logs = ScopedThreadLogDir::new_temp("missing_external_script");
        let limits = ResourceLimits::strict_for_tests();
        let html = "<body><script src='/absent.js?secret=1'></script><script>document.body.id = 'after';</script></body>";
        let mut doc = parse_html(html, &limits).unwrap().document;
        let (_, warnings) = execute_document_scripts_with_context(
            &mut doc,
            true,
            &HashMap::new(),
            &HashMap::new(),
            320,
            240,
            "https://example.test/",
            None,
            None,
            &limits,
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].code, "EXTERNAL_SCRIPT_SKIPPED");
        let source_id = fnv1a_64(b"/absent.js");
        assert!(warnings[0]
            .message
            .starts_with(&format!("external script #1 (source {source_id:016x})")));
        assert!(!warnings[0].message.contains("secret"));
        assert!(doc.get_element_by_id("after").is_some());
    }

    #[test]
    fn document_script_warnings_identify_sources_without_logging_urls_or_code() {
        let log_scope = ScopedThreadLogDir::new_temp("document_script_sources");
        let limits = ResourceLimits::strict_for_tests();
        let html = concat!(
            "<script>const receiver = {}; receiver.missing();</script>",
            "<script src='/bundle.js?token=diagnostic-fixture#private-fragment'></script>",
            "<script>const present = 42; present();</script>",
            "<script>document.body.id = 'after-errors';</script>",
        );
        let mut document = parse_html(html, &limits).unwrap().document;
        let external_scripts = HashMap::from([(
            "/bundle.js?token=diagnostic-fixture#private-fragment".to_string(),
            "const value = undefined; value.hasOwnProperty('private-argument');".to_string(),
        )]);
        let (_, warnings) = execute_document_scripts_with_context(
            &mut document,
            true,
            &external_scripts,
            &HashMap::new(),
            320,
            240,
            "https://example.test/",
            None,
            None,
            &limits,
        );

        assert_eq!(warnings.len(), 3);
        assert!(warnings
            .iter()
            .all(|warning| warning.code == "SCRIPT_TYPE_ERROR"));
        assert!(warnings[0].message.starts_with("inline script #1:"));
        assert!(warnings[0].message.contains("receiver plain object"));
        assert!(warnings[0]
            .message
            .contains("host or prototype property missing"));
        let source_id = fnv1a_64(b"/bundle.js");
        assert!(warnings[1]
            .message
            .starts_with(&format!("external script #2 (source {source_id:016x}):")));
        assert!(warnings[1].message.contains("non-object value (undefined)"));
        assert!(warnings[2].message.starts_with("inline script #3:"));
        assert!(warnings[2].message.contains("binding type number"));
        assert!(document.get_element_by_id("after-errors").is_some());

        let log = std::fs::read_to_string(log_scope.path().join("medium.jsonl")).unwrap();
        for warning in &warnings {
            assert!(log.contains(&warning.message));
        }
        for private_value in [
            "/bundle.js",
            "diagnostic-fixture",
            "private-fragment",
            "private-argument",
        ] {
            assert!(!log.contains(private_value));
            assert!(warnings
                .iter()
                .all(|warning| !warning.message.contains(private_value)));
        }
    }

    #[test]
    fn fnv1a_64_is_deterministic_and_sensitive_to_changes() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        let h1 = fnv1a_64(b"lumen-engine");
        let h2 = fnv1a_64(b"lumen-engine");
        let h3 = fnv1a_64(b"Lumen-engine");
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }

    #[test]
    fn default_render_options_match_800x600_and_default_limits() {
        let opts = RenderOptions::default();
        assert_eq!(opts.width, 800);
        assert_eq!(opts.height, 600);
        assert_eq!(opts.limits, ResourceLimits::browsing());
    }

    #[test]
    fn validates_viewport_dimensions_before_pipeline_runs() {
        let _log_scope = ScopedThreadLogDir::new_temp("engine_dim_check");
        let zero_opts = RenderOptions {
            width: 0,
            height: 100,
            limits: ResourceLimits::strict_for_tests(),
        };
        let res_zero = render_html_to_png("<div>hi</div>", &zero_opts);
        let err_zero = res_zero.expect_err("zero width must fail");
        assert_eq!(err_zero.tier, ErrorTier::Medium);
        assert_eq!(err_zero.subsystem, Subsystem::Engine);

        let huge_opts = RenderOptions {
            width: 8192,
            height: 8192,
            limits: ResourceLimits::strict_for_tests(),
        };
        let res_huge = render_html_to_png("<div>hi</div>", &huge_opts);
        let err_huge = res_huge.expect_err("oversized dimensions must fail");
        assert_eq!(err_huge.code, LimitKind::FramebufferWidth.as_str());
    }

    #[test]
    fn renders_html_deterministically_and_collects_oversized_css_warnings() {
        let _log_scope = ScopedThreadLogDir::new_temp("engine_determinism");
        let html = concat!(
            "<!DOCTYPE html><html><head><style>",
            "html, body { margin: 0; padding: 0; background-color: #ffffff; }",
            ".box { width: 80px; height: 40px; background-color: #112233; }",
            "</style></head><body><div class=\"box\">Hi</div></body></html>"
        );
        let opts = RenderOptions {
            width: 200,
            height: 120,
            limits: ResourceLimits::default(),
        };
        let out_a = render_html_to_png(html, &opts).expect("first render");
        let out_b = render_html_to_png(html, &opts).expect("second render");

        assert_eq!(out_a.png_data, out_b.png_data);
        assert_eq!(fnv1a_64(&out_a.png_data), fnv1a_64(&out_b.png_data));
        assert_eq!(
            out_a.framebuffer.pixel(20, 20),
            Some([0x11, 0x22, 0x33, 255])
        );
        assert_eq!(out_a.framebuffer.pixel(150, 20), Some([255, 255, 255, 255]));
        assert!(out_a.metrics.dom_nodes > 0);
        assert!(out_a.metrics.layout_boxes > 0);
        assert!(out_a.metrics.display_items > 0);
        assert!(out_a.metrics.ipc_frame_bytes > 0);
        assert_eq!(out_a.metrics.png_bytes, out_a.png_data.len());

        let decoded = decode_png_basic(&out_a.png_data, &opts.limits).expect("decode png");
        assert_eq!(decoded, out_a.framebuffer);

        let css_limit_opts = RenderOptions {
            width: 120,
            height: 80,
            limits: ResourceLimits {
                max_css_bytes: 16,
                ..ResourceLimits::strict_for_tests()
            },
        };
        let html_big_css = concat!(
            "<style>body { background-color: #ff0000; color: #000000; }</style>",
            "<div style=\"width:8px;\"></div>"
        );
        let warned_res = render_html_to_png(html_big_css, &css_limit_opts);
        let warned = warned_res.expect("oversized stylesheet must warn without aborting render");
        assert!(warned
            .warnings
            .iter()
            .any(|w| w.code == LimitKind::CssBytes.as_str()));
    }

    #[test]
    fn navigator_session_blocks_remote_and_traversal_links_and_drives_headless_window() {
        let _log_scope = ScopedThreadLogDir::new_temp("navigator_session_basics");
        let opts = RenderOptions {
            width: 320,
            height: 200,
            limits: ResourceLimits::strict_for_tests(),
        };
        let mut session = NavigatorSession::new(opts);
        let page1 = r#"
            <!DOCTYPE html><html><head><style>
            html, body { margin: 0; padding: 0; background-color: #ffffff; }
            .btn { display: block; width: 120px; height: 40px; background-color: #22aa44; }
            .tall { height: 600px; background-color: #eeeeee; }
            </style></head><body>
              <a href="page2.html"><span class="btn">Next</span></a>
              <div class="tall"></div>
            </body></html>
        "#;
        let page2 = r#"
            <!DOCTYPE html><html><head><style>
            html, body { margin: 0; padding: 0; background-color: #123456; }
            </style></head><body><p>Page 2</p></body></html>
        "#;
        session.register_virtual_page("page2.html", page2);
        let initial = session
            .load_html_with_images(page1, HashMap::new())
            .expect("load page1")
            .clone();

        let mut win = HeadlessWindow::new(WindowConfig {
            title: "Test".to_string(),
            width: 320,
            height: 200,
            limits: opts.limits,
        })
        .expect("headless window");
        win.present(&initial.framebuffer).expect("initial present");

        win.push_events([
            WindowEvent::MouseMove { x: 20.0, y: 15.0 },
            WindowEvent::MouseDown {
                x: 20.0,
                y: 15.0,
                button: MouseButton::Left,
            },
        ]);
        let handled = session.drive_window(&mut win).expect("drive click");
        assert_eq!(handled, 2);
        assert_eq!(session.back_len(), 1);
        assert_eq!(
            win.last_framebuffer().and_then(|fb| fb.pixel(10, 10)),
            Some([0x12, 0x34, 0x56, 255])
        );

        win.push_event(WindowEvent::NavigateBack);
        let _ = session.drive_window(&mut win).expect("drive back");
        assert_eq!(session.forward_len(), 1);
        assert_eq!(
            win.last_framebuffer().and_then(|fb| fb.pixel(20, 15)),
            Some([0x22, 0xaa, 0x44, 255])
        );

        // Blocked unsafe/unsupported scheme check.
        let blocked_html = r#"<html><body style="margin:0"><a href="javascript:alert(1)"><div style="width:100px;height:50px">x</div></a></body></html>"#;
        session
            .load_html_with_images(blocked_html, HashMap::new())
            .expect("load blocked test");
        let click_err = session
            .handle_click(10.0, 10.0)
            .expect_err("must block javascript: scheme");
        assert_eq!(click_err.code, "NAVIGATION_SCHEME_BLOCKED");
    }

    #[test]
    fn session_tracks_active_cancellation_token_and_loads_local_external_css() {
        let _log_scope = ScopedThreadLogDir::new_temp("session_cancel_and_local_css");
        let opts = RenderOptions {
            width: 200,
            height: 120,
            limits: ResourceLimits::strict_for_tests(),
        };
        let mut session = NavigatorSession::new(opts);
        let first_tok = session.active_cancellation_token();
        assert!(!first_tok.is_cancelled());
        session.cancel_active_loads();
        assert!(first_tok.is_cancelled());

        let pre_cancelled = CancellationToken::new();
        pre_cancelled.cancel();
        let cancelled_err = session
            .load_url_with_cancel("http://127.0.0.1:9/never", &pre_cancelled)
            .expect_err("pre-cancelled token must abort immediately");
        assert_eq!(cancelled_err.code, "FETCH_CANCELLED");

        let second_tok = session.active_cancellation_token();
        assert!(second_tok.is_cancelled());

        // Local file load must resolve relative <link rel="stylesheet"> while ignoring parent escape.
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "lumen_local_css_test_{}_{}",
            std::process::id(),
            stamp
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::fs::write(
            dir.join("theme.css"),
            "html, body { margin: 0; background-color: #228855; }",
        )
        .expect("write theme.css");
        let html_path = dir.join("index.html");
        std::fs::write(
            &html_path,
            "<!DOCTYPE html><html><head><link rel=\"stylesheet\" href=\"theme.css\"></head><body>Hi</body></html>",
        )
        .expect("write index.html");

        let out = session.load_file(&html_path).expect("load local html+css");
        assert_eq!(
            out.framebuffer.pixel(150, 80),
            Some([0x22, 0x88, 0x55, 255])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
