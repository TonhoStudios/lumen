#![forbid(unsafe_code)]

//! Stateful navigation, local asset resolution, scrolling, and window event driving.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use lumen_dom::{Document, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_html::parse_html;
use lumen_image::decode_image;
use lumen_layout::{HitTestResult, LayoutImage, ViewportScroll};
use lumen_limits::{check_limit, LimitKind};
use lumen_window::{CursorIcon, KeyCode, MouseButton, WindowBackend, WindowEvent};

use crate::{render_document_pipeline, RenderOptions, RenderOutput};

#[derive(Debug, Clone)]
struct HistoryEntry {
    label: String,
    file_path: Option<PathBuf>,
    base_dir: Option<PathBuf>,
    html: String,
    images: HashMap<String, LayoutImage>,
    scroll: ViewportScroll,
}

/// Interactive single-tab browsing session supporting local HTML files, virtual pages,
/// embedded images, bounded history (`back`/`forward`), scrolling, and link hit-testing.
#[derive(Debug)]
pub struct NavigatorSession {
    options: RenderOptions,
    root_dir: Option<PathBuf>,
    base_dir: Option<PathBuf>,
    current_path: Option<PathBuf>,
    current_label: String,
    current_html: String,
    current_doc: Option<Document>,
    images: HashMap<String, LayoutImage>,
    scroll: ViewportScroll,
    cursor: CursorIcon,
    pointer_pos: (f32, f32),
    close_requested: bool,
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
            current_path: None,
            current_label: String::new(),
            current_html: String::new(),
            current_doc: None,
            images: HashMap::new(),
            scroll: ViewportScroll::default(),
            cursor: CursorIcon::Default,
            pointer_pos: (0.0, 0.0),
            close_requested: false,
            virtual_pages: HashMap::new(),
            virtual_images: HashMap::new(),
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            last_output: None,
        }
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
        self.load_entry_internal(
            HistoryEntry {
                label: "memory://document".to_string(),
                file_path: None,
                base_dir: None,
                html: html.to_string(),
                images,
                scroll: ViewportScroll::default(),
            },
            true,
            true,
        )
    }

    /// Loads a local HTML file from disk, resolves relative `<img>` assets within the
    /// allowed directory subtree, and renders the initial frame.
    pub fn load_file(&mut self, path: impl AsRef<Path>) -> Result<&RenderOutput, LumenError> {
        let canonical = resolve_readable_file(path.as_ref())?;
        let html = fs::read_to_string(&canonical).map_err(|err| {
            record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "FILE_READ_FAILED",
                format!("failed to read HTML file: {err}"),
            )
        })?;
        let base_dir = canonical.parent().map(Path::to_path_buf);
        if self.root_dir.is_none() {
            self.root_dir = base_dir.clone();
        }
        let images = load_local_images(
            &html,
            base_dir.as_deref(),
            self.root_dir.as_deref(),
            &self.options,
        );
        let label = canonical
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("local.html")
            .to_string();

        self.load_entry_internal(
            HistoryEntry {
                label,
                file_path: Some(canonical),
                base_dir,
                html,
                images,
                scroll: ViewportScroll::default(),
            },
            true,
            true,
        )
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

        if let Some(html) = self.virtual_pages.get(trimmed).cloned() {
            let images = self
                .virtual_images
                .get(trimmed)
                .cloned()
                .unwrap_or_default();
            let entry = HistoryEntry {
                label: trimmed.to_string(),
                file_path: None,
                base_dir: self.base_dir.clone(),
                html,
                images,
                scroll: ViewportScroll::default(),
            };
            let _ = self.load_entry_internal(entry, true, include_png)?;
            return Ok(());
        }

        if has_blocked_scheme(trimmed) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NAVIGATION_SCHEME_BLOCKED",
                "remote or unsupported link scheme blocked in Milestone 2 local navigator",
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
        let html = fs::read_to_string(&target_path).map_err(|err| {
            record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NAVIGATION_READ_FAILED",
                format!("failed to read link target: {err}"),
            )
        })?;
        let new_base = target_path.parent().map(Path::to_path_buf);
        let images = load_local_images(
            &html,
            new_base.as_deref(),
            self.root_dir.as_deref(),
            &self.options,
        );
        let label = target_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("local.html")
            .to_string();

        let entry = HistoryEntry {
            label,
            file_path: Some(target_path),
            base_dir: new_base,
            html,
            images,
            scroll: ViewportScroll::default(),
        };
        let _ = self.load_entry_internal(entry, true, include_png)?;
        Ok(())
    }

    fn back_inner(&mut self, include_png: bool) -> Result<bool, LumenError> {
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
            file_path: self.current_path.clone(),
            base_dir: self.base_dir.clone(),
            html: self.current_html.clone(),
            images: self.images.clone(),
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
            &entry.images,
            entry.scroll,
            &self.options,
            include_png,
        )?;
        self.current_label = entry.label;
        self.current_path = entry.file_path;
        self.base_dir = entry.base_dir;
        self.current_html = entry.html;
        self.images = entry.images;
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
            &self.images,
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

fn push_bounded_history(stack: &mut Vec<HistoryEntry>, entry: HistoryEntry, max_entries: usize) {
    if max_entries == 0 {
        return;
    }
    while stack.len() >= max_entries {
        stack.remove(0);
    }
    stack.push(entry);
}

fn has_blocked_scheme(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    lower.starts_with("//")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("ftp:")
        || lower.starts_with("mailto:")
}

fn resolve_readable_file(path: &Path) -> Result<PathBuf, LumenError> {
    fs::canonicalize(path).map_err(|err| {
        record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "FILE_NOT_FOUND",
            format!("cannot resolve local HTML path: {err}"),
        )
    })
}

fn resolve_safe_local_path(
    base_dir: &Path,
    root_dir: Option<&Path>,
    raw_rel: &str,
) -> Result<PathBuf, LumenError> {
    let clean = raw_rel.split(['#', '?']).next().unwrap_or("").trim();
    if clean.is_empty() || has_blocked_scheme(clean) {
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

fn load_local_images(
    html: &str,
    base_dir: Option<&Path>,
    root_dir: Option<&Path>,
    options: &RenderOptions,
) -> HashMap<String, LayoutImage> {
    let mut map = HashMap::new();
    let Some(base) = base_dir else {
        return map;
    };
    let Ok(parsed) = parse_html(html, &options.limits) else {
        return map;
    };

    let doc = &parsed.document;
    let img_nodes = doc.elements_by_tag_name("img");
    let mut loaded_count = 0usize;

    for node_id in img_nodes {
        let Some(node) = doc.node(node_id) else {
            continue;
        };
        let NodeKind::Element(el) = &node.kind else {
            continue;
        };
        let Some(src) = el.attr_value(doc.interner(), "src") else {
            continue;
        };
        let src_trimmed = src.trim();
        if src_trimmed.is_empty() || map.contains_key(src_trimmed) {
            continue;
        }

        if let Err(violation) = check_limit(
            LimitKind::ImagesPerDocument,
            loaded_count.saturating_add(1),
            options.limits.max_images_per_document,
        ) {
            let _ = record(
                ErrorTier::Medium,
                Subsystem::Engine,
                violation.kind.as_str(),
                violation.to_string(),
            );
            break;
        }

        let Ok(resolved) = resolve_safe_local_path(base, root_dir, src_trimmed) else {
            continue;
        };
        let Ok(meta) = fs::metadata(&resolved) else {
            let _ = record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "IMAGE_READ_FAILED",
                "failed to stat local image file",
            );
            continue;
        };
        if meta.len() as usize > options.limits.max_image_bytes {
            let _ = record(
                ErrorTier::Medium,
                Subsystem::Image,
                LimitKind::ImageBytes.as_str(),
                format!(
                    "image file byte size {} exceeds max_image_bytes {}",
                    meta.len(),
                    options.limits.max_image_bytes
                ),
            );
            continue;
        }

        let Ok(bytes) = fs::read(&resolved) else {
            let _ = record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "IMAGE_READ_FAILED",
                "failed to read local image file",
            );
            continue;
        };
        if let Ok(decoded) = decode_image(&bytes, &options.limits) {
            map.insert(
                src_trimmed.to_string(),
                LayoutImage {
                    width: decoded.width,
                    height: decoded.height,
                    rgba_pixels: decoded.rgba_pixels,
                },
            );
            loaded_count += 1;
        }
    }

    map
}
