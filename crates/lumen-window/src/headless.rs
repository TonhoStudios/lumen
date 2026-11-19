#![forbid(unsafe_code)]

//! Deterministic in-memory headless window backend for automated testing and off-screen loops.

use std::collections::VecDeque;

use lumen_display::Framebuffer;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};

use crate::{validate_framebuffer, CursorIcon, WindowBackend, WindowConfig, WindowEvent};

/// In-memory [`WindowBackend`] implementation for headless runs, event injection, and tests.
#[derive(Debug, Clone)]
pub struct HeadlessWindow {
    title: String,
    width: u32,
    height: u32,
    limits: lumen_limits::ResourceLimits,
    open: bool,
    cursor: CursorIcon,
    events: VecDeque<WindowEvent>,
    present_count: usize,
    last_fb: Option<Framebuffer>,
}

impl HeadlessWindow {
    /// Creates a new headless window after validating initial dimensions against `config.limits`.
    pub fn new(config: WindowConfig) -> Result<Self, LumenError> {
        if let Err(violation) = config
            .limits
            .validate_framebuffer_dimensions(config.width, config.height)
        {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Window,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        Ok(Self {
            title: config.title,
            width: config.width,
            height: config.height,
            limits: config.limits,
            open: true,
            cursor: CursorIcon::Default,
            events: VecDeque::new(),
            present_count: 0,
            last_fb: None,
        })
    }

    /// Enqueues a single synthetic [`WindowEvent`] to be returned on the next `poll_events` call.
    pub fn push_event(&mut self, event: WindowEvent) {
        self.events.push_back(event);
    }

    /// Enqueues an iterator of synthetic [`WindowEvent`] values in FIFO order.
    pub fn push_events<I: IntoIterator<Item = WindowEvent>>(&mut self, events: I) {
        self.events.extend(events);
    }

    /// Returns how many frames have been successfully presented to this window.
    #[must_use]
    pub fn present_count(&self) -> usize {
        self.present_count
    }

    /// Returns a reference to the most recently presented [`Framebuffer`], if any.
    #[must_use]
    pub fn last_framebuffer(&self) -> Option<&Framebuffer> {
        self.last_fb.as_ref()
    }

    /// Returns the currently active cursor icon.
    #[must_use]
    pub fn current_cursor(&self) -> CursorIcon {
        self.cursor
    }

    /// Returns the current window title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Marks the headless window as closed (`is_open()` will return `false`).
    pub fn close(&mut self) {
        self.open = false;
    }
}

impl WindowBackend for HeadlessWindow {
    fn poll_events(&mut self) -> Result<Vec<WindowEvent>, LumenError> {
        let mut drained = Vec::with_capacity(self.events.len());
        while let Some(ev) = self.events.pop_front() {
            if let WindowEvent::Resize { width, height } = ev {
                self.width = width;
                self.height = height;
            }
            drained.push(ev);
        }
        Ok(drained)
    }

    fn present(&mut self, fb: &Framebuffer) -> Result<(), LumenError> {
        let _expected_bytes = validate_framebuffer(fb, &self.limits)?;
        self.last_fb = Some(fb.clone());
        self.present_count = self.present_count.saturating_add(1);
        Ok(())
    }

    fn set_cursor(&mut self, cursor: CursorIcon) -> Result<(), LumenError> {
        self.cursor = cursor;
        Ok(())
    }

    fn set_title(&mut self, title: &str) -> Result<(), LumenError> {
        self.title.clear();
        self.title.push_str(title);
        Ok(())
    }

    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn is_open(&self) -> bool {
        self.open
    }
}
