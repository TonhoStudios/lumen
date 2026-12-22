#![forbid(unsafe_code)]

//! Multi-process isolation, OS sandboxing policy gates, and worker supervision.
//!
//! Spawns isolated child content workers via [`SandboxSupervisor`], strips ambient environment
//! variables and privileges (`allow_filesystem = false`, `allow_network = false`,
//! `allow_gpu_window = false`), runs the content rendering pipeline strictly over validated
//! [`OsIpcChannel`] streams, records `ErrorTier::Critical` / `ErrorTier::High` diagnostics on
//! worker failure, and recovers automatically up to `ResourceLimits::max_worker_restarts`.

pub(crate) mod broker;
mod heartbeat;
mod host_fetch;
mod webview;
use std::cell::RefCell;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lumen_css::{
    compute_pseudo_styles_with_state, compute_styles_with_state, InteractionState, MediaContext,
};
use lumen_display::PaintBackend;
use lumen_error::{record, set_sandbox_log_sink_enabled, ErrorTier, LumenError, Subsystem};
use lumen_html::parse_html;
use lumen_ipc::{
    read_lipc_frame, write_lipc_frame, ContentToHost, HostToContent, IpcChannel, IpcMessage,
    OsIpcChannel,
};
use lumen_layout::{layout_with_state_and_fonts, LayoutInteractionState, ViewportScroll};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use lumen_raster_cpu::{encode_png, CpuRasterizer};
use lumen_window::ChildMemoryLimit;

use crate::{RenderMetrics, RenderOptions, RenderOutput};

const ENV_SANDBOX_WORKER: &str = "LUMEN_SANDBOX_WORKER";
const ENV_SANDBOX_IPC_ADDR: &str = "LUMEN_SANDBOX_IPC_ADDR";
/// Which [`ResourceLimits`] profile the content process uses: `strict`, `browsing`, or the
/// default profile when unset.
const ENV_SANDBOX_PROFILE: &str = "LUMEN_SANDBOX_PROFILE";
/// Script heap, in MiB, of the browsing profile the content process rebuilds: the host sizes
/// it to the device's memory.
const ENV_SANDBOX_SCRIPT_HEAP_MIB: &str = "LUMEN_SANDBOX_SCRIPT_HEAP_MIB";

/// How often the host checks the memory of the content process while it waits for it.
const MEMORY_CHECK_INTERVAL: Duration = Duration::from_millis(10);
/// How long the host waits, after a content process exits before connecting, for the report
/// that its memory limit stopped it.
const EXIT_REPORT_GRACE: Duration = Duration::from_millis(100);

static JAIL_SEQ: AtomicU64 = AtomicU64::new(1);

static PROCESS_SANDBOX_ACTIVE: AtomicBool = AtomicBool::new(false);
static PROCESS_ALLOW_FS: AtomicBool = AtomicBool::new(true);
static PROCESS_ALLOW_NET: AtomicBool = AtomicBool::new(true);
static PROCESS_ALLOW_GPU: AtomicBool = AtomicBool::new(true);
static PROCESS_MAX_MEM: AtomicUsize = AtomicUsize::new(usize::MAX);

thread_local! {
    static THREAD_SANDBOX_OVERRIDE: RefCell<Option<SandboxPolicy>> = const { RefCell::new(None) };
}

/// Runtime capability policy enforced inside an isolated content worker process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxPolicy {
    pub allow_filesystem: bool,
    pub allow_network: bool,
    pub allow_gpu_window: bool,
    pub max_memory_bytes: usize,
}

impl SandboxPolicy {
    /// Strict sandbox policy for untrusted content workers: zero ambient filesystem, network, or
    /// GPU/window access, bounded by `limits.max_sandbox_memory_bytes`.
    #[must_use]
    pub const fn strict_content(limits: &ResourceLimits) -> Self {
        Self {
            allow_filesystem: false,
            allow_network: false,
            allow_gpu_window: false,
            max_memory_bytes: limits.max_sandbox_memory_bytes,
        }
    }
}

/// RAII thread-local guard activating a [`SandboxPolicy`] for deterministic in-process tests
/// without mutating process-wide sandbox state for sibling test threads.
pub struct ScopedSandboxGuard {
    prev: Option<SandboxPolicy>,
}

impl ScopedSandboxGuard {
    /// Activates `policy` on the current thread until the returned guard is dropped.
    #[must_use]
    pub fn new(policy: SandboxPolicy) -> Self {
        let prev = THREAD_SANDBOX_OVERRIDE.with(|cell| cell.replace(Some(policy)));
        Self { prev }
    }
}

impl Drop for ScopedSandboxGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        THREAD_SANDBOX_OVERRIDE.with(|cell| cell.replace(prev));
    }
}

fn active_sandbox_policy() -> Option<SandboxPolicy> {
    if let Some(local) = THREAD_SANDBOX_OVERRIDE.with(|cell| *cell.borrow()) {
        return Some(local);
    }
    if PROCESS_SANDBOX_ACTIVE.load(Ordering::SeqCst) {
        return Some(SandboxPolicy {
            allow_filesystem: PROCESS_ALLOW_FS.load(Ordering::SeqCst),
            allow_network: PROCESS_ALLOW_NET.load(Ordering::SeqCst),
            allow_gpu_window: PROCESS_ALLOW_GPU.load(Ordering::SeqCst),
            max_memory_bytes: PROCESS_MAX_MEM.load(Ordering::SeqCst),
        });
    }
    None
}

/// Returns `true` when content sandboxing is active for the current thread or process.
#[must_use]
pub fn is_content_sandbox_active() -> bool {
    active_sandbox_policy().is_some()
}

/// Permanently transitions the current process into an unprivileged content sandbox matching
/// `policy`. Subsequent calls can only tighten restrictions, never relax them.
pub fn enter_content_sandbox(policy: SandboxPolicy) -> Result<(), LumenError> {
    if PROCESS_SANDBOX_ACTIVE.load(Ordering::SeqCst) {
        let cur_fs = PROCESS_ALLOW_FS.load(Ordering::SeqCst);
        let cur_net = PROCESS_ALLOW_NET.load(Ordering::SeqCst);
        let cur_gpu = PROCESS_ALLOW_GPU.load(Ordering::SeqCst);
        let cur_mem = PROCESS_MAX_MEM.load(Ordering::SeqCst);
        if (!cur_fs && policy.allow_filesystem)
            || (!cur_net && policy.allow_network)
            || (!cur_gpu && policy.allow_gpu_window)
            || policy.max_memory_bytes > cur_mem
        {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Engine,
                "SANDBOX_RELAXATION_DENIED",
                "cannot relax active process sandbox policy",
            ));
        }
        PROCESS_ALLOW_FS.fetch_and(policy.allow_filesystem, Ordering::SeqCst);
        PROCESS_ALLOW_NET.fetch_and(policy.allow_network, Ordering::SeqCst);
        PROCESS_ALLOW_GPU.fetch_and(policy.allow_gpu_window, Ordering::SeqCst);
        PROCESS_MAX_MEM.fetch_min(policy.max_memory_bytes, Ordering::SeqCst);
    } else {
        PROCESS_ALLOW_FS.store(policy.allow_filesystem, Ordering::SeqCst);
        PROCESS_ALLOW_NET.store(policy.allow_network, Ordering::SeqCst);
        PROCESS_ALLOW_GPU.store(policy.allow_gpu_window, Ordering::SeqCst);
        PROCESS_MAX_MEM.store(policy.max_memory_bytes, Ordering::SeqCst);
        PROCESS_SANDBOX_ACTIVE.store(true, Ordering::SeqCst);
    }

    if !policy.allow_filesystem {
        set_sandbox_log_sink_enabled(false);
    }
    Ok(())
}

/// Fails closed when sandbox policy denies direct filesystem access.
pub fn enforce_sandbox_filesystem_access(op: &str) -> Result<(), LumenError> {
    if active_sandbox_policy().is_some_and(|p| !p.allow_filesystem) {
        return Err(record(
            ErrorTier::High,
            Subsystem::Engine,
            "SANDBOX_FILESYSTEM_DENIED",
            format!("blocked filesystem access in sandboxed content worker: {op}"),
        ));
    }
    Ok(())
}

/// Whether this process can reach the network, directly or through its host.
pub(crate) fn network_reachable() -> bool {
    broker::available() || active_sandbox_policy().is_none_or(|p| p.allow_network)
}

/// Fails closed when this process has no way to the network: the sandbox denies direct access
/// and no host serves its requests.
pub(crate) fn enforce_network_reachable(op: &str) -> Result<(), LumenError> {
    if broker::available() {
        Ok(())
    } else {
        enforce_sandbox_network_access(op)
    }
}

/// Fails closed when sandbox policy denies direct network/socket access.
pub fn enforce_sandbox_network_access(op: &str) -> Result<(), LumenError> {
    if active_sandbox_policy().is_some_and(|p| !p.allow_network) {
        return Err(record(
            ErrorTier::High,
            Subsystem::Net,
            "SANDBOX_NETWORK_DENIED",
            format!("blocked network access in sandboxed content worker: {op}"),
        ));
    }
    Ok(())
}

/// Fails closed when sandbox policy denies direct GPU or native window access.
pub fn enforce_sandbox_gpu_window_access(op: &str) -> Result<(), LumenError> {
    if active_sandbox_policy().is_some_and(|p| !p.allow_gpu_window) {
        return Err(record(
            ErrorTier::Critical,
            Subsystem::Window,
            "SANDBOX_WINDOW_DENIED",
            format!("blocked GPU/window access in sandboxed content worker: {op}"),
        ));
    }
    Ok(())
}

/// The browsing profile the host asked for: its script heap comes from
/// [`ENV_SANDBOX_SCRIPT_HEAP_MIB`], rounded into the profile's range, or is the smallest one.
fn browsing_limits_from_env() -> ResourceLimits {
    let heap_mib = env::var(ENV_SANDBOX_SCRIPT_HEAP_MIB)
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok());
    heap_mib.map_or_else(ResourceLimits::browsing, |mib| {
        ResourceLimits::browsing_with_script_heap(mib.saturating_mul(1024 * 1024))
    })
}

/// The profile environment of a content process running under `limits`: the name of the
/// profile and, for browsing, its script heap in MiB. Custom limits cannot travel through
/// the environment; the content process then uses the default profile.
fn sandbox_profile_env(limits: &ResourceLimits) -> Option<(&'static str, Option<usize>)> {
    if *limits == ResourceLimits::strict_for_tests() {
        Some(("strict", None))
    } else {
        limits
            .browsing_script_heap()
            .map(|heap| ("browsing", Some(heap / (1024 * 1024))))
    }
}

/// Entrypoint check invoked at startup by binaries/test runners: when `LUMEN_SANDBOX_WORKER` equals
/// `"content"`, enters the sandbox loop over the inherited or loopback OS IPC stream and exits the
/// child process cleanly once finished. Returns `false` in normal host processes.
pub fn maybe_run_sandbox_worker_from_env() -> bool {
    if env::var_os(ENV_SANDBOX_WORKER).as_deref() != Some(OsStr::new("content")) {
        return false;
    }

    let limits = match env::var_os(ENV_SANDBOX_PROFILE)
        .as_deref()
        .and_then(OsStr::to_str)
    {
        Some("strict") => ResourceLimits::strict_for_tests(),
        Some("browsing") => browsing_limits_from_env(),
        _ => ResourceLimits::default(),
    };
    let ipc_addr = env::var(ENV_SANDBOX_IPC_ADDR).ok();

    env::remove_var(ENV_SANDBOX_WORKER);
    env::remove_var(ENV_SANDBOX_IPC_ADDR);
    env::remove_var(ENV_SANDBOX_PROFILE);
    env::remove_var(ENV_SANDBOX_SCRIPT_HEAP_MIB);

    if let Some(addr) = ipc_addr {
        if let Ok(stream) = TcpStream::connect(&addr) {
            let _ = stream.set_nodelay(true);
            if let Ok(reader) = stream.try_clone() {
                // Reserve the script stack before entering the sandbox. Inside it the
                // interpreter runs on this same thread, including event callbacks.
                let result =
                    crate::script_thread::run_on_script_stack("content worker", move || {
                        let writer = heartbeat::SharedWriter::new(stream);
                        let busy = heartbeat::BusyFlag::default();
                        let _beat =
                            heartbeat::Heartbeat::start(writer.clone(), busy.clone(), limits);
                        let messages = broker::start(reader, Box::new(writer.clone()), limits);
                        // Characters the page's fonts lack use the host's system fonts.
                        lumen_font::enable_system_fallback_fonts_from(Box::new(
                            broker::system_font,
                        ));
                        let next = move || match messages.recv() {
                            Ok(Ok(msg)) => Ok(Some(msg)),
                            Ok(Err(err)) if err.code == "IPC_CHANNEL_CLOSED" => Ok(None),
                            Ok(Err(err)) => Err(err),
                            Err(_) => Ok(None),
                        };
                        content_worker_loop(next, writer, limits, &busy)
                    });
                std::process::exit(if matches!(result, Ok(Ok(()))) { 0 } else { 103 });
            }
        }
        std::process::exit(102);
    }

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let _ = run_content_worker_over_streams(stdin.lock(), stdout.lock(), limits);
    std::process::exit(0);
}

/// Enters strict content sandboxing and processes bounded [`HostToContent`] commands over
/// `(reader, writer)` until [`HostToContent::Shutdown`], crash, or stream closure.
pub fn run_content_worker_over_streams<R: Read, W: Write>(
    mut reader: R,
    writer: W,
    limits: ResourceLimits,
) -> Result<(), LumenError> {
    let next = move || match read_lipc_frame(&mut reader, &limits) {
        Ok(frame) => HostToContent::decode_ipc(&frame, &limits).map(Some),
        Err(err) if err.code == "IPC_CHANNEL_CLOSED" => Ok(None),
        Err(err) => Err(err),
    };
    content_worker_loop(next, writer, limits, &heartbeat::BusyFlag::default())
}

/// The request loop of a content process. `next` returns the next message from the host, or
/// `None` once the host closed the channel. `busy` is set while a request is being handled, so
/// a watchdog can tell the host the process is still working.
fn content_worker_loop<W: Write>(
    mut next: impl FnMut() -> Result<Option<HostToContent>, LumenError>,
    mut writer: W,
    limits: ResourceLimits,
    busy: &heartbeat::BusyFlag,
) -> Result<(), LumenError> {
    enter_content_sandbox(SandboxPolicy::strict_content(&limits))?;

    let mut view = webview::WorkerView::default();
    let mut last_html: Option<String> = None;
    let mut vp_w: u32 = 800;
    let mut vp_h: u32 = 600;
    let mut scroll = ViewportScroll::default();
    let mut last_mem_bytes: u64 = 0;

    loop {
        let Some(msg) = next()? else {
            return Ok(());
        };
        busy.set(true);
        let handled = handle_worker_message(
            msg,
            &mut writer,
            &limits,
            &mut WorkerState {
                view: &mut view,
                last_html: &mut last_html,
                vp_w: &mut vp_w,
                vp_h: &mut vp_h,
                scroll: &mut scroll,
                last_mem_bytes: &mut last_mem_bytes,
            },
        );
        busy.set(false);
        match handled? {
            WorkerFlow::Continue => {}
            WorkerFlow::Stop => return Ok(()),
        }
    }
}

enum WorkerFlow {
    Continue,
    Stop,
}

struct WorkerState<'a> {
    view: &'a mut webview::WorkerView,
    last_html: &'a mut Option<String>,
    vp_w: &'a mut u32,
    vp_h: &'a mut u32,
    scroll: &'a mut ViewportScroll,
    last_mem_bytes: &'a mut u64,
}

fn handle_worker_message<W: Write>(
    msg: HostToContent,
    writer: &mut W,
    limits: &ResourceLimits,
    state: &mut WorkerState<'_>,
) -> Result<WorkerFlow, LumenError> {
    {
        match msg {
            HostToContent::View(request) => {
                if let Err(err) = state.view.update(request, writer, limits) {
                    send_error_event(writer, &err, limits)?;
                }
            }
            HostToContent::LoadDocument {
                html,
                viewport_width,
                viewport_height,
            } => {
                if let Err(violation) = check_limit(
                    LimitKind::SandboxMemoryBytes,
                    html.len(),
                    limits.max_sandbox_memory_bytes,
                ) {
                    let err = LumenError::from_limit(ErrorTier::High, Subsystem::Limits, violation);
                    let _ = send_error_event(writer, &err, limits);
                    return Err(err);
                }

                *state.vp_w = viewport_width;
                *state.vp_h = viewport_height;
                *state.scroll = ViewportScroll::default();
                *state.last_html = Some(html.clone());

                match render_worker_display_list(
                    &html,
                    *state.vp_w,
                    *state.vp_h,
                    *state.scroll,
                    limits,
                ) {
                    Ok((display_list, warnings, estimated_bytes)) => {
                        *state.last_mem_bytes = estimated_bytes;
                        for warning in &warnings {
                            send_error_event(writer, warning, limits)?;
                        }
                        write_lipc_frame(writer, &ContentToHost::FrameReady(display_list), limits)?;
                    }
                    Err(err) => {
                        let _ = send_error_event(writer, &err, limits);
                        return Err(err);
                    }
                }
            }
            HostToContent::Resize { width, height } => {
                *state.vp_w = width;
                *state.vp_h = height;
                if let Some(html) = state.last_html.as_deref() {
                    let (display_list, warnings, estimated_bytes) = render_worker_display_list(
                        html,
                        *state.vp_w,
                        *state.vp_h,
                        *state.scroll,
                        limits,
                    )?;
                    *state.last_mem_bytes = estimated_bytes;
                    for warning in &warnings {
                        send_error_event(writer, warning, limits)?;
                    }
                    write_lipc_frame(writer, &ContentToHost::FrameReady(display_list), limits)?;
                }
            }
            HostToContent::Scroll { delta_x, delta_y } => {
                state.scroll.scroll_x = (state.scroll.scroll_x + delta_x).max(0.0);
                state.scroll.scroll_y = (state.scroll.scroll_y + delta_y).max(0.0);
                if let Some(html) = state.last_html.as_deref() {
                    let (display_list, warnings, estimated_bytes) = render_worker_display_list(
                        html,
                        *state.vp_w,
                        *state.vp_h,
                        *state.scroll,
                        limits,
                    )?;
                    *state.last_mem_bytes = estimated_bytes;
                    for warning in &warnings {
                        send_error_event(writer, warning, limits)?;
                    }
                    write_lipc_frame(writer, &ContentToHost::FrameReady(display_list), limits)?;
                }
            }
            HostToContent::PingSandbox => {
                let fs_blocked = enforce_sandbox_filesystem_access("probe").is_err();
                let net_blocked = enforce_sandbox_network_access("probe").is_err();
                let gpu_blocked = enforce_sandbox_gpu_window_access("probe").is_err();
                let env_clean = ambient_environment_is_stripped();
                let estimated_mem_bytes =
                    estimate_worker_memory_bytes(*state.last_mem_bytes).max(*state.last_mem_bytes);

                write_lipc_frame(
                    writer,
                    &ContentToHost::SandboxStatus {
                        pid: std::process::id(),
                        sandboxed: is_content_sandbox_active() && env_clean,
                        fs_blocked,
                        net_blocked,
                        gpu_blocked,
                        estimated_mem_bytes,
                    },
                    limits,
                )?;
            }
            HostToContent::SimulateCrash => {
                std::process::exit(101);
            }
            HostToContent::Shutdown => {
                return Ok(WorkerFlow::Stop);
            }
            HostToContent::PointerEvent { .. }
            | HostToContent::NavigateBack
            | HostToContent::NavigateForward
            | HostToContent::KeyInput { .. }
            | HostToContent::TextInput { .. }
            | HostToContent::FocusNode { .. } => {}
            // Answers to requests this process made; without a broker there are none.
            HostToContent::FetchResponse { .. }
            | HostToContent::FetchFailed { .. }
            | HostToContent::SystemFontData { .. } => {}
        }
    }
    Ok(WorkerFlow::Continue)
}

fn send_error_event<W: Write>(
    writer: &mut W,
    err: &LumenError,
    limits: &ResourceLimits,
) -> Result<(), LumenError> {
    write_lipc_frame(
        writer,
        &ContentToHost::ErrorEvent {
            tier: err.tier,
            code: err.code.to_string(),
            message: err.message.clone(),
        },
        limits,
    )?;
    Ok(())
}

fn render_worker_display_list(
    html: &str,
    vp_width: u32,
    vp_height: u32,
    scroll: ViewportScroll,
    limits: &ResourceLimits,
) -> Result<(lumen_display::DisplayList, Vec<LumenError>, u64), LumenError> {
    if let Err(violation) = limits.validate_framebuffer_dimensions(vp_width, vp_height) {
        return Err(LumenError::from_limit(
            ErrorTier::Medium,
            Subsystem::Engine,
            violation,
        ));
    }
    if vp_width == 0 || vp_height == 0 {
        return Err(LumenError::new(
            ErrorTier::Medium,
            Subsystem::Engine,
            "INVALID_VIEWPORT_DIMENSIONS",
            format!("viewport dimensions must be non-zero, got {vp_width}x{vp_height}"),
        ));
    }

    let mut html_out = parse_html(html, limits)?;
    let mut warnings = html_out.warnings;

    let empty_ext = std::collections::HashMap::new();
    let empty_ext_fonts = std::collections::HashMap::new();
    let empty_images = std::collections::HashMap::new();
    let css_state = InteractionState {
        viewport: MediaContext::new(vp_width, vp_height),
        ..InteractionState::default()
    };
    let mut layout_state = LayoutInteractionState::default();
    let may_have_scripts = html
        .as_bytes()
        .windows(7)
        .any(|w| w.eq_ignore_ascii_case(b"<script"));
    if may_have_scripts {
        crate::precompute_layout_rects_if_needed(
            &mut html_out.document,
            &empty_ext,
            &empty_images,
            scroll,
            &css_state,
            &layout_state,
            vp_width,
            vp_height,
            limits,
        )?;
    }

    let (_script_ctx, script_warnings) = crate::execute_document_scripts_with_context(
        &mut html_out.document,
        may_have_scripts,
        &empty_ext,
        &empty_ext,
        vp_width,
        vp_height,
        "local://document/",
        None,
        None,
        limits,
    );
    warnings.extend(script_warnings);

    let media = MediaContext::new(vp_width, vp_height);
    let stylesheets = crate::parse_document_stylesheets(
        &html_out.document,
        &std::collections::HashMap::new(),
        &media,
        limits,
        &mut warnings,
    );
    let styles = compute_styles_with_state(&html_out.document, &stylesheets, &css_state, limits)?;
    let font_registry =
        crate::build_font_registry(&stylesheets, &empty_ext_fonts, limits, &mut warnings);
    let (mut styles, settled_state) = crate::container_queries::settle_document_styles(
        &html_out.document,
        &stylesheets,
        &css_state,
        styles,
        &crate::container_queries::LayoutInputs {
            fonts: &font_registry,
            images: &empty_images,
            layout_state: &layout_state,
            viewport: (vp_width, vp_height),
            scroll,
        },
        limits,
    )?;
    let css_state = settled_state.unwrap_or(css_state);
    layout_state.pseudo_styles = compute_pseudo_styles_with_state(
        &html_out.document,
        &stylesheets,
        &styles,
        &css_state,
        limits,
    )?;
    if !stylesheets.iter().all(|s| s.keyframes.is_empty())
        && styles.iter().any(|s| !s.animations.is_empty())
    {
        let keyframes_by_name = crate::collect_keyframes_by_name(&stylesheets);
        crate::apply_initial_keyframes_in_place(
            &html_out.document,
            &mut styles,
            &keyframes_by_name,
            limits,
            &mut warnings,
        );
    }
    let (layout_tree, display_list) = layout_with_state_and_fonts(
        &html_out.document,
        &styles,
        &font_registry,
        &empty_images,
        vp_width,
        vp_height,
        scroll,
        &layout_state,
        limits,
    )?;
    crate::populate_document_layout_rects(&mut html_out.document, &layout_tree);

    let estimated = (html.len()
        + html_out.document.node_count() * 64
        + layout_tree.box_count() * 128
        + display_list.items.len() * 48) as u64;
    if let Err(violation) = check_limit(
        LimitKind::SandboxMemoryBytes,
        estimated as usize,
        limits.max_sandbox_memory_bytes,
    ) {
        return Err(LumenError::from_limit(
            ErrorTier::High,
            Subsystem::Limits,
            violation,
        ));
    }

    Ok((display_list, warnings, estimated))
}

fn ambient_environment_is_stripped() -> bool {
    const AMBIENT_KEYS: [&str; 6] = [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
    ];
    AMBIENT_KEYS.iter().all(|key| env::var_os(key).is_none())
}

#[cfg(target_os = "linux")]
fn estimate_worker_memory_bytes(fallback: u64) -> u64 {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                if let Some(kib_str) = rest.split_whitespace().next() {
                    if let Ok(kib) = kib_str.parse::<u64>() {
                        return kib.saturating_mul(1024);
                    }
                }
            }
        }
    }
    fallback
}

#[cfg(not(target_os = "linux"))]
fn estimate_worker_memory_bytes(fallback: u64) -> u64 {
    fallback
}

struct ActiveWorker {
    child: Child,
    channel: OsIpcChannel<HostToContent, ContentToHost>,
    jail_dir: PathBuf,
    worker_pid: u32,
    startup_micros: u128,
    /// The memory limit the operating system holds the content process to.
    memory: ChildMemoryLimit,
}

impl ActiveWorker {
    fn retire(mut self) {
        // A process over its memory limit gets no time to take more.
        if self.memory.limit_reached() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        } else {
            let _ = self.channel.send(&HostToContent::Shutdown);
        }
        drop(self.channel);
        await_child_exit_or_kill(&mut self.child, Duration::from_millis(150));
        cleanup_jail_dir(&self.jail_dir);
    }

    /// Waits for the next message of the content process, watching its memory meanwhile.
    fn recv(&self, timeout_ms: u64) -> Result<ContentToHost, LumenError> {
        recv_with_timeout(
            &self.channel,
            self.worker_pid,
            timeout_ms,
            Some(&self.memory),
        )
    }
}

/// Host-side multi-process supervisor owning an isolated sandboxed content worker subprocess,
/// communicating exclusively via [`OsIpcChannel`], containing worker crashes, and recovering up to
/// `ResourceLimits::max_worker_restarts`.
pub struct SandboxSupervisor {
    active: Option<ActiveWorker>,
    options: RenderOptions,
    last_worker_pid: u32,
    last_startup_micros: u128,
    crash_count: usize,
    restart_count: usize,
    test_filter: Option<String>,
    executable: Option<PathBuf>,
    pub(super) view_info: lumen_ipc::protocol::ViewInfo,
    /// Images the content process sent for embedded-document frames.
    view_images: webview::ViewImages,
    /// What the content process may fetch through this host.
    network: host_fetch::NetworkAccess,
    /// System fonts already sent to the current content process.
    served_fonts: SystemFontsServed,
}

/// The system fallback fonts a host has sent to its content process: each at most once.
#[derive(Default)]
pub(crate) struct SystemFontsServed(std::collections::HashSet<String>);

impl SystemFontsServed {
    /// The answer to a content process asking for system font `name`: its file when this
    /// host uses system fallback fonts, `name` is one of their fixed candidates and it was
    /// not sent before; otherwise none.
    pub(crate) fn answer(&mut self, request_id: u64, name: String) -> HostToContent {
        let bytes = if lumen_font::system_fallback_fonts_enabled() && self.0.insert(name.clone()) {
            lumen_font::system_fallback_font_bytes(&name)
        } else {
            None
        };
        HostToContent::SystemFontData { request_id, bytes }
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

impl SandboxSupervisor {
    /// Spawns a fresh sandboxed content worker subprocess from the current executable.
    pub fn spawn(options: RenderOptions) -> Result<Self, LumenError> {
        Self::spawn_internal(options, None, None)
    }

    /// Spawns a sandboxed content worker using a test binary filter (`--exact <test_name>`) so
    /// integration tests can spawn self-contained sandboxed worker processes without relying on an
    /// external helper binary.
    pub fn spawn_for_test(options: RenderOptions, test_name: &str) -> Result<Self, LumenError> {
        Self::spawn_internal(options, Some(test_name.to_string()), None)
    }

    /// Start a dedicated worker at a caller-selected absolute path.
    pub fn spawn_executable(options: RenderOptions, path: &Path) -> Result<Self, LumenError> {
        if !path.is_absolute() || !path.is_file() {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Engine,
                "WORKER_PATH",
                "missing absolute content executable",
            ));
        }
        Self::spawn_internal(options, None, Some(path.to_owned()))
    }

    fn spawn_internal(
        options: RenderOptions,
        test_filter: Option<String>,
        executable: Option<PathBuf>,
    ) -> Result<Self, LumenError> {
        let worker = spawn_worker_process(options, test_filter.as_deref(), executable.as_deref())?;
        let last_worker_pid = worker.worker_pid;
        let last_startup_micros = worker.startup_micros;
        Ok(Self {
            active: Some(worker),
            options,
            last_worker_pid,
            last_startup_micros,
            crash_count: 0,
            restart_count: 0,
            test_filter,
            executable,
            view_info: Default::default(),
            view_images: Default::default(),
            network: Default::default(),
            served_fonts: SystemFontsServed::default(),
        })
    }

    /// Returns the OS process ID of the currently supervised sandboxed content worker.
    #[must_use]
    pub const fn worker_pid(&self) -> u32 {
        self.last_worker_pid
    }

    /// Returns sandboxed worker startup latency (spawn + OS IPC connect + sandbox handshake) in
    /// microseconds.
    #[must_use]
    pub const fn startup_micros(&self) -> u128 {
        self.last_startup_micros
    }

    /// Returns the number of worker crashes observed by this supervisor.
    #[must_use]
    pub const fn crash_count(&self) -> usize {
        self.crash_count
    }

    /// Returns how many times this supervisor has automatically restarted the content worker.
    #[must_use]
    pub const fn restart_count(&self) -> usize {
        self.restart_count
    }

    /// Sends [`HostToContent::PingSandbox`] to the child worker and awaits [`ContentToHost::SandboxStatus`].
    pub fn ping_sandbox(&mut self) -> Result<ContentToHost, LumenError> {
        let Some(worker) = self.active.as_ref() else {
            return Err(record(
                ErrorTier::High,
                Subsystem::Engine,
                "NO_ACTIVE_WORKER",
                "no active sandboxed worker is running",
            ));
        };
        worker.channel.send(&HostToContent::PingSandbox)?;
        worker.recv(self.options.limits.worker_timeout_ms)
    }

    /// Sends HTML to the sandboxed child worker for parsing, styling, and layout over
    /// [`OsIpcChannel`], receives the serialized `DisplayList`, and rasterizes + encodes PNG on the
    /// privileged host. Automatically recovers and retries once if the content worker crashes.
    pub fn render_html(&mut self, html: &str) -> Result<RenderOutput, LumenError> {
        match self.render_html_once(html) {
            Ok(out) => Ok(out),
            Err(err) if err.code == "IPC_CHANNEL_CLOSED" => {
                self.handle_unexpected_worker_loss()?;
                self.render_html_once(html)
            }
            // The same document would only reach the limit again: replace the process and
            // report the limit.
            Err(err) if err.code == LimitKind::SandboxMemoryBytes.as_str() => {
                self.replace_worker_over_memory_limit()?;
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    fn render_html_once(&mut self, html: &str) -> Result<RenderOutput, LumenError> {
        let Some(worker) = self.active.as_ref() else {
            return Err(record(
                ErrorTier::High,
                Subsystem::Engine,
                "NO_ACTIVE_WORKER",
                "no active sandboxed worker is running",
            ));
        };
        let start = Instant::now();
        let sent_bytes = worker.channel.send(&HostToContent::LoadDocument {
            html: html.to_string(),
            viewport_width: self.options.width,
            viewport_height: self.options.height,
        })?;

        let mut warnings = Vec::new();
        let display_list = loop {
            match worker.recv(self.options.limits.worker_timeout_ms)? {
                ContentToHost::ErrorEvent {
                    tier,
                    code,
                    message,
                } => {
                    warnings.push(record(
                        tier,
                        Subsystem::Engine,
                        "WORKER_DIAGNOSTIC",
                        format!("{code}: {message}"),
                    ));
                }
                ContentToHost::FrameReady(list) => break list,
                ContentToHost::SystemFont { request_id, name } => {
                    worker
                        .channel
                        .send(&self.served_fonts.answer(request_id, name))?;
                }
                other => {
                    return Err(record(
                        ErrorTier::High,
                        Subsystem::Ipc,
                        "UNEXPECTED_IPC_MESSAGE",
                        format!("unexpected worker message during render: {other:?}"),
                    ));
                }
            }
        };

        let mut rasterizer = CpuRasterizer::new();
        let framebuffer = rasterizer.paint(&display_list, &self.options.limits)?;
        let png_data = encode_png(&framebuffer)?;
        let display_items = display_list.items.len();
        let positioned_glyphs = display_list.glyphs.len();
        let png_bytes = png_data.len();

        Ok(RenderOutput {
            layout_tree: Default::default(),
            display_list,
            framebuffer,
            png_data,
            metrics: RenderMetrics {
                elapsed_micros: start.elapsed().as_micros(),
                dom_nodes: 0,
                layout_boxes: 0,
                display_items,
                positioned_glyphs,
                ipc_frame_bytes: sent_bytes,
                png_bytes,
            },
            warnings,
        })
    }

    /// Instructs the sandboxed child worker to terminate abruptly (`SimulateCrash`), logs an
    /// `ErrorTier::Critical` event, and restarts a fresh isolated worker up to `max_worker_restarts`.
    pub fn simulate_worker_crash(&mut self) -> Result<u32, LumenError> {
        if let Some(worker) = self.active.as_mut() {
            let _ = worker.channel.send(&HostToContent::SimulateCrash);
            await_child_exit_or_kill(
                &mut worker.child,
                Duration::from_millis(self.options.limits.worker_timeout_ms),
            );
        }
        self.handle_unexpected_worker_loss()
    }

    fn handle_unexpected_worker_loss(&mut self) -> Result<u32, LumenError> {
        self.crash_count = self.crash_count.saturating_add(1);
        let crashed_pid = self.last_worker_pid;
        if let Some(old) = self.active.take() {
            old.retire();
        }
        let _ = record(
            ErrorTier::Critical,
            Subsystem::Engine,
            "CONTENT_WORKER_CRASHED",
            format!(
                "sandboxed content worker pid={crashed_pid} terminated unexpectedly (crashes={})",
                self.crash_count
            ),
        );
        self.restart_worker()
    }

    /// Ends a content process that went over its memory limit (the host already logged it)
    /// and starts a fresh one in its place.
    pub(crate) fn replace_worker_over_memory_limit(&mut self) -> Result<u32, LumenError> {
        if let Some(old) = self.active.take() {
            old.retire();
        }
        self.restart_worker()
    }

    /// Starts a new content process once the old one is gone, within `max_worker_restarts`.
    fn restart_worker(&mut self) -> Result<u32, LumenError> {
        // A new content process holds no images, and frames from it never refer to old ones.
        self.view_images.clear();
        self.served_fonts.clear();
        let next_restarts = self.restart_count.saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::WorkerRestarts,
            next_restarts,
            self.options.limits.max_worker_restarts,
        ) {
            return Err(record(
                ErrorTier::High,
                Subsystem::Engine,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        let replacement = spawn_worker_process(
            self.options,
            self.test_filter.as_deref(),
            self.executable.as_deref(),
        )?;
        let new_pid = replacement.worker_pid;
        self.last_worker_pid = new_pid;
        self.last_startup_micros = replacement.startup_micros;
        self.restart_count = next_restarts;
        self.active = Some(replacement);
        Ok(new_pid)
    }
}

impl Drop for SandboxSupervisor {
    fn drop(&mut self) {
        if let Some(worker) = self.active.take() {
            worker.retire();
        }
    }
}

fn spawn_worker_process(
    options: RenderOptions,
    test_filter: Option<&str>,
    executable: Option<&Path>,
) -> Result<ActiveWorker, LumenError> {
    let start = Instant::now();
    let jail_dir = create_readonly_jail_dir()?;

    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(err) => {
            cleanup_jail_dir(&jail_dir);
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "SANDBOX_IPC_BIND_FAILED",
                format!("failed to bind sandbox supervisor IPC listener: {err}"),
            ));
        }
    };
    let local_addr = match listener.local_addr() {
        Ok(addr) => addr,
        Err(err) => {
            cleanup_jail_dir(&jail_dir);
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "SANDBOX_IPC_BIND_FAILED",
                format!("failed to read sandbox supervisor IPC address: {err}"),
            ));
        }
    };

    let exe_path = match executable.map_or_else(env::current_exe, |p| Ok(p.to_owned())) {
        Ok(p) => p,
        Err(err) => {
            cleanup_jail_dir(&jail_dir);
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Engine,
                "SANDBOX_SPAWN_FAILED",
                format!("failed to locate current executable for sandbox worker: {err}"),
            ));
        }
    };

    let mut cmd = Command::new(exe_path);
    cmd.env_clear();

    // On Windows, Winsock initialization in ws2_32.dll requires SystemRoot before user-level
    // sandbox gates lock down networking. No HOME/USERPROFILE/APPDATA/tokens are inherited.
    #[cfg(target_os = "windows")]
    if let Some(sys_root) = env::var_os("SystemRoot") {
        cmd.env("SystemRoot", sys_root);
    }

    if executable.is_some() {
        cmd.env("LUMEN_CONTENT_VERSION", env!("CARGO_PKG_VERSION"));
    }
    cmd.env(ENV_SANDBOX_WORKER, "content")
        .env(ENV_SANDBOX_IPC_ADDR, local_addr.to_string());
    if let Some((profile, heap_mib)) = sandbox_profile_env(&options.limits) {
        cmd.env(ENV_SANDBOX_PROFILE, profile);
        if let Some(mib) = heap_mib {
            cmd.env(ENV_SANDBOX_SCRIPT_HEAP_MIB, mib.to_string());
        }
    }

    if let Some(test_name) = test_filter {
        cmd.args(["--exact", test_name, "--nocapture"]);
    } else {
        cmd.arg("worker");
    }

    cmd.current_dir(&jail_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            cleanup_jail_dir(&jail_dir);
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Engine,
                "SANDBOX_SPAWN_FAILED",
                format!("failed to spawn sandboxed worker process: {err}"),
            ));
        }
    };

    // The limit is in place before the process connects, so before it sees any content.
    let memory_limit = u64::try_from(options.limits.max_sandbox_memory_bytes).unwrap_or(u64::MAX);
    let memory = match ChildMemoryLimit::apply(&child, memory_limit) {
        Ok(memory) => memory,
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            cleanup_jail_dir(&jail_dir);
            return Err(err);
        }
    };

    let stream = match accept_with_timeout(
        &listener,
        options.limits.worker_timeout_ms,
        &mut child,
        &memory,
    ) {
        Ok(s) => s,
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            cleanup_jail_dir(&jail_dir);
            return Err(err);
        }
    };
    let channel: OsIpcChannel<HostToContent, ContentToHost> =
        match OsIpcChannel::from_tcp_stream(stream, options.limits) {
            Ok(ch) => ch,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                cleanup_jail_dir(&jail_dir);
                return Err(err);
            }
        };
    let fallback_pid = child.id();

    let verified_pid =
        match verify_worker_handshake(&channel, fallback_pid, &memory, &options.limits) {
            Ok(pid) => pid,
            Err(err) => {
                let mut active = ActiveWorker {
                    child,
                    channel,
                    jail_dir,
                    worker_pid: fallback_pid,
                    startup_micros: 0,
                    memory,
                };
                let _ = active.channel.send(&HostToContent::Shutdown);
                drop(active.channel);
                await_child_exit_or_kill(&mut active.child, Duration::from_millis(150));
                cleanup_jail_dir(&active.jail_dir);
                return Err(err);
            }
        };

    Ok(ActiveWorker {
        child,
        channel,
        jail_dir,
        worker_pid: verified_pid,
        startup_micros: start.elapsed().as_micros(),
        memory,
    })
}

fn verify_worker_handshake(
    channel: &OsIpcChannel<HostToContent, ContentToHost>,
    fallback_pid: u32,
    memory: &ChildMemoryLimit,
    limits: &ResourceLimits,
) -> Result<u32, LumenError> {
    channel.send(&HostToContent::PingSandbox)?;
    match recv_with_timeout(
        channel,
        fallback_pid,
        limits.worker_timeout_ms,
        Some(memory),
    )? {
        ContentToHost::SandboxStatus {
            pid,
            sandboxed,
            fs_blocked,
            net_blocked,
            gpu_blocked,
            estimated_mem_bytes,
        } => {
            if pid != fallback_pid || !sandboxed || !fs_blocked || !net_blocked || !gpu_blocked {
                return Err(record(
                    ErrorTier::Critical,
                    Subsystem::Engine,
                    "SANDBOX_INIT_FAILED",
                    "content worker failed privilege verification during handshake",
                ));
            }
            if estimated_mem_bytes as usize > limits.max_sandbox_memory_bytes {
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Limits,
                    LimitKind::SandboxMemoryBytes.as_str(),
                    format!(
                        "worker memory {} exceeds limit {}",
                        estimated_mem_bytes, limits.max_sandbox_memory_bytes
                    ),
                ));
            }
            Ok(pid)
        }
        other => Err(record(
            ErrorTier::High,
            Subsystem::Ipc,
            "UNEXPECTED_IPC_MESSAGE",
            format!("expected SandboxStatus handshake, got {other:?}"),
        )),
    }
}

/// Waits up to `timeout_ms` for the next message of the content process, waiting again
/// each time it reports progress. With `memory`, a process that goes over its memory limit
/// ends the wait with a `SANDBOX_MEMORY_BYTES` error, also when the limit is what ended it.
fn recv_with_timeout(
    channel: &OsIpcChannel<HostToContent, ContentToHost>,
    worker_pid: u32,
    timeout_ms: u64,
    memory: Option<&ChildMemoryLimit>,
) -> Result<ContentToHost, LumenError> {
    let mut deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut next_memory_check = Instant::now();
    loop {
        if let Some(memory) = memory {
            if Instant::now() >= next_memory_check {
                if memory.limit_reached() {
                    return Err(memory_limit_error(worker_pid, memory));
                }
                next_memory_check = Instant::now() + MEMORY_CHECK_INTERVAL;
            }
        }
        match channel.try_recv() {
            // The content process is still working: wait for it again.
            Ok(Some(ContentToHost::Busy)) => {
                deadline = Instant::now() + Duration::from_millis(timeout_ms);
            }
            Ok(Some(msg)) => return Ok(msg),
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Err(record(
                        ErrorTier::High,
                        Subsystem::Ipc,
                        "WORKER_IPC_TIMEOUT",
                        format!(
                            "sandboxed worker pid={worker_pid} did not respond within {timeout_ms} ms"
                        ),
                    ));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            // A process the system stopped at its limit closes the channel as it ends.
            Err(err) => {
                return Err(match memory {
                    Some(memory) if memory.limit_reached() => {
                        memory_limit_error(worker_pid, memory)
                    }
                    _ => err,
                })
            }
        }
    }
}

fn memory_limit_error(worker_pid: u32, memory: &ChildMemoryLimit) -> LumenError {
    let peak = memory
        .peak_bytes()
        .map_or_else(|| "unknown".to_string(), |bytes| bytes.to_string());
    record(
        ErrorTier::High,
        Subsystem::Limits,
        LimitKind::SandboxMemoryBytes.as_str(),
        format!(
            "content process pid={worker_pid} went over its memory limit of {} bytes \
             (peak {peak} bytes); the system stopped it",
            memory.limit_bytes()
        ),
    )
}

fn await_child_exit_or_kill(child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => return,
        }
    }
}

/// Waits up to `timeout_ms` for the content process to connect. A process that
/// ends first, for instance stopped at its memory limit while starting, ends
/// the wait at once with the reason instead of a timeout.
fn accept_with_timeout(
    listener: &TcpListener,
    timeout_ms: u64,
    child: &mut Child,
    memory: &ChildMemoryLimit,
) -> Result<TcpStream, LumenError> {
    listener.set_nonblocking(true).map_err(|err| {
        record(
            ErrorTier::Critical,
            Subsystem::Ipc,
            "SANDBOX_IPC_ACCEPT_FAILED",
            format!("failed to set sandbox IPC listener non-blocking: {err}"),
        )
    })?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut next_child_check = Instant::now();
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                return Ok(stream);
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= next_child_check {
                    if memory.limit_reached() {
                        return Err(memory_limit_error(child.id(), memory));
                    }
                    if let Ok(Some(status)) = child.try_wait() {
                        // The limit can stop the child between the check above and this
                        // one, and its report can trail the exit by a moment.
                        let grace = Instant::now() + EXIT_REPORT_GRACE;
                        loop {
                            if memory.limit_reached() {
                                return Err(memory_limit_error(child.id(), memory));
                            }
                            if Instant::now() >= grace {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        return Err(record(
                            ErrorTier::Critical,
                            Subsystem::Engine,
                            "SANDBOX_WORKER_EXITED",
                            format!("sandboxed content worker exited before connecting ({status})"),
                        ));
                    }
                    next_child_check = Instant::now() + MEMORY_CHECK_INTERVAL;
                }
                if Instant::now() >= deadline {
                    return Err(record(
                        ErrorTier::Critical,
                        Subsystem::Engine,
                        "SANDBOX_INIT_TIMEOUT",
                        format!("sandboxed content worker did not connect within {timeout_ms} ms"),
                    ));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => {
                return Err(record(
                    ErrorTier::Critical,
                    Subsystem::Ipc,
                    "SANDBOX_IPC_ACCEPT_FAILED",
                    format!("failed to accept sandboxed worker IPC stream: {err}"),
                ));
            }
        }
    }
}

fn create_readonly_jail_dir() -> Result<PathBuf, LumenError> {
    let seq = JAIL_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = env::temp_dir().join(format!("lumen_sandbox_jail_{pid}_{seq}"));
    if dir.exists() {
        cleanup_jail_dir(&dir);
    }
    fs::create_dir_all(&dir).map_err(|err| {
        record(
            ErrorTier::Critical,
            Subsystem::Engine,
            "SANDBOX_JAIL_FAILED",
            format!("failed to create sandbox jail directory: {err}"),
        )
    })?;
    #[cfg(unix)]
    if let Ok(meta) = fs::metadata(&dir) {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = meta.permissions();
        perms.set_mode(0o500);
        let _ = fs::set_permissions(&dir, perms);
    }
    #[cfg(not(unix))]
    if let Ok(meta) = fs::metadata(&dir) {
        let mut perms = meta.permissions();
        perms.set_readonly(true);
        let _ = fs::set_permissions(&dir, perms);
    }
    Ok(dir)
}

fn cleanup_jail_dir(dir: &Path) {
    if !dir.exists() {
        return;
    }
    #[cfg(unix)]
    if let Ok(meta) = fs::metadata(dir) {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = meta.permissions();
        perms.set_mode(0o700);
        let _ = fs::set_permissions(dir, perms);
    }
    #[cfg(not(unix))]
    if let Ok(meta) = fs::metadata(dir) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(dir, perms);
        }
    }
    let _ = fs::remove_dir_all(dir);
}

#[cfg(test)]
mod profile_env_tests {
    use super::*;

    #[test]
    fn hosts_without_system_fallback_fonts_share_none() {
        // This test process never turns system fallback fonts on.
        let mut served = SystemFontsServed::default();
        for name in ["msyh.ttc", "../../secret.txt"] {
            assert_eq!(
                served.answer(1, name.to_string()),
                HostToContent::SystemFontData {
                    request_id: 1,
                    bytes: None
                }
            );
        }
    }

    #[test]
    fn device_sized_browsing_profiles_travel_with_their_heap() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let big = ResourceLimits::browsing_for_device(Some(16 * GIB));
        let (profile, heap_mib) = sandbox_profile_env(&big).expect("a browsing profile");
        assert_eq!(profile, "browsing");
        let heap_mib = heap_mib.expect("the heap travels with the profile");
        // What the content process rebuilds from the environment is what the host uses.
        assert_eq!(
            ResourceLimits::browsing_with_script_heap(heap_mib * 1024 * 1024),
            big
        );
        assert_eq!(
            sandbox_profile_env(&ResourceLimits::browsing()),
            Some(("browsing", Some(128)))
        );
        assert_eq!(
            sandbox_profile_env(&ResourceLimits::strict_for_tests()),
            Some(("strict", None))
        );
        let custom = ResourceLimits {
            max_dom_nodes: 3,
            ..ResourceLimits::browsing()
        };
        assert_eq!(sandbox_profile_env(&custom), None);
    }
}
