#![forbid(unsafe_code)]

//! Bounded subresource loading (`<link rel="stylesheet">` and `<img>`) over local files and
//! `HostToNet`/`NetToHost` IPC framing with strict origin scheme enforcement.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use lumen_css::{parse_stylesheet_with_media, MediaContext};
use lumen_dom::{Document, ScriptSource, StylesheetSource};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_html::parse_html;
use lumen_image::decode_image;
use lumen_ipc::{os_ipc_pair, HostToNet, IpcChannel, NetToHost, OsIpcChannel, OsIpcPair};
use lumen_layout::{LayoutImage, ViewportScroll};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use lumen_net::{
    validate_cors_access, CancellationToken, HttpClient, HttpResponse, ParsedUrl, UrlScheme,
};
use lumen_script::{FetchResolver, ScriptFetchResponse};

use crate::{
    location_href_for_url, origin_for_url, render_document_pipeline_with_all_assets, RenderOptions,
    RenderOutput,
};

struct LoadedSubresources {
    external_stylesheets: HashMap<String, String>,
    external_scripts: HashMap<String, String>,
    images: HashMap<String, LayoutImage>,
    web_fonts: HashMap<String, Vec<u8>>,
    warnings: Vec<LumenError>,
}

impl LoadedSubresources {
    fn new() -> Self {
        Self {
            external_stylesheets: HashMap::new(),
            external_scripts: HashMap::new(),
            images: HashMap::new(),
            web_fonts: HashMap::new(),
            warnings: Vec::new(),
        }
    }
}

pub(crate) struct LoadedPageAssets {
    pub(crate) label: String,
    pub(crate) base_url: Option<ParsedUrl>,
    pub(crate) file_path: Option<PathBuf>,
    pub(crate) base_dir: Option<PathBuf>,
    pub(crate) html: String,
    pub(crate) external_stylesheets: HashMap<String, String>,
    pub(crate) external_scripts: HashMap<String, String>,
    pub(crate) images: HashMap<String, LayoutImage>,
    pub(crate) web_fonts: HashMap<String, Vec<u8>>,
    pub(crate) subresource_warnings: Vec<LumenError>,
}

/// Fetches an HTTP, HTTPS, or `file://` URL (including external CSS stylesheets, scripts,
/// `@font-face` web fonts, and images) and renders it into a deterministic RGBA8 framebuffer
/// and PNG byte stream.
pub fn render_url_to_png(url: &str, options: &RenderOptions) -> Result<RenderOutput, LumenError> {
    let parsed = ParsedUrl::parse(url, &options.limits)?;
    let mut request_id = 1u64;
    let cancel = CancellationToken::new();
    let assets = load_assets_for_parsed_url(&parsed, None, &cancel, &mut request_id, options)?;
    let origin = origin_for_url(assets.base_url.as_ref());
    let location_href = location_href_for_url(assets.base_url.as_ref());
    let (output, _doc) = render_document_pipeline_with_all_assets(
        &assets.html,
        &assets.external_stylesheets,
        &assets.external_scripts,
        &assets.images,
        &assets.web_fonts,
        &assets.subresource_warnings,
        ViewportScroll::default(),
        Some(origin.as_str()),
        Some(location_href),
        options,
        true,
    )?;
    Ok(output)
}

pub(crate) fn load_assets_for_parsed_url(
    url: &ParsedUrl,
    root_dir: Option<&Path>,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
) -> Result<LoadedPageAssets, LumenError> {
    if cancel.is_cancelled() {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "FETCH_CANCELLED",
            "navigation request cancelled before start",
        ));
    }

    match url.scheme() {
        UrlScheme::File => {
            crate::sandbox::enforce_sandbox_filesystem_access("file:// URL resolution")?;
            let Some(file_path) = url.to_file_path() else {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Engine,
                    "INVALID_LOCAL_PATH",
                    "cannot convert file:// URL to local path",
                ));
            };
            load_assets_from_local_path(&file_path, root_dir, cancel, next_request_id, options)
        }
        UrlScheme::Http | UrlScheme::Https => {
            let req_id = allocate_request_id(next_request_id);
            let resp = fetch_url_via_ipc(req_id, url, Some(cancel), &options.limits)?;
            if resp.status >= 400 {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    "HTTP_ERROR_STATUS",
                    format!("HTTP request failed with status {}", resp.status),
                ));
            }
            if let Err(violation) = check_limit(
                LimitKind::HtmlBytes,
                resp.body.len(),
                options.limits.max_html_bytes,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Html,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }

            let html = decode_utf8_html(&resp.body);
            let final_url = resp.final_url;
            let loaded =
                load_network_subresources(&html, &final_url, cancel, next_request_id, options)?;
            let label = format_url_label(&final_url);

            Ok(LoadedPageAssets {
                label,
                base_url: Some(final_url),
                file_path: None,
                base_dir: None,
                html,
                external_stylesheets: loaded.external_stylesheets,
                external_scripts: loaded.external_scripts,
                images: loaded.images,
                web_fonts: loaded.web_fonts,
                subresource_warnings: loaded.warnings,
            })
        }
    }
}

pub(crate) fn load_assets_from_local_path(
    path: &Path,
    root_dir: Option<&Path>,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
) -> Result<LoadedPageAssets, LumenError> {
    crate::sandbox::enforce_sandbox_filesystem_access("local file read")?;
    let canonical = resolve_readable_file(path)?;
    if let Some(root) = root_dir {
        if let Ok(canon_root) = fs::canonicalize(root) {
            if !canonical.starts_with(&canon_root) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Engine,
                    "PATH_TRAVERSAL_BLOCKED",
                    "local file reference escapes allowed root directory",
                ));
            }
        }
    }

    let meta = fs::metadata(&canonical).map_err(|err| {
        record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "FILE_READ_FAILED",
            format!("failed to inspect HTML file: {err}"),
        )
    })?;
    if meta.len() as usize > options.limits.max_html_bytes {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Html,
            LimitKind::HtmlBytes.as_str(),
            format!(
                "HTML file size {} exceeds max_html_bytes {}",
                meta.len(),
                options.limits.max_html_bytes
            ),
        ));
    }

    let html = fs::read_to_string(&canonical).map_err(|err| {
        record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "FILE_READ_FAILED",
            format!("failed to read HTML file: {err}"),
        )
    })?;
    let base_dir = canonical.parent().map(Path::to_path_buf);
    let effective_root = root_dir.or(base_dir.as_deref());
    let loaded = load_local_subresources(
        &html,
        base_dir.as_deref(),
        effective_root,
        cancel,
        next_request_id,
        options,
    )?;
    let label = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("local.html")
        .to_string();

    Ok(LoadedPageAssets {
        label,
        base_url: None,
        file_path: Some(canonical),
        base_dir,
        html,
        external_stylesheets: loaded.external_stylesheets,
        external_scripts: loaded.external_scripts,
        images: loaded.images,
        web_fonts: loaded.web_fonts,
        subresource_warnings: loaded.warnings,
    })
}

thread_local! {
    static NET_IPC_CACHE: RefCell<Option<(ResourceLimits, OsIpcPair<HostToNet, NetToHost>)>> =
        const { RefCell::new(None) };
}

fn with_net_os_ipc_pair<T>(
    limits: ResourceLimits,
    f: impl FnOnce(
        &OsIpcChannel<HostToNet, NetToHost>,
        &OsIpcChannel<NetToHost, HostToNet>,
    ) -> Result<T, LumenError>,
) -> Result<T, LumenError> {
    let cached = NET_IPC_CACHE.with(|cell| cell.borrow_mut().take());
    let (host, net) = match cached {
        Some((cached_limits, pair)) if cached_limits == limits => pair,
        _ => os_ipc_pair::<HostToNet, NetToHost>(limits)?,
    };
    let result = f(&host, &net);
    if result.is_ok() {
        NET_IPC_CACHE.with(|cell| {
            *cell.borrow_mut() = Some((limits, (host, net)));
        });
    }
    result
}

/// Executes an HTTP/HTTPS fetch across `HostToNet` / `NetToHost` OS IPC framing, preserving
/// cancellation propagation and per-chunk frame size bounds.
pub(crate) fn fetch_url_via_ipc(
    request_id: u64,
    url: &ParsedUrl,
    cancel: Option<&CancellationToken>,
    limits: &ResourceLimits,
) -> Result<HttpResponse, LumenError> {
    crate::sandbox::enforce_sandbox_network_access("HTTP/HTTPS network fetch")?;
    with_net_os_ipc_pair(*limits, |host, net| {
        fetch_url_over_channel(host, net, request_id, url, cancel, limits)
    })
}

fn fetch_url_over_channel(
    host: &OsIpcChannel<HostToNet, NetToHost>,
    net: &OsIpcChannel<NetToHost, HostToNet>,
    request_id: u64,
    url: &ParsedUrl,
    cancel: Option<&CancellationToken>,
    limits: &ResourceLimits,
) -> Result<HttpResponse, LumenError> {
    host.send(&HostToNet::Fetch {
        request_id,
        url: url.as_str().to_string(),
    })?;

    let (req_id, req_url_str) = match net.recv()? {
        HostToNet::Fetch { request_id, url } => (request_id, url),
        HostToNet::CancelFetch { .. } => {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "FETCH_CANCELLED",
                "fetch cancelled before network dispatch",
            ));
        }
    };

    if cancel.is_some_and(CancellationToken::is_cancelled) {
        let _ = host.send(&HostToNet::CancelFetch { request_id: req_id });
        let _ = net.try_recv();
        let err = record(
            ErrorTier::Medium,
            Subsystem::Net,
            "FETCH_CANCELLED",
            "fetch cancelled by host",
        );
        let _ = net.send(&NetToHost::FetchError {
            request_id: req_id,
            tier: err.tier,
            code: err.code.to_string(),
            message: err.message.clone(),
        });
        let _ = host.try_recv();
        return Err(err);
    }

    let parsed = ParsedUrl::parse(&req_url_str, limits)?;
    let response = match HttpClient::new(*limits).get_parsed(&parsed, cancel) {
        Ok(resp) => resp,
        Err(err) => {
            let _ = net.send(&NetToHost::FetchError {
                request_id: req_id,
                tier: err.tier,
                code: err.code.to_string(),
                message: err.message.clone(),
            });
            let _ = host.try_recv();
            return Err(err);
        }
    };

    if let Err(violation) = check_limit(
        LimitKind::HttpBodyBytes,
        response.body.len(),
        limits.max_http_body_bytes,
    ) {
        let err = record(
            ErrorTier::Medium,
            Subsystem::Net,
            violation.kind.as_str(),
            violation.to_string(),
        );
        let _ = net.send(&NetToHost::FetchError {
            request_id: req_id,
            tier: err.tier,
            code: err.code.to_string(),
            message: err.message.clone(),
        });
        let _ = host.try_recv();
        return Err(err);
    }

    let max_chunk = limits
        .max_ipc_frame_bytes
        .saturating_sub(32)
        .clamp(1, 256 * 1024);
    let mut reassembled = Vec::with_capacity(response.body.len());

    for chunk in response.body.chunks(max_chunk) {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = host.send(&HostToNet::CancelFetch { request_id: req_id });
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "FETCH_CANCELLED",
                "fetch cancelled while streaming IPC chunks",
            ));
        }
        net.send(&NetToHost::ResponseChunk {
            request_id: req_id,
            data: chunk.to_vec(),
        })?;
        match host.recv()? {
            NetToHost::ResponseChunk { data, .. } => reassembled.extend_from_slice(&data),
            NetToHost::FetchError {
                tier,
                code,
                message,
                ..
            } => {
                return Err(record(
                    tier,
                    Subsystem::Net,
                    "IPC_NET_ERROR",
                    format!("{code}: {message}"),
                ));
            }
            NetToHost::ResponseEnd { .. } => break,
        }
    }

    net.send(&NetToHost::ResponseEnd {
        request_id: req_id,
        status: response.status,
    })?;
    match host.recv()? {
        NetToHost::ResponseEnd { status, .. } => Ok(HttpResponse {
            final_url: response.final_url,
            status,
            headers: response.headers,
            body: reassembled,
        }),
        NetToHost::FetchError {
            tier,
            code,
            message,
            ..
        } => Err(record(
            tier,
            Subsystem::Net,
            "IPC_NET_ERROR",
            format!("{code}: {message}"),
        )),
        NetToHost::ResponseChunk { .. } => Err(record(
            ErrorTier::High,
            Subsystem::Ipc,
            "UNEXPECTED_IPC_MESSAGE",
            "expected ResponseEnd from network endpoint",
        )),
    }
}

pub(crate) fn live_cors_fetch_via_ipc(
    request_id: u64,
    document_origin: &str,
    target_url: &ParsedUrl,
    cancel: Option<&CancellationToken>,
    limits: &ResourceLimits,
) -> Result<ScriptFetchResponse, LumenError> {
    crate::sandbox::enforce_sandbox_network_access("fetch() HTTP/HTTPS network request")?;
    let resp = fetch_url_via_ipc(request_id, target_url, cancel, limits)?;
    validate_cors_access(document_origin, &resp)?;
    Ok(ScriptFetchResponse {
        status: resp.status,
        headers: resp.headers,
        body: decode_utf8_html(&resp.body),
    })
}

pub(crate) fn build_fetch_resolver(
    default_origin: String,
    base_url_str: String,
    limits: ResourceLimits,
) -> FetchResolver {
    let req_seq = Arc::new(AtomicU64::new(10_000));
    Arc::new(move |doc_origin: &str, raw_url: &str| {
        crate::sandbox::enforce_sandbox_network_access("script fetch() network request")?;
        let trimmed = raw_url.trim();
        let target = if has_http_scheme(trimmed) {
            ParsedUrl::parse(trimmed, &limits)?
        } else if has_http_scheme(&base_url_str) {
            let base = ParsedUrl::parse(&base_url_str, &limits)?;
            base.resolve(trimmed, &limits)?
        } else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "CORS_ORIGIN_DENIED",
                "relative fetch() URL requires an http:// or https:// document origin",
            ));
        };
        let effective_origin = if doc_origin.trim().is_empty() {
            default_origin.as_str()
        } else {
            doc_origin
        };
        let req_id = req_seq.fetch_add(1, Ordering::Relaxed);
        live_cors_fetch_via_ipc(req_id, effective_origin, &target, None, &limits)
    })
}

fn collect_font_face_srcs(
    doc: &Document,
    external_stylesheets: &HashMap<String, String>,
    options: &RenderOptions,
    warnings: &mut Vec<LumenError>,
) -> Vec<String> {
    let media = MediaContext::new(options.width, options.height);
    let mut srcs = Vec::new();
    let mut seen = HashSet::new();
    for source in doc.collect_stylesheet_sources() {
        let css_opt = match source {
            StylesheetSource::Inline(css) => Some(css),
            StylesheetSource::ExternalHref(href) => external_stylesheets.get(&href).cloned(),
        };
        let Some(css) = css_opt else {
            continue;
        };
        match parse_stylesheet_with_media(&css, &media, &options.limits) {
            Ok(sheet) => {
                for face in sheet.font_faces {
                    let s = face.src_url.trim().to_owned();
                    if !s.is_empty()
                        && !s.to_ascii_lowercase().starts_with("data:")
                        && seen.insert(s.clone())
                    {
                        srcs.push(s);
                    }
                }
            }
            Err(err) => warnings.push(err),
        }
    }
    srcs
}

#[allow(clippy::too_many_arguments)]
fn fetch_limited_network_bytes(
    base_url: &ParsedUrl,
    raw_ref: &str,
    subsystem: Subsystem,
    limit_kind: LimitKind,
    max_bytes: usize,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
    warnings: &mut Vec<LumenError>,
) -> Result<Option<Vec<u8>>, LumenError> {
    let target = match base_url.resolve(raw_ref, &options.limits) {
        Ok(url) => url,
        Err(err) => {
            warnings.push(err);
            return Ok(None);
        }
    };
    if matches!(target.scheme(), UrlScheme::File) {
        if let Err(err) = base_url.validate_subresource_access(&target) {
            warnings.push(err);
        }
        return Ok(None);
    }
    let req_id = allocate_request_id(next_request_id);
    match fetch_url_via_ipc(req_id, &target, Some(cancel), &options.limits) {
        Ok(resp) => {
            if !(200..300).contains(&resp.status) {
                warnings.push(record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    "SUBRESOURCE_HTTP_STATUS",
                    format!("subresource fetch returned HTTP status {}", resp.status),
                ));
                return Ok(None);
            }
            if let Err(violation) = check_limit(limit_kind, resp.body.len(), max_bytes) {
                warnings.push(record(
                    ErrorTier::Medium,
                    subsystem,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
                return Ok(None);
            }
            Ok(Some(resp.body))
        }
        Err(err) => {
            if err.code == "FETCH_CANCELLED" {
                Err(err)
            } else {
                warnings.push(err);
                Ok(None)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn read_limited_local_bytes(
    base: &Path,
    root_dir: Option<&Path>,
    raw_ref: &str,
    subsystem: Subsystem,
    limit_kind: LimitKind,
    max_bytes: usize,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
    warnings: &mut Vec<LumenError>,
) -> Result<Option<Vec<u8>>, LumenError> {
    let lower = raw_ref.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let Ok(target) = ParsedUrl::parse(raw_ref, &options.limits) else {
            return Ok(None);
        };
        let req_id = allocate_request_id(next_request_id);
        return match fetch_url_via_ipc(req_id, &target, Some(cancel), &options.limits) {
            Ok(resp) if (200..300).contains(&resp.status) => {
                if let Err(violation) = check_limit(limit_kind, resp.body.len(), max_bytes) {
                    warnings.push(record(
                        ErrorTier::Medium,
                        subsystem,
                        violation.kind.as_str(),
                        violation.to_string(),
                    ));
                    Ok(None)
                } else {
                    Ok(Some(resp.body))
                }
            }
            Ok(_) => Ok(None),
            Err(err) => {
                if err.code == "FETCH_CANCELLED" {
                    Err(err)
                } else {
                    warnings.push(err);
                    Ok(None)
                }
            }
        };
    }
    let Ok(resolved) = resolve_safe_local_path(base, root_dir, raw_ref) else {
        return Ok(None);
    };
    let Ok(meta) = fs::metadata(&resolved) else {
        warnings.push(record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "SUBRESOURCE_READ_FAILED",
            "failed to inspect local subresource file",
        ));
        return Ok(None);
    };
    if let Err(violation) = check_limit(limit_kind, meta.len() as usize, max_bytes) {
        warnings.push(record(
            ErrorTier::Medium,
            subsystem,
            violation.kind.as_str(),
            violation.to_string(),
        ));
        return Ok(None);
    }
    match fs::read(&resolved) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(_) => {
            warnings.push(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "SUBRESOURCE_READ_FAILED",
                "failed to read local subresource file",
            ));
            Ok(None)
        }
    }
}

fn load_network_subresources(
    html: &str,
    base_url: &ParsedUrl,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
) -> Result<LoadedSubresources, LumenError> {
    let mut loaded = LoadedSubresources::new();
    let Ok(parsed) = parse_html(html, &options.limits) else {
        return Ok(loaded);
    };

    let mut subresource_count = 0usize;
    let mut seen_css = HashSet::new();

    for source in &parsed.stylesheet_sources {
        let StylesheetSource::ExternalHref(href) = source else {
            continue;
        };
        if cancel.is_cancelled() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "FETCH_CANCELLED",
                "subresource stylesheet loading cancelled",
            ));
        }
        if !seen_css.insert(href.clone()) {
            continue;
        }
        if !consume_subresource_slot(
            &mut subresource_count,
            &options.limits,
            &mut loaded.warnings,
        ) {
            return Ok(loaded);
        }
        if let Some(bytes) = fetch_limited_network_bytes(
            base_url,
            href,
            Subsystem::Css,
            LimitKind::CssBytes,
            options.limits.max_css_bytes,
            cancel,
            next_request_id,
            options,
            &mut loaded.warnings,
        )? {
            loaded
                .external_stylesheets
                .insert(href.clone(), decode_utf8_html(&bytes));
        }
    }

    let mut script_count = 0usize;
    let mut seen_scripts = HashSet::new();
    for source in parsed.document.collect_script_sources() {
        let ScriptSource::External(src) = source else {
            continue;
        };
        if !seen_scripts.insert(src.clone()) {
            continue;
        }
        if let Err(violation) = check_limit(
            LimitKind::ExternalScripts,
            script_count.saturating_add(1),
            options.limits.max_external_scripts,
        ) {
            loaded.warnings.push(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                violation.kind.as_str(),
                violation.to_string(),
            ));
            break;
        }
        if !consume_subresource_slot(
            &mut subresource_count,
            &options.limits,
            &mut loaded.warnings,
        ) {
            return Ok(loaded);
        }
        if let Some(bytes) = fetch_limited_network_bytes(
            base_url,
            &src,
            Subsystem::Script,
            LimitKind::ScriptBytes,
            options.limits.max_script_bytes,
            cancel,
            next_request_id,
            options,
            &mut loaded.warnings,
        )? {
            loaded
                .external_scripts
                .insert(src, decode_utf8_html(&bytes));
            script_count += 1;
        }
    }

    let font_srcs = collect_font_face_srcs(
        &parsed.document,
        &loaded.external_stylesheets,
        options,
        &mut loaded.warnings,
    );
    let mut font_count = 0usize;
    for src in font_srcs {
        if let Err(violation) = check_limit(
            LimitKind::WebFonts,
            font_count.saturating_add(1),
            options.limits.max_web_fonts,
        ) {
            loaded.warnings.push(record(
                ErrorTier::Medium,
                Subsystem::Font,
                violation.kind.as_str(),
                violation.to_string(),
            ));
            break;
        }
        if !consume_subresource_slot(
            &mut subresource_count,
            &options.limits,
            &mut loaded.warnings,
        ) {
            return Ok(loaded);
        }
        if let Some(bytes) = fetch_limited_network_bytes(
            base_url,
            &src,
            Subsystem::Font,
            LimitKind::FontBytes,
            options.limits.max_font_bytes,
            cancel,
            next_request_id,
            options,
            &mut loaded.warnings,
        )? {
            loaded.web_fonts.insert(src, bytes);
            font_count += 1;
        }
    }

    let mut image_count = 0usize;
    for src in parsed.document.collect_image_srcs() {
        if cancel.is_cancelled() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "FETCH_CANCELLED",
                "subresource image loading cancelled",
            ));
        }
        if loaded.images.contains_key(&src) {
            continue;
        }
        if let Err(violation) = check_limit(
            LimitKind::ImagesPerDocument,
            image_count.saturating_add(1),
            options.limits.max_images_per_document,
        ) {
            loaded.warnings.push(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                violation.kind.as_str(),
                violation.to_string(),
            ));
            break;
        }
        if !consume_subresource_slot(
            &mut subresource_count,
            &options.limits,
            &mut loaded.warnings,
        ) {
            break;
        }

        if let Some(bytes) = fetch_limited_network_bytes(
            base_url,
            &src,
            Subsystem::Image,
            LimitKind::ImageBytes,
            options.limits.max_image_bytes,
            cancel,
            next_request_id,
            options,
            &mut loaded.warnings,
        )? {
            match decode_image(&bytes, &options.limits) {
                Ok(decoded) => {
                    loaded.images.insert(
                        src,
                        LayoutImage {
                            width: decoded.width,
                            height: decoded.height,
                            rgba_pixels: decoded.rgba_pixels,
                        },
                    );
                    image_count += 1;
                }
                Err(err) => loaded.warnings.push(err),
            }
        }
    }

    Ok(loaded)
}

fn load_local_subresources(
    html: &str,
    base_dir: Option<&Path>,
    root_dir: Option<&Path>,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
) -> Result<LoadedSubresources, LumenError> {
    let mut loaded = LoadedSubresources::new();
    let Some(base) = base_dir else {
        return Ok(loaded);
    };
    let Ok(parsed) = parse_html(html, &options.limits) else {
        return Ok(loaded);
    };

    let mut subresource_count = 0usize;
    let mut seen_css = HashSet::new();

    for source in &parsed.stylesheet_sources {
        let StylesheetSource::ExternalHref(href) = source else {
            continue;
        };
        if cancel.is_cancelled() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "FETCH_CANCELLED",
                "local stylesheet loading cancelled",
            ));
        }
        if !seen_css.insert(href.clone()) {
            continue;
        }
        if !consume_subresource_slot(
            &mut subresource_count,
            &options.limits,
            &mut loaded.warnings,
        ) {
            return Ok(loaded);
        }
        if let Some(bytes) = read_limited_local_bytes(
            base,
            root_dir,
            href,
            Subsystem::Css,
            LimitKind::CssBytes,
            options.limits.max_css_bytes,
            cancel,
            next_request_id,
            options,
            &mut loaded.warnings,
        )? {
            loaded
                .external_stylesheets
                .insert(href.clone(), decode_utf8_html(&bytes));
        }
    }

    let mut script_count = 0usize;
    let mut seen_scripts = HashSet::new();
    for source in parsed.document.collect_script_sources() {
        let ScriptSource::External(src) = source else {
            continue;
        };
        if !seen_scripts.insert(src.clone()) {
            continue;
        }
        if let Err(violation) = check_limit(
            LimitKind::ExternalScripts,
            script_count.saturating_add(1),
            options.limits.max_external_scripts,
        ) {
            loaded.warnings.push(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                violation.kind.as_str(),
                violation.to_string(),
            ));
            break;
        }
        if !consume_subresource_slot(
            &mut subresource_count,
            &options.limits,
            &mut loaded.warnings,
        ) {
            return Ok(loaded);
        }
        if let Some(bytes) = read_limited_local_bytes(
            base,
            root_dir,
            &src,
            Subsystem::Script,
            LimitKind::ScriptBytes,
            options.limits.max_script_bytes,
            cancel,
            next_request_id,
            options,
            &mut loaded.warnings,
        )? {
            loaded
                .external_scripts
                .insert(src, decode_utf8_html(&bytes));
            script_count += 1;
        }
    }

    let font_srcs = collect_font_face_srcs(
        &parsed.document,
        &loaded.external_stylesheets,
        options,
        &mut loaded.warnings,
    );
    let mut font_count = 0usize;
    for src in font_srcs {
        if let Err(violation) = check_limit(
            LimitKind::WebFonts,
            font_count.saturating_add(1),
            options.limits.max_web_fonts,
        ) {
            loaded.warnings.push(record(
                ErrorTier::Medium,
                Subsystem::Font,
                violation.kind.as_str(),
                violation.to_string(),
            ));
            break;
        }
        if !consume_subresource_slot(
            &mut subresource_count,
            &options.limits,
            &mut loaded.warnings,
        ) {
            return Ok(loaded);
        }
        if let Some(bytes) = read_limited_local_bytes(
            base,
            root_dir,
            &src,
            Subsystem::Font,
            LimitKind::FontBytes,
            options.limits.max_font_bytes,
            cancel,
            next_request_id,
            options,
            &mut loaded.warnings,
        )? {
            loaded.web_fonts.insert(src, bytes);
            font_count += 1;
        }
    }

    let mut image_count = 0usize;
    for src_trimmed in parsed.document.collect_image_srcs() {
        if cancel.is_cancelled() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "FETCH_CANCELLED",
                "local image loading cancelled",
            ));
        }
        if loaded.images.contains_key(&src_trimmed) {
            continue;
        }
        if let Err(violation) = check_limit(
            LimitKind::ImagesPerDocument,
            image_count.saturating_add(1),
            options.limits.max_images_per_document,
        ) {
            loaded.warnings.push(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                violation.kind.as_str(),
                violation.to_string(),
            ));
            break;
        }
        if !consume_subresource_slot(
            &mut subresource_count,
            &options.limits,
            &mut loaded.warnings,
        ) {
            break;
        }
        if let Some(bytes) = read_limited_local_bytes(
            base,
            root_dir,
            &src_trimmed,
            Subsystem::Image,
            LimitKind::ImageBytes,
            options.limits.max_image_bytes,
            cancel,
            next_request_id,
            options,
            &mut loaded.warnings,
        )? {
            if let Ok(decoded) = decode_image(&bytes, &options.limits) {
                loaded.images.insert(
                    src_trimmed,
                    LayoutImage {
                        width: decoded.width,
                        height: decoded.height,
                        rgba_pixels: decoded.rgba_pixels,
                    },
                );
                image_count += 1;
            }
        }
    }

    Ok(loaded)
}

fn consume_subresource_slot(
    count: &mut usize,
    limits: &ResourceLimits,
    warnings: &mut Vec<LumenError>,
) -> bool {
    let next = count.saturating_add(1);
    if let Err(violation) = check_limit(
        LimitKind::SubresourcesPerDocument,
        next,
        limits.max_subresources_per_document,
    ) {
        warnings.push(record(
            ErrorTier::Medium,
            Subsystem::Engine,
            violation.kind.as_str(),
            violation.to_string(),
        ));
        return false;
    }
    *count = next;
    true
}

fn allocate_request_id(counter: &mut u64) -> u64 {
    let id = *counter;
    *counter = counter.saturating_add(1);
    id
}

fn decode_utf8_html(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn format_url_label(url: &ParsedUrl) -> String {
    match url.effective_port() {
        Some(port) if Some(port) != url.scheme().default_port() => {
            format!("{}:{port}{}", url.host(), url.path())
        }
        _ => format!("{}{}", url.host(), url.path()),
    }
}

pub(crate) fn resolve_readable_file(path: &Path) -> Result<PathBuf, LumenError> {
    fs::canonicalize(path).map_err(|err| {
        record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "FILE_NOT_FOUND",
            format!("cannot resolve local HTML path: {err}"),
        )
    })
}

pub(crate) fn resolve_safe_local_path(
    base_dir: &Path,
    root_dir: Option<&Path>,
    raw_rel: &str,
) -> Result<PathBuf, LumenError> {
    let clean = raw_rel.split(['#', '?']).next().unwrap_or("").trim();
    if clean.is_empty() || has_non_http_blocked_scheme(clean) || has_http_scheme(clean) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "INVALID_LOCAL_PATH",
            "empty or unsupported target path",
        ));
    }

    let rel_path = Path::new(clean);
    if rel_path.is_absolute() {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "PATH_TRAVERSAL_BLOCKED",
            "absolute path reference blocked in local navigation",
        ));
    }

    for comp in rel_path.components() {
        if matches!(comp, Component::Prefix(_) | Component::RootDir) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "PATH_TRAVERSAL_BLOCKED",
                "invalid path prefix blocked in local navigation",
            ));
        }
    }

    let joined = base_dir.join(rel_path);
    let canonical = fs::canonicalize(&joined).map_err(|err| {
        record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "ASSET_NOT_FOUND",
            format!("cannot resolve local asset: {err}"),
        )
    })?;

    if let Some(root) = root_dir {
        if let Ok(canon_root) = fs::canonicalize(root) {
            if !canonical.starts_with(&canon_root) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Engine,
                    "PATH_TRAVERSAL_BLOCKED",
                    "relative path escapes allowed document root directory",
                ));
            }
        }
    }

    Ok(canonical)
}

pub(crate) fn has_http_scheme(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub(crate) fn has_non_http_blocked_scheme(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("ftp:")
        || lower.starts_with("mailto:")
        || lower.starts_with("about:")
        || lower.starts_with("blob:")
}
