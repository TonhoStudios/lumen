#![forbid(unsafe_code)]

//! Stateful navigation, local asset resolution, scrolling, and window event driving.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use lumen_dom::Document;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_layout::{HitTestResult, LayoutImage, ViewportScroll};
use lumen_net::{CancellationToken, ParsedUrl, UrlScheme};
use lumen_window::{CursorIcon, KeyCode, MouseButton, WindowBackend, WindowEvent};

use crate::net_loader::{
    has_http_scheme, has_non_http_blocked_scheme, load_assets_for_parsed_url,
    load_assets_from_local_path, resolve_safe_local_path, LoadedPageAssets,
};
use crate::{render_document_pipeline, RenderOptions, RenderOutput};

#[derive(Debug, Clone)]
struct HistoryEntry {
    label: String,
    base_url: Option<ParsedUrl>,
    file_path: Option<PathBuf>,
    base_dir: Option<PathBuf>,
    html: String,
    external_stylesheets: HashMap<String, String>,
    images: HashMap<String, LayoutImage>,
    subresource_warnings: Vec<LumenError>,
    scroll: ViewportScroll,
}

/// Interactive single-tab browsing session supporting local HTML files, HTTP/HTTPS URLs,
/// virtual pages, external `<link rel="stylesheet">` CSS, embedded images, bounded history
/// (`back`/`forward`), cooperative load cancellation, scrolling, and link hit-testing.
#[derive(Debug)]
pub struct NavigatorSession {
    options: RenderOptions,
    root_dir: Option<PathBuf>,
    base_dir: Option<PathBuf>,
    base_url: Option<ParsedUrl>,
    current_path: Option<PathBuf>,
    current_label: String,
    current_html: String,
    current_doc: Option<Document>,
    external_stylesheets: HashMap<String, String>,
    images: HashMap<String, LayoutImage>,
    subresource_warnings: Vec<LumenError>,
    scroll: ViewportScroll,
    cursor: CursorIcon,
    pointer_pos: (f32, f32),
    close_requested: bool,
    active_cancel: CancellationToken,
    next_request_id: u64,
    virtual_pages: HashMap<String, String>,
    virtual_images: HashMap<String, HashMap<String, LayoutImage>>,
    back_stack: Vec<HistoryEntry>,
    forward_stack: Vec<HistoryEntry>,
    last_output: Option<RenderOutput>,
}

impl NavigatorSession {
    /// Creates an empty navigation session configured with `options`.
    #[must_use]
    pub fn new(options: RenderOptions) -> Self {
        Self {
            options,
            root_dir: None,
            base_dir: None,
            base_url: None,
            current_path: None,
            current_label: String::new(),
            current_html: String::new(),
            current_doc: None,
            external_stylesheets: HashMap::new(),
            images: HashMap::new(),
            subresource_warnings: Vec::new(),
            scroll: ViewportScroll::default(),
            cursor: CursorIcon::Default,
            pointer_pos: (0.0, 0.0),
            close_requested: false,
            active_cancel: CancellationToken::new(),
            next_request_id: 1,
            virtual_pages: HashMap::new(),
            virtual_images: HashMap::new(),
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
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
                images,
                subresource_warnings: Vec::new(),
                scroll: ViewportScroll::default(),
            },
            true,
            true,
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
        self.load_parsed_url_internal(&parsed, &cancel, true, true)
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
        self.load_parsed_url_internal(&parsed, cancel, true, true)
    }

    /// Scrolls the viewport by `(delta_x, delta_y)` clamped to document bounds and re-renders.
    pub fn scroll_by(&mut self, delta_x: f32, delta_y: f32) -> Result<&RenderOutput, LumenError> {
        self.scroll_by_inner(delta_x, delta_y, true)
    }

    /// Updates viewport dimensions, clamps current scroll offsets, and re-renders.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<&RenderOutput, LumenError> {
        self.options.width = width;
        self.options.height = height;
        self.clamp_scroll();
        self.render_current(true)
    }

    /// Performs hit-testing at viewport coordinates `(viewport_x, viewport_y)`, updating
    /// the active [`CursorIcon`] (`Pointer` over `<a href="...">`, `Default` otherwise).
    #[must_use]
    pub fn handle_pointer_move(
        &mut self,
        viewport_x: f32,
        viewport_y: f32,
    ) -> Option<HitTestResult> {
        self.pointer_pos = (viewport_x, viewport_y);
        let hit = self.hit_test_viewport(viewport_x, viewport_y);
        self.cursor = if hit.as_ref().and_then(|h| h.link_href.as_ref()).is_some() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        };
        hit
    }

    /// Handles a primary mouse click at viewport coordinates `(viewport_x, viewport_y)`.
    /// Navigates and returns `Ok(true)` if a valid `<a href="...">` target was clicked.
    pub fn handle_click(&mut self, viewport_x: f32, viewport_y: f32) -> Result<bool, LumenError> {
        let Some(hit) = self.hit_test_viewport(viewport_x, viewport_y) else {
            return Ok(false);
        };
        let Some(href) = hit.link_href else {
            return Ok(false);
        };
        self.navigate_href(&href)?;
        Ok(true)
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

    /// Polls events from `window`, updates scroll/cursor/resize/navigation state, and
    /// presents updated frames back to `window`. Returns the number of events handled.
    pub fn drive_window<W: WindowBackend>(&mut self, window: &mut W) -> Result<usize, LumenError> {
        let events = window.poll_events()?;
        let handled = events.len();
        if handled == 0 {
            return Ok(0);
        }

        let mut dirty_present = false;
        let mut needs_rerender = false;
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
                        self.clamp_scroll();
                        let _ = self.render_current(false)?;
                        needs_rerender = false;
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
                    let _ = self.handle_pointer_move(x, y);
                    if self.cursor != prev_cursor {
                        cursor_changed = true;
                    }
                }
                WindowEvent::MouseDown { x, y, button } => match button {
                    MouseButton::Left => {
                        if let Some(hit) = self.hit_test_viewport(x, y) {
                            if let Some(href) = hit.link_href {
                                self.navigate_href_with_png(&href, false)?;
                                needs_rerender = false;
                                dirty_present = true;
                            }
                        }
                    }
                    MouseButton::Back => {
                        if self.back_inner(false)? {
                            needs_rerender = false;
                            dirty_present = true;
                        }
                    }
                    MouseButton::Forward => {
                        if self.forward_inner(false)? {
                            needs_rerender = false;
                            dirty_present = true;
                        }
                    }
                    MouseButton::Right | MouseButton::Middle => {}
                },
                WindowEvent::MouseUp { .. } => {}
                WindowEvent::NavigateBack => {
                    if self.back_inner(false)? {
                        needs_rerender = false;
                        dirty_present = true;
                    }
                }
                WindowEvent::NavigateForward => {
                    if self.forward_inner(false)? {
                        needs_rerender = false;
                        dirty_present = true;
                    }
                }
                WindowEvent::KeyDown { key, alt } => {
                    let page_step = (self.options.height as f32 * 0.85).max(40.0);
                    match key {
                        KeyCode::Down => {
                            if self.apply_scroll_delta(0.0, 40.0) {
                                needs_rerender = true;
                            }
                        }
                        KeyCode::Up => {
                            if self.apply_scroll_delta(0.0, -40.0) {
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
                                dirty_present = true;
                            }
                        }
                        KeyCode::Right if alt => {
                            if self.forward_inner(false)? {
                                needs_rerender = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Backspace => {
                            if self.back_inner(false)? {
                                needs_rerender = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Left | KeyCode::Right | KeyCode::Escape => {}
                    }
                }
            }
        }

        if needs_rerender {
            let _ = self.render_current(false)?;
            dirty_present = true;
        }

        if dirty_present {
            let (px, py) = self.pointer_pos;
            let prev_cursor = self.cursor;
            let _ = self.handle_pointer_move(px, py);
            if self.cursor != prev_cursor {
                cursor_changed = true;
            }
            if let Some(output) = &self.last_output {
                window.present(&output.framebuffer)?;
                window.set_title(&self.window_title())?;
            }
        }
        if cursor_changed {
            window.set_cursor(self.cursor)?;
        }

        Ok(handled)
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
        let page_x = viewport_x + self.scroll.scroll_x;
        let page_y = viewport_y + self.scroll.scroll_y;
        output.layout_tree.hit_test(doc, page_x, page_y)
    }

    fn apply_scroll_delta(&mut self, delta_x: f32, delta_y: f32) -> bool {
        let prev = self.scroll;
        if delta_x.is_finite() {
            self.scroll.scroll_x += delta_x;
        }
        if delta_y.is_finite() {
            self.scroll.scroll_y += delta_y;
        }
        self.clamp_scroll();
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
    }

    fn navigate_href(&mut self, href: &str) -> Result<(), LumenError> {
        self.navigate_href_with_png(href, true)
    }

    fn navigate_href_with_png(&mut self, href: &str, include_png: bool) -> Result<(), LumenError> {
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
                images,
                subresource_warnings: Vec::new(),
                scroll: ViewportScroll::default(),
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
            let _ = self.load_parsed_url_internal(&target, &cancel, true, include_png)?;
            return Ok(());
        }

        if has_http_scheme(trimmed) {
            let target = ParsedUrl::parse(trimmed, &self.options.limits)?;
            let cancel = self.active_cancel.clone();
            let _ = self.load_parsed_url_internal(&target, &cancel, true, include_png)?;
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
        )?;
        let entry = entry_from_assets(assets);
        let _ = self.load_entry_internal(entry, true, include_png)?;
        Ok(())
    }

    fn load_parsed_url_internal(
        &mut self,
        target: &ParsedUrl,
        cancel: &CancellationToken,
        record_history: bool,
        include_png: bool,
    ) -> Result<&RenderOutput, LumenError> {
        let root_guard = if target.scheme() == UrlScheme::File {
            self.root_dir.as_deref()
        } else {
            None
        };
        let assets = load_assets_for_parsed_url(
            target,
            root_guard,
            cancel,
            &mut self.next_request_id,
            &self.options,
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
            images: self.images.clone(),
            subresource_warnings: self.subresource_warnings.clone(),
            scroll: self.scroll,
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
        entry: HistoryEntry,
        include_png: bool,
    ) -> Result<&RenderOutput, LumenError> {
        let (output, doc) = render_document_pipeline(
            &entry.html,
            &entry.external_stylesheets,
            &entry.images,
            &entry.subresource_warnings,
            entry.scroll,
            &self.options,
            include_png,
        )?;
        self.current_label = entry.label;
        self.base_url = entry.base_url;
        self.current_path = entry.file_path;
        self.base_dir = entry.base_dir;
        self.current_html = entry.html;
        self.external_stylesheets = entry.external_stylesheets;
        self.images = entry.images;
        self.subresource_warnings = entry.subresource_warnings;
        self.scroll = entry.scroll;
        self.current_doc = Some(doc);
        self.last_output = Some(output);
        self.clamp_scroll();
        Ok(self
            .last_output
            .as_ref()
            .expect("last_output was just populated"))
    }

    fn render_current(&mut self, include_png: bool) -> Result<&RenderOutput, LumenError> {
        if self.last_output.is_none() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        }
        let (output, doc) = render_document_pipeline(
            &self.current_html,
            &self.external_stylesheets,
            &self.images,
            &self.subresource_warnings,
            self.scroll,
            &self.options,
            include_png,
        )?;
        self.current_doc = Some(doc);
        self.last_output = Some(output);
        Ok(self
            .last_output
            .as_ref()
            .expect("last_output was just populated"))
    }
}

fn entry_from_assets(assets: LoadedPageAssets) -> HistoryEntry {
    HistoryEntry {
        label: assets.label,
        base_url: assets.base_url,
        file_path: assets.file_path,
        base_dir: assets.base_dir,
        html: assets.html,
        external_stylesheets: assets.external_stylesheets,
        images: assets.images,
        subresource_warnings: assets.subresource_warnings,
        scroll: ViewportScroll::default(),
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
