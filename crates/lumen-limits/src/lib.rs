#![forbid(unsafe_code)]

//! Resource budgets and hard security limits for every subsystem in Lumen.

mod memory_gate;

pub use memory_gate::{MemoryGate, MemoryReservation};

use std::cell::Cell;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Configurable hard resource limits enforced across parsing, layout,
/// rasterization, and IPC boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Maximum accepted HTML document byte length.
    pub max_html_bytes: usize,
    /// Maximum accepted CSS stylesheet byte length.
    pub max_css_bytes: usize,
    /// Maximum accepted TrueType/OpenType font byte length.
    pub max_font_bytes: usize,
    /// Maximum number of DOM nodes allocated in a single document.
    pub max_dom_nodes: usize,
    /// Maximum tree nesting depth in the DOM.
    pub max_dom_depth: usize,
    /// Maximum number of attributes allowed on a single DOM element.
    pub max_attributes_per_element: usize,
    /// Maximum byte length of any single interned string or attribute/text payload.
    pub max_string_bytes: usize,
    /// Aggregate innerHTML size. None inherits the individual string budget.
    pub max_inner_html_bytes: Option<usize>,
    /// Maximum number of CSS rules parsed from a stylesheet.
    pub max_css_rules: usize,
    /// Maximum number of selectors in a single CSS rule selector list.
    pub max_selectors_per_rule: usize,
    /// Maximum number of declarations in a single CSS rule block.
    pub max_declarations_per_rule: usize,
    /// Maximum number of glyphs allowed in a font.
    pub max_font_glyphs: usize,
    /// Maximum number of contours allowed in a single glyph.
    pub max_glyph_contours: usize,
    /// Maximum number of outline points allowed in a single glyph.
    pub max_glyph_points: usize,
    /// Maximum recursion depth when resolving composite TrueType glyphs.
    pub max_composite_glyph_depth: usize,
    /// Maximum number of layout boxes generated for a document.
    pub max_layout_boxes: usize,
    /// Maximum number of iterative layout steps allowed per layout pass.
    pub max_layout_steps: usize,
    /// Maximum number of items emitted in a single display list.
    pub max_display_items: usize,
    /// Maximum number of positioned glyphs emitted in a single display list.
    pub max_positioned_glyphs: usize,
    /// Maximum framebuffer width in pixels.
    pub max_framebuffer_width: u32,
    /// Maximum framebuffer height in pixels.
    pub max_framebuffer_height: u32,
    /// Maximum framebuffer byte size (`width * height * 4`).
    pub max_framebuffer_bytes: usize,
    /// Maximum nested clip stack depth in the rasterizer.
    pub max_clip_stack_depth: usize,
    /// Maximum nested opacity stack depth in the rasterizer.
    pub max_opacity_stack_depth: usize,
    /// Maximum nested transform depth in layout painting and the rasterizer.
    pub max_transform_stack_depth: usize,
    /// Maximum serialized IPC frame size in bytes.
    pub max_ipc_frame_bytes: usize,
    /// Maximum decoded image width in pixels.
    pub max_image_width: u32,
    /// Maximum decoded image height in pixels.
    pub max_image_height: u32,
    /// Maximum decoded image RGBA byte size (`width * height * 4`).
    pub max_image_bytes: usize,
    /// Maximum number of embedded images allowed in a single document.
    pub max_images_per_document: usize,
    /// Maximum number of navigation history entries stored per session.
    pub max_history_entries: usize,
    /// Maximum URL byte length accepted by the parser and network client.
    pub max_url_bytes: usize,
    /// Maximum cumulative HTTP response header bytes accepted per response.
    pub max_http_header_bytes: usize,
    /// Maximum number of HTTP response header lines accepted per response.
    pub max_http_headers: usize,
    /// Maximum HTTP response body bytes (compressed and decompressed) accepted per fetch.
    pub max_http_body_bytes: usize,
    /// Maximum number of HTTP redirects followed for a single request.
    pub max_redirects: usize,
    /// Maximum number of external subresources (stylesheets, images) loaded per document.
    pub max_subresources_per_document: usize,
    /// TCP/TLS connection establishment timeout in milliseconds.
    pub net_connect_timeout_ms: u64,
    /// Socket read/total transfer timeout in milliseconds.
    pub net_read_timeout_ms: u64,
    /// Maximum number of CSS Grid track definitions parsed or laid out per axis.
    pub max_grid_tracks: usize,
    /// Maximum number of nodes exported in an accessibility tree snapshot.
    pub max_accessibility_nodes: usize,
    /// Maximum UTF-8 byte length stored in any interactive form control value.
    pub max_form_text_bytes: usize,
    /// Maximum automatic restarts of a crashed sandboxed content worker per session.
    pub max_worker_restarts: usize,
    /// Timeout in milliseconds for sandboxed worker startup and IPC handshakes.
    pub worker_timeout_ms: u64,
    /// Maximum memory budget in bytes enforced for sandboxed content worker allocations.
    pub max_sandbox_memory_bytes: usize,
    /// Maximum accepted byte length per script block or cumulative document scripts.
    pub max_script_bytes: usize,
    /// Maximum execution steps ("fuel") allowed per script evaluation or event dispatch.
    pub max_script_steps: usize,
    /// Maximum wall-clock milliseconds one script task (an evaluation, a callback, an event
    /// dispatch) may run, checked alongside `max_script_steps`. `0` disables the time limit,
    /// which keeps a profile's results independent of the machine's speed.
    pub max_script_task_ms: u64,
    /// Maximum AST/call stack recursion depth inside the scripting runtime.
    pub max_script_call_depth: usize,
    /// Maximum dynamic heap bytes (strings, arrays, objects) inside a scripting context.
    pub max_script_heap_bytes: usize,
    /// Maximum active CSS custom properties (`--*`) tracked per element node.
    pub max_css_custom_properties: usize,
    /// Maximum nested `var(...)` resolution depth during CSS cascade.
    pub max_css_var_depth: usize,
    /// Maximum simultaneously scheduled script timers (`setTimeout`, `requestAnimationFrame`).
    pub max_pending_timers: usize,
    /// Maximum compositor tile grid cells allocated per frame (`ceil(w/64) * ceil(h/64)`).
    pub max_compositor_tiles: usize,
    /// Maximum nesting depth allowed in CSS math functions (`calc()`, `min()`, `max()`, `clamp()`).
    pub max_css_math_depth: usize,
    /// Maximum `<canvas>` elements allowed to allocate backing surfaces per document.
    pub max_canvas_elements: usize,
    /// Maximum 2D drawing operations executed per canvas surface per frame.
    pub max_canvas_ops_per_frame: usize,
    /// Maximum nesting depth allowed in `JSON.parse()` and `JSON.stringify()`.
    pub max_json_depth: usize,
    /// Maximum inline `<svg>` root elements rasterized per document.
    pub max_svg_elements: usize,
    /// Maximum path/shape command segments parsed per inline `<svg>` element.
    pub max_svg_path_segments: usize,
    /// Maximum concurrent active CSS transitions tracked by a session.
    pub max_active_transitions: usize,
    /// Maximum entries stored per origin in `localStorage` / `sessionStorage`.
    pub max_storage_entries: usize,
    /// Maximum cumulative UTF-8 key+value bytes stored per origin in Web Storage.
    pub max_storage_bytes: usize,
    /// Maximum `@keyframes` at-rules parsed per stylesheet.
    pub max_keyframes_rules: usize,
    /// Maximum stops parsed inside a single `@keyframes` at-rule.
    pub max_keyframes_stops: usize,
    /// Maximum concurrent active `@keyframes` animations tracked by a session.
    pub max_active_animations: usize,
    /// Maximum blur radius in pixels permitted for CSS `box-shadow` and `text-shadow`.
    pub max_shadow_blur_px: u32,
    /// Maximum registered mutation observers and, independently, active intersection
    /// observers per scripting context.
    pub max_mutation_observers: usize,
    /// Maximum queued `MutationRecord` entries across active observers.
    pub max_mutation_records: usize,
    /// Maximum external `<script src="...">` elements fetched per document.
    pub max_external_scripts: usize,
    /// Maximum microtasks queued per script evaluation or timer tick.
    pub max_microtasks: usize,
    /// Maximum `@font-face` web font rules/faces loaded per document.
    pub max_web_fonts: usize,
    /// Maximum cookies stored per origin/host in the in-memory `CookieJar`.
    pub max_cookies_per_origin: usize,
    /// Maximum UTF-8 byte length of a single cookie string or header assignment.
    pub max_cookie_bytes: usize,
    /// Maximum cached HTTP GET responses retained in the in-memory `HttpCache`.
    pub max_http_cache_entries: usize,
    /// Maximum total cached response bytes retained in `HttpCache`.
    pub max_http_cache_bytes: usize,
    /// Maximum nesting depth permitted in functional CSS selectors (`:not()`, `:is()`).
    pub max_selector_nesting_depth: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_html_bytes: 4 * 1024 * 1024,
            max_css_bytes: 2 * 1024 * 1024,
            max_font_bytes: 8 * 1024 * 1024,
            max_dom_nodes: 10_000,
            max_dom_depth: 256,
            max_attributes_per_element: 128,
            max_string_bytes: 65_536,
            max_inner_html_bytes: None,
            max_css_rules: 8_192,
            max_selectors_per_rule: 64,
            max_declarations_per_rule: 128,
            max_font_glyphs: 16_384,
            max_glyph_contours: 128,
            max_glyph_points: 2_048,
            max_composite_glyph_depth: 16,
            max_layout_boxes: 20_000,
            max_layout_steps: 100_000,
            max_display_items: 50_000,
            max_positioned_glyphs: 100_000,
            max_framebuffer_width: 4096,
            max_framebuffer_height: 4096,
            max_framebuffer_bytes: 64 * 1024 * 1024,
            max_clip_stack_depth: 64,
            max_opacity_stack_depth: 64,
            max_transform_stack_depth: 64,
            max_ipc_frame_bytes: 16 * 1024 * 1024,
            max_image_width: 4096,
            max_image_height: 4096,
            max_image_bytes: 64 * 1024 * 1024,
            max_images_per_document: 128,
            max_history_entries: 64,
            max_url_bytes: 4_096,
            max_http_header_bytes: 64 * 1024,
            max_http_headers: 128,
            max_http_body_bytes: 8 * 1024 * 1024,
            max_redirects: 5,
            max_subresources_per_document: 128,
            net_connect_timeout_ms: 5_000,
            net_read_timeout_ms: 10_000,
            max_grid_tracks: 256,
            max_accessibility_nodes: 10_000,
            max_form_text_bytes: 4_096,
            max_worker_restarts: 4,
            worker_timeout_ms: 5_000,
            max_sandbox_memory_bytes: 48 * 1024 * 1024,
            max_script_bytes: 512 * 1024,
            max_script_steps: 50_000,
            max_script_task_ms: 0,
            max_script_call_depth: 64,
            max_script_heap_bytes: 8 * 1024 * 1024,
            max_css_custom_properties: 256,
            max_css_var_depth: 16,
            max_pending_timers: 256,
            max_compositor_tiles: 4_096,
            max_css_math_depth: 16,
            max_canvas_elements: 64,
            max_canvas_ops_per_frame: 10_000,
            max_json_depth: 32,
            max_svg_elements: 64,
            max_svg_path_segments: 4_096,
            max_active_transitions: 128,
            max_storage_entries: 256,
            max_storage_bytes: 512 * 1024,
            max_keyframes_rules: 64,
            max_keyframes_stops: 16,
            max_active_animations: 128,
            max_shadow_blur_px: 64,
            max_mutation_observers: 32,
            max_mutation_records: 256,
            max_external_scripts: 32,
            max_microtasks: 512,
            max_web_fonts: 16,
            max_cookies_per_origin: 64,
            max_cookie_bytes: 4_096,
            max_http_cache_entries: 64,
            max_http_cache_bytes: 4 * 1024 * 1024,
            max_selector_nesting_depth: 8,
        }
    }
}

/// Script heap of the browsing profile on a device whose memory is unknown or small.
///
/// Script-heavy pages keep close to 128 MiB alive after collections (a news site's
/// advertising and consent scripts), so the profile never goes below it.
pub const BROWSING_SCRIPT_HEAP_BYTES: usize = 128 * 1024 * 1024;

/// Largest script heap the browsing profile grows to on devices with plenty of memory.
#[cfg(target_pointer_width = "64")]
pub const BROWSING_SCRIPT_HEAP_MAX_BYTES: usize = 2 * 1024 * 1024 * 1024;
/// Largest script heap the browsing profile grows to: a 32-bit process has little address
/// space to share.
#[cfg(not(target_pointer_width = "64"))]
pub const BROWSING_SCRIPT_HEAP_MAX_BYTES: usize = 256 * 1024 * 1024;

/// Script heap the browsing profile gives a device with `physical_memory_bytes` of memory.
#[must_use]
pub fn browsing_script_heap_for_memory(physical_memory_bytes: Option<u64>) -> usize {
    let share = physical_memory_bytes.map_or(0, |bytes| bytes / 16);
    browsing_heap_step(usize::try_from(share).unwrap_or(usize::MAX))
}

/// `bytes` rounded down to a power of two inside the browsing heap range.
fn browsing_heap_step(bytes: usize) -> usize {
    let clamped = bytes.clamp(BROWSING_SCRIPT_HEAP_BYTES, BROWSING_SCRIPT_HEAP_MAX_BYTES);
    1usize << (usize::BITS - 1 - clamped.leading_zeros())
}

impl ResourceLimits {
    /// Limits serialized markup independently of each text or attribute payload.
    #[must_use]
    pub fn inner_html_limit(&self) -> usize {
        self.max_inner_html_bytes
            .unwrap_or(self.max_string_bytes)
            .min(self.max_html_bytes)
    }

    /// Returns limits sized for real-world, script-heavy pages (for example YouTube).
    ///
    /// Only size and compute budgets are raised relative to [`Default`]; every limit stays
    /// finite so hostile pages remain bounded. The script heap is the smallest the profile
    /// uses, [`BROWSING_SCRIPT_HEAP_BYTES`], the same on every machine; see
    /// [`Self::browsing_for_device`] for the profile sized to the device's memory.
    #[must_use]
    pub fn browsing() -> Self {
        Self::browsing_with_script_heap(BROWSING_SCRIPT_HEAP_BYTES)
    }

    /// Returns the browsing profile sized to a device with `physical_memory_bytes` of memory
    /// (`None` when it is unknown).
    ///
    /// The script heap is a sixteenth of the memory, rounded down to a power of two and kept
    /// between [`BROWSING_SCRIPT_HEAP_BYTES`] and [`BROWSING_SCRIPT_HEAP_MAX_BYTES`]; the
    /// content process memory budget grows with it. A device whose memory is unknown or
    /// small gets [`Self::browsing`].
    #[must_use]
    pub fn browsing_for_device(physical_memory_bytes: Option<u64>) -> Self {
        Self::browsing_with_script_heap(browsing_script_heap_for_memory(physical_memory_bytes))
    }

    /// Returns the browsing profile with a script heap of `script_heap_bytes`, rounded down
    /// to a power of two between [`BROWSING_SCRIPT_HEAP_BYTES`] and
    /// [`BROWSING_SCRIPT_HEAP_MAX_BYTES`]. The content process may use four times the heap.
    #[must_use]
    pub fn browsing_with_script_heap(script_heap_bytes: usize) -> Self {
        let heap = browsing_heap_step(script_heap_bytes);
        Self {
            max_script_heap_bytes: heap,
            max_sandbox_memory_bytes: heap.saturating_mul(4),
            ..Self::browsing_base()
        }
    }

    /// The script heap of a browsing profile, when these limits are one: what
    /// [`Self::browsing_with_script_heap`] rebuilds them from. Custom limits return `None`.
    #[must_use]
    pub fn browsing_script_heap(&self) -> Option<usize> {
        let heap = self.max_script_heap_bytes;
        (*self == Self::browsing_with_script_heap(heap)).then_some(heap)
    }

    fn browsing_base() -> Self {
        Self {
            max_html_bytes: 16 * 1024 * 1024,
            max_inner_html_bytes: Some(32 * 1024 * 1024),
            max_css_bytes: 8 * 1024 * 1024,
            max_http_body_bytes: 32 * 1024 * 1024,
            // Discord's largest chunk is 18 MiB.
            max_script_bytes: 64 * 1024 * 1024,
            // A content process receives each subresource in one frame and sends each decoded
            // image once: a frame must hold the largest script (64 MiB) or a 4096x4096 image.
            max_ipc_frame_bytes: 80 * 1024 * 1024,
            // Icon and CJK fonts are split into dozens of `unicode-range` faces per family.
            max_web_fonts: 512,
            // Web fonts may use all the glyphs and points OpenType can address (Google's has
            // 17,370 glyphs; one of x.com's glyphs has 2,307 points, and emoji faces draw
            // glyphs of hundreds of contours), as system fonts may. Glyphs are checked and
            // decoded one at a time, when text first uses them.
            max_font_glyphs: usize::from(u16::MAX),
            max_glyph_points: usize::from(u16::MAX),
            max_glyph_contours: 4_096,
            max_keyframes_rules: 512,
            max_css_rules: 65_536,
            // Design systems put a thousand or more custom properties in one `:root` rule.
            max_declarations_per_rule: 16_384,
            // Design systems define thousands of custom properties on the root element.
            max_css_custom_properties: 4_096,
            // Page data travels as large strings (JSON payloads, inline data, serialized
            // markup); the script heap still bounds the total.
            max_string_bytes: 16 * 1024 * 1024,
            // Component frameworks queue thousands of promise callbacks while a page starts.
            max_microtasks: 65_536,
            // Serialized component trees (server-rendered payloads, page state) nest deeper
            // than 32 levels; browsers bound JSON only by their stack. Parsing recurses a few
            // small frames per level, far below what the script call depth already allows.
            max_json_depth: 512,
            // Pages are bounded by time, as browsers bound them: a framework hydrating a large
            // page runs hundreds of millions of steps in one task (BBC's React hydration is
            // about 180 million), so a step count fit for a slow loop would stop real pages.
            // Thirty seconds is about when browsers report a page as unresponsive. The step
            // ceiling stays as a machine-independent backstop.
            max_script_steps: 2_000_000_000,
            max_script_task_ms: 30_000,
            // Component renderers recurse once per level of their tree, several calls a
            // level. Browsers allow about ten thousand frames; the engine runs scripts on a
            // large stack and stops earlier if a debug build's larger frames would outgrow it.
            max_script_call_depth: 10_000,
            // Records reach observers only at the end of a task, and one render of a
            // component framework changes thousands of nodes. Each record is charged to the
            // script heap.
            max_mutation_records: 65_536,
            // A video page of a large application keeps over ten thousand nodes: the visible
            // tree plus the contents of every component template. Only nodes still in use
            // count; the garbage collector frees the ones nothing reaches.
            max_dom_nodes: 100_000,
            max_script_heap_bytes: BROWSING_SCRIPT_HEAP_BYTES,
            max_sandbox_memory_bytes: BROWSING_SCRIPT_HEAP_BYTES * 4,
            // Single-page applications ship their code in dozens to hundreds of chunks
            // (Discord loads more than 32 scripts before it draws anything), and pages load
            // hundreds of images, icons, fonts and stylesheets.
            max_external_scripts: 512,
            max_subresources_per_document: 2_048,
            max_images_per_document: 1_024,
            // Generated stylesheets group many selectors in one rule (Wikipedia's skin has
            // rules of more than 64, utility frameworks exceed 1,024) and animations with
            // dozens of stops (WhatsApp Web). Shadow blur is analytical O(1) per pixel and
            // clipped to the viewport; real pages use 70-200px blurs.
            max_selectors_per_rule: 4_096,
            max_shadow_blur_px: 256,
            max_keyframes_stops: 256,
            max_active_animations: 1_024,
            max_active_transitions: 1_024,
            // Long articles and feeds: tens of thousands of boxes and glyphs per frame.
            max_layout_boxes: 200_000,
            max_layout_steps: 2_000_000,
            max_display_items: 500_000,
            max_positioned_glyphs: 1_000_000,
            max_accessibility_nodes: 100_000,
            max_dom_depth: 512,
            // Icon systems inline hundreds of `<svg>` elements per page.
            max_svg_elements: 16_384,
            max_svg_path_segments: 65_536,
            // Application frameworks keep many observers, timers and stored values.
            max_mutation_observers: 1_024,
            max_pending_timers: 4_096,
            max_storage_entries: 4_096,
            max_storage_bytes: 5 * 1024 * 1024,
            // Browsers keep about 180 cookies per site and follow up to 20 redirects (sign-in
            // flows chain several); URLs of applications carry state and reach tens of KiB.
            max_cookies_per_origin: 180,
            max_redirects: 20,
            max_url_bytes: 64 * 1024,
            max_http_cache_entries: 1_024,
            max_http_cache_bytes: 64 * 1024 * 1024,
            max_form_text_bytes: 512 * 1024,
            ..Self::default()
        }
    }

    /// Returns a compact limit configuration suitable for unit tests and fuzzing.
    #[must_use]
    pub fn strict_for_tests() -> Self {
        Self {
            max_html_bytes: 64 * 1024,
            max_css_bytes: 32 * 1024,
            max_font_bytes: 256 * 1024,
            max_dom_nodes: 256,
            max_dom_depth: 32,
            max_attributes_per_element: 16,
            max_string_bytes: 4_096,
            max_inner_html_bytes: None,
            max_css_rules: 256,
            max_selectors_per_rule: 16,
            max_declarations_per_rule: 32,
            max_font_glyphs: 1_024,
            max_glyph_contours: 32,
            max_glyph_points: 512,
            max_composite_glyph_depth: 4,
            max_layout_boxes: 512,
            max_layout_steps: 4_096,
            max_display_items: 2_048,
            max_positioned_glyphs: 4_096,
            max_framebuffer_width: 1024,
            max_framebuffer_height: 1024,
            max_framebuffer_bytes: 4 * 1024 * 1024,
            max_clip_stack_depth: 16,
            max_opacity_stack_depth: 16,
            max_transform_stack_depth: 16,
            max_ipc_frame_bytes: 1024 * 1024,
            max_image_width: 1024,
            max_image_height: 1024,
            max_image_bytes: 4 * 1024 * 1024,
            max_images_per_document: 16,
            max_history_entries: 16,
            max_url_bytes: 512,
            max_http_header_bytes: 8 * 1024,
            max_http_headers: 32,
            max_http_body_bytes: 128 * 1024,
            max_redirects: 3,
            max_subresources_per_document: 16,
            net_connect_timeout_ms: 500,
            net_read_timeout_ms: 500,
            max_grid_tracks: 32,
            max_accessibility_nodes: 256,
            max_form_text_bytes: 256,
            max_worker_restarts: 2,
            worker_timeout_ms: 1_000,
            max_sandbox_memory_bytes: 16 * 1024 * 1024,
            max_script_bytes: 16 * 1024,
            max_script_steps: 4_096,
            max_script_task_ms: 0,
            max_script_call_depth: 16,
            max_script_heap_bytes: 256 * 1024,
            max_css_custom_properties: 32,
            max_css_var_depth: 8,
            max_pending_timers: 32,
            max_compositor_tiles: 256,
            max_css_math_depth: 8,
            max_canvas_elements: 8,
            max_canvas_ops_per_frame: 512,
            max_json_depth: 8,
            max_svg_elements: 8,
            max_svg_path_segments: 256,
            max_active_transitions: 16,
            max_storage_entries: 32,
            max_storage_bytes: 16 * 1024,
            max_keyframes_rules: 8,
            max_keyframes_stops: 4,
            max_active_animations: 16,
            max_shadow_blur_px: 16,
            max_mutation_observers: 8,
            max_mutation_records: 32,
            max_external_scripts: 4,
            max_microtasks: 64,
            max_web_fonts: 2,
            max_cookies_per_origin: 8,
            max_cookie_bytes: 512,
            max_http_cache_entries: 8,
            max_http_cache_bytes: 256 * 1024,
            max_selector_nesting_depth: 4,
        }
    }

    /// Validates framebuffer dimensions and returns the total RGBA byte size.
    pub fn validate_framebuffer_dimensions(
        &self,
        width: u32,
        height: u32,
    ) -> Result<usize, LimitViolation> {
        check_limit(
            LimitKind::FramebufferWidth,
            width as usize,
            self.max_framebuffer_width as usize,
        )?;
        check_limit(
            LimitKind::FramebufferHeight,
            height as usize,
            self.max_framebuffer_height as usize,
        )?;
        let pixel_count = (width as usize)
            .checked_mul(height as usize)
            .ok_or(LimitViolation {
                kind: LimitKind::FramebufferBytes,
                limit: self.max_framebuffer_bytes,
                attempted: usize::MAX,
            })?;
        let byte_len = pixel_count.checked_mul(4).ok_or(LimitViolation {
            kind: LimitKind::FramebufferBytes,
            limit: self.max_framebuffer_bytes,
            attempted: usize::MAX,
        })?;
        check_limit(
            LimitKind::FramebufferBytes,
            byte_len,
            self.max_framebuffer_bytes,
        )?;
        Ok(byte_len)
    }

    /// Validates image dimensions before allocating RGBA pixel buffers.
    pub fn validate_image_dimensions(
        &self,
        width: u32,
        height: u32,
    ) -> Result<usize, LimitViolation> {
        if width == 0 {
            return Err(LimitViolation {
                kind: LimitKind::ImageWidth,
                limit: self.max_image_width as usize,
                attempted: 0,
            });
        }
        if height == 0 {
            return Err(LimitViolation {
                kind: LimitKind::ImageHeight,
                limit: self.max_image_height as usize,
                attempted: 0,
            });
        }
        check_limit(
            LimitKind::ImageWidth,
            width as usize,
            self.max_image_width as usize,
        )?;
        check_limit(
            LimitKind::ImageHeight,
            height as usize,
            self.max_image_height as usize,
        )?;
        let pixel_count = (width as usize)
            .checked_mul(height as usize)
            .ok_or(LimitViolation {
                kind: LimitKind::ImageBytes,
                limit: self.max_image_bytes,
                attempted: usize::MAX,
            })?;
        let byte_len = pixel_count.checked_mul(4).ok_or(LimitViolation {
            kind: LimitKind::ImageBytes,
            limit: self.max_image_bytes,
            attempted: usize::MAX,
        })?;
        check_limit(LimitKind::ImageBytes, byte_len, self.max_image_bytes)?;
        Ok(byte_len)
    }
}

/// Identifies which resource limit was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LimitKind {
    HtmlBytes,
    CssBytes,
    FontBytes,
    DomNodes,
    DomDepth,
    AttributesPerElement,
    StringBytes,
    CssRules,
    SelectorsPerRule,
    DeclarationsPerRule,
    FontGlyphs,
    GlyphContours,
    GlyphPoints,
    CompositeGlyphDepth,
    LayoutBoxes,
    LayoutSteps,
    DisplayItems,
    PositionedGlyphs,
    FramebufferWidth,
    FramebufferHeight,
    FramebufferBytes,
    ClipStackDepth,
    OpacityStackDepth,
    TransformStackDepth,
    IpcFrameBytes,
    ImageWidth,
    ImageHeight,
    ImageBytes,
    ImagesPerDocument,
    HistoryEntries,
    UrlBytes,
    HttpHeaderBytes,
    HttpHeaders,
    HttpBodyBytes,
    HttpRedirects,
    SubresourcesPerDocument,
    GridTracks,
    AccessibilityNodes,
    FormTextBytes,
    WorkerRestarts,
    SandboxMemoryBytes,
    ScriptBytes,
    ScriptSteps,
    ScriptTime,
    ScriptCallDepth,
    ScriptHeapBytes,
    CssCustomProperties,
    CssVarDepth,
    PendingTimers,
    CompositorTiles,
    CssMathDepth,
    CanvasElements,
    CanvasOpsPerFrame,
    JsonDepth,
    SvgElements,
    SvgPathSegments,
    ActiveTransitions,
    StorageEntries,
    StorageBytes,
    KeyframesRules,
    KeyframesStops,
    ActiveAnimations,
    ShadowBlurPx,
    MutationObservers,
    MutationRecords,
    ExternalScripts,
    Microtasks,
    WebFonts,
    CookiesPerOrigin,
    CookieBytes,
    HttpCacheEntries,
    HttpCacheBytes,
    SelectorNestingDepth,
}

impl LimitKind {
    /// Returns a stable uppercase identifier for error codes and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HtmlBytes => "HTML_BYTES",
            Self::CssBytes => "CSS_BYTES",
            Self::FontBytes => "FONT_BYTES",
            Self::DomNodes => "DOM_NODES",
            Self::DomDepth => "DOM_DEPTH",
            Self::AttributesPerElement => "ATTRIBUTES_PER_ELEMENT",
            Self::StringBytes => "STRING_BYTES",
            Self::CssRules => "CSS_RULES",
            Self::SelectorsPerRule => "SELECTORS_PER_RULE",
            Self::DeclarationsPerRule => "DECLARATIONS_PER_RULE",
            Self::FontGlyphs => "FONT_GLYPHS",
            Self::GlyphContours => "GLYPH_CONTOURS",
            Self::GlyphPoints => "GLYPH_POINTS",
            Self::CompositeGlyphDepth => "COMPOSITE_GLYPH_DEPTH",
            Self::LayoutBoxes => "LAYOUT_BOXES",
            Self::LayoutSteps => "LAYOUT_STEPS",
            Self::DisplayItems => "DISPLAY_ITEMS",
            Self::PositionedGlyphs => "POSITIONED_GLYPHS",
            Self::FramebufferWidth => "FRAMEBUFFER_WIDTH",
            Self::FramebufferHeight => "FRAMEBUFFER_HEIGHT",
            Self::FramebufferBytes => "FRAMEBUFFER_BYTES",
            Self::ClipStackDepth => "CLIP_STACK_DEPTH",
            Self::OpacityStackDepth => "OPACITY_STACK_DEPTH",
            Self::TransformStackDepth => "TRANSFORM_STACK_DEPTH",
            Self::IpcFrameBytes => "IPC_FRAME_BYTES",
            Self::ImageWidth => "IMAGE_WIDTH",
            Self::ImageHeight => "IMAGE_HEIGHT",
            Self::ImageBytes => "IMAGE_BYTES",
            Self::ImagesPerDocument => "IMAGES_PER_DOCUMENT",
            Self::HistoryEntries => "HISTORY_ENTRIES",
            Self::UrlBytes => "URL_BYTES",
            Self::HttpHeaderBytes => "HTTP_HEADER_BYTES",
            Self::HttpHeaders => "HTTP_HEADERS",
            Self::HttpBodyBytes => "HTTP_BODY_BYTES",
            Self::HttpRedirects => "HTTP_REDIRECTS",
            Self::SubresourcesPerDocument => "SUBRESOURCES_PER_DOCUMENT",
            Self::GridTracks => "GRID_TRACKS",
            Self::AccessibilityNodes => "ACCESSIBILITY_NODES",
            Self::FormTextBytes => "FORM_TEXT_BYTES",
            Self::WorkerRestarts => "WORKER_RESTARTS",
            Self::SandboxMemoryBytes => "SANDBOX_MEMORY_BYTES",
            Self::ScriptBytes => "SCRIPT_BYTES",
            Self::ScriptSteps => "SCRIPT_STEPS",
            Self::ScriptTime => "SCRIPT_TIME",
            Self::ScriptCallDepth => "SCRIPT_CALL_DEPTH",
            Self::ScriptHeapBytes => "SCRIPT_HEAP_BYTES",
            Self::CssCustomProperties => "CSS_CUSTOM_PROPERTIES",
            Self::CssVarDepth => "CSS_VAR_DEPTH",
            Self::PendingTimers => "PENDING_TIMERS",
            Self::CompositorTiles => "COMPOSITOR_TILES",
            Self::CssMathDepth => "CSS_MATH_DEPTH",
            Self::CanvasElements => "CANVAS_ELEMENTS",
            Self::CanvasOpsPerFrame => "CANVAS_OPS_PER_FRAME",
            Self::JsonDepth => "JSON_DEPTH",
            Self::SvgElements => "SVG_ELEMENTS",
            Self::SvgPathSegments => "SVG_PATH_SEGMENTS",
            Self::ActiveTransitions => "ACTIVE_TRANSITIONS",
            Self::StorageEntries => "STORAGE_ENTRIES",
            Self::StorageBytes => "STORAGE_BYTES",
            Self::KeyframesRules => "KEYFRAMES_RULES",
            Self::KeyframesStops => "KEYFRAMES_STOPS",
            Self::ActiveAnimations => "ACTIVE_ANIMATIONS",
            Self::ShadowBlurPx => "SHADOW_BLUR_PX",
            Self::MutationObservers => "MUTATION_OBSERVERS",
            Self::MutationRecords => "MUTATION_RECORDS",
            Self::ExternalScripts => "EXTERNAL_SCRIPTS",
            Self::Microtasks => "MICROTASKS",
            Self::WebFonts => "WEB_FONTS",
            Self::CookiesPerOrigin => "COOKIES_PER_ORIGIN",
            Self::CookieBytes => "COOKIE_BYTES",
            Self::HttpCacheEntries => "HTTP_CACHE_ENTRIES",
            Self::HttpCacheBytes => "HTTP_CACHE_BYTES",
            Self::SelectorNestingDepth => "SELECTOR_NESTING_DEPTH",
        }
    }
}

impl fmt::Display for LimitKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Describes a limit breach with the configured ceiling and attempted value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitViolation {
    pub kind: LimitKind,
    pub limit: usize,
    pub attempted: usize,
}

impl fmt::Display for LimitViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "resource limit {} exceeded: attempted {} (limit {})",
            self.kind, self.attempted, self.limit
        )
    }
}

impl Error for LimitViolation {}

/// Checks whether `attempted` fits within `max`.
pub const fn check_limit(
    kind: LimitKind,
    attempted: usize,
    max: usize,
) -> Result<(), LimitViolation> {
    if attempted > max {
        Err(LimitViolation {
            kind,
            limit: max,
            attempted,
        })
    } else {
        Ok(())
    }
}

/// How many units a counter with a deadline consumes between two clock readings.
const CLOCK_CHECK_INTERVAL: usize = 4_096;

static PROGRESS: AtomicU64 = AtomicU64::new(0);

/// Records that long-running work in this process advanced. Timed budgets call it each time
/// they read the clock; other long phases call it between steps.
pub fn note_progress() {
    PROGRESS.fetch_add(1, Ordering::Relaxed);
}

thread_local! {
    /// How long this thread has waited for others inside [`waiting`].
    static WAITED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// Runs `wait`, which waits for something outside this thread, such as the network. The time
/// it takes does not count against the deadlines of this thread's [`BudgetCounter`]s, up to as
/// much time as each deadline allows, so waiting at most doubles it.
pub fn waiting<T>(wait: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let result = wait();
    WAITED.set(WAITED.get().saturating_add(started.elapsed()));
    result
}

/// A number that changes whenever [`note_progress`] runs, so a watchdog thread can tell slow
/// work from work that stopped.
#[must_use]
pub fn progress_marker() -> u64 {
    PROGRESS.load(Ordering::Relaxed)
}

/// A wall-clock limit attached to a [`BudgetCounter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Deadline {
    kind: LimitKind,
    started: Instant,
    /// What [`WAITED`] was then.
    waited_before: Duration,
    limit_ms: u64,
    /// The usage at which the clock is read next.
    next_check: usize,
}

/// Tracks incremental resource usage against a single configured ceiling, and optionally
/// against a wall-clock deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetCounter {
    kind: LimitKind,
    limit: usize,
    used: usize,
    deadline: Option<Deadline>,
}

impl BudgetCounter {
    /// Creates a new counter starting at zero usage.
    #[must_use]
    pub const fn new(kind: LimitKind, limit: usize) -> Self {
        Self {
            kind,
            limit,
            used: 0,
            deadline: None,
        }
    }

    /// Also fails with `kind` once `limit_ms` milliseconds have passed since this call. The
    /// clock is read every few thousand units, so the limit costs nothing per unit and is
    /// noticed within a few thousand units of passing. Time inside [`waiting`] is left out, up
    /// to `limit_ms`. `0` adds no deadline.
    #[must_use]
    pub fn with_deadline(mut self, kind: LimitKind, limit_ms: u64) -> Self {
        if limit_ms > 0 {
            self.deadline = Some(Deadline {
                kind,
                started: Instant::now(),
                waited_before: WAITED.get(),
                limit_ms,
                next_check: self.used.saturating_add(CLOCK_CHECK_INTERVAL),
            });
        }
        self
    }

    /// Attempts to consume `amount` units from the budget.
    #[inline]
    pub fn consume(&mut self, amount: usize) -> Result<(), LimitViolation> {
        let next = self.used.saturating_add(amount);
        check_limit(self.kind, next, self.limit)?;
        self.used = next;
        match &self.deadline {
            Some(deadline) if next >= deadline.next_check => self.check_deadline(next),
            _ => Ok(()),
        }
    }

    /// Reads the clock, which [`consume`](Self::consume) does only every few thousand units.
    #[cold]
    fn check_deadline(&mut self, next: usize) -> Result<(), LimitViolation> {
        if let Some(deadline) = &mut self.deadline {
            if next >= deadline.next_check {
                deadline.next_check = next.saturating_add(CLOCK_CHECK_INTERVAL);
                note_progress();
                let limit = Duration::from_millis(deadline.limit_ms);
                let waited = WAITED.get().saturating_sub(deadline.waited_before);
                let elapsed = deadline.started.elapsed().saturating_sub(waited.min(limit));
                if elapsed > limit {
                    let to_usize = |ms: u128| usize::try_from(ms).unwrap_or(usize::MAX);
                    return Err(LimitViolation {
                        kind: deadline.kind,
                        limit: to_usize(u128::from(deadline.limit_ms)),
                        attempted: to_usize(elapsed.as_millis()),
                    });
                }
            }
        }
        Ok(())
    }

    /// Consumes a single unit from the budget.
    #[inline]
    pub fn step(&mut self) -> Result<(), LimitViolation> {
        self.consume(1)
    }

    /// Returns the total units consumed so far.
    #[must_use]
    pub const fn used(&self) -> usize {
        self.used
    }

    /// Returns the configured limit.
    #[must_use]
    pub const fn limit(&self) -> usize {
        self.limit
    }

    /// Returns the remaining units before the limit is reached.
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.limit.saturating_sub(self.used)
    }

    /// Returns the kind of limit tracked by this counter.
    #[must_use]
    pub const fn kind(&self) -> LimitKind {
        self.kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadlines_leave_out_waiting_up_to_their_own_length() {
        let sleep = |ms| waiting(|| std::thread::sleep(Duration::from_millis(ms)));
        let counter = |ms| {
            BudgetCounter::new(LimitKind::ScriptSteps, usize::MAX)
                .with_deadline(LimitKind::ScriptTime, ms)
        };
        // Waiting from before the deadline started is not taken off either.
        sleep(60);
        let mut patient = counter(1_000);
        sleep(1_200);
        assert!(patient.consume(CLOCK_CHECK_INTERVAL).is_ok());
        let mut endless = counter(20);
        sleep(60);
        let violation = endless.consume(CLOCK_CHECK_INTERVAL).unwrap_err();
        assert_eq!(violation.kind, LimitKind::ScriptTime);
    }

    #[test]
    fn timed_counters_mark_progress_each_time_they_read_the_clock() {
        let mut counter = BudgetCounter::new(LimitKind::ScriptSteps, usize::MAX)
            .with_deadline(LimitKind::ScriptTime, 60_000);
        let before = progress_marker();
        for _ in 0..CLOCK_CHECK_INTERVAL - 1 {
            counter.step().unwrap();
        }
        // Other tests in this process may also mark progress, so only growth is checked.
        let start = progress_marker();
        assert!(start >= before);
        counter.consume(CLOCK_CHECK_INTERVAL * 3).unwrap();
        assert!(progress_marker() > start);
        let marked = progress_marker();
        note_progress();
        assert!(progress_marker() > marked);
    }

    #[test]
    fn deadlines_stop_counters_by_time_without_reading_the_clock_every_unit() {
        // A deadline that has already passed is noticed at the first clock reading.
        let mut expired = BudgetCounter::new(LimitKind::ScriptSteps, usize::MAX)
            .with_deadline(LimitKind::ScriptTime, 1);
        std::thread::sleep(Duration::from_millis(5));
        let mut failure = None;
        for _ in 0..CLOCK_CHECK_INTERVAL * 2 {
            if let Err(violation) = expired.step() {
                failure = Some(violation);
                break;
            }
        }
        let violation = failure.expect("an expired deadline stops the counter");
        assert_eq!(violation.kind, LimitKind::ScriptTime);
        assert_eq!(violation.limit, 1);
        assert!(violation.attempted >= 1);
        assert_eq!(expired.used(), CLOCK_CHECK_INTERVAL);

        // A generous deadline leaves the step ceiling in charge.
        let mut generous = BudgetCounter::new(LimitKind::ScriptSteps, 10_000)
            .with_deadline(LimitKind::ScriptTime, 60_000);
        assert!(generous.consume(10_000).is_ok());
        assert_eq!(
            generous.step().map_err(|v| v.kind),
            Err(LimitKind::ScriptSteps)
        );

        // `0` adds no deadline at all.
        let mut untimed = BudgetCounter::new(LimitKind::ScriptSteps, usize::MAX)
            .with_deadline(LimitKind::ScriptTime, 0);
        assert_eq!(
            untimed,
            BudgetCounter::new(LimitKind::ScriptSteps, usize::MAX)
        );
        assert!(untimed.consume(CLOCK_CHECK_INTERVAL * 4).is_ok());
    }

    #[test]
    fn the_browsing_heap_follows_the_device_memory_within_its_range() {
        const GIB: u64 = 1024 * 1024 * 1024;
        const MIB: usize = 1024 * 1024;
        assert_eq!(browsing_script_heap_for_memory(None), 128 * MIB);
        assert_eq!(browsing_script_heap_for_memory(Some(GIB)), 128 * MIB);
        assert_eq!(browsing_script_heap_for_memory(Some(4 * GIB)), 256 * MIB);
        assert_eq!(browsing_script_heap_for_memory(Some(8 * GIB)), 512 * MIB);
        // Memory a little short of a power of two still gets the step below it.
        assert_eq!(browsing_script_heap_for_memory(Some(15 * GIB)), 512 * MIB);
        assert_eq!(browsing_script_heap_for_memory(Some(16 * GIB)), 1024 * MIB);
        assert_eq!(
            browsing_script_heap_for_memory(Some(u64::MAX)),
            BROWSING_SCRIPT_HEAP_MAX_BYTES
        );
        assert!(BROWSING_SCRIPT_HEAP_MAX_BYTES.is_power_of_two());
    }

    #[test]
    fn device_sized_browsing_profiles_grow_the_sandbox_with_the_heap() {
        const GIB: u64 = 1024 * 1024 * 1024;
        assert_eq!(
            ResourceLimits::browsing_for_device(None),
            ResourceLimits::browsing()
        );
        let big = ResourceLimits::browsing_for_device(Some(16 * GIB));
        assert!(big.max_script_heap_bytes > ResourceLimits::browsing().max_script_heap_bytes);
        assert_eq!(big.max_sandbox_memory_bytes, big.max_script_heap_bytes * 4);
        assert_eq!(
            ResourceLimits::browsing().max_sandbox_memory_bytes,
            512 * 1024 * 1024
        );
        // Only the heap and the sandbox budget change.
        assert_eq!(
            ResourceLimits {
                max_script_heap_bytes: BROWSING_SCRIPT_HEAP_BYTES,
                max_sandbox_memory_bytes: BROWSING_SCRIPT_HEAP_BYTES * 4,
                ..big
            },
            ResourceLimits::browsing()
        );
        // Odd sizes are rounded to a step the content process can rebuild.
        assert_eq!(
            ResourceLimits::browsing_with_script_heap(300 * 1024 * 1024),
            ResourceLimits::browsing_with_script_heap(256 * 1024 * 1024)
        );
    }

    #[test]
    fn only_browsing_profiles_report_their_script_heap() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let big = ResourceLimits::browsing_for_device(Some(32 * GIB));
        assert_eq!(big.browsing_script_heap(), Some(big.max_script_heap_bytes));
        assert_eq!(
            ResourceLimits::browsing().browsing_script_heap(),
            Some(BROWSING_SCRIPT_HEAP_BYTES)
        );
        assert_eq!(ResourceLimits::default().browsing_script_heap(), None);
        let custom = ResourceLimits {
            max_dom_nodes: 7,
            ..ResourceLimits::browsing()
        };
        assert_eq!(custom.browsing_script_heap(), None);
        let odd_heap = ResourceLimits {
            max_script_heap_bytes: 200 * 1024 * 1024,
            ..ResourceLimits::browsing()
        };
        assert_eq!(odd_heap.browsing_script_heap(), None);
    }

    #[test]
    fn only_the_browsing_profile_limits_scripts_by_time() {
        assert_eq!(ResourceLimits::default().max_script_task_ms, 0);
        assert_eq!(ResourceLimits::strict_for_tests().max_script_task_ms, 0);
        let browsing = ResourceLimits::browsing();
        assert_eq!(browsing.max_script_task_ms, 30_000);
        assert!(browsing.max_script_steps >= 1_000_000_000);
        assert!(browsing.max_ipc_frame_bytes > browsing.max_script_bytes);
        assert!(browsing.max_ipc_frame_bytes > browsing.max_image_bytes);
        assert_eq!(LimitKind::ScriptTime.as_str(), "SCRIPT_TIME");
    }

    #[test]
    fn browsing_limits_cover_real_world_pages_and_stay_above_default() {
        let browsing = ResourceLimits::browsing();
        let default = ResourceLimits::default();
        // Measured on real pages: Discord loads 33+ scripts before drawing, Wikipedia's skin
        // has a rule of 65 selectors, WhatsApp Web an animation of 17 stops.
        assert!(browsing.max_external_scripts > 33);
        assert!(browsing.max_selectors_per_rule > 1_024);
        assert!(browsing.max_shadow_blur_px > 200);
        assert!(browsing.max_shadow_blur_px > default.max_shadow_blur_px);
        assert!(browsing.max_keyframes_stops > 17);
        assert!(browsing.max_subresources_per_document >= browsing.max_external_scripts);
        assert!(browsing.max_redirects >= 20);
        assert!(browsing.max_web_fonts > 65);
        assert!(browsing.max_font_glyphs >= 17_370 && browsing.max_glyph_points >= 2_307);
        assert!(browsing.max_glyph_contours >= 753);
        assert!(browsing.max_script_bytes > 18_626_863);
        assert!(browsing.max_declarations_per_rule > 1_025);
        // Vercel's page parses JSON nested 33 levels deep.
        assert!(browsing.max_json_depth > 33);
        for (name, raised, base) in [
            (
                "external scripts",
                browsing.max_external_scripts,
                default.max_external_scripts,
            ),
            (
                "subresources",
                browsing.max_subresources_per_document,
                default.max_subresources_per_document,
            ),
            (
                "images",
                browsing.max_images_per_document,
                default.max_images_per_document,
            ),
            (
                "selectors",
                browsing.max_selectors_per_rule,
                default.max_selectors_per_rule,
            ),
            (
                "keyframe stops",
                browsing.max_keyframes_stops,
                default.max_keyframes_stops,
            ),
            (
                "layout boxes",
                browsing.max_layout_boxes,
                default.max_layout_boxes,
            ),
            (
                "layout steps",
                browsing.max_layout_steps,
                default.max_layout_steps,
            ),
            (
                "display items",
                browsing.max_display_items,
                default.max_display_items,
            ),
            (
                "glyphs",
                browsing.max_positioned_glyphs,
                default.max_positioned_glyphs,
            ),
            (
                "svg elements",
                browsing.max_svg_elements,
                default.max_svg_elements,
            ),
            (
                "timers",
                browsing.max_pending_timers,
                default.max_pending_timers,
            ),
            ("url bytes", browsing.max_url_bytes, default.max_url_bytes),
            (
                "cookies",
                browsing.max_cookies_per_origin,
                default.max_cookies_per_origin,
            ),
        ] {
            assert!(
                raised >= base,
                "browsing {name} budget is below the default"
            );
        }
    }

    #[test]
    fn default_limits_have_expected_values() {
        let limits = ResourceLimits::default();
        assert_eq!(limits.max_html_bytes, 4 * 1024 * 1024);
        assert_eq!(limits.max_css_bytes, 2 * 1024 * 1024);
        assert_eq!(limits.max_font_bytes, 8 * 1024 * 1024);
        assert_eq!(limits.max_dom_nodes, 10_000);
        assert_eq!(limits.max_dom_depth, 256);
        assert_eq!(limits.max_ipc_frame_bytes, 16 * 1024 * 1024);
    }

    #[test]
    fn check_limit_boundary_and_violation() {
        assert!(check_limit(LimitKind::DomNodes, 100, 100).is_ok());
        assert!(check_limit(LimitKind::DomNodes, 0, 100).is_ok());

        let err = check_limit(LimitKind::DomNodes, 101, 100).expect_err("must reject overflow");
        assert_eq!(err.kind, LimitKind::DomNodes);
        assert_eq!(err.limit, 100);
        assert_eq!(err.attempted, 101);
        assert!(err.to_string().contains("DOM_NODES"));
    }

    #[test]
    fn budget_counter_tracks_consumption_and_rejects_overflow() {
        let mut budget = BudgetCounter::new(LimitKind::LayoutSteps, 3);
        assert_eq!(budget.remaining(), 3);
        assert!(budget.step().is_ok());
        assert!(budget.consume(2).is_ok());
        assert_eq!(budget.used(), 3);
        assert_eq!(budget.remaining(), 0);

        let err = budget.step().expect_err("fourth step must fail");
        assert_eq!(err.kind, LimitKind::LayoutSteps);
        assert_eq!(err.attempted, 4);
        assert_eq!(budget.used(), 3);

        let err_sat = budget
            .consume(usize::MAX)
            .expect_err("saturating add must fail");
        assert_eq!(err_sat.attempted, usize::MAX);
    }

    #[test]
    fn validate_framebuffer_dimensions_checks_bounds_and_bytes() {
        let limits = ResourceLimits {
            max_framebuffer_width: 100,
            max_framebuffer_height: 100,
            max_framebuffer_bytes: 1600,
            ..ResourceLimits::default()
        };

        assert_eq!(limits.validate_framebuffer_dimensions(20, 20), Ok(1600));

        let err_w = limits
            .validate_framebuffer_dimensions(101, 1)
            .expect_err("width must fail");
        assert_eq!(err_w.kind, LimitKind::FramebufferWidth);

        let err_h = limits
            .validate_framebuffer_dimensions(1, 101)
            .expect_err("height must fail");
        assert_eq!(err_h.kind, LimitKind::FramebufferHeight);

        let err_b = limits
            .validate_framebuffer_dimensions(21, 20)
            .expect_err("byte budget must fail");
        assert_eq!(err_b.kind, LimitKind::FramebufferBytes);
    }

    #[test]
    fn all_limit_kinds_have_non_empty_labels() {
        let kinds = [
            LimitKind::HtmlBytes,
            LimitKind::CssBytes,
            LimitKind::FontBytes,
            LimitKind::DomNodes,
            LimitKind::DomDepth,
            LimitKind::AttributesPerElement,
            LimitKind::StringBytes,
            LimitKind::CssRules,
            LimitKind::SelectorsPerRule,
            LimitKind::DeclarationsPerRule,
            LimitKind::FontGlyphs,
            LimitKind::GlyphContours,
            LimitKind::GlyphPoints,
            LimitKind::CompositeGlyphDepth,
            LimitKind::LayoutBoxes,
            LimitKind::LayoutSteps,
            LimitKind::DisplayItems,
            LimitKind::PositionedGlyphs,
            LimitKind::FramebufferWidth,
            LimitKind::FramebufferHeight,
            LimitKind::FramebufferBytes,
            LimitKind::ClipStackDepth,
            LimitKind::OpacityStackDepth,
            LimitKind::TransformStackDepth,
            LimitKind::IpcFrameBytes,
            LimitKind::ImageWidth,
            LimitKind::ImageHeight,
            LimitKind::ImageBytes,
            LimitKind::ImagesPerDocument,
            LimitKind::HistoryEntries,
            LimitKind::UrlBytes,
            LimitKind::HttpHeaderBytes,
            LimitKind::HttpHeaders,
            LimitKind::HttpBodyBytes,
            LimitKind::HttpRedirects,
            LimitKind::SubresourcesPerDocument,
            LimitKind::GridTracks,
            LimitKind::AccessibilityNodes,
            LimitKind::FormTextBytes,
            LimitKind::WorkerRestarts,
            LimitKind::SandboxMemoryBytes,
            LimitKind::ScriptBytes,
            LimitKind::ScriptSteps,
            LimitKind::ScriptTime,
            LimitKind::ScriptCallDepth,
            LimitKind::ScriptHeapBytes,
            LimitKind::CssCustomProperties,
            LimitKind::CssVarDepth,
            LimitKind::PendingTimers,
            LimitKind::CompositorTiles,
            LimitKind::CssMathDepth,
            LimitKind::CanvasElements,
            LimitKind::CanvasOpsPerFrame,
            LimitKind::JsonDepth,
            LimitKind::SvgElements,
            LimitKind::SvgPathSegments,
            LimitKind::ActiveTransitions,
            LimitKind::StorageEntries,
            LimitKind::StorageBytes,
            LimitKind::KeyframesRules,
            LimitKind::KeyframesStops,
            LimitKind::ActiveAnimations,
            LimitKind::ShadowBlurPx,
            LimitKind::MutationObservers,
            LimitKind::MutationRecords,
            LimitKind::ExternalScripts,
            LimitKind::Microtasks,
            LimitKind::WebFonts,
            LimitKind::CookiesPerOrigin,
            LimitKind::CookieBytes,
            LimitKind::HttpCacheEntries,
            LimitKind::HttpCacheBytes,
            LimitKind::SelectorNestingDepth,
        ];
        for kind in kinds {
            assert!(!kind.as_str().is_empty());
            assert_eq!(kind.to_string(), kind.as_str());
        }
    }

    #[test]
    fn milestone12_http_cookies_cache_and_selector_limits_match_contract() {
        let def = ResourceLimits::default();
        assert_eq!(def.max_cookies_per_origin, 64);
        assert_eq!(def.max_cookie_bytes, 4_096);
        assert_eq!(def.max_http_cache_entries, 64);
        assert_eq!(def.max_http_cache_bytes, 4 * 1024 * 1024);
        assert_eq!(def.max_selector_nesting_depth, 8);

        let strict = ResourceLimits::strict_for_tests();
        assert_eq!(strict.max_cookies_per_origin, 8);
        assert_eq!(strict.max_cookie_bytes, 512);
        assert_eq!(strict.max_http_cache_entries, 8);
        assert_eq!(strict.max_http_cache_bytes, 256 * 1024);
        assert_eq!(strict.max_selector_nesting_depth, 4);
    }

    #[test]
    fn milestone11_scripts_microtasks_and_web_fonts_limits_match_contract() {
        let def = ResourceLimits::default();
        assert_eq!(def.max_external_scripts, 32);
        assert_eq!(def.max_microtasks, 512);
        assert_eq!(def.max_web_fonts, 16);

        let strict = ResourceLimits::strict_for_tests();
        assert_eq!(strict.max_external_scripts, 4);
        assert_eq!(strict.max_microtasks, 64);
        assert_eq!(strict.max_web_fonts, 2);
    }

    #[test]
    fn milestone10_keyframes_shadows_and_mutation_observer_limits_match_contract() {
        let def = ResourceLimits::default();
        assert_eq!(def.max_keyframes_rules, 64);
        assert_eq!(def.max_keyframes_stops, 16);
        assert_eq!(def.max_active_animations, 128);
        assert_eq!(def.max_shadow_blur_px, 64);
        assert_eq!(def.max_mutation_observers, 32);
        assert_eq!(def.max_mutation_records, 256);

        let strict = ResourceLimits::strict_for_tests();
        assert_eq!(strict.max_keyframes_rules, 8);
        assert_eq!(strict.max_keyframes_stops, 4);
        assert_eq!(strict.max_active_animations, 16);
        assert_eq!(strict.max_shadow_blur_px, 16);
        assert_eq!(strict.max_mutation_observers, 8);
        assert_eq!(strict.max_mutation_records, 32);
    }

    #[test]
    fn milestone9_svg_transition_and_storage_limits_match_contract() {
        let def = ResourceLimits::default();
        assert_eq!(def.max_svg_elements, 64);
        assert_eq!(def.max_svg_path_segments, 4_096);
        assert_eq!(def.max_active_transitions, 128);
        assert_eq!(def.max_storage_entries, 256);
        assert_eq!(def.max_storage_bytes, 512 * 1024);

        let strict = ResourceLimits::strict_for_tests();
        assert_eq!(strict.max_svg_elements, 8);
        assert_eq!(strict.max_svg_path_segments, 256);
        assert_eq!(strict.max_active_transitions, 16);
        assert_eq!(strict.max_storage_entries, 32);
        assert_eq!(strict.max_storage_bytes, 16 * 1024);
    }

    #[test]
    fn milestone8_math_canvas_and_json_limits_match_contract() {
        let def = ResourceLimits::default();
        assert_eq!(def.max_css_math_depth, 16);
        assert_eq!(def.max_canvas_elements, 64);
        assert_eq!(def.max_canvas_ops_per_frame, 10_000);
        assert_eq!(def.max_json_depth, 32);

        let strict = ResourceLimits::strict_for_tests();
        assert_eq!(strict.max_css_math_depth, 8);
        assert_eq!(strict.max_canvas_elements, 8);
        assert_eq!(strict.max_canvas_ops_per_frame, 512);
        assert_eq!(strict.max_json_depth, 8);
    }

    #[test]
    fn milestone6_script_limits_match_contract() {
        let def = ResourceLimits::default();
        assert_eq!(def.max_script_bytes, 512 * 1024);
        assert_eq!(def.max_script_steps, 50_000);
        assert_eq!(def.max_script_call_depth, 64);
        assert_eq!(def.max_script_heap_bytes, 8 * 1024 * 1024);

        let strict = ResourceLimits::strict_for_tests();
        assert_eq!(strict.max_script_bytes, 16 * 1024);
        assert_eq!(strict.max_script_steps, 4_096);
        assert_eq!(strict.max_script_call_depth, 16);
        assert_eq!(strict.max_script_heap_bytes, 256 * 1024);
    }

    #[test]
    fn milestone7_css_timer_and_compositor_limits_match_contract() {
        let def = ResourceLimits::default();
        assert_eq!(def.max_css_custom_properties, 256);
        assert_eq!(def.max_css_var_depth, 16);
        assert_eq!(def.max_pending_timers, 256);
        assert_eq!(def.max_compositor_tiles, 4_096);

        let strict = ResourceLimits::strict_for_tests();
        assert_eq!(strict.max_css_custom_properties, 32);
        assert_eq!(strict.max_css_var_depth, 8);
        assert_eq!(strict.max_pending_timers, 32);
        assert_eq!(strict.max_compositor_tiles, 256);
    }

    #[test]
    fn milestone5_sandbox_and_worker_limits_match_contract() {
        let def = ResourceLimits::default();
        assert_eq!(def.max_worker_restarts, 4);
        assert_eq!(def.worker_timeout_ms, 5_000);
        assert_eq!(def.max_sandbox_memory_bytes, 48 * 1024 * 1024);

        let strict = ResourceLimits::strict_for_tests();
        assert_eq!(strict.max_worker_restarts, 2);
        assert_eq!(strict.worker_timeout_ms, 1_000);
        assert_eq!(strict.max_sandbox_memory_bytes, 16 * 1024 * 1024);
        assert!(strict.max_sandbox_memory_bytes < def.max_sandbox_memory_bytes);
    }

    #[test]
    fn validate_image_dimensions_rejects_zero_and_oversized_images() {
        let limits = ResourceLimits {
            max_image_width: 64,
            max_image_height: 64,
            max_image_bytes: 1024,
            ..ResourceLimits::default()
        };

        assert_eq!(limits.validate_image_dimensions(16, 16), Ok(1024));
        assert_eq!(
            limits.validate_image_dimensions(0, 10).unwrap_err().kind,
            LimitKind::ImageWidth
        );
        assert_eq!(
            limits.validate_image_dimensions(10, 0).unwrap_err().kind,
            LimitKind::ImageHeight
        );
        assert_eq!(
            limits.validate_image_dimensions(65, 1).unwrap_err().kind,
            LimitKind::ImageWidth
        );
        assert_eq!(
            limits.validate_image_dimensions(1, 65).unwrap_err().kind,
            LimitKind::ImageHeight
        );
        assert_eq!(
            limits.validate_image_dimensions(17, 16).unwrap_err().kind,
            LimitKind::ImageBytes
        );
    }
}
