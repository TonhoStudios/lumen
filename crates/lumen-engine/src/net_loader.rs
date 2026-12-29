#![forbid(unsafe_code)]

//! Bounded subresource loading (`<link rel="stylesheet">` and `<img>`) over local files and
//! `HostToNet`/`NetToHost` IPC framing with strict origin scheme enforcement.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use lumen_css::{parse_stylesheet_with_media, MediaContext};
use lumen_dom::{Document, NodeId, ScriptSource, StylesheetSource};
use lumen_error::{record, report_error, ErrorTier, LumenError, Subsystem};
use lumen_html::{parse_html, parse_html_with_scripting};
use lumen_image::decode_image_reserved;
use lumen_ipc::{
    os_ipc_pair, FetchReferrer, HostToNet, IpcChannel, NetToHost, OsIpcChannel, OsIpcPair,
};
use lumen_layout::{LayoutImage, LayoutInteractionState, ViewportScroll};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use lumen_net::identity::{fetch_metadata_headers, fetch_site, FetchDestination};
use lumen_net::referrer::{Referrer, ReferrerPolicy};
use lumen_net::{
    is_forbidden_request_header, requires_cors_preflight, validate_cors_access,
    validate_cors_preflight, CancellationToken, CookieJar, HttpCache, HttpClient, HttpMethod,
    HttpRequestOptions, HttpResponse, ParsedUrl, UrlScheme,
};
use lumen_script::{
    CookieReadFn, CookieWriteFn, FetchResolver, ScriptFetchKind, ScriptFetchRequest,
    ScriptFetchResponse, ScriptReferrer,
};

use crate::css_urls::rebase_css_urls;
use crate::{location_href_for_url, origin_for_url, RenderOptions, RenderOutput};

mod live_images;
pub(crate) use live_images::{FrameImages, ImageState};

/// What the loader does with the images it downloads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ImageMode {
    /// Decode them in this process, for a page rendered here.
    #[default]
    Decode,
    /// Keep the encoded bytes for a sandboxed content process to decode, so this process never
    /// parses untrusted image formats.
    KeepEncoded,
}

struct LoadedSubresources {
    image_mode: ImageMode,
    encoded_images: Vec<(String, Vec<u8>)>,
    image_state: ImageState,
    external_stylesheets: HashMap<String, String>,
    external_scripts: HashMap<String, String>,
    images: HashMap<String, LayoutImage>,
    web_fonts: HashMap<String, Vec<u8>>,
    warnings: Vec<LumenError>,
}

impl LoadedSubresources {
    fn new(image_mode: ImageMode) -> Self {
        Self {
            image_mode,
            encoded_images: Vec::new(),
            image_state: ImageState::default(),
            external_stylesheets: HashMap::new(),
            external_scripts: HashMap::new(),
            images: HashMap::new(),
            web_fonts: HashMap::new(),
            warnings: Vec::new(),
        }
    }
}

pub(crate) struct LoadedPageAssets {
    pub(crate) image_state: ImageState,
    pub(crate) label: String,
    pub(crate) base_url: Option<ParsedUrl>,
    pub(crate) file_path: Option<PathBuf>,
    pub(crate) base_dir: Option<PathBuf>,
    pub(crate) html: String,
    pub(crate) external_stylesheets: HashMap<String, String>,
    pub(crate) external_scripts: HashMap<String, String>,
    pub(crate) images: HashMap<String, LayoutImage>,
    /// Images kept encoded under [`ImageMode::KeepEncoded`], in the order they were found.
    pub(crate) encoded_images: Vec<(String, Vec<u8>)>,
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
    let cookie_jar = Arc::new(Mutex::new(CookieJar::new()));
    let http_cache = Arc::new(Mutex::new(HttpCache::new()));
    let mut assets = load_assets_for_parsed_url_with_cookies(
        &parsed,
        NavigationRequest::default(),
        None,
        &cancel,
        &mut request_id,
        options,
        Some(&cookie_jar),
    )?;
    let origin = origin_for_url(assets.base_url.as_ref());
    let location_href = location_href_for_url(assets.base_url.as_ref());
    let css_state = lumen_css::InteractionState {
        viewport: MediaContext::new(options.width, options.height),
        ..lumen_css::InteractionState::default()
    };
    let layout_state = LayoutInteractionState::default();
    let mut rasterizer = lumen_raster_cpu::CpuRasterizer::new();
    let res = crate::render_document_pipeline_with_backend_and_storage_and_net(
        &assets.html,
        &assets.external_stylesheets,
        &assets.external_scripts,
        FrameImages::Live {
            images: &mut assets.images,
            state: &mut assets.image_state,
            cancel: &cancel,
            next_id: &mut request_id,
        },
        &assets.web_fonts,
        &assets.subresource_warnings,
        ViewportScroll::default(),
        &css_state,
        &layout_state,
        Some(origin.as_str()),
        Some(location_href),
        None,
        Some(cookie_jar),
        Some(http_cache),
        options,
        false,
        true,
        &mut rasterizer,
    )?;
    Ok(res.output)
}

#[derive(Default)]
pub(crate) struct NavigationRequest<'a> {
    pub post_body: Option<&'a [u8]>,
    /// The media type of `post_body`; without it, that of a URL-encoded form.
    pub post_type: Option<&'a str>,
    pub initiator: Option<String>,
    /// Whether the user started it, by following a link.
    pub user_activated: bool,
    /// The address of the page behind `initiator`, when it has one, and what the server may
    /// see of it.
    pub referrer: Option<Referrer>,
    pub images: ImageMode,
}

pub(crate) fn load_assets_for_parsed_url_with_cookies(
    url: &ParsedUrl,
    request: NavigationRequest<'_>,
    root_dir: Option<&Path>,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
    cookie_jar: Option<&Arc<Mutex<CookieJar>>>,
) -> Result<LoadedPageAssets, LumenError> {
    let image_mode = request.images;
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
            load_assets_from_local_path(
                &file_path,
                root_dir,
                cancel,
                next_request_id,
                options,
                image_mode,
            )
        }
        UrlScheme::Http | UrlScheme::Https => {
            let req_id = allocate_request_id(next_request_id);
            let mut req_headers = fetch_metadata_headers(
                FetchDestination::Document,
                fetch_site(request.initiator.as_deref(), &url.origin_string()),
                request.initiator.is_none() || request.user_activated,
            );
            let now_ms = now_epoch_ms();
            if let Some(jar_arc) = cookie_jar {
                if let Ok(jar) = jar_arc.lock() {
                    let origin = url.origin_string();
                    let cookies = if request.post_body.is_some() {
                        let cross_origin = request.initiator.as_ref().is_some_and(|o| *o != origin);
                        jar.request_cookie_header(url, cross_origin, now_ms)
                    } else {
                        let site = fetch_site(request.initiator.as_deref(), &origin);
                        jar.navigation_cookie_header(url, site == "cross-site", now_ms)
                    };
                    if let Some(cookie_hdr) = cookies {
                        req_headers.push(("Cookie".to_string(), cookie_hdr));
                    }
                }
            }
            let method = if request.post_body.is_some() {
                req_headers.push((
                    "Content-Type".into(),
                    request
                        .post_type
                        .unwrap_or("application/x-www-form-urlencoded")
                        .into(),
                ));
                if let Some(origin) = request.initiator {
                    let origin = request
                        .referrer
                        .as_ref()
                        .map_or(origin, |referrer| referrer.form_origin_for(url));
                    req_headers.push(("Origin".into(), origin));
                }
                HttpMethod::Post
            } else {
                HttpMethod::Get
            };
            let resp = fetch_request_via_ipc(
                req_id,
                url,
                method,
                &req_headers,
                request.post_body,
                request.referrer.as_ref(),
                Some(cancel),
                &options.limits,
            )?;
            if resp.status >= 400 {
                let mut details = Vec::new();
                for hdr in ["server", "cf-mitigated", "www-authenticate", "content-type"] {
                    if let Some((_, val)) = resp
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(hdr))
                    {
                        details.push(format!("{hdr}: {val}"));
                    }
                }
                let detail_suffix = if details.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", details.join(", "))
                };
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    "HTTP_ERROR_STATUS",
                    format!(
                        "HTTP request to {url} failed with status {}{}",
                        resp.status, detail_suffix
                    ),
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

            let mut cookie_warnings = Vec::new();
            if let Some(jar_arc) = cookie_jar {
                if let Ok(mut jar) = jar_arc.lock() {
                    let now_ms = now_epoch_ms();
                    for (name, value) in &resp.headers {
                        if name.eq_ignore_ascii_case("set-cookie") {
                            if let Err(err) = jar.set_cookie_header(
                                &resp.final_url,
                                value,
                                now_ms,
                                &options.limits,
                            ) {
                                cookie_warnings.push(err);
                            }
                        }
                    }
                }
            }

            let content_type = resp
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.as_str());
            let html =
                lumen_html::encoding::decode_document(&resp.body, content_type, &options.limits);
            let final_url = resp.final_url;
            let header_policy = ReferrerPolicy::from_headers(&resp.headers);
            let referrer = resp.referrer.unwrap_or_default();
            let sub_t0 = std::time::Instant::now();
            crate::trace!(
                "fetched document {} ({} bytes), loading subresources...",
                final_url.as_str(),
                html.len()
            );
            let mut loaded = load_network_subresources(
                &html,
                &final_url,
                header_policy,
                cancel,
                next_request_id,
                options,
                cookie_jar,
                image_mode,
            )?;
            crate::trace!(
                "loaded subresources in {:.1} ms: {} css, {} scripts, {} images, {} fonts, {} warnings",
                sub_t0.elapsed().as_secs_f64() * 1000.0,
                loaded.external_stylesheets.len(),
                loaded.external_scripts.len(),
                loaded.images.len(),
                loaded.web_fonts.len(),
                loaded.warnings.len()
            );
            loaded.warnings.extend(cookie_warnings);
            loaded.image_state.referrer = referrer;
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
                encoded_images: loaded.encoded_images,
                image_state: loaded.image_state,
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
    image_mode: ImageMode,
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
        image_mode,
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
        encoded_images: loaded.encoded_images,
        image_state: loaded.image_state,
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

pub(crate) fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Executes a general HTTP/HTTPS request (`GET`, `POST`, `PUT`, `DELETE`, `OPTIONS`, `HEAD`,
/// `PATCH`) with custom headers and optional body across `HostToNet` / `NetToHost` OS IPC framing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_request_via_ipc(
    request_id: u64,
    url: &ParsedUrl,
    method: HttpMethod,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    referrer: Option<&Referrer>,
    cancel: Option<&CancellationToken>,
    limits: &ResourceLimits,
) -> Result<HttpResponse, LumenError> {
    // A sandboxed content process reaches the network through its host.
    if let Some(reply) = crate::sandbox::broker::fetch(url, method, headers, body, referrer, cancel)
    {
        return reply;
    }
    crate::sandbox::enforce_sandbox_network_access("HTTP/HTTPS network fetch")?;
    with_net_os_ipc_pair(*limits, |host, net| {
        fetch_request_over_channel(
            host, net, request_id, url, method, headers, body, referrer, cancel, limits,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn fetch_request_over_channel(
    host: &OsIpcChannel<HostToNet, NetToHost>,
    net: &OsIpcChannel<NetToHost, HostToNet>,
    request_id: u64,
    url: &ParsedUrl,
    method: HttpMethod,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    referrer: Option<&Referrer>,
    cancel: Option<&CancellationToken>,
    limits: &ResourceLimits,
) -> Result<HttpResponse, LumenError> {
    if method == HttpMethod::Get && headers.is_empty() && body.is_none() && referrer.is_none() {
        host.send(&HostToNet::Fetch {
            request_id,
            url: url.as_str().to_string(),
        })?;
    } else {
        host.send(&HostToNet::FetchRequest {
            request_id,
            url: url.as_str().to_string(),
            method: method.as_str().to_string(),
            headers: headers.to_vec(),
            body: body.map(<[u8]>::to_vec),
            referrer: referrer.map(referrer_message),
        })?;
    }

    let (req_id, req_url_str, req_method, req_headers, req_body, req_referrer) = match net.recv()? {
        HostToNet::Fetch { request_id, url } => {
            (request_id, url, HttpMethod::Get, Vec::new(), None, None)
        }
        HostToNet::FetchRequest {
            request_id,
            url,
            method,
            headers,
            body,
            referrer,
        } => {
            let parsed_method = HttpMethod::from_str_ci(&method).ok_or_else(|| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    "UNSUPPORTED_HTTP_METHOD",
                    format!("unsupported HTTP method in IPC fetch: {method}"),
                )
            })?;
            (request_id, url, parsed_method, headers, body, referrer)
        }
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
    let req_opts = HttpRequestOptions {
        method: req_method,
        headers: req_headers,
        body: req_body,
        referrer: req_referrer
            .map(|FetchReferrer { url, policy }| {
                ParsedUrl::parse(&url, limits).map(|source| Referrer { source, policy })
            })
            .transpose()?,
    };
    let response = match HttpClient::new(*limits).request(parsed.as_str(), &req_opts, cancel) {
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
            referrer: response.referrer,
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

/// `referrer` as other processes receive it.
pub(crate) fn referrer_message(referrer: &Referrer) -> FetchReferrer {
    FetchReferrer {
        url: referrer.source.as_str().to_owned(),
        policy: referrer.policy,
    }
}

/// The referrer of a script's request from the page at `page`: that page, or what the script
/// gave in its place, which may only be an address of the same origin.
fn script_referrer(
    asked: &ScriptReferrer,
    page: &ParsedUrl,
    policy: ReferrerPolicy,
    limits: &ResourceLimits,
) -> Option<Referrer> {
    let source = match asked.url.as_deref().map(str::trim) {
        Some("") => return None,
        Some(url) => page
            .resolve(url, limits)
            .ok()
            .filter(|url| url.origin_string() == page.origin_string())
            .unwrap_or_else(|| page.clone()),
        None => page.clone(),
    };
    Some(Referrer {
        source,
        policy: asked.policy.unwrap_or(policy),
    })
}

fn is_cors_safelisted_request_header(name: &str, value: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "accept" | "accept-language" | "content-language" => true,
        "content-type" => {
            let mime = value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            matches!(
                mime.as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            )
        }
        _ => false,
    }
}

pub(crate) fn build_cookie_bridge(
    base_url_str: String,
    limits: ResourceLimits,
    cookie_jar: Arc<Mutex<CookieJar>>,
) -> (CookieReadFn, CookieWriteFn) {
    let read_url = base_url_str.clone();
    let read_jar = Arc::clone(&cookie_jar);
    let reader: CookieReadFn = Arc::new(move |doc_url: &str| {
        let effective = if has_http_scheme(doc_url) {
            doc_url
        } else {
            read_url.as_str()
        };
        let Ok(url) = ParsedUrl::parse(effective, &limits) else {
            return String::new();
        };
        let Ok(jar) = read_jar.lock() else {
            return String::new();
        };
        jar.document_cookie_string(&url, now_epoch_ms())
    });

    let write_url = base_url_str;
    let write_jar = cookie_jar;
    let writer: CookieWriteFn = Arc::new(move |doc_url: &str, cookie_str: &str| {
        let effective = if has_http_scheme(doc_url) {
            doc_url
        } else {
            write_url.as_str()
        };
        let url = ParsedUrl::parse(effective, &limits)?;
        let mut jar = write_jar.lock().map_err(|_| {
            record(
                ErrorTier::High,
                Subsystem::Net,
                "COOKIE_JAR_POISONED",
                "cookie jar mutex poisoned",
            )
        })?;
        jar.set_document_cookie(&url, cookie_str, now_epoch_ms(), &limits)
    });

    (reader, writer)
}

pub(crate) fn build_fetch_resolver(
    default_origin: String,
    base_url_str: String,
    referrer_policy: ReferrerPolicy,
    limits: ResourceLimits,
    cookie_jar: Arc<Mutex<CookieJar>>,
    http_cache: Arc<Mutex<HttpCache>>,
) -> FetchResolver {
    let req_seq = Arc::new(AtomicU64::new(10_000));
    let resolver = move |doc_origin: &str, req: &ScriptFetchRequest| {
        crate::sandbox::enforce_network_reachable("script fetch() network request")?;
        // A script element's request or `fetch(..., { mode: "no-cors" })` skips preflight and
        // CORS response validation; cross-origin `FetchNoCors` returns an opaque response.
        let is_script = matches!(req.kind, ScriptFetchKind::Script | ScriptFetchKind::Style);
        let is_no_cors_fetch = matches!(req.kind, ScriptFetchKind::FetchNoCors);
        let skip_cors = is_script || is_no_cors_fetch;
        let trimmed = req.url.trim();
        let initial_base = if has_http_scheme(&base_url_str) {
            Some(ParsedUrl::parse(&base_url_str, &limits)?)
        } else {
            None
        };
        let base_parsed = match (initial_base.as_ref(), req.document_url.as_deref()) {
            (Some(initial), Some(doc_url)) if has_http_scheme(doc_url) => {
                ParsedUrl::parse(doc_url, &limits)
                    .ok()
                    .filter(|parsed| parsed.origin_string() == initial.origin_string())
                    .or(initial_base)
            }
            _ => initial_base,
        };
        let target = if has_http_scheme(trimmed) {
            ParsedUrl::parse(trimmed, &limits)?
        } else if let Some(base) = base_parsed.as_ref() {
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
        // Dropped before anything reads the headers, as Fetch does: the values the engine
        // computes below (origin, cookies, referrer) are the only ones sent.
        let script_headers: Vec<(String, String)> = req
            .headers
            .iter()
            .filter(|(name, value)| {
                !is_forbidden_request_header(name, value)
                    && (!is_no_cors_fetch || is_cors_safelisted_request_header(name, value))
            })
            .cloned()
            .collect();
        if script_headers.len() < req.headers.len() {
            let _ = record(
                ErrorTier::Low,
                Subsystem::Net,
                "FORBIDDEN_REQUEST_HEADER",
                "ignored request headers of a script that only the engine may set",
            );
        }
        let method = HttpMethod::from_str_ci(&req.method).ok_or_else(|| {
            record(
                ErrorTier::Medium,
                Subsystem::Net,
                "UNSUPPORTED_HTTP_METHOD",
                format!("unsupported fetch() HTTP method: {}", req.method),
            )
        })?;
        let is_cacheable_get = method == HttpMethod::Get
            && !script_headers.iter().any(|(k, v)| {
                k.eq_ignore_ascii_case("if-none-match")
                    || k.eq_ignore_ascii_case("if-modified-since")
                    || (k.eq_ignore_ascii_case("cache-control")
                        && (v.to_ascii_lowercase().contains("no-store")
                            || v.to_ascii_lowercase().contains("no-cache")))
            });

        let now_ms = now_epoch_ms();
        if is_cacheable_get {
            let cached_opt = http_cache
                .lock()
                .ok()
                .and_then(|cache| cache.lookup_fresh(target.as_str(), now_ms).cloned());
            if let Some(cached_resp) = cached_opt {
                let cached_cross_origin = cached_resp.final_url.origin_string() != effective_origin;
                if is_no_cors_fetch && cached_cross_origin {
                    return Ok(ScriptFetchResponse {
                        status: 0,
                        headers: Vec::new(),
                        body: String::new(),
                        binary_body: None,
                    });
                }
                if !skip_cors {
                    validate_cors_access(effective_origin, &cached_resp)?;
                }
                return Ok(script_response(req.kind, &target, cached_resp));
            }
        }

        let target_origin = target.origin_string();
        let cross_origin = target_origin != effective_origin;
        let referrer = base_parsed
            .as_ref()
            .and_then(|page| script_referrer(&req.referrer, page, referrer_policy, &limits));

        if !skip_cors && cross_origin && requires_cors_preflight(method, &script_headers) {
            let preflight_id = req_seq.fetch_add(1, Ordering::Relaxed);
            let mut preflight_headers = vec![
                ("Origin".to_string(), effective_origin.to_string()),
                (
                    "Access-Control-Request-Method".to_string(),
                    method.as_str().to_string(),
                ),
            ];
            let req_hdr_names: Vec<String> = script_headers
                .iter()
                .filter(|(k, v)| !is_cors_safelisted_request_header(k, v))
                .map(|(k, _)| k.trim().to_ascii_lowercase())
                .filter(|k| !k.is_empty())
                .collect();
            if !req_hdr_names.is_empty() {
                preflight_headers.push((
                    "Access-Control-Request-Headers".to_string(),
                    req_hdr_names.join(", "),
                ));
            }
            let preflight_resp = fetch_request_via_ipc(
                preflight_id,
                &target,
                HttpMethod::Options,
                &preflight_headers,
                None,
                referrer.as_ref(),
                None,
                &limits,
            )?;
            validate_cors_preflight(effective_origin, method, &script_headers, &preflight_resp)?;
        }

        let mut outgoing_headers = script_headers;
        add_missing_headers(
            &mut outgoing_headers,
            fetch_metadata_headers(
                match req.kind {
                    ScriptFetchKind::Script => FetchDestination::Script,
                    ScriptFetchKind::Style => FetchDestination::Style,
                    ScriptFetchKind::Fetch | ScriptFetchKind::FetchNoCors => {
                        FetchDestination::Empty
                    }
                },
                fetch_site(Some(effective_origin), &target_origin),
                false,
            ),
        );
        if is_cacheable_get
            && !outgoing_headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("if-none-match"))
        {
            if let Ok(cache) = http_cache.lock() {
                if let Some(etag) = cache.etag_for(target.as_str()) {
                    outgoing_headers.push(("If-None-Match".to_string(), etag.to_string()));
                }
            }
        }
        if let Ok(jar) = cookie_jar.lock() {
            if let Some(cookie_hdr) = jar.request_cookie_header(&target, cross_origin, now_ms) {
                outgoing_headers.push(("Cookie".to_string(), cookie_hdr));
            }
        }
        if !is_script && (cross_origin || method != HttpMethod::Get) {
            outgoing_headers.push(("Origin".to_string(), effective_origin.to_string()));
        }

        let req_id = req_seq.fetch_add(1, Ordering::Relaxed);
        let mut resp = fetch_request_via_ipc(
            req_id,
            &target,
            method,
            &outgoing_headers,
            req.body.as_deref(),
            referrer.as_ref(),
            None,
            &limits,
        )?;

        if is_cacheable_get && resp.status == 304 {
            let revalidated_opt = http_cache.lock().ok().and_then(|mut cache| {
                cache.revalidate_not_modified(target.as_str(), &resp, now_ms, &limits)
            });
            if let Some(revalidated) = revalidated_opt {
                resp = revalidated;
            }
        }

        if !skip_cors {
            validate_cors_access(effective_origin, &resp)?;
        }

        if let Ok(mut jar) = cookie_jar.lock() {
            for (name, value) in &resp.headers {
                if name.eq_ignore_ascii_case("set-cookie") {
                    let _ = jar.set_cookie_header(&resp.final_url, value, now_ms, &limits);
                }
            }
        }

        if is_cacheable_get && (200..300).contains(&resp.status) {
            if let Ok(mut cache) = http_cache.lock() {
                let _ = cache.store(target.as_str(), resp.clone(), now_ms, &limits);
            }
        }

        if is_no_cors_fetch && (cross_origin || resp.final_url.origin_string() != effective_origin)
        {
            return Ok(ScriptFetchResponse {
                status: 0,
                headers: Vec::new(),
                body: String::new(),
                binary_body: None,
            });
        }

        Ok(script_response(req.kind, &target, resp))
    };
    Arc::new(move |doc_origin: &str, req: &ScriptFetchRequest| {
        let started = Instant::now();
        let result = resolver(doc_origin, req);
        crate::trace!(
            "script request ({:?}) to {} in {:.1} ms: {}",
            req.kind,
            traced_origin(&req.url),
            started.elapsed().as_secs_f64() * 1000.0,
            match &result {
                Ok(response) => response.status.to_string(),
                Err(err) => err.code.to_string(),
            }
        );
        result
    })
}

/// What a script request to `target` gets from `response`.
fn script_response(
    kind: ScriptFetchKind,
    target: &ParsedUrl,
    response: HttpResponse,
) -> ScriptFetchResponse {
    let redirected = kind == ScriptFetchKind::Style
        && response.final_url.origin_string() != target.origin_string();
    let body = if redirected {
        mark_redirected_sheet(response.body)
    } else {
        response.body
    };
    ScriptFetchResponse::from_bytes(response.status, response.headers, body)
}

/// The scheme and host of `url` for traces, which leave out paths and queries.
fn traced_origin(url: &str) -> &str {
    let url = url.trim();
    let Some(start) = url.find("://").map(|at| at + 3) else {
        return "the document's origin";
    };
    let rest = url.get(start..).unwrap_or_default();
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let host = rest.get(..end).unwrap_or_default();
    // User information, when the URL has it, stands before the last `@`.
    host.rsplit('@').next().unwrap_or_default()
}

fn collect_style_resources(
    doc: &Document,
    base_url: Option<&ParsedUrl>,
    external_stylesheets: &HashMap<String, String>,
    options: &RenderOptions,
    warnings: &mut Vec<LumenError>,
) -> (Vec<Requested>, Vec<Requested>, HashMap<String, ParsedUrl>) {
    let media = MediaContext::new(options.width, options.height);
    let mut sheets = Vec::new();
    let mut candidate_fonts: Vec<(lumen_css::FontFaceRule, Option<ParsedUrl>)> = Vec::new();
    let mut srcs = Vec::new();
    let mut seen = HashSet::new();
    let mut style_referrers: HashMap<String, ParsedUrl> = HashMap::new();
    let max_refs = options.limits.max_subresources_per_document;
    for source in doc.stylesheet_sources_matching(|q| lumen_css::media_query_matches(q, &media)) {
        let (css_opt, sheet_url) = match source {
            StylesheetSource::Inline(css) => (Some(css), None),
            StylesheetSource::ExternalHref(href) => (
                external_stylesheets.get(&href).cloned(),
                base_url.and_then(|base| base.resolve(&href, &options.limits).ok()),
            ),
        };
        let Some(css) = css_opt else {
            continue;
        };
        if let Some(ref url) = sheet_url {
            for reference in crate::css_urls::extract_css_urls(&css, max_refs) {
                if style_referrers.len() >= max_refs && !style_referrers.contains_key(&reference) {
                    break;
                }
                style_referrers.insert(reference, url.clone());
            }
        } else {
            for reference in crate::css_urls::extract_css_urls(&css, max_refs) {
                style_referrers.remove(&reference);
            }
        }
        match parse_stylesheet_with_media(&css, &media, &options.limits) {
            Ok(sheet) => {
                for face in &sheet.font_faces {
                    let s = face.src_url.trim();
                    if !s.is_empty()
                        && !crate::data_url::is_data_url(s)
                        && crate::web_fonts::unsupported_webfont_ext(s).is_none()
                    {
                        candidate_fonts.push((face.clone(), sheet_url.clone()));
                    }
                }
                sheets.push(sheet);
            }
            Err(err) => warnings.push(err),
        }
    }
    let has_candidate_fonts = !candidate_fonts.is_empty();
    let (style_image_urls, used_font_families, doc_chars) =
        matched_style_resources(doc, &sheets, &options.limits, has_candidate_fonts).unwrap_or_else(
            |err| {
                warnings.push(err);
                (Vec::new(), None, Vec::new())
            },
        );
    for (face, sheet_url) in candidate_fonts {
        if let Some(ref used) = used_font_families {
            let key = lumen_font::normalize_font_family_key(&face.font_family);
            if !used.contains(&key) {
                continue;
            }
            if !face.unicode_ranges.is_empty()
                && !doc_chars_match_ranges(&doc_chars, &face.unicode_ranges)
            {
                continue;
            }
        }
        let s = face.src_url.trim().to_owned();
        if seen.insert(s.clone()) {
            srcs.push(Requested::from_sheet(s, sheet_url));
        }
    }
    let style_images = style_image_urls
        .into_iter()
        .map(|src| {
            let referrer_url = style_referrers.get(&src).cloned();
            Requested::from_sheet(src, referrer_url)
        })
        .collect();
    (srcs, style_images, style_referrers)
}

type MatchedStyleResources = (Vec<String>, Option<HashSet<String>>, Vec<u32>);

fn matched_style_resources(
    doc: &Document,
    sheets: &[lumen_css::Stylesheet],
    limits: &ResourceLimits,
    collect_fonts: bool,
) -> Result<MatchedStyleResources, LumenError> {
    // Include custom properties containing URLs, but avoid an extra cascade on
    // pages that only use variables for colors and dimensions.
    let has_url = |value: &str| {
        value
            .as_bytes()
            .windows(4)
            .any(|w| w.eq_ignore_ascii_case(b"url("))
    };
    let has_images = sheets
        .iter()
        .flat_map(|sheet| &sheet.rules)
        .flat_map(|rule| &rule.declarations)
        .any(|decl| {
            (decl.property.starts_with("--")
                || decl.property.ends_with("mask-image")
                || matches!(
                    decl.property.as_str(),
                    "background" | "background-image" | "list-style" | "list-style-image"
                ))
                && has_url(&decl.value)
        })
        || (0..doc.node_count()).any(|i| {
            doc.get_attribute(lumen_dom::NodeId(i as u32), "style")
                .is_some_and(has_url)
        });
    if !has_images && !collect_fonts {
        return Ok((Vec::new(), None, Vec::new()));
    }
    let styles = lumen_css::compute_styles(doc, sheets, limits)?;
    let pseudo = lumen_css::compute_pseudo_styles_with_state(
        doc,
        sheets,
        &styles,
        &Default::default(),
        limits,
    )?;
    let mut style_images = Vec::new();
    let mut seen = HashSet::new();
    let mut used_families = collect_fonts.then(HashSet::new);
    let mut doc_chars = Vec::new();
    for style in styles.iter().chain(pseudo.values()) {
        if has_images {
            for src in live_images::style_urls(style) {
                if !src.starts_with('#') && seen.insert(src) {
                    style_images.push(src.to_owned());
                }
            }
        }
        if let Some(ref mut families) = used_families {
            if let Some(ref list) = style.font_family {
                for raw in list.split(',') {
                    let key = lumen_font::normalize_font_family_key(raw);
                    if !key.is_empty() {
                        families.insert(key);
                    }
                }
            }
            if let Some(ref content) = style.content {
                doc_chars.extend(content.chars().map(u32::from));
            }
        }
    }
    if collect_fonts {
        collect_document_codepoints(doc, &mut doc_chars);
        doc_chars.sort_unstable();
        doc_chars.dedup();
    }
    Ok((style_images, used_families, doc_chars))
}

fn collect_document_codepoints(doc: &Document, out: &mut Vec<u32>) {
    for i in 0..doc.node_count() {
        let id = lumen_dom::NodeId(i as u32);
        if let Some(node) = doc.node(id) {
            match &node.kind {
                lumen_dom::NodeKind::Text(text) => {
                    out.extend(text.chars().map(u32::from));
                }
                lumen_dom::NodeKind::Element(_) => {
                    for attr in ["value", "placeholder", "alt"] {
                        if let Some(val) = doc.get_attribute(id, attr) {
                            out.extend(val.chars().map(u32::from));
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn doc_chars_match_ranges(sorted_chars: &[u32], ranges: &[(u32, u32)]) -> bool {
    ranges.iter().any(|&(lo, hi)| {
        let idx = sorted_chars.partition_point(|&c| c < lo);
        sorted_chars.get(idx).is_some_and(|&c| c <= hi)
    })
}

/// Fetch Metadata destination of a subresource loaded for `subsystem`.
fn subresource_destination(subsystem: Subsystem) -> FetchDestination {
    match subsystem {
        Subsystem::Css => FetchDestination::Style,
        Subsystem::Script => FetchDestination::Script,
        Subsystem::Font => FetchDestination::Font,
        Subsystem::Image => FetchDestination::Image,
        _ => FetchDestination::Empty,
    }
}

/// Appends each header of `defaults` whose name `headers` does not contain yet.
fn add_missing_headers(headers: &mut Vec<(String, String)>, defaults: Vec<(String, String)>) {
    for (name, value) in defaults {
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(&name)) {
            headers.push((name, value));
        }
    }
}

/// Marks the text of a sheet that a redirect took from another origin than the one its address
/// names, so scripts cannot read its rules.
fn mark_redirected_sheet(body: Vec<u8>) -> Vec<u8> {
    [lumen_script::REDIRECTED_SHEET_MARK.as_bytes(), &body].concat()
}

#[allow(clippy::too_many_arguments)]
fn fetch_limited_network_bytes(
    base_url: &ParsedUrl,
    referrer_source: &ParsedUrl,
    referrer_policy: ReferrerPolicy,
    raw_ref: &str,
    subsystem: Subsystem,
    limit_kind: LimitKind,
    max_bytes: usize,
    cancel: &CancellationToken,
    request_id: u64,
    options: &RenderOptions,
    cookie_jar: Option<&Arc<Mutex<CookieJar>>>,
    warnings: &mut Vec<LumenError>,
) -> Result<Option<Vec<u8>>, LumenError> {
    if subsystem == Subsystem::Image && crate::data_url::is_data_url(raw_ref) {
        return Ok(embedded_image_bytes(raw_ref, max_bytes, warnings));
    }
    let target = match base_url.resolve(raw_ref, &options.limits) {
        Ok(url) => url,
        Err(err) => {
            warnings.push(err);
            return Ok(None);
        }
    };
    let resource = resource_label(subsystem, &target);
    let annotate = |err: LumenError| {
        let err = err.with_context(&resource);
        report_error(&err);
        err
    };
    if matches!(target.scheme(), UrlScheme::File) {
        if let Err(err) = base_url.validate_subresource_access(&target) {
            warnings.push(err);
        }
        return Ok(None);
    }
    let base_origin = base_url.origin_string();
    let target_origin = target.origin_string();
    let mut req_headers = fetch_metadata_headers(
        subresource_destination(subsystem),
        fetch_site(Some(&base_origin), &target_origin),
        false,
    );
    let now_ms = now_epoch_ms();
    let is_cross_site = target_origin != base_origin;
    if let Some(jar_arc) = cookie_jar {
        if let Ok(jar) = jar_arc.lock() {
            if let Some(cookie_hdr) = jar.request_cookie_header(&target, is_cross_site, now_ms) {
                req_headers.push(("Cookie".to_string(), cookie_hdr));
            }
        }
    }
    let res = fetch_request_via_ipc(
        request_id,
        &target,
        HttpMethod::Get,
        &req_headers,
        None,
        Some(&Referrer {
            source: referrer_source.clone(),
            policy: referrer_policy,
        }),
        Some(cancel),
        &options.limits,
    );
    match res {
        Ok(resp) => {
            if let Some(jar_arc) = cookie_jar {
                if let Ok(mut jar) = jar_arc.lock() {
                    let now_ms = now_epoch_ms();
                    for (name, value) in &resp.headers {
                        if name.eq_ignore_ascii_case("set-cookie") {
                            if let Err(err) = jar.set_cookie_header(
                                &resp.final_url,
                                value,
                                now_ms,
                                &options.limits,
                            ) {
                                warnings.push(err);
                            }
                        }
                    }
                }
            }
            if subsystem == Subsystem::Image && resp.status == 204 {
                // A successful no-content probe supplies no bytes to decode.
                return Ok(None);
            }
            if !(200..300).contains(&resp.status) {
                warnings.push(record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    "SUBRESOURCE_HTTP_STATUS",
                    format!(
                        "subresource fetch returned HTTP status {} ({resource})",
                        resp.status
                    ),
                ));
                return Ok(None);
            }
            if let Err(violation) = check_limit(limit_kind, resp.body.len(), max_bytes) {
                warnings.push(record(
                    ErrorTier::Medium,
                    subsystem,
                    violation.kind.as_str(),
                    format!("{violation} ({resource})"),
                ));
                return Ok(None);
            }
            if subsystem == Subsystem::Font {
                if let Some((_, ct)) = resp
                    .headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                {
                    let mime = ct
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    if mime.starts_with("text/")
                        || mime.starts_with("image/")
                        || matches!(
                            mime.as_str(),
                            "application/json"
                                | "application/javascript"
                                | "application/x-javascript"
                                | "application/xml"
                                | "application/xhtml+xml"
                        )
                    {
                        warnings.push(record(
                            ErrorTier::Low,
                            Subsystem::Font,
                            "FONT_NON_FONT_RESPONSE",
                            format!(
                                "skipped non-font response with Content-Type '{mime}' ({resource})"
                            ),
                        ));
                        return Ok(None);
                    }
                }
            }
            if subsystem == Subsystem::Css && resp.final_url.origin_string() != target_origin {
                return Ok(Some(mark_redirected_sheet(resp.body)));
            }
            Ok(Some(resp.body))
        }
        Err(err) => {
            if err.code == "FETCH_CANCELLED" {
                Err(err)
            } else {
                warnings.push(annotate(err));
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
    if subsystem == Subsystem::Image && crate::data_url::is_data_url(raw_ref) {
        return Ok(embedded_image_bytes(raw_ref, max_bytes, warnings));
    }
    let lower = raw_ref.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let Ok(target) = ParsedUrl::parse(raw_ref, &options.limits) else {
            return Ok(None);
        };
        let req_id = allocate_request_id(next_request_id);
        let req_headers = fetch_metadata_headers(
            subresource_destination(subsystem),
            fetch_site(Some("null"), &target.origin_string()),
            false,
        );
        return match fetch_request_via_ipc(
            req_id,
            &target,
            HttpMethod::Get,
            &req_headers,
            None,
            None,
            Some(cancel),
            &options.limits,
        ) {
            Ok(resp) if subsystem == Subsystem::Image && resp.status == 204 => Ok(None),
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

fn looks_like_svg_bytes(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(512)];
    let text = String::from_utf8_lossy(head).to_ascii_lowercase();
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    trimmed.starts_with("<svg") || (trimmed.starts_with('<') && trimmed.contains("<svg"))
}

fn embedded_image_bytes(
    src: &str,
    max_bytes: usize,
    warnings: &mut Vec<LumenError>,
) -> Option<Vec<u8>> {
    crate::data_url::decode_data_url(src, Subsystem::Image, LimitKind::ImageBytes, max_bytes)
        .map_err(|err| warnings.push(err))
        .ok()
}

pub(crate) fn decode_image_or_svg(
    bytes: &[u8],
    limits: &ResourceLimits,
) -> Result<LayoutImage, LumenError> {
    // Tracking pixels and analytics beacons frequently return HTTP 200/204 with a 0-byte body;
    // record that as a low-severity diagnostic rather than a corrupt-image medium error.
    if bytes.is_empty() {
        return Err(record(
            ErrorTier::Low,
            Subsystem::Image,
            "IMAGE_EMPTY_RESPONSE",
            "image response body is empty",
        ));
    }
    // The bitmap decoder records failures immediately, even when SVG would succeed.
    if bytes
        .first()
        .is_some_and(|b| matches!(b, b'<' | 0xef) || b.is_ascii_whitespace())
        && looks_like_svg_bytes(bytes)
    {
        let parsed = parse_html(&String::from_utf8_lossy(bytes), limits)?;
        let doc = &parsed.document;
        let svg_id = doc
            .descendants(doc.root())
            .into_iter()
            .find(|&id| {
                doc.tag_name(id)
                    .is_some_and(|tag| tag.eq_ignore_ascii_case("svg"))
            })
            .ok_or_else(|| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Image,
                    "SVG_MISSING_ROOT",
                    "SVG image has no svg element",
                )
            })?;
        return lumen_layout::try_rasterize_svg_document(doc, svg_id, limits);
    }
    // Decoding now checks the image and finds its size; layout decodes it again, at the size
    // it is drawn at, when a frame draws it. Small images keep their pixels.
    let (decoded, _memory) = decode_image_reserved(bytes, &bitmap_decode_limits(limits))?;
    let fits = decoded.width <= limits.max_image_width && decoded.height <= limits.max_image_height;
    let keep = (fits && decoded.rgba_pixels.len() <= KEEP_DECODED_IMAGE_BYTES)
        .then(|| lumen_layout::SharedPixels::new(decoded.rgba_pixels));
    Ok(LayoutImage::encoded(
        decoded.width,
        decoded.height,
        std::sync::Arc::from(bytes),
        decode_bitmap,
        limits,
        keep,
    ))
}

/// Decoded images up to this many bytes (a 256 x 256 icon) keep the pixels decoded when they
/// arrived: decoding them again would cost more than it saves.
const KEEP_DECODED_IMAGE_BYTES: usize = 256 * 1024;

/// The limits a bitmap of a page is decoded with: sides up to twice `max_image_width` and
/// `max_image_height`, within the same `max_image_bytes`. Layout keeps the natural size of
/// such an image but only pixels reduced to fit the side limits.
fn bitmap_decode_limits(limits: &ResourceLimits) -> ResourceLimits {
    ResourceLimits {
        max_image_width: limits.max_image_width.saturating_mul(2),
        max_image_height: limits.max_image_height.saturating_mul(2),
        ..*limits
    }
}

/// The decoder layout uses to decode a bitmap image again.
fn decode_bitmap(
    bytes: &[u8],
    limits: &ResourceLimits,
) -> Result<lumen_layout::DecodedPixels, LumenError> {
    let (image, memory) = decode_image_reserved(bytes, &bitmap_decode_limits(limits))?;
    Ok(lumen_layout::DecodedPixels {
        width: image.width,
        height: image.height,
        pixels: image.rgba_pixels,
        memory,
    })
}

#[cfg(test)]
mod image_tests {
    use super::*;
    use lumen_error::ScopedThreadLogDir;

    #[test]
    fn css_sprite_offsets_scaled_masks_and_shorthand_reset_reach_pixels() {
        let _logs = ScopedThreadLogDir::new_temp("sprite_pixels");
        let options = RenderOptions {
            width: 80,
            height: 60,
            ..RenderOptions::default()
        };
        let html = r#"<style>
        body{margin:0;background:white}
        div{width:80px;height:20px;--image:url("data:image/svg+xml,%3Csvg%20width='2'%20height='1'%3E%3Crect%20fill='red'%20x='1'%20width='1'%20height='1'/%3E%3C/svg%3E")}
        #sprite{background-image:linear-gradient(transparent,transparent),var(--image);background-size:80px 20px;background-position:-40px 0;background-repeat:no-repeat}
        #mask{background:blue;mask-image:var(--image);-webkit-mask-position:center;mask-size:40px auto;mask-size:-1px;mask-repeat:no-repeat}
        #reset{background-size:100%;background:var(--image) right center/40px 20px no-repeat}
        </style><div id="sprite"></div><div id="mask"></div><div id="reset"></div>"#;
        let out = crate::render_html_to_png(html, &options).unwrap();
        let pixel = |x: usize, y: usize| {
            let start = (y * 80 + x) * 4;
            &out.framebuffer.pixels[start..start + 4]
        };
        assert_eq!(pixel(10, 10), &[255, 0, 0, 255]);
        assert_eq!(pixel(70, 10), &[255; 4]);
        assert_eq!(pixel(50, 30), &[0, 0, 255, 255]);
        assert_eq!(pixel(70, 30), &[255; 4]);
        assert_eq!(pixel(50, 50), &[255; 4]);
        assert_eq!(pixel(70, 50), &[255, 0, 0, 255]);
    }

    #[test]
    fn raw_html_renders_embedded_masks_without_loading_other_sources() {
        let _logs = ScopedThreadLogDir::new_temp("raw_mask");
        let options = RenderOptions {
            width: 100,
            height: 40,
            ..RenderOptions::default()
        };
        let html = r#"<style>body{margin:0;background:white}
            div{width:80px;height:40px;background:#096ac0;mask-size:100% 100%;mask-image:url("data:image/svg+xml,%3Csvg%20width='2'%20height='1'%3E%3Crect%20width='1'%20height='1'/%3E%3C/svg%3E")}
            </style><div></div><img src="missing.png">"#;
        let out = crate::render_html_to_png(html, &options).unwrap();
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        let row = &out.framebuffer.pixels[20 * 100 * 4..];
        assert_eq!(&row[20..24], &[9, 106, 192, 255]);
        assert_eq!(&row[300..304], &[255; 4]);
    }

    #[test]
    fn list_markers_load_only_matching_images_once() {
        let _logs = ScopedThreadLogDir::new_temp("list_resources");
        let src = "data:image/svg+xml,%3Csvg%20width='3'%20height='4'%3E%3Crect%20width='3'%20height='4'/%3E%3C/svg%3E";
        let html = format!(
            r#"<style>
        ul {{list-style: square url("{src}")}}
        .unused {{list-style-image:url(unused.svg)}}
        .reset {{list-style-image:url(overridden.svg);list-style:none}}
        div {{list-style-image:url(nonitem.svg)}}
        </style><ul><li>A</li><li>B</li><li class="reset">C</li></ul><div>D</div>"#
        );
        let loaded = load_local_subresources(
            &html,
            Some(Path::new(".")),
            None,
            &CancellationToken::default(),
            &mut 0,
            &RenderOptions::default(),
            ImageMode::Decode,
        )
        .unwrap();
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.images.len(), 1);
        let img = &loaded.images[src];
        assert_eq!((img.width, img.height), (3, 4));
    }

    #[test]
    fn mask_loading_respects_cascade_and_decodes_embedded_svg() {
        let _logs = ScopedThreadLogDir::new_temp("mask_resources");
        let options = RenderOptions::default();
        let src = "data:image/svg+xml,%3Csvg%20width='2'%20height='1'%3E%3Crect%20width='1'%20height='1'/%3E%3C/svg%3E";
        let html = format!(
            r#"<style>
        .unused {{mask-image:url(unused.svg)}}
        div {{background:red;mask-image:url(overridden.svg);-webkit-mask-image:url("{src}")}}
        #off {{mask-image:none!important}}
        </style><div></div><div></div><div id="off" style="mask-image:url(off.svg)"></div>"#
        );
        let loaded = load_local_subresources(
            &html,
            Some(Path::new(".")),
            None,
            &CancellationToken::default(),
            &mut 0,
            &options,
            ImageMode::Decode,
        )
        .unwrap();
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.images.len(), 1);
        let image = &loaded.images[src];
        assert_eq!((image.width, image.height), (2, 1));
        let mut warnings = Vec::new();
        assert!(embedded_image_bytes(src, 4, &mut warnings).is_none());
        assert_eq!(warnings[0].code, "IMAGE_BYTES");
    }

    #[test]
    fn svg_uses_declared_units_before_viewbox_and_checks_converted_size() {
        let _logs = ScopedThreadLogDir::new_temp("svg_units");
        let limits = ResourceLimits::strict_for_tests();
        let image = decode_image_or_svg(br#"<svg width="12.75pt" height="6pt" viewBox="0 0 6328 6889"><rect width="6328" height="6889" fill="red"/></svg>"#, &limits).unwrap();
        assert_eq!((image.width, image.height), (17, 8));
        let image =
            decode_image_or_svg(br#"<svg width="1in" viewBox="0 0 6000 3000"/>"#, &limits).unwrap();
        assert_eq!((image.width, image.height), (96, 48));
        let scaled = decode_image_or_svg(
            br#"<svg width="100in" height="1pt" viewBox="0 0 4 4"/>"#,
            &limits,
        )
        .unwrap();
        assert!(scaled.width <= limits.max_image_width && scaled.height <= limits.max_image_height);
        let large_vb = decode_image_or_svg(
            br#"<svg viewBox="0 0 8000 8000"><rect width="8000" height="8000" fill="blue"/></svg>"#,
            &limits,
        )
        .unwrap();
        assert!(
            large_vb.width <= limits.max_image_width && large_vb.height <= limits.max_image_height
        );
        assert_eq!(large_vb.width, large_vb.height);
    }

    #[test]
    fn bitmaps_a_little_too_wide_are_drawn_reduced() {
        let _logs = ScopedThreadLogDir::new_temp("wide_bitmap");
        let limits = ResourceLimits {
            max_image_width: 16,
            max_image_height: 16,
            ..ResourceLimits::strict_for_tests()
        };
        let png = |w: u32, h: u32| {
            lumen_image::encode_test_png_fixed_huffman(
                w,
                h,
                &[255, 0, 0, 255].repeat((w * h) as usize),
            )
        };
        let image = decode_image_or_svg(&png(24, 8), &limits).unwrap();
        assert_eq!((image.width, image.height), (24, 8));
        let (w, h, pixels) = image.pixels_for(24, 8).unwrap();
        assert_eq!((w, h), (12, 4));
        assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
        assert_eq!(
            decode_image_or_svg(&png(33, 1), &limits).unwrap_err().code,
            "IMAGE_WIDTH"
        );
        let tight = ResourceLimits {
            max_image_bytes: 24 * 8 * 4 - 1,
            ..limits
        };
        assert_eq!(
            decode_image_or_svg(&png(24, 8), &tight).unwrap_err().code,
            "IMAGE_BYTES"
        );
    }

    #[test]
    fn svg_success_does_not_log_bitmap_failure() {
        let logs = ScopedThreadLogDir::new_temp("svg_success");
        let image = decode_image_or_svg(br#" <?xml version="1.0"?><svg width="8" height="6"><rect width="8" height="6" fill="red"/></svg>"#, &ResourceLimits::strict_for_tests()).unwrap();
        assert_eq!((image.width, image.height), (8, 6));
        assert_eq!(&image.rgba_pixels().unwrap()[..4], &[255, 0, 0, 255]);
        assert!(!logs.path().join("medium.jsonl").exists());
    }

    #[test]
    fn svg_errors_keep_their_cause() {
        let logs = ScopedThreadLogDir::new_temp("svg_failure");
        let mut limits = ResourceLimits::strict_for_tests();
        limits.max_image_width = 12;
        let scaled =
            decode_image_or_svg(br#"<svg width="24" height="12"></svg>"#, &limits).unwrap();
        assert_eq!((scaled.width, scaled.height), (12, 6));
        let error = decode_image_or_svg(b"<!-- <svg> -->", &limits).unwrap_err();
        assert_eq!(error.code, "SVG_MISSING_ROOT");
        let log = fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
        assert!(log.contains("SVG_MISSING_ROOT"));
        assert!(!log.contains("IMAGE_UNSUPPORTED_FORMAT"));
        assert_eq!(
            decode_image_or_svg(b"unknown", &limits).unwrap_err().code,
            "IMAGE_UNSUPPORTED_FORMAT"
        );
    }

    #[test]
    fn large_svg_viewbox_draws_in_a_small_box_within_the_bitmap_limit() {
        let _logs = ScopedThreadLogDir::new_temp("svg_large_viewbox");
        let limits = ResourceLimits::default();
        let image = decode_image_or_svg(
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8000 8000"><rect width="8000" height="8000" fill="blue"/></svg>"#,
            &limits,
        )
        .expect("large viewBox SVG decodes");
        assert!(image.width <= limits.max_image_width && image.height <= limits.max_image_height);
        let pixels = image.rgba_pixels().expect("svg pixels");
        assert_eq!(
            pixels.len(),
            image.width as usize * image.height as usize * 4
        );
        assert!(pixels.len() <= limits.max_image_bytes);
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px == &[0, 0, 255, 255]));

        let options = RenderOptions {
            width: 240,
            height: 280,
            ..RenderOptions::default()
        };
        let html = r#"<body style="margin:0;background:white">
<img style="display:block;width:200px;height:200px" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8000 8000'%3E%3Crect width='8000' height='8000' fill='blue'/%3E%3C/svg%3E">
<svg style="display:block" viewBox="0 0 8000 8000" width="120" height="60"><rect width="4000" height="8000" fill="red"/></svg>
</body>"#;
        let out = crate::render_html_to_png(html, &options).expect("page renders");
        assert!(
            out.warnings
                .iter()
                .all(|w| w.code != "IMAGE_WIDTH" && w.code != "IMAGE_HEIGHT"),
            "{:?}",
            out.warnings
        );
        let pixel = |x: usize, y: usize| {
            let start = (y * 240 + x) * 4;
            &out.framebuffer.pixels[start..start + 4]
        };
        assert_eq!(pixel(10, 10), &[0, 0, 255, 255]);
        assert_eq!(pixel(190, 190), &[0, 0, 255, 255]);
        assert_eq!(pixel(210, 10), &[255, 255, 255, 255]);
        assert_eq!(pixel(40, 210), &[255, 0, 0, 255]);
        assert_eq!(pixel(100, 210), &[255, 255, 255, 255]);

        let drawn: Vec<(u32, u32, usize)> = out
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                lumen_display::DisplayItem::DrawImage {
                    width,
                    height,
                    rgba_pixels,
                    ..
                } => Some((*width, *height, rgba_pixels.len())),
                _ => None,
            })
            .collect();
        assert!(drawn.len() >= 2, "{drawn:?}");
        for (w, h, len) in drawn {
            assert!(w > 0 && h > 0);
            assert!(w <= limits.max_image_width && h <= limits.max_image_height);
            assert_eq!(len, w as usize * h as usize * 4);
            assert!(len <= limits.max_image_bytes);
        }
    }

    #[test]
    fn degenerate_and_malformed_svg_images_fail_closed_within_limits() {
        let _logs = ScopedThreadLogDir::new_temp("svg_degenerate");
        let limits = ResourceLimits::strict_for_tests();
        for bytes in [
            &b"<svg"[..],
            &b"<svg width=\"0\" height=\"0\"><rect width=\"10\" height=\"10\" fill=\"red\"/></svg>"[..],
            &b"<svg viewBox=\"0 0 0 0\"><rect width=\"10\" height=\"10\" fill=\"red\"/></svg>"[..],
            &b"<svg width=\"abc\" viewBox=\"x y z\"><path d=\"M\"/></svg>"[..],
            &b"<svg width=\"100000000\" height=\"100000000\" viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\" fill=\"red\"/></svg>"[..],
        ] {
            match decode_image_or_svg(bytes, &limits) {
                Ok(image) => {
                    assert!(image.width > 0 && image.height > 0, "{bytes:?}");
                    assert!(
                        image.width <= limits.max_image_width
                            && image.height <= limits.max_image_height,
                        "{bytes:?}: {}x{}",
                        image.width,
                        image.height
                    );
                    if let Some(pixels) = image.rgba_pixels() {
                        assert_eq!(
                            pixels.len(),
                            image.width as usize * image.height as usize * 4
                        );
                    }
                }
                Err(error) => assert!(!error.code.is_empty(), "{bytes:?}"),
            }
        }
        let missing = decode_image_or_svg(b"<!-- <svg> -->", &limits).unwrap_err();
        assert_eq!(missing.code, "SVG_MISSING_ROOT");
    }
}

/// The subresource downloads of one page, which share its limits, cookies and request numbers.
struct SubresourceLoader<'a> {
    base_url: &'a ParsedUrl,
    referrer_policy: ReferrerPolicy,
    cancel: &'a CancellationToken,
    next_request_id: &'a mut u64,
    options: &'a RenderOptions,
    cookie_jar: Option<&'a Arc<Mutex<CookieJar>>>,
    /// How many downloads the page has started.
    started: usize,
    warnings: Vec<LumenError>,
}

/// A resource to download: its address, the referrer policy of the element that asks for it
/// (if it has its own), and an explicit referrer URL (for example a stylesheet that referenced
/// a font or image).
#[derive(Clone)]
struct Requested {
    url: String,
    referrer_policy: Option<ReferrerPolicy>,
    referrer_url: Option<ParsedUrl>,
}

impl Requested {
    fn from_page(url: String, referrer_policy: Option<ReferrerPolicy>) -> Self {
        Self {
            url,
            referrer_policy,
            referrer_url: None,
        }
    }

    fn from_sheet(url: String, referrer_url: Option<ParsedUrl>) -> Self {
        Self {
            url,
            referrer_policy: None,
            referrer_url,
        }
    }
}

/// The policy of the `referrerpolicy` attribute of `element`.
pub(crate) fn element_policy(doc: &Document, element: NodeId) -> Option<ReferrerPolicy> {
    ReferrerPolicy::from_keyword(doc.get_attribute(element, "referrerpolicy")?)
}

/// What [`SubresourceLoader::load`] downloads for.
#[derive(Clone, Copy)]
struct SubresourceKind {
    subsystem: Subsystem,
    /// The limit on the size of one resource.
    bytes: (LimitKind, usize),
    /// The limit on how many resources of this kind a page may have, if there is one.
    count: Option<(LimitKind, usize)>,
}

impl SubresourceLoader<'_> {
    /// Downloads `srcs` at the same time and passes the bytes of each through `decode`, also
    /// in parallel. Resources that fail leave a warning and do not count against the limit on
    /// their number. Returns the decoded resources in the order of `srcs`, and `false` when
    /// the page may not download anything else.
    fn load<T: Send>(
        &mut self,
        srcs: Vec<Requested>,
        kind: SubresourceKind,
        already_loaded: usize,
        decode: impl Fn(&str, Vec<u8>) -> Result<T, LumenError> + Sync,
    ) -> Result<(Vec<(String, T)>, bool), LumenError> {
        let limits = &self.options.limits;
        let mut loaded = Vec::new();
        let mut waiting = srcs.into_iter().peekable();
        while waiting.peek().is_some() {
            let mut jobs = Vec::new();
            let mut may_continue = true;
            while waiting.peek().is_some() {
                if let Some((limit, max)) = kind.count {
                    let count = already_loaded + loaded.len() + jobs.len() + 1;
                    if let Err(violation) = check_limit(limit, count, max) {
                        // Some of `jobs` may fail and leave room for the resources after them.
                        if jobs.is_empty() {
                            self.warnings.push(record(
                                ErrorTier::Medium,
                                Subsystem::Engine,
                                violation.kind.as_str(),
                                violation.to_string(),
                            ));
                            return Ok((loaded, true));
                        }
                        break;
                    }
                }
                if !consume_subresource_slot(&mut self.started, limits, &mut self.warnings) {
                    may_continue = false;
                    break;
                }
                jobs.extend(waiting.next().map(|req| {
                    let policy = req.referrer_policy.unwrap_or(self.referrer_policy);
                    (
                        req.url,
                        policy,
                        req.referrer_url,
                        allocate_request_id(self.next_request_id),
                    )
                }));
            }
            let (base_url, options) = (self.base_url, self.options);
            let (cancel, cookie_jar) = (self.cancel, self.cookie_jar);
            let results = crate::parallel::run_in_parallel(
                &jobs,
                |(src, referrer_policy, referrer_url, request_id)| {
                    let mut warnings = Vec::new();
                    let fetched = if cancel.is_cancelled() {
                        Err(record(
                            ErrorTier::Medium,
                            Subsystem::Net,
                            "FETCH_CANCELLED",
                            "subresource loading cancelled",
                        ))
                    } else {
                        let referrer_source = referrer_url.as_ref().unwrap_or(base_url);
                        fetch_limited_network_bytes(
                            base_url,
                            referrer_source,
                            *referrer_policy,
                            src,
                            kind.subsystem,
                            kind.bytes.0,
                            kind.bytes.1,
                            cancel,
                            *request_id,
                            options,
                            cookie_jar,
                            &mut warnings,
                        )
                    };
                    let decoded = fetched.map(|bytes| {
                        bytes.and_then(|bytes| {
                            decode(src, bytes).map_err(|err| warnings.push(err)).ok()
                        })
                    });
                    (decoded, warnings)
                },
            );
            for ((src, _, _, _), (result, warnings)) in jobs.into_iter().zip(results) {
                self.warnings.extend(warnings);
                if let Some(resource) = result? {
                    loaded.push((src, resource));
                }
            }
            if !may_continue {
                return Ok((loaded, false));
            }
        }
        Ok((loaded, true))
    }

    /// Downloads two independent subresource groups in one shared parallel wave, allocating
    /// subresource slots to `first` before `second` to preserve priority and limit checks.
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn load_pair<A: Send, B: Send>(
        &mut self,
        first: Vec<Requested>,
        kind_a: SubresourceKind,
        already_a: usize,
        decode_a: impl Fn(&str, Vec<u8>) -> Result<A, LumenError> + Sync,
        second: Vec<Requested>,
        kind_b: SubresourceKind,
        already_b: usize,
        decode_b: impl Fn(&str, Vec<u8>) -> Result<B, LumenError> + Sync,
    ) -> Result<(Vec<(String, A)>, Vec<(String, B)>, bool), LumenError> {
        enum WaveJob {
            First(String, ReferrerPolicy, Option<ParsedUrl>, u64),
            Second(String, ReferrerPolicy, Option<ParsedUrl>, u64),
        }
        enum WaveOut<A, B> {
            First(Option<A>),
            Second(Option<B>),
        }
        let limits = &self.options.limits;
        let mut jobs = Vec::with_capacity(first.len().saturating_add(second.len()));
        let mut rem_a = Vec::new();
        let mut rem_b = Vec::new();
        let mut may_continue = true;
        let mut count_a = already_a;
        let mut iter_a = first.into_iter().peekable();
        while let Some(req) = iter_a.peek() {
            let _ = req;
            if let Some((limit, max)) = kind_a.count {
                if let Err(violation) = check_limit(limit, count_a + 1, max) {
                    if count_a == already_a {
                        self.warnings.push(record(
                            ErrorTier::Medium,
                            Subsystem::Engine,
                            violation.kind.as_str(),
                            violation.to_string(),
                        ));
                    } else {
                        rem_a.extend(iter_a);
                    }
                    break;
                }
            }
            if !consume_subresource_slot(&mut self.started, limits, &mut self.warnings) {
                may_continue = false;
                break;
            }
            let Some(req) = iter_a.next() else {
                break;
            };
            count_a += 1;
            let policy = req.referrer_policy.unwrap_or(self.referrer_policy);
            jobs.push(WaveJob::First(
                req.url,
                policy,
                req.referrer_url,
                allocate_request_id(self.next_request_id),
            ));
        }
        let mut count_b = already_b;
        if may_continue {
            let mut iter_b = second.into_iter().peekable();
            while let Some(req) = iter_b.peek() {
                let _ = req;
                if let Some((limit, max)) = kind_b.count {
                    if let Err(violation) = check_limit(limit, count_b + 1, max) {
                        if count_b == already_b {
                            self.warnings.push(record(
                                ErrorTier::Medium,
                                Subsystem::Engine,
                                violation.kind.as_str(),
                                violation.to_string(),
                            ));
                        } else {
                            rem_b.extend(iter_b);
                        }
                        break;
                    }
                }
                if !consume_subresource_slot(&mut self.started, limits, &mut self.warnings) {
                    may_continue = false;
                    break;
                }
                let Some(req) = iter_b.next() else {
                    break;
                };
                count_b += 1;
                let policy = req.referrer_policy.unwrap_or(self.referrer_policy);
                jobs.push(WaveJob::Second(
                    req.url,
                    policy,
                    req.referrer_url,
                    allocate_request_id(self.next_request_id),
                ));
            }
        }
        let (base_url, options) = (self.base_url, self.options);
        let (cancel, cookie_jar) = (self.cancel, self.cookie_jar);
        let results = crate::parallel::run_in_parallel(&jobs, |job| {
            let mut warnings = Vec::new();
            let (src, referrer_policy, referrer_url, request_id, kind, is_first) = match job {
                WaveJob::First(s, p, u, id) => (s, *p, u, *id, kind_a, true),
                WaveJob::Second(s, p, u, id) => (s, *p, u, *id, kind_b, false),
            };
            let fetched = if cancel.is_cancelled() {
                Err(record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    "FETCH_CANCELLED",
                    "subresource loading cancelled",
                ))
            } else {
                let referrer_source = referrer_url.as_ref().unwrap_or(base_url);
                fetch_limited_network_bytes(
                    base_url,
                    referrer_source,
                    referrer_policy,
                    src,
                    kind.subsystem,
                    kind.bytes.0,
                    kind.bytes.1,
                    cancel,
                    request_id,
                    options,
                    cookie_jar,
                    &mut warnings,
                )
            };
            let decoded = fetched.map(|bytes| {
                if is_first {
                    WaveOut::First(bytes.and_then(|bytes| {
                        decode_a(src, bytes).map_err(|err| warnings.push(err)).ok()
                    }))
                } else {
                    WaveOut::Second(bytes.and_then(|bytes| {
                        decode_b(src, bytes).map_err(|err| warnings.push(err)).ok()
                    }))
                }
            });
            (decoded, warnings)
        });
        let mut loaded_a = Vec::new();
        let mut loaded_b = Vec::new();
        for (job, (result, warnings)) in jobs.into_iter().zip(results) {
            self.warnings.extend(warnings);
            match (job, result?) {
                (WaveJob::First(src, ..), WaveOut::First(Some(val))) => loaded_a.push((src, val)),
                (WaveJob::Second(src, ..), WaveOut::Second(Some(val))) => loaded_b.push((src, val)),
                _ => {}
            }
        }
        if may_continue && !rem_a.is_empty() {
            let (more_a, cont) = self.load(rem_a, kind_a, already_a + loaded_a.len(), decode_a)?;
            loaded_a.extend(more_a);
            may_continue = cont;
        }
        if may_continue && !rem_b.is_empty() {
            let (more_b, cont) = self.load(rem_b, kind_b, already_b + loaded_b.len(), decode_b)?;
            loaded_b.extend(more_b);
            may_continue = cont;
        }
        Ok((loaded_a, loaded_b, may_continue))
    }
}

/// The items of `srcs` without the repeated addresses: the first element with one decides.
fn unique(srcs: impl IntoIterator<Item = Requested>) -> Vec<Requested> {
    let mut seen = HashSet::new();
    srcs.into_iter()
        .filter(|req| seen.insert(req.url.clone()))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn load_network_subresources(
    html: &str,
    base_url: &ParsedUrl,
    header_policy: Option<ReferrerPolicy>,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
    cookie_jar: Option<&Arc<Mutex<CookieJar>>>,
    image_mode: ImageMode,
) -> Result<LoadedSubresources, LumenError> {
    let mut loaded = LoadedSubresources::new(image_mode);
    loaded.image_state.header_policy = header_policy;
    let Ok(parsed) = parse_html_with_scripting(html, &options.limits, true) else {
        return Ok(loaded);
    };
    let mut loader = SubresourceLoader {
        base_url,
        referrer_policy: loaded.image_state.referrer_policy(&parsed.document),
        cancel,
        next_request_id,
        options,
        cookie_jar,
        started: 0,
        warnings: Vec::new(),
    };
    let outcome = load_page_resources(&parsed, &mut loader, &mut loaded);
    loaded.image_state.started = loader.started;
    loaded.image_state.network = Some(base_url.clone());
    loaded.warnings.append(&mut loader.warnings);
    outcome.map(|()| loaded)
}

fn load_page_resources(
    parsed: &lumen_html::HtmlParseOutput,
    loader: &mut SubresourceLoader<'_>,
    loaded: &mut LoadedSubresources,
) -> Result<(), LumenError> {
    let (base_url, options) = (loader.base_url, loader.options);
    let limits = &options.limits;

    let doc = &parsed.document;
    let mut link_policies = HashMap::new();
    for link in doc.elements_by_tag_name("link") {
        let is_sheet = doc.get_attribute(link, "rel").is_some_and(|rel| {
            rel.split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case("stylesheet"))
        });
        if let Some(href) = doc.get_attribute(link, "href").filter(|_| is_sheet) {
            link_policies
                .entry(href.trim())
                .or_insert_with(|| element_policy(doc, link));
        }
    }
    let sheets = unique(
        parsed
            .stylesheet_sources
            .iter()
            .filter_map(|source| match source {
                StylesheetSource::ExternalHref(href) => Some(Requested::from_page(
                    href.clone(),
                    link_policies.get(href.as_str()).copied().flatten(),
                )),
                StylesheetSource::Inline(_) => None,
            }),
    );
    let scripts = unique(
        parsed
            .document
            .collect_script_elements()
            .into_iter()
            .filter_map(|(script, source)| match source {
                ScriptSource::External(src) => {
                    Some(Requested::from_page(src, element_policy(doc, script)))
                }
                ScriptSource::Inline(_) => None,
            }),
    );
    let (embedded, remote): (Vec<Requested>, Vec<Requested>) = scripts
        .into_iter()
        .partition(|req| crate::data_url::is_data_url(&req.url));
    for req in embedded {
        let src = req.url;
        if let Err(violation) = check_limit(
            LimitKind::ExternalScripts,
            loaded.external_scripts.len() + 1,
            limits.max_external_scripts,
        ) {
            loader.warnings.push(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                violation.kind.as_str(),
                violation.to_string(),
            ));
            break;
        }
        match crate::data_url::decode_data_url(
            &src,
            Subsystem::Script,
            LimitKind::ScriptBytes,
            limits.max_script_bytes,
        ) {
            Ok(bytes) => {
                loaded
                    .external_scripts
                    .insert(src, decode_utf8_html(&bytes));
            }
            Err(err) => loader.warnings.push(err),
        }
    }
    let css_kind = SubresourceKind {
        subsystem: Subsystem::Css,
        bytes: (LimitKind::CssBytes, limits.max_css_bytes),
        count: None,
    };
    let script_kind = SubresourceKind {
        subsystem: Subsystem::Script,
        bytes: (LimitKind::ScriptBytes, limits.max_script_bytes),
        count: Some((LimitKind::ExternalScripts, limits.max_external_scripts)),
    };
    let (sheets, scripts, may_continue) = loader.load_pair(
        sheets,
        css_kind,
        0,
        |href, bytes| {
            let css = decode_utf8_html(&bytes);
            Ok(match base_url.resolve(href, limits) {
                Ok(sheet_url) => rebase_css_urls(&css, &sheet_url, limits),
                Err(_) => css,
            })
        },
        remote,
        script_kind,
        loaded.external_scripts.len(),
        |_, bytes| Ok(decode_utf8_html(&bytes)),
    )?;
    loaded.external_stylesheets.extend(sheets);
    loaded.external_scripts.extend(scripts);
    if !may_continue {
        return Ok(());
    }

    let (fonts, style_images, style_referrers) = collect_style_resources(
        &parsed.document,
        Some(base_url),
        &loaded.external_stylesheets,
        options,
        &mut loader.warnings,
    );
    loaded.image_state.style_referrers = style_referrers;
    let font_kind = SubresourceKind {
        subsystem: Subsystem::Font,
        bytes: (LimitKind::FontBytes, limits.max_font_bytes),
        count: Some((LimitKind::WebFonts, limits.max_web_fonts)),
    };
    let media = MediaContext::new(options.width, options.height);
    let shown = doc
        .elements_by_tag_name("img")
        .into_iter()
        .filter_map(|img| {
            let source = lumen_css::image_source(doc, img, &media)?;
            Some(Requested::from_page(source.url, element_policy(doc, img)))
        });
    let images = unique(shown.chain(style_images));
    loaded
        .image_state
        .remember(images.iter().map(|req| req.url.as_str()), limits);
    if loaded.image_mode == ImageMode::KeepEncoded {
        let (fonts, images, _) = loader.load_pair(
            fonts,
            font_kind,
            0,
            |_, bytes| Ok(bytes),
            images,
            image_kind(limits),
            0,
            |_, bytes| Ok(bytes),
        )?;
        loaded.web_fonts.extend(fonts);
        loaded.encoded_images.extend(images);
    } else {
        let (fonts, images, _) = loader.load_pair(
            fonts,
            font_kind,
            0,
            |_, bytes| Ok(bytes),
            images,
            image_kind(limits),
            0,
            |src, bytes| {
                decode_image_or_svg(&bytes, limits).map_err(|err| {
                    let resource = if crate::data_url::is_data_url(src) {
                        "embedded image".to_string()
                    } else {
                        base_url.resolve(src, limits).map_or_else(
                            |_| "image".to_string(),
                            |url| resource_label(Subsystem::Image, &url),
                        )
                    };
                    let err = err.with_context(resource);
                    report_error(&err);
                    err
                })
            },
        )?;
        loaded.web_fonts.extend(fonts);
        loaded.images.extend(images);
    }
    Ok(())
}

/// Download limits for images.
fn image_kind(limits: &ResourceLimits) -> SubresourceKind {
    SubresourceKind {
        subsystem: Subsystem::Image,
        bytes: (LimitKind::ImageBytes, limits.max_image_bytes),
        count: Some((LimitKind::ImagesPerDocument, limits.max_images_per_document)),
    }
}

fn load_network_images(
    loader: &mut SubresourceLoader<'_>,
    images: Vec<Requested>,
    already_loaded: usize,
) -> Result<Vec<(String, LayoutImage)>, LumenError> {
    let (base_url, limits) = (loader.base_url, &loader.options.limits);
    let kind = image_kind(limits);
    let (images, _) = loader.load(images, kind, already_loaded, |src, bytes| {
        decode_image_or_svg(&bytes, limits).map_err(|err| {
            let resource = if crate::data_url::is_data_url(src) {
                "embedded image".to_string()
            } else {
                base_url.resolve(src, limits).map_or_else(
                    |_| "image".to_string(),
                    |url| resource_label(Subsystem::Image, &url),
                )
            };
            let err = err.with_context(resource);
            report_error(&err);
            err
        })
    })?;
    Ok(images)
}

fn load_local_subresources(
    html: &str,
    base_dir: Option<&Path>,
    root_dir: Option<&Path>,
    cancel: &CancellationToken,
    next_request_id: &mut u64,
    options: &RenderOptions,
    image_mode: ImageMode,
) -> Result<LoadedSubresources, LumenError> {
    let mut loaded = LoadedSubresources::new(image_mode);
    let Some(base) = base_dir else {
        return Ok(loaded);
    };
    let Ok(parsed) = parse_html_with_scripting(html, &options.limits, true) else {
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
        if crate::data_url::is_data_url(&src) {
            match crate::data_url::decode_data_url(
                &src,
                Subsystem::Script,
                LimitKind::ScriptBytes,
                options.limits.max_script_bytes,
            ) {
                Ok(bytes) => {
                    loaded
                        .external_scripts
                        .insert(src, decode_utf8_html(&bytes));
                    script_count += 1;
                }
                Err(err) => loaded.warnings.push(err),
            }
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

    let (font_srcs, style_images, _) = collect_style_resources(
        &parsed.document,
        None,
        &loaded.external_stylesheets,
        options,
        &mut loaded.warnings,
    );
    let mut font_count = 0usize;
    for req in font_srcs {
        let src = req.url;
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

    let sources = lumen_css::image_sources(
        &parsed.document,
        &MediaContext::new(options.width, options.height),
    )
    .into_iter()
    .chain(style_images.into_iter().map(|req| req.url));
    load_images(
        sources,
        &mut loaded,
        subresource_count,
        cancel,
        options,
        |src, warnings| {
            read_limited_local_bytes(
                base,
                root_dir,
                src,
                Subsystem::Image,
                LimitKind::ImageBytes,
                options.limits.max_image_bytes,
                cancel,
                next_request_id,
                options,
                warnings,
            )
        },
    )?;
    Ok(loaded)
}

/// Raw HTML has no base URL or filesystem authority. Only inline bytes are available.
pub(super) fn render_inline(
    html: &str,
    options: &RenderOptions,
) -> Result<RenderOutput, LumenError> {
    let mut loaded = LoadedSubresources::new(ImageMode::Decode);
    if html.len() <= options.limits.max_html_bytes
        && html
            .as_bytes()
            .windows(5)
            .any(|s| s.eq_ignore_ascii_case(b"data:"))
    {
        let parsed = parse_html_with_scripting(html, &options.limits, true)?;
        let (_, style_images, _) = collect_style_resources(
            &parsed.document,
            None,
            &loaded.external_stylesheets,
            options,
            &mut loaded.warnings,
        );
        let sources = lumen_css::image_sources(
            &parsed.document,
            &MediaContext::new(options.width, options.height),
        )
        .into_iter()
        .chain(style_images.into_iter().map(|req| req.url))
        .filter(|src| crate::data_url::is_data_url(src));
        load_images(
            sources,
            &mut loaded,
            0,
            &CancellationToken::default(),
            options,
            |src, warnings| {
                Ok(embedded_image_bytes(
                    src,
                    options.limits.max_image_bytes,
                    warnings,
                ))
            },
        )?;
    }
    let res = crate::render_document_pipeline_with_backend_and_storage_and_net(
        html,
        &loaded.external_stylesheets,
        &loaded.external_scripts,
        FrameImages::Live {
            images: &mut loaded.images,
            state: &mut loaded.image_state,
            cancel: &CancellationToken::default(),
            next_id: &mut 1,
        },
        &loaded.web_fonts,
        &loaded.warnings,
        ViewportScroll::default(),
        &Default::default(),
        &LayoutInteractionState::default(),
        None,
        None,
        None,
        None,
        None,
        options,
        false,
        true,
        &mut lumen_raster_cpu::CpuRasterizer::new(),
    )?;
    Ok(res.output)
}

fn load_images(
    sources: impl Iterator<Item = String>,
    loaded: &mut LoadedSubresources,
    mut subresource_count: usize,
    cancel: &CancellationToken,
    options: &RenderOptions,
    mut read: impl FnMut(&str, &mut Vec<LumenError>) -> Result<Option<Vec<u8>>, LumenError>,
) -> Result<(), LumenError> {
    loaded.image_state.started = subresource_count;
    let mut image_count = 0usize;
    for src_trimmed in sources {
        if cancel.is_cancelled() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "FETCH_CANCELLED",
                "local image loading cancelled",
            ));
        }
        if loaded.images.contains_key(&src_trimmed)
            || loaded
                .encoded_images
                .iter()
                .any(|(src, _)| *src == src_trimmed)
        {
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
        loaded.image_state.started = subresource_count;
        loaded
            .image_state
            .remember(std::iter::once(src_trimmed.as_str()), &options.limits);
        if let Some(bytes) = read(&src_trimmed, &mut loaded.warnings)? {
            if loaded.image_mode == ImageMode::KeepEncoded {
                loaded.encoded_images.push((src_trimmed, bytes));
                image_count += 1;
                continue;
            }
            match decode_image_or_svg(&bytes, &options.limits) {
                Ok(img) => {
                    loaded.images.insert(src_trimmed, img);
                    image_count += 1;
                }
                Err(err) => {
                    let err = err.with_context(if crate::data_url::is_data_url(&src_trimmed) {
                        "embedded image".to_string()
                    } else {
                        format!("image {src_trimmed}")
                    });
                    report_error(&err);
                    loaded.warnings.push(err);
                }
            }
        }
    }

    Ok(())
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

/// Names a subresource in warnings: its kind and address, without the query string.
fn resource_label(subsystem: Subsystem, url: &ParsedUrl) -> String {
    let kind = match subsystem {
        Subsystem::Css => "stylesheet",
        Subsystem::Script => "script",
        Subsystem::Font => "font",
        Subsystem::Image => "image",
        _ => "resource",
    };
    let mut address = format!("{}{}", url.origin_string(), url.path());
    if address.len() > 200 {
        let mut end = 200;
        while !address.is_char_boundary(end) {
            end -= 1;
        }
        address.truncate(end);
        address.push_str("...");
    }
    format!("{kind} {address}")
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

#[cfg(test)]
mod font_filter_tests {
    use super::*;

    #[test]
    fn unused_font_families_and_non_matching_unicode_ranges_are_skipped() {
        let html = r#"<!doctype html>
            <html lang="en">
            <head><style>
                @font-face { font-family: "UsedLatin"; src: url("latin.woff2"); unicode-range: U+0000-00FF; }
                @font-face { font-family: "UsedLatin"; src: url("cjk.woff2"); unicode-range: U+4E00-9FFF; }
                @font-face { font-family: "UnusedCjk"; src: url("unused.woff2"); }
                body { font-family: "UsedLatin", sans-serif; }
                .never-matched { font-family: "UnusedCjk", sans-serif; }
            </style></head>
            <body><p>Hello world</p></body>
            </html>"#;
        let limits = ResourceLimits::default();
        let doc = lumen_html::parse_html(html, &limits).expect("parse html");
        let options = RenderOptions::default();
        let mut warnings = Vec::new();
        let (fonts, _, _) = collect_style_resources(
            &doc.document,
            None,
            &HashMap::new(),
            &options,
            &mut warnings,
        );
        let urls: Vec<&str> = fonts.iter().map(|r| r.url.as_str()).collect();
        assert_eq!(urls, vec!["latin.woff2"]);
    }
}
