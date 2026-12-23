#![forbid(unsafe_code)]
//! Synchronous, host-driven WebView for inline HTML, files and web URLs.
//! Call [initialize] first in main, before opening windows or parsing arguments.
//! Each view owns one child process. Drive it from the host UI thread.

mod builder;
mod events;
mod frame;
mod navigation;
pub use lumen_net::CancellationToken;
#[cfg(test)]
mod tests;

pub use builder::WebViewBuilder;
pub use frame::{Frame, PixelFormat};
use lumen_display::Framebuffer;
use lumen_engine::SandboxSupervisor;
pub use lumen_error::LumenError;
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_ipc::protocol::ViewRequest;
use lumen_limits::ResourceLimits;
pub use lumen_window::{CursorIcon, KeyCode, MouseButton, WindowBackend, WindowEvent};
use std::sync::atomic::{AtomicBool, Ordering};

static INITIALIZED: AtomicBool = AtomicBool::new(false);

/// Call at process entry. In a worker this runs the content loop and exits.
/// In the host this enables creation of views.
pub fn initialize() {
    lumen_engine::maybe_run_sandbox_worker_from_env();
    INITIALIZED.store(true, Ordering::Release);
}

/// The limits a view loads pages under: the browsing profile, sized for real web pages and
/// bounding scripts by time, with a script heap sized to the device's memory. The content
/// process uses the same profile.
fn limits() -> ResourceLimits {
    ResourceLimits::browsing_for_device(lumen_window::physical_memory_bytes())
}

fn error(code: &'static str, message: &'static str) -> LumenError {
    record(ErrorTier::Medium, Subsystem::Engine, code, message)
}

/// The host owns the window. Dropping the view retires only its worker.
pub struct LumenWebView {
    worker: Option<SandboxSupervisor>,
    navigation: navigation::Navigation,
    size: (u32, u32),
    pixels: Option<Framebuffer>,
    redraw: bool,
    cursor: CursorIcon,
}

impl LumenWebView {
    pub fn builder() -> WebViewBuilder {
        WebViewBuilder::default()
    }

    fn ensure_open(&self) -> Result<(), LumenError> {
        if self.is_closed() {
            Err(error("WEBVIEW_CLOSED", "view is closed"))
        } else {
            Ok(())
        }
    }

    fn update(&mut self, request: ViewRequest) -> Result<(), LumenError> {
        let network = self.navigation.network();
        let worker = self
            .worker
            .as_mut()
            .ok_or_else(|| error("WEBVIEW_CLOSED", "view is closed"))?;
        worker.set_network(network);
        match worker.update_view(request) {
            Ok((frame, cursor)) => {
                self.redraw |= self.cursor != cursor;
                self.cursor = cursor;
                if let Some(frame) = frame {
                    self.size = (frame.width, frame.height);
                    self.pixels = Some(frame);
                    self.redraw = true;
                }
                let info = worker.view_info();
                let (target, policy) = (info.navigate.clone(), info.navigate_policy);
                if !target.is_empty() {
                    if !self.navigation.web_document() {
                        return Err(error(
                            "WEBVIEW_NAVIGATION_BLOCKED",
                            "document cannot navigate",
                        ));
                    }
                    self.follow_link(&target, policy)?;
                }
                Ok(())
            }
            Err(err) => {
                if err.code == "IPC_CHANNEL_CLOSED" {
                    let _ = record(
                        ErrorTier::Critical,
                        Subsystem::Engine,
                        "CONTENT_WORKER_CRASHED",
                        "embedded content worker disconnected unexpectedly",
                    );
                }
                // Do not reuse a stream with uncertain state after a failed exchange.
                if !matches!(
                    err.code,
                    "WEBVIEW_NAVIGATION_BLOCKED" | "WEBVIEW_SCRIPT_ERROR"
                ) {
                    self.retire();
                }
                Err(err)
            }
        }
    }

    /// Replace the document and all its private state. No external resources are loaded.
    pub fn load_html(&mut self, html: &str) -> Result<(), LumenError> {
        self.ensure_open()?;
        if html.len() > limits().max_html_bytes {
            return Err(record(
                ErrorTier::High,
                Subsystem::Limits,
                "HTML_BYTES",
                "embedded HTML exceeds limit",
            ));
        }
        self.load_inline(html)
    }

    pub fn is_closed(&self) -> bool {
        self.worker.is_none()
    }

    fn retire(&mut self) {
        self.worker = None;
        self.pixels = None;
        self.redraw = false;
    }

    /// Idempotent. The host window and event loop remain alive.
    pub fn close(&mut self) -> Result<(), LumenError> {
        self.retire();
        Ok(())
    }
}
