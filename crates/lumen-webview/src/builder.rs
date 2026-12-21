use super::*;
use lumen_engine::RenderOptions;

#[derive(Default)]
pub struct WebViewBuilder {
    size: Option<(u32, u32)>,
    executable: Option<std::path::PathBuf>,
}

pub(super) fn validate(width: u32, height: u32) -> Result<(), LumenError> {
    if width == 0 || height == 0 {
        return Err(error(
            "INVALID_VIEWPORT_DIMENSIONS",
            "view dimensions must be positive",
        ));
    }
    limits()
        .validate_framebuffer_dimensions(width, height)
        .map_err(|v| {
            record(
                ErrorTier::High,
                Subsystem::Limits,
                v.kind.as_str(),
                v.to_string(),
            )
        })?;
    Ok(())
}

impl WebViewBuilder {
    pub fn with_content_executable(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.executable = Some(path.into());
        self
    }

    pub fn with_size(mut self, width: u32, height: u32) -> Self {
        self.size = Some((width, height));
        self
    }

    /// Uses the window size by default, retaining no reference to the window.
    pub fn build(self, window: &impl WindowBackend) -> Result<LumenWebView, LumenError> {
        if !window.is_open() {
            return Err(error("WEBVIEW_WINDOW_CLOSED", "host window is closed"));
        }
        self.create(window.size())
    }

    /// Create a view without a native surface. Defaults to 800 by 600 pixels.
    pub fn build_offscreen(self) -> Result<LumenWebView, LumenError> {
        self.create((800, 600))
    }

    fn create(self, default_size: (u32, u32)) -> Result<LumenWebView, LumenError> {
        let (width, height) = self.size.unwrap_or(default_size);
        validate(width, height)?;
        if self.executable.is_none() && !INITIALIZED.load(Ordering::Acquire) {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Engine,
                "WEBVIEW_NOT_INITIALIZED",
                "call lumen_webview::initialize at process entry",
            ));
        }
        let options = RenderOptions {
            width,
            height,
            limits: limits(),
        };
        // Only a host builds views. Its views draw characters their pages' fonts lack with
        // the system's fonts, which this process reads and sends to them.
        lumen_font::enable_system_fallback_fonts();
        let worker = if let Some(path) = self.executable {
            SandboxSupervisor::spawn_executable(options, &path)?
        } else {
            #[cfg(not(test))]
            let worker = SandboxSupervisor::spawn(options)?;
            #[cfg(test)]
            let worker = SandboxSupervisor::spawn_for_test(options, "tests::worker_entry")?;
            worker
        };
        Ok(LumenWebView {
            worker: Some(worker),
            navigation: Default::default(),
            size: (width, height),
            pixels: None,
            redraw: false,
            cursor: CursorIcon::Default,
        })
    }
}
