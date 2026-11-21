#![forbid(unsafe_code)]

//! Stateful navigation, local asset resolution, scrolling, and window event driving.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use lumen_css::InteractionState as CssInteractionState;
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_ipc::{HostToContent, IpcChannel};
use lumen_layout::{
    build_accessibility_tree, AccessibilityTree, HitTestResult, LayoutImage,
    LayoutInteractionState, ViewportScroll,
};
use lumen_limits::{check_limit, LimitKind};
use lumen_net::{CancellationToken, ParsedUrl, UrlScheme};
use lumen_script::{ScriptContext, ScriptEvent, ScriptEventKind, ScriptValue};
use lumen_window::{CursorIcon, KeyCode, MouseButton, WindowBackend, WindowEvent};

use crate::net_loader::{
    has_http_scheme, has_non_http_blocked_scheme, load_assets_for_parsed_url,
    load_assets_from_local_path, resolve_safe_local_path, LoadedPageAssets,
};
use crate::{
    render_document_pipeline_with_backend, render_existing_document_with_backend, CompositorStats,
    RenderOptions, RenderOutput, TileCompositor,
};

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
    focused_node: Option<NodeId>,
    form_values: HashMap<NodeId, String>,
    checked_overrides: HashMap<NodeId, bool>,
    container_scrolls: HashMap<NodeId, ViewportScroll>,
}

/// Interactive single-tab browsing session supporting local HTML files, HTTP/HTTPS URLs,
/// virtual pages, external `<link rel="stylesheet">` CSS, embedded images, bounded history
/// (`back`/`forward`), cooperative load cancellation, scrolling, form interaction, focus
/// management, accessibility export, and link hit-testing.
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
    script_ctx: Option<ScriptContext>,
    document_warnings: Vec<LumenError>,
    external_stylesheets: HashMap<String, String>,
    images: HashMap<String, LayoutImage>,
    subresource_warnings: Vec<LumenError>,
    scroll: ViewportScroll,
    focused_node: Option<NodeId>,
    hovered_node: Option<NodeId>,
    has_hover_rules: bool,
    form_values: HashMap<NodeId, String>,
    checked_overrides: HashMap<NodeId, bool>,
    container_scrolls: HashMap<NodeId, ViewportScroll>,
    cursor: CursorIcon,
    pointer_pos: (f32, f32),
    close_requested: bool,
    active_cancel: CancellationToken,
    next_request_id: u64,
    virtual_pages: HashMap<String, String>,
    virtual_images: HashMap<String, HashMap<String, LayoutImage>>,
    back_stack: Vec<HistoryEntry>,
    forward_stack: Vec<HistoryEntry>,
    compositor: TileCompositor,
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
            script_ctx: None,
            document_warnings: Vec::new(),
            external_stylesheets: HashMap::new(),
            images: HashMap::new(),
            subresource_warnings: Vec::new(),
            scroll: ViewportScroll::default(),
            focused_node: None,
            hovered_node: None,
            has_hover_rules: false,
            form_values: HashMap::new(),
            checked_overrides: HashMap::new(),
            container_scrolls: HashMap::new(),
            cursor: CursorIcon::Default,
            pointer_pos: (0.0, 0.0),
            close_requested: false,
            active_cancel: CancellationToken::new(),
            next_request_id: 1,
            virtual_pages: HashMap::new(),
            virtual_images: HashMap::new(),
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            compositor: TileCompositor::new(),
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
                focused_node: None,
                form_values: HashMap::new(),
                checked_overrides: HashMap::new(),
                container_scrolls: HashMap::new(),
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
    /// the active `:hover` node and [`CursorIcon`] (`Pointer` over `<a href="...">`, `Default` otherwise).
    #[must_use]
    pub fn handle_pointer_move(
        &mut self,
        viewport_x: f32,
        viewport_y: f32,
    ) -> Option<HitTestResult> {
        self.pointer_pos = (viewport_x, viewport_y);
        let hit = self.hit_test_viewport(viewport_x, viewport_y);
        self.hovered_node = hit.as_ref().map(|h| h.node_id);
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
        let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        };
        ctx.clear_dom_mutated();
        let value = ctx.eval_script(doc, source)?;
        if source.contains(":hover") {
            self.has_hover_rules = true;
        }
        if ctx.dom_mutated() {
            ctx.clear_dom_mutated();
            let _ = self.render_current(true)?;
        }
        Ok(value)
    }

    /// Dispatches a synthetic DOM event of `kind` targeting `target` and re-renders when event
    /// listeners mutate the live DOM. Returns `true` if `preventDefault()` was not called.
    pub fn dispatch_dom_event(
        &mut self,
        target: NodeId,
        kind: ScriptEventKind,
        key: Option<&str>,
    ) -> Result<bool, LumenError> {
        let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        };
        ctx.clear_dom_mutated();
        let event = ScriptEvent {
            kind,
            target,
            key: key.map(str::to_owned),
            value: None,
        };
        let default_prevented = ctx.dispatch_event(doc, &event)?;
        if ctx.dom_mutated() {
            ctx.clear_dom_mutated();
            let _ = self.render_current(true)?;
        }
        Ok(!default_prevented)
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

    /// Returns the number of queued `setTimeout` / `requestAnimationFrame` callbacks in the active
    /// page's script context.
    #[must_use]
    pub fn pending_timer_count(&self) -> usize {
        self.script_ctx
            .as_ref()
            .map_or(0, ScriptContext::pending_timer_count)
    }

    /// Advances virtual script timer time by `delta_ms`, executes ready `setTimeout` /
    /// `requestAnimationFrame` callbacks, and re-renders when the DOM is mutated.
    pub fn tick_timers(&mut self, delta_ms: u64) -> Result<usize, LumenError> {
        let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        };
        ctx.clear_dom_mutated();
        let fired = ctx.tick_timers(doc, delta_ms)?;
        if ctx.dom_mutated() {
            ctx.clear_dom_mutated();
            let _ = self.render_current(true)?;
        }
        Ok(fired)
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
            (Some(id), Some(doc)) if is_focusable_element(doc, id) => Some(id),
            (Some(_), _) => return Ok(false),
            (None, _) => None,
        };
        if self.focused_node == valid_target {
            return Ok(false);
        }
        self.dispatch_ipc_control(&HostToContent::FocusNode {
            node_id: valid_target.map(|id| id.0),
        })?;
        self.focused_node = valid_target;
        if let Some(target) = valid_target {
            let _ = self.dispatch_ui_event(&ScriptEvent {
                kind: ScriptEventKind::Focus,
                target,
                key: None,
                value: None,
            });
        }
        let _ = self.render_current(false)?;
        Ok(true)
    }

    /// Cycles keyboard focus through interactive elements (`<a href>`, `<button>`, `<input>`,
    /// `<textarea>`) in document order, returning the newly focused [`NodeId`].
    pub fn cycle_focus(&mut self, backwards: bool) -> Result<Option<NodeId>, LumenError> {
        let changed = self.cycle_focus_inner(backwards)?;
        if changed {
            let _ = self.render_current(false)?;
        }
        Ok(self.focused_node)
    }

    /// Returns the current text value of `<input>` or `<textarea>` `node_id`, if present.
    #[must_use]
    pub fn input_value(&self, node_id: NodeId) -> Option<String> {
        if let Some(val) = self.form_values.get(&node_id) {
            return Some(val.clone());
        }
        let doc = self.current_doc.as_ref()?;
        initial_control_text(doc, node_id)
    }

    /// Returns whether checkbox `<input type="checkbox">` `node_id` is currently checked.
    #[must_use]
    pub fn is_checkbox_checked(&self, node_id: NodeId) -> bool {
        if let Some(&override_val) = self.checked_overrides.get(&node_id) {
            return override_val;
        }
        self.current_doc
            .as_ref()
            .is_some_and(|doc| CssInteractionState::default().is_checked(doc, node_id))
    }

    /// Exports a bounded [`AccessibilityTree`] for the currently loaded document and layout.
    #[must_use]
    pub fn accessibility_tree(&self) -> AccessibilityTree {
        let (Some(doc), Some(output)) = (&self.current_doc, &self.last_output) else {
            return AccessibilityTree::default();
        };
        let state = self.layout_interaction_state();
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
                    let prev_hover = self.hovered_node;
                    let _ = self.handle_pointer_move(x, y);
                    if self.cursor != prev_cursor {
                        cursor_changed = true;
                    }
                    if self.hovered_node != prev_hover && self.has_hover_rules {
                        needs_rerender = true;
                    }
                }
                WindowEvent::MouseDown { x, y, button } => match button {
                    MouseButton::Left => {
                        let prev_focus = self.focused_node;
                        if self.handle_click_inner(x, y, false)? || prev_focus != self.focused_node
                        {
                            needs_rerender = false;
                            dirty_present = true;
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
                    if let Some(target) = self
                        .focused_node
                        .or_else(|| self.current_doc.as_ref().map(Document::root))
                    {
                        let (_, key_mutated) = self.dispatch_ui_event(&ScriptEvent {
                            kind: ScriptEventKind::KeyDown,
                            target,
                            key: Some(key_code_name(key).to_string()),
                            value: None,
                        });
                        if key_mutated {
                            needs_rerender = true;
                        }
                    }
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
                        KeyCode::Tab => {
                            let _ = self.dispatch_ipc_control(&HostToContent::KeyInput {
                                key_code: 9,
                                shift: false,
                                alt,
                            });
                            if self.cycle_focus_inner(false)? {
                                needs_rerender = true;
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
                                dirty_present = true;
                            }
                        }
                        KeyCode::Space => {
                            if self.is_focused_editable_text() {
                                if self.append_text_char(' ') {
                                    needs_rerender = true;
                                }
                            } else if self.activate_focused_control(true, false)? {
                                needs_rerender = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Backspace => {
                            if self.is_focused_editable_text() {
                                if self.backspace_focused_text() {
                                    needs_rerender = true;
                                }
                            } else if self.back_inner(false)? {
                                needs_rerender = false;
                                dirty_present = true;
                            }
                        }
                        KeyCode::Left | KeyCode::Right | KeyCode::Escape => {}
                    }
                }
                WindowEvent::TextInput { ch } => {
                    if self.is_focused_editable_text() && !ch.is_control() {
                        let _ = self.dispatch_ipc_control(&HostToContent::TextInput {
                            text: ch.to_string(),
                        });
                        if self.append_text_char(ch) {
                            needs_rerender = true;
                        }
                    }
                }
                WindowEvent::FocusChanged { .. } => {}
            }
        }

        if self.pending_timer_count() > 0 {
            if let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) {
                ctx.clear_dom_mutated();
                match ctx.tick_timers(doc, 16) {
                    Ok(_) => {}
                    Err(err) => {
                        if self.document_warnings.len() < 256 {
                            self.document_warnings.push(err);
                        }
                    }
                }
                if ctx.dom_mutated() {
                    ctx.clear_dom_mutated();
                    needs_rerender = true;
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
        output
            .layout_tree
            .hit_test_viewport(doc, self.scroll, viewport_x, viewport_y)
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
                focused_node: None,
                form_values: HashMap::new(),
                checked_overrides: HashMap::new(),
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
            focused_node: self.focused_node,
            form_values: self.form_values.clone(),
            checked_overrides: self.checked_overrides.clone(),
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
        entry: HistoryEntry,
        include_png: bool,
    ) -> Result<&RenderOutput, LumenError> {
        let css_state =
            build_css_interaction_state(entry.focused_node, None, &entry.checked_overrides);
        let layout_state = LayoutInteractionState {
            focused_node: entry.focused_node,
            text_values: entry.form_values.clone(),
            checked_overrides: entry.checked_overrides.clone(),
            scroll_offsets: entry.container_scrolls.clone(),
        };
        let (output, doc, script_ctx) = render_document_pipeline_with_backend(
            &entry.html,
            &entry.external_stylesheets,
            &entry.images,
            &entry.subresource_warnings,
            entry.scroll,
            &css_state,
            &layout_state,
            &self.options,
            include_png,
            &mut self.compositor,
        )?;
        self.current_label = entry.label;
        self.base_url = entry.base_url;
        self.current_path = entry.file_path;
        self.base_dir = entry.base_dir;
        self.has_hover_rules = entry.html.contains(":hover")
            || entry
                .external_stylesheets
                .values()
                .any(|css| css.contains(":hover"));
        self.current_html = entry.html;
        self.external_stylesheets = entry.external_stylesheets;
        self.images = entry.images;
        self.subresource_warnings = entry.subresource_warnings;
        self.scroll = entry.scroll;
        self.focused_node = entry.focused_node;
        self.hovered_node = None;
        self.form_values = entry.form_values;
        self.checked_overrides = entry.checked_overrides;
        self.container_scrolls = entry.container_scrolls;
        self.document_warnings = output.warnings.clone();
        self.current_doc = Some(doc);
        self.script_ctx = Some(script_ctx);
        self.last_output = Some(output);
        self.clamp_scroll();
        Ok(self
            .last_output
            .as_ref()
            .expect("last_output was just populated"))
    }

    fn render_current(&mut self, include_png: bool) -> Result<&RenderOutput, LumenError> {
        let Some(doc) = self.current_doc.as_ref() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "NO_DOCUMENT_LOADED",
                "no document loaded in navigation session",
            ));
        };
        let css_state = self.css_interaction_state();
        let layout_state = self.layout_interaction_state();
        let output = render_existing_document_with_backend(
            doc,
            &self.external_stylesheets,
            &self.images,
            &self.document_warnings,
            self.scroll,
            &css_state,
            &layout_state,
            &self.options,
            include_png,
            &mut self.compositor,
        )?;
        self.last_output = Some(output);
        Ok(self
            .last_output
            .as_ref()
            .expect("last_output was just populated"))
    }

    fn css_interaction_state(&self) -> CssInteractionState {
        build_css_interaction_state(
            self.focused_node,
            self.hovered_node,
            &self.checked_overrides,
        )
    }

    fn layout_interaction_state(&self) -> LayoutInteractionState {
        LayoutInteractionState {
            focused_node: self.focused_node,
            text_values: self.form_values.clone(),
            checked_overrides: self.checked_overrides.clone(),
            scroll_offsets: self.container_scrolls.clone(),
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

    fn dispatch_ui_event(&mut self, event: &ScriptEvent) -> (bool, bool) {
        let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) else {
            return (true, false);
        };
        ctx.clear_dom_mutated();
        let not_prevented = match ctx.dispatch_event(doc, event) {
            Ok(default_prevented) => !default_prevented,
            Err(err) => {
                if self.document_warnings.len() < 256 {
                    self.document_warnings.push(err);
                }
                true
            }
        };
        let mutated = ctx.dom_mutated();
        ctx.clear_dom_mutated();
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
                let _ = self.render_current(include_png)?;
            }
            return Ok(false);
        };
        let (not_prevented, dom_mutated) = self.dispatch_ui_event(&ScriptEvent {
            kind: ScriptEventKind::Click,
            target: hit.node_id,
            key: None,
            value: None,
        });
        if let Some(control_id) = self.find_enclosing_focusable_control(hit.node_id) {
            let activated = self.activate_control_click(control_id, not_prevented, include_png)?;
            return Ok(activated || dom_mutated);
        }
        if not_prevented {
            if let Some(href) = hit.link_href {
                self.navigate_href_with_png(&href, include_png)?;
                return Ok(true);
            }
        }
        if self.focused_node.take().is_some() || dom_mutated {
            let _ = self.render_current(include_png)?;
        }
        Ok(dom_mutated)
    }

    fn activate_control_click(
        &mut self,
        control_id: NodeId,
        allow_default: bool,
        include_png: bool,
    ) -> Result<bool, LumenError> {
        let prev_focus = self.focused_node;
        self.focused_node = Some(control_id);
        let _ = self.dispatch_ipc_control(&HostToContent::FocusNode {
            node_id: Some(control_id.0),
        });
        if prev_focus != Some(control_id) {
            let _ = self.dispatch_ui_event(&ScriptEvent {
                kind: ScriptEventKind::Focus,
                target: control_id,
                key: None,
                value: None,
            });
        }
        if allow_default
            && self
                .current_doc
                .as_ref()
                .is_some_and(|doc| is_checkbox_element(doc, control_id))
        {
            self.toggle_checkbox_and_notify(control_id);
        }
        let _ = self.render_current(include_png)?;
        Ok(true)
    }

    fn toggle_checkbox_and_notify(&mut self, control_id: NodeId) {
        let next = !self.is_checkbox_checked(control_id);
        self.checked_overrides.insert(control_id, next);
        if let Some(doc) = self.current_doc.as_mut() {
            if next {
                let _ = doc.set_attribute(control_id, "checked", "");
            } else {
                let _ = doc.remove_attribute(control_id, "checked");
            }
        }
        let _ = self.dispatch_ui_event(&ScriptEvent {
            kind: ScriptEventKind::Change,
            target: control_id,
            key: None,
            value: Some(if next { "true" } else { "false" }.to_string()),
        });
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
        if is_checkbox_element(doc, focused) {
            self.toggle_checkbox_and_notify(focused);
            let _ = self.render_current(include_png)?;
            return Ok(true);
        }
        if !is_space {
            if let Some(href) = link_href_on_element(doc, focused) {
                self.navigate_href_with_png(&href, include_png)?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn build_css_interaction_state(
    focused_node: Option<NodeId>,
    hovered_node: Option<NodeId>,
    checked_overrides: &HashMap<NodeId, bool>,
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
        active_checked,
        active_unchecked,
    }
}

fn is_focusable_element(doc: &Document, id: NodeId) -> bool {
    is_form_control_focusable(doc, id) || link_href_on_element(doc, id).is_some()
}

fn is_form_control_focusable(doc: &Document, id: NodeId) -> bool {
    let Some(NodeKind::Element(el)) = doc.node(id).map(|n| &n.kind) else {
        return false;
    };
    if el.attr_value(doc.interner(), "disabled").is_some() {
        return false;
    }
    let Some(tag) = doc.tag_name(id) else {
        return false;
    };
    if tag.eq_ignore_ascii_case("button") || tag.eq_ignore_ascii_case("textarea") {
        return true;
    }
    if tag.eq_ignore_ascii_case("input") {
        return !el
            .attr_value(doc.interner(), "type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("hidden"));
    }
    false
}

fn is_checkbox_element(doc: &Document, id: NodeId) -> bool {
    let Some(NodeKind::Element(el)) = doc.node(id).map(|n| &n.kind) else {
        return false;
    };
    doc.tag_name(id)
        .is_some_and(|t| t.eq_ignore_ascii_case("input"))
        && el
            .attr_value(doc.interner(), "type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("checkbox"))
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
            && !kind.eq_ignore_ascii_case("button")
            && !kind.eq_ignore_ascii_case("submit")
            && !kind.eq_ignore_ascii_case("reset")
            && !kind.eq_ignore_ascii_case("hidden");
    }
    false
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
        images: assets.images,
        subresource_warnings: assets.subresource_warnings,
        scroll: ViewportScroll::default(),
        focused_node: None,
        form_values: HashMap::new(),
        checked_overrides: HashMap::new(),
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
        KeyCode::Escape => "Escape",
    }
}
