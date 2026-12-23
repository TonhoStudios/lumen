# Security Model: Resource Limits & Four-Tier Error Logging

Lumen treats all document inputs, stylesheets, scripts, fonts, images, network responses, and cross-process frames as untrusted. Security rests on three interlocking pillars: memory safety with strictly isolated OS-boundary `unsafe` (`15` of `16` crates `#![forbid(unsafe_code)]`, audited in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)), explicit resource budgets (`lumen-limits`), and sanitized four-tier error persistence (`lumen-error`).

---

## 1. Isolated `unsafe` Policy & `UNSAFE_AUDIT.md`

- `[workspace.lints.rust]` sets `unsafe_code = "forbid"` in `Cargo.toml`.
- **`15` of the `16` workspace crates** enforce `#![forbid(unsafe_code)]` at their crate root: `lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-html`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-layout`, `lumen-display`, `lumen-raster-cpu`, `lumen-ipc`, `lumen-net`, `lumen-engine`, and `lumen-cli`.
- Binary table parsing (`lumen-font`), image decoding (`lumen-image`), HTML/CSS tokenization (`lumen-html`, `lumen-css`), bounded script evaluation (`lumen-script`), arena indexing (`lumen-dom`), rasterization (`lumen-raster-cpu`), HTTP/1.1 framing and URL/origin policy (`lumen-net`), and IPC framing (`lumen-ipc`) rely exclusively on bounds-checked safe Rust slices and checked arithmetic.
- All Lumen-authored `unsafe` code in the repository is confined exclusively to the **Win32 FFI backend of `lumen-window`** (which sets `#![deny(unsafe_code)]` at the crate root and requires explicit safety comments on every block) and is tracked in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md).
- On Linux, `lumen-window`'s X11 backend communicates over `std::os::unix::net::UnixStream` in **100% safe Rust** (`0` `unsafe` blocks), and `HeadlessWindow` is likewise 100% safe Rust.
- External TLS cryptographic primitives (`ring` via `rustls` and `webpki-roots`) reside strictly behind the `lumen-net` network boundary and are never linked into core content crates (`lumen-html`, `lumen-dom`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-layout`).

---

## 2. Hard Native Resource Budgets (`lumen-limits`)

`lumen-limits` prevents memory exhaustion, stack overflow, integer multiplication overflows, decompression bombs, slow-read/redirect stalls, and algorithmic denial-of-service by checking every ceiling through `ResourceLimits`, `check_limit`, and `BudgetCounter` before allocating, connecting, or iterating.

### Configured Ceilings (`ResourceLimits`)

| Field | `LimitKind` Code | Default Ceiling | `strict_for_tests()` |
| :--- | :--- | ---: | ---: |
| `max_html_bytes` | `HTML_BYTES` | 4 MiB (`4,194,304`) | 64 KiB (`65,536`) |
| `max_css_bytes` | `CSS_BYTES` | 2 MiB (`2,097,152`) | 32 KiB (`32,768`) |
| `max_font_bytes` | `FONT_BYTES` | 8 MiB (`8,388,608`) | 256 KiB (`262,144`) |
| `max_dom_nodes` | `DOM_NODES` | `10,000` | `256` |
| `max_dom_depth` | `DOM_DEPTH` | `256` | `32` |
| `max_attributes_per_element` | `ATTRIBUTES_PER_ELEMENT` | `128` | `16` |
| `max_string_bytes` | `STRING_BYTES` | `65,536` | `4,096` |
| `max_css_rules` | `CSS_RULES` | `8,192` | `256` |
| `max_selectors_per_rule` | `SELECTORS_PER_RULE` | `64` | `16` |
| `max_declarations_per_rule` | `DECLARATIONS_PER_RULE` | `128` | `32` |
| `max_font_glyphs` | `FONT_GLYPHS` | `16,384` | `1,024` |
| `max_glyph_contours` | `GLYPH_CONTOURS` | `128` | `32` |
| `max_glyph_points` | `GLYPH_POINTS` | `2,048` | `512` |
| `max_composite_glyph_depth` | `COMPOSITE_GLYPH_DEPTH` | `16` | `4` |
| `max_layout_boxes` | `LAYOUT_BOXES` | `20,000` | `512` |
| `max_layout_steps` | `LAYOUT_STEPS` | `100,000` | `4,096` |
| `max_display_items` | `DISPLAY_ITEMS` | `50,000` | `2,048` |
| `max_positioned_glyphs` | `POSITIONED_GLYPHS` | `100,000` | `4,096` |
| `max_framebuffer_width` | `FRAMEBUFFER_WIDTH` | `4,096` px | `1,024` px |
| `max_framebuffer_height` | `FRAMEBUFFER_HEIGHT` | `4,096` px | `1,024` px |
| `max_framebuffer_bytes` | `FRAMEBUFFER_BYTES` | 64 MiB (`67,108,864`) | 4 MiB (`4,194,304`) |
| `max_clip_stack_depth` | `CLIP_STACK_DEPTH` | `64` | `16` |
| `max_opacity_stack_depth` | `OPACITY_STACK_DEPTH` | `64` | `16` |
| `max_transform_stack_depth` | `TRANSFORM_STACK_DEPTH` | `64` | `16` |
| `max_ipc_frame_bytes` | `IPC_FRAME_BYTES` | 16 MiB (`16,777,216`) | 1 MiB (`1,048,576`) |
| `max_image_width` | `IMAGE_WIDTH` | `4,096` px | `1,024` px |
| `max_image_height` | `IMAGE_HEIGHT` | `4,096` px | `1,024` px |
| `max_image_bytes` | `IMAGE_BYTES` | 64 MiB (`67,108,864`) | 4 MiB (`4,194,304`) |
| `max_images_per_document` | `IMAGES_PER_DOCUMENT` | `128` | `16` |
| `max_history_entries` | `HISTORY_ENTRIES` | `64` | `16` |
| `max_url_bytes` | `URL_BYTES` | `4,096` | `512` |
| `max_http_header_bytes` | `HTTP_HEADER_BYTES` | 64 KiB (`65,536`) | 8 KiB (`8,192`) |
| `max_http_headers` | `HTTP_HEADERS` | `128` | `32` |
| `max_http_body_bytes` | `HTTP_BODY_BYTES` | 8 MiB (`8,388,608`) | 128 KiB (`131,072`) |
| `max_redirects` | `HTTP_REDIRECTS` | `5` | `3` |
| `max_subresources_per_document` | `SUBRESOURCES_PER_DOCUMENT` | `128` | `16` |
| `net_connect_timeout_ms` | *— (timeout)* | `5,000` ms | `500` ms |
| `net_read_timeout_ms` | *— (timeout)* | `10,000` ms | `500` ms |
| `max_grid_tracks` | `GRID_TRACKS` | `256` | `32` |
| `max_accessibility_nodes` | `ACCESSIBILITY_NODES` | `10,000` | `256` |
| `max_form_text_bytes` | `FORM_TEXT_BYTES` | `4,096` | `256` |
| `max_worker_restarts` | `WORKER_RESTARTS` | `4` | `2` |
| `worker_timeout_ms` | *— (timeout)* | `5,000` ms | `1,000` ms |
| `max_sandbox_memory_bytes` | `SANDBOX_MEMORY_BYTES` | 48 MiB (`50,331,648`) | 16 MiB (`16,777,216`) |
| `max_script_bytes` | `SCRIPT_BYTES` | 512 KiB (`524,288`) | 16 KiB (`16,384`) |
| `max_script_steps` | `SCRIPT_STEPS` | `50,000` | `4,096` |
| `max_script_task_ms` | `SCRIPT_TIME` | `0` (off) | `0` (off) |
| `max_script_call_depth` | `SCRIPT_CALL_DEPTH` | `64` | `16` |
| `max_script_heap_bytes` | `SCRIPT_HEAP_BYTES` | 8 MiB (`8,388,608`) | 256 KiB (`262,144`) |
| `max_css_custom_properties` | `CSS_CUSTOM_PROPERTIES` | `256` | `32` |
| `max_css_var_depth` | `CSS_VAR_DEPTH` | `16` | `8` |
| `max_pending_timers` | `PENDING_TIMERS` | `256` | `32` |
| `max_compositor_tiles` | `COMPOSITOR_TILES` | `4,096` | `256` |
| `max_css_math_depth` | `CSS_MATH_DEPTH` | `16` | `8` |
| `max_canvas_elements` | `CANVAS_ELEMENTS` | `64` | `8` |
| `max_canvas_ops_per_frame` | `CANVAS_OPS_PER_FRAME` | `10,000` | `512` |
| `max_json_depth` | `JSON_DEPTH` | `32` | `8` |
| `max_svg_elements` | `SVG_ELEMENTS` | `64` | `8` |
| `max_svg_path_segments` | `SVG_PATH_SEGMENTS` | `4,096` | `256` |
| `max_active_transitions` | `ACTIVE_TRANSITIONS` | `128` | `16` |
| `max_storage_entries` | `STORAGE_ENTRIES` | `256` | `32` |
| `max_storage_bytes` | `STORAGE_BYTES` | 512 KiB (`524,288`) | 16 KiB (`16,384`) |
| `max_keyframes_rules` | `KEYFRAMES_RULES` | `64` | `8` |
| `max_keyframes_stops` | `KEYFRAMES_STOPS` | `16` | `4` |
| `max_active_animations` | `ACTIVE_ANIMATIONS` | `128` | `16` |
| `max_shadow_blur_px` | `SHADOW_BLUR_PX` | `64` px | `16` px |
| `max_mutation_observers` | `MUTATION_OBSERVERS` | `32` | `8` |
| `max_mutation_records` | `MUTATION_RECORDS` | `256` | `32` |
| `max_external_scripts` | `EXTERNAL_SCRIPTS` | `32` | `4` |
| `max_microtasks` | `MICROTASKS` | `512` | `64` |
| `max_web_fonts` | `WEB_FONTS` | `16` | `2` |
| `max_cookies_per_origin` | `COOKIES_PER_ORIGIN` | `64` | `8` |
| `max_cookie_bytes` | `COOKIE_BYTES` | `4,096` | `512` |
| `max_http_cache_entries` | `HTTP_CACHE_ENTRIES` | `64` | `8` |
| `max_http_cache_bytes` | `HTTP_CACHE_BYTES` | 4 MiB (`4,194,304`) | 256 KiB (`262,144`) |
| `max_selector_nesting_depth` | `SELECTOR_NESTING_DEPTH` | `8` | `4` |

- `ResourceLimits::validate_framebuffer_dimensions(width, height)` uses checked multiplication (`checked_mul`) before checking `max_framebuffer_bytes` so crafted dimensions cannot wrap `usize`.
- `ResourceLimits::validate_image_dimensions(width, height)` rejects zero-sized dimensions (`ImageWidth` / `ImageHeight`), checks `max_image_width` and `max_image_height`, and validates `width * height * 4` via `checked_mul` against `max_image_bytes` before allocating RGBA image pixel buffers.
- Image decoders reserve their peak memory from a shared budget of 256 MiB (`MAX_CONCURRENT_DECODE_BYTES`, through `lumen_limits::MemoryGate`) after reading the header and before allocating, and wait in order of arrival when it is full. An image larger than the budget is decoded alone.
- `BudgetCounter` tracks incremental usage (such as `LayoutSteps`, `GridTracks`, `AccessibilityNodes`, `ScriptSteps`, HTTP response headers/bodies, and document subresources) with `saturating_add`, returning a `LimitViolation` without overflowing or mutating state past the cap.
- `max_grid_tracks` bounds CSS Grid track definitions per axis (`grid-template-columns` / `grid-template-rows`), `max_accessibility_nodes` caps semantic nodes exported by `build_accessibility_tree`, and `max_form_text_bytes` caps UTF-8 text buffers in interactive form controls and `HostToContent::TextInput` edits.
- `max_worker_restarts` limits automatic respawns of crashed sandboxed workers in `SandboxSupervisor`, `worker_timeout_ms` bounds worker startup and IPC frame waits, and `max_sandbox_memory_bytes` caps sandboxed content-worker budgets alongside `set_sandbox_log_sink_enabled(false)`.
- The operating system holds every sandboxed content process to `max_sandbox_memory_bytes` (`lumen_window::ChildMemoryLimit`), applied by `SandboxSupervisor` right after the process starts and before it connects, so before it sees any content. On Windows the process runs in a job object that caps its committed memory: an allocation past the cap fails inside the process, which ends it, and the job tells the host why; closing the job (or the host ending) kills the process. On Linux the host checks the process's private memory (`RssAnon`, `RssShmem` and `VmSwap` in `/proc/<pid>/status`, which leave out the pages of the program itself; `VmRSS` and `VmSwap` on kernels without them) every 10 ms while it waits for the process, and kills it when it goes over. Either way the host logs `SANDBOX_MEMORY_BYTES` (high), with the limit and the peak, returns that error instead of retrying the document, and starts a fresh content process within `max_worker_restarts`. The host also watches the process while it waits for it to connect: one stopped at its limit while starting gives `SANDBOX_MEMORY_BYTES` at once, and one that ends for another reason gives `SANDBOX_WORKER_EXITED` (critical) instead of waiting for `SANDBOX_INIT_TIMEOUT`. When the limit cannot be applied, no content process runs (`PROCESS_MEMORY_LIMIT_FAILED`, critical); systems other than Windows and Linux cannot apply it.
- `max_script_bytes`, `max_script_steps`, `max_script_call_depth`, `max_script_heap_bytes`, `max_pending_timers`, and `max_json_depth` enforce fail-closed source size, fuel stepping, recursion/AST nesting, dynamic VM value allocation, queued timer (`setTimeout`/`requestAnimationFrame`), and `JSON.parse`/`JSON.stringify` depth ceilings inside `lumen-script`, while script `fetch()` enforces `UrlBytes`, `HttpBodyBytes`, `SubresourcesPerDocument`, and sanitized origin/scheme isolation (`FETCH_ORIGIN_DENIED`, `FETCH_NOT_FOUND`, `FETCH_INVALID_DATA_URL`).
- The browsing profile raises `max_ipc_frame_bytes` to `80 MiB`, so one frame holds the largest script (`64 MiB`) or a decoded `4096 x 4096` image. `worker_timeout_ms` bounds each wait for a content worker; a worker that is still advancing sends a liveness signal that restarts the wait.
- The browsing profile bounds each script task (a script, a timer callback or an event dispatch) by time: `max_script_task_ms` is `30,000` ms, close to when browsers flag a page as unresponsive, and `max_script_steps` is `2,000,000,000` as a last bound. The clock is read once every 4,096 steps. Time the task waits for the network (scripts and style sheets it inserts, `XMLHttpRequest`, `fetch()`) is left out, up to `max_script_task_ms` more, so a task never lasts longer than twice the limit. A task that runs out of time stops with `SCRIPT_TIME` (tier `medium`), which `try`/`catch` cannot catch, so neither `catch` nor `finally` blocks run. A value of `0` turns the time limit off.
- The browsing profile (`ResourceLimits::browsing`) raises `max_script_call_depth` to `10,000`, close to what browsers allow. Calls also stop with `SCRIPT_CALL_DEPTH` when the native stack they use passes the stack budget of the running thread, so deep recursion fails with an error instead of crashing the process; the engine runs page scripts on a thread with a 256 MiB stack.
- The browsing profile raises `max_json_depth` to `512`: serialized component trees nest deeper than 32 levels, and browsers bound JSON only by their stack. Parsing recurses a few small frames per level, far below what `max_script_call_depth` already allows.
- The browsing profile also raises `max_mutation_records` to `65,536`. Records reach observers only at the end of a task, and one render of a component framework changes thousands of nodes. Each queued record is charged to the script heap until it is delivered, and the limit error says which script was running.
- `max_script_heap_bytes` counts what scripts still hold: the garbage collector measures the heap again after each collection, so memory a page no longer reaches does not count toward the limit. A collection that leaves more than three quarters of the limit in use is logged as `SCRIPT_HEAP_PRESSURE` (low), and limit errors say which script was running. `SCRIPT_STEPS` errors also say which function was running when the step budget ran out.
- Collections free memory only between tasks, because values a running task holds on the native stack are invisible to the collector. When the heap charge passes seven eighths of the limit in the middle of a task, the engine measures what the context still reaches, including the scopes of callers waiting for a call to return, and replaces the charge with it; nothing is freed until the next collection. The measurement runs again only after the heap grew by another eighth of the limit, so a task that really fills the heap still stops with `SCRIPT_HEAP_BYTES` instead of being measured on every statement. The garbage a measurement stops counting stays allocated until the task ends, so measurements drop at most one limit's worth of charge between two collections (the script heap never holds more than twice its limit), and the next task boundary always runs a collection. A measurement that leaves more than three quarters of the limit in use is logged as `SCRIPT_HEAP_PRESSURE` (low).
- The browsing profile sizes the script heap to the device: `ResourceLimits::browsing_for_device` gives a sixteenth of the physical memory, rounded down to a power of two between `128 MiB` and `2 GiB` (`256 MiB` on 32-bit), and `max_sandbox_memory_bytes` stays four times the heap. `ResourceLimits::browsing` is the smallest step (`128 MiB` heap, `512 MiB` sandbox), the same on every machine, for tests and benchmarks. `lumen-cli` (`render`, `open`, `worker`) and `lumen-webview` use the device profile; `lumen_window::physical_memory_bytes` reads the memory (Linux: `/proc/meminfo` and the cgroup limit, whichever is smaller; Windows: `GlobalMemoryStatusEx`). When it cannot be read, the profile uses its smallest heap and logs `SYSTEM_MEMORY_UNKNOWN` (low). A sandboxed content process receives its profile through `LUMEN_SANDBOX_PROFILE` (`strict`, `browsing`, or the default profile when unset) and the heap step through `LUMEN_SANDBOX_SCRIPT_HEAP_MIB`, which it rounds back into the profile's range; the host sets both when it starts the process.
- The browsing profile raises `max_dom_nodes` to `100,000`: a video page of a large application keeps over ten thousand nodes, counting the contents of its component templates. The limit counts nodes in use; nodes the garbage collector freed do not count.
- The browsing profile is sized for desktop applications and long pages: `512` external scripts (`64 MiB` each), `2,048` subresources and `1,024` images per document, `1,024` selectors and `16,384` declarations per rule, `256` keyframe stops, `512` web fonts of up to `65,535` glyphs with up to `65,535` points and `4,096` contours each (what system fonts may use), `200,000` layout boxes (`2,000,000` layout steps, `500,000` display items, `1,000,000` glyphs), `100,000` accessibility nodes, DOM depth `512`, `16,384` inline SVG elements, `1,024` mutation observers, `4,096` timers, `4,096` storage entries (`5 MiB`), `180` cookies per origin, `20` redirects, `64 KiB` URLs, an HTTP cache of `1,024` entries (`64 MiB`) and `512 KiB` of form text. Every value stays finite.
- A CSS rule that breaks a limit of its own (`SELECTORS_PER_RULE`, `DECLARATIONS_PER_RULE`, `KEYFRAMES_STOPS`, `STRING_BYTES`, `SELECTOR_NESTING_DEPTH`), and a `@keyframes` or `@font-face` rule past `KEYFRAMES_RULES` or `WEB_FONTS`, is dropped on its own, as browsers ignore rules they cannot use; the rest of the sheet still applies. The violation is logged and returned in `Stylesheet::dropped_rules`, and the engine adds it to the render warnings. `CSS_BYTES` and `CSS_RULES` still reject the sheet.
- Container queries are bounded too: a sheet keeps at most `max_css_rules` `@container` conditions, each at most `max_string_bytes` long and nested at most 32 parentheses deep (`CSS_MEDIA_DEPTH`); a query looks through at most 4,096 ancestors; the process keeps at most 4,096 distinct `container-name` lists of at most 16 names (a longer or further one is dropped as unusable); and settling the rules of one frame runs at most three layouts.
- `max_css_custom_properties`, `max_css_var_depth`, and `max_css_math_depth` cap inherited CSS `--*` bindings per element, recursive `var()` expansion, and nested `calc()`/`min()`/`max()`/`clamp()` depth in `lumen-css`, while `max_canvas_elements` / `max_canvas_ops_per_frame` bound `<canvas>` surfaces (`CanvasSurface`) and `max_compositor_tiles` bounds the `64x64` tile grid allocated by `TileCompositor` in `lumen-raster-cpu`.
- `max_svg_elements` (`SVG_ELEMENTS`) and `max_svg_path_segments` (`SVG_PATH_SEGMENTS`) cap inline `<svg>` root elements per document and parsed vector shape/path command segments (`rect`, `circle`, `line`, `polyline`, `polygon`, `<path d="M L H V Z">`) before bounded rasterization in `lumen-layout`.
- `max_active_transitions` (`ACTIVE_TRANSITIONS`) limits concurrent active CSS `transition` interpolations (`opacity`, `background-color`, `color`, `width`, `height`, `transform`) driven along the virtual clock (`tick_timers`) in `lumen-engine`.
- `max_storage_entries` (`STORAGE_ENTRIES`) and `max_storage_bytes` (`STORAGE_BYTES`) cap per-origin `localStorage` and `sessionStorage` entry counts and cumulative UTF-8 key+value byte sizes in memory inside `lumen-script` / `NavigatorSession`, with zero direct disk writes from sandboxed workers.
- `max_keyframes_rules` (`KEYFRAMES_RULES`), `max_keyframes_stops` (`KEYFRAMES_STOPS`), `max_active_animations` (`ACTIVE_ANIMATIONS`), and `max_shadow_blur_px` (`SHADOW_BLUR_PX`) cap parsed `@keyframes` at-rules and keyframe stops per stylesheet, concurrent virtual-clock `@keyframes` interpolations (`tick_timers` / `drive_window`), and `box-shadow`/`text-shadow` blur radii before rasterization.
- `max_mutation_observers` (`MUTATION_OBSERVERS`) and `max_mutation_records` (`MUTATION_RECORDS`) bound live `MutationObserver` instances and queued `MutationRecord` microtask buffers in `lumen-script`, while `URL`/`URLSearchParams` and `window.history` (`pushState`, `replaceState`, `back`, `forward`) enforce sanitized URL validation (`INVALID_URL`) and same-origin isolation (`HISTORY_ORIGIN_DENIED`) recorded under `Subsystem::Script`.
- `max_external_scripts` (`EXTERNAL_SCRIPTS`), `max_microtasks` (`MICROTASKS`), and `max_web_fonts` (`WEB_FONTS`) bound external `<script src="...">` inclusions per document, chained `Promise` / `async`/`await` microtask execution queues in `lumen-script`, and parsed `@font-face` / `FontRegistry` registrations across `lumen-css`, `lumen-font`, and `lumen-engine`, while live `fetch()` over `OsIpcChannel` -> `lumen-net` enforces fail-closed Same-Origin Policy and CORS (`validate_cors_access` recording `CORS_ORIGIN_DENIED` under `Subsystem::Net` while remaining unreachable from sandboxed content workers).
- `max_cookies_per_origin` (`COOKIES_PER_ORIGIN`), `max_cookie_bytes` (`COOKIE_BYTES`), `max_http_cache_entries` (`HTTP_CACHE_ENTRIES`), `max_http_cache_bytes` (`HTTP_CACHE_BYTES`), and `max_selector_nesting_depth` (`SELECTOR_NESTING_DEPTH`) bound origin-isolated `CookieJar` storage and `document.cookie` writes, bounded in-memory `HttpCache` (`Cache-Control` / `ETag` `304`) retention, and nested functional CSS selectors (`:not()`, `:is()`). Fail-closed CORS `OPTIONS` preflight rejections (`CORS_PREFLIGHT_DENIED`) and malformed/forbidden HTTP headers (`INVALID_HTTP_HEADER`) are recorded via `lumen-error` without leaking cookie payloads.
- `max_http_body_bytes` caps both raw compressed HTTP response payloads and `gzip`/`deflate`-decompressed output bytes in `lumen-net`.

---

## 3. Four-Tier Error Logging (`lumen-error`)

A missing JavaScript name inside a synchronous `try` with an active `catch` produces a low-severity `SCRIPT_REFERENCE_IN_TRY`. This indicates an available handler, without predicting whether it will rethrow. Outside that scope the lookup produces a medium-severity `SCRIPT_REFERENCE_ERROR`. Both paths raise the same JavaScript `ReferenceError`.

Documents with no scripts reach `complete` without parsing the built-in library on the caller's stack. The first script task initializes the library. Primitive wrappers keep shared properties in the script heap, where the normal allocation limits and garbage collector apply.

`URL.canParse()` checks the same syntax and scheme restrictions as the constructor. An invalid address returns false without logging an exception. Exceeding the byte budget still records `URL_BYTES`.

When `new URL()` fails to parse its input or base, `INVALID_URL` records which argument failed and where the script called the constructor. It omits both argument values. The image loader routes SVG directly to the SVG renderer, so a successful render produces no bitmap format error. A missing SVG element yields `SVG_MISSING_ROOT`, while oversized images retain the specific limit code.

Every runtime error, limit breach, subsystem degradation, and unhandled panic is routed through `lumen-error` (`LumenError`, `record`, `report_error`, `install_panic_hook`) and written as JSON Lines (`ErrorLogEntry`) into four severity-separated files.

When a document script returns an error, the render warning and an additional log entry identify the script by its 1-based position among executable scripts in the document. External scripts also have a reference ID computed from `src` without its query or fragment. The diagnostic does not include the script URL or source text. In method-lookup failures on objects, it includes the receiver category and the value types found by the engine's host/prototype and stored-property lookups.

A script `TypeError` raised by the engine says what failed and where. Reading a property of `null` or `undefined` names the property and the expression that was nullish (`a.b.c`; computed keys are elided), and every such error gives the byte offset of the running function's body and names the script it belongs to (`inline script #3`, or `external script #40 (source …)` with the same source id as other script entries, never the URL), with up to two calling functions, or says that it happened at the top level of a script. "Unknown element method", "unknown array method" and JSON syntax errors give the same location; JSON errors never quote the input. Property names are cut to 64 characters. These errors are written when they are raised, even if the page catches them.

Lumen's `XMLHttpRequest` does not send requests. Each request a page opens writes a `SCRIPT_XHR_NOT_SENT` entry with the method and the URL's origin and path; the query string and fragment are left out, since they can carry keys or personal data. A `data:` URL given to `fetch` is bounded by `max_http_body_bytes` instead of `max_url_bytes`, because it carries its body. Likewise, a `data:` URL in an `@font-face` `src` is bounded by `max_font_bytes`, not `max_url_bytes`; it must be base64 (`FONT_DATA_URL_UNSUPPORTED` otherwise, `FONT_DATA_URL_INVALID` for malformed base64, both medium).

When a script reads a standard DOM member that Lumen does not provide (on an element or on `Element.prototype`/`HTMLElement.prototype`), a `SCRIPT_UNSUPPORTED_DOM_MEMBER` entry is written once per member and script context. The page gets `undefined`, and libraries often switch to a polyfill when that happens, so this entry points at the cause of later failures. Members the page set on the element itself and document fragments are never reported.

The CSS cascade reports `CSS_VAR_CYCLE` at low severity once per style pass. It discards the cyclic properties before substitution so dependent declarations can use fallbacks. Exceeding the substitution depth still produces `CSS_VAR_DEPTH` at medium severity.

The network HTML loader checks the byte order mark, HTTP charset and then the first 1,024 bytes for a supported meta declaration. It defaults to UTF-8. Invalid byte sequences produce replacement characters and a medium-severity `HTML_INVALID_ENCODING` entry containing the encoding name without document text.

The loader collects the first URL background and a single alpha mask from computed element and pseudo-element styles. Both share the document's image and subresource budgets. Embedded `data:` images are decoded in memory. The renderer supports explicit sizes, `contain`, `cover`, one- and two-value positions and repetition on either axis. The mask affects only the solid fill. Multiple URL layers, `space`, `round` and masking descendants are unsupported.

Missing images produce `BACKGROUND_IMAGE_MISSING` or `MASK_IMAGE_MISSING` at low severity. Invalid pixel buffers produce `BACKGROUND_IMAGE_INVALID` or `MASK_IMAGE_INVALID` at medium severity. A failed background leaves the underlying fill visible. A failed mask leaves the fill transparent. Only the visible part of each layer is rasterized. When the combined pixel buffers would exceed `max_ipc_frame_bytes`, the renderer skips the excess layer and records `CSS_TILE_BYTES` once per display list at medium severity.

Before layout, a live page checks image sources and computed background and mask URLs again. New requests share the original document's image and subresource limits. The history entry retains decoded images and a record of attempted sources so a failed request does not repeat on every frame. HTTP 204 consumes a request slot and supplies no image to the decoder.

Only pages loaded through the network loader can fetch new network images. In-memory HTML and embedded WebViews can use supplied images and decode embedded data without opening network or filesystem access. An HTTP address supplied as WebView metadata grants no download permission.

SVG dimensions are converted to CSS pixels before the image limits are checked. If only one dimension is specified, a valid `viewBox` supplies the aspect ratio.

When a script reads a DOM URL that cannot be resolved, `DOM_URL_FALLBACK` records the attribute and reason once per pair in each script context at low severity. The original attribute stays available to the script and its contents stay out of the log. This fallback leaves URL constructor and network checks unchanged.

For calls on nullish values, missing typed array methods and invalid reductions, a synchronous enclosing `try` with a `catch` handler produces a low-severity `SCRIPT_TYPE_IN_TRY` entry. The script still receives a `TypeError`. A `finally` block alone leaves the original `SCRIPT_TYPE_ERROR` at medium severity.

Solid text decorations use up to three rectangles per visible text run, each counted against `max_display_items`. The element that starts a line determines its thickness and position. Percentages use its font size. Thickness rounds to at least one pixel, and `from-font` currently uses automatic sizing. The inherited `text-underline-offset` accepts negative distances and only moves the underline.

Invalid thicknesses, offsets, shorthand combinations and unsupported line styles leave previous declarations in effect. The low-severity `CSS_TEXT_DECORATION_UNSUPPORTED` diagnostic identifies the property and omits the supplied value.

Pointer hit testing tracks one flag per layout box, bounded by `max_layout_boxes`. The inherited CSS property `pointer-events` accepts `auto` and `none`. Unsupported values leave earlier declarations in effect and produce a low-severity `CSS_POINTER_EVENTS_UNSUPPORTED` entry without the supplied value. Skipping a box preserves ancestor clipping and event propagation for descendants that accept input.

Each additional line created to split an oversized word consumes a layout step. The renderer scans the word without storing a table of character boundaries. It groups common combining accents, flag pairs and joined emoji, with partial Unicode coverage. The inherited `overflow-wrap` property and its alias `word-wrap` respect `white-space: nowrap` and `pre`. Unsupported values keep the previous declaration and produce a low-severity `CSS_OVERFLOW_WRAP_UNSUPPORTED` entry without the supplied text.

Inline text measurement and painting use the same advances for `letter-spacing` and `word-spacing`. Negative spacing can reduce an advance to zero. The renderer applies letter spacing after each supported character group and word spacing to regular and nonbreaking spaces. Unsupported values leave earlier declarations in effect and produce a low-severity `CSS_TEXT_SPACING_UNSUPPORTED` entry naming only the property.

Form controls apply `max_form_text_bytes` before measuring spaced labels or wrapping text. Text areas clamp selection offsets to UTF-8 boundaries in the displayed text. Wrapping preserves the original byte offsets of supported character groups so the caret and selection follow the rendered lines.

The inherited `text-indent` property accepts one length, percentage or calculation, plus optional `hanging` and `each-line` modifiers in either order. Percentages use the block's content width. The renderer offsets selected lines without inserting spaces or allocating a buffer proportional to the indent. Invalid values and repeated modifiers preserve earlier declarations and produce a low-severity `CSS_TEXT_INDENT_UNSUPPORTED` entry without the CSS value.

For clipped text lines, `text-overflow: ellipsis` reserves space for one marker across styled text runs. The marker uses the existing glyph and display item budgets. The renderer keeps normal clipping when an inline box such as an icon overlaps the marker area, or when the first character group and marker cannot fit together. Other values besides `clip` and `ellipsis` preserve the previous declaration and produce a low-severity `CSS_TEXT_OVERFLOW_UNSUPPORTED` entry without the supplied value.

The inherited `word-break` property uses the same character groups and layout step budget. With `break-all`, a word can start in the remaining line space. With `break-word`, the renderer first tries the whole word on a fresh line. Under `normal`, uninterrupted Han, kana and Hangul runs can wrap between characters. `keep-all` suppresses these ordinary breaks. Coverage is partial for mixed scripts and punctuation. Both `nowrap` and `pre` prevent automatic breaks. Unsupported values preserve the previous declaration and produce a low-severity `CSS_WORD_BREAK_UNSUPPORTED` entry without the supplied value.

Inline layout resolves `vertical-align` percentages against the element's own line height. Positive offsets raise the element. The renderer places items within existing lines without a second layout pass. Large offsets may overlap adjacent lines. Inline blocks retain the bottom-edge baseline fallback. Table cell alignment is outside this implementation. Unsupported values preserve the previous declaration and produce a low-severity `CSS_VERTICAL_ALIGN_UNSUPPORTED` entry without the supplied value.

For a single inline run followed by one float with `clear: none`, the renderer measures the available width under the existing layout step budget. A forced line break or insufficient width keeps the float below the preceding content.

Positioned inline elements and inline stacking contexts keep their text and nested content in the same paint group as their backgrounds. Each recorded line fragment consumes one layout step. The renderer uses the fragment rectangles for painting and their union for box geometry. Backgrounds, borders and glyph runs share the existing display item limit.

CSS outlines use one border stroke from the display item budget and do not change layout or hit testing. The renderer draws `auto` as a solid stroke. Negative offsets stop at the center of each axis. A wrapped inline element uses one outline around the union of its fragments. The `outline` shorthand leaves `outline-offset` unchanged. Unsupported declarations preserve earlier values and produce a low-severity `CSS_OUTLINE_UNSUPPORTED` entry that identifies the property without storing its value.

List numbering scans each numbered sibling group once per layout. Each sibling visited consumes a layout step. Counters saturate at signed 32-bit limits. Roman numerals outside 1–3999 and alphabetic indices below 1 fall back to decimal. Outside markers use the display item budget. Inside text markers depend on available glyphs. Unsupported marker declarations preserve earlier values and produce a low-severity `CSS_LIST_STYLE_UNSUPPORTED` entry without the input.

List items load the winning `list-style-image` URL through the CSS image loader. Missing images, invalid RGBA buffers and oversized images fall back to `list-style-type`. Each visible copy shares the frame byte budget with CSS backgrounds and masks. If another copy would exceed that budget, the renderer skips it and records `CSS_TILE_BYTES` once per frame.

The renderer intersects `clip: rect(...)` and `clip-path: inset(...)` against the border box coordinate system. Both painting and hit testing use the resulting region. An empty region skips painting the subtree and excludes its pointer targets while keeping DOM content and layout geometry intact. Visible regions use one clip pair from the display item budget. Unsupported declarations preserve previous values and log `CSS_CLIP_UNSUPPORTED` or `CSS_CLIP_PATH_UNSUPPORTED` at low severity without the input. Non-finite region bounds produce a medium-severity `CSS_CLIP_BOUNDS` entry and an empty region.

When the font chain has no glyph for a character, the renderer keeps the missing-glyph placeholder. It records at most one low-severity `FONT_GLYPH_MISSING` entry per affected display list. Three flags identify private-use characters, symbols and other missing glyphs. The diagnostic omits text, code points and font names. The built-in font treats variation selectors U+FE00 through U+FE0F as invisible, zero-width characters.

### Severity Tiers & Files

| `ErrorTier` | Log File | Intended Failures |
| :--- | :--- | :--- |
| `Critical` | `critical.jsonl` | Process crashes, unhandled panics (`install_panic_hook`), sandbox/IPC initialization failures, GPU/window initialization failures (`window`), unrecoverable startup errors |
| `High` | `high.jsonl` | Core pipeline failures: corrupted or oversized IPC frames (`ipc`), content-process crash/recovery failure, TLS certificate or origin-policy security violations (`net`), critical resource-limit breaches |
| `Medium` | `medium.jsonl` | Recoverable subsystem degradation: malformed HTML/CSS/font/image rejected by limits (`image`), script syntax, runtime, or budget rejections (`script`), window presentation/event degradation (`window`), HTTP request timeout, redirect cap, or body/header budget rejection (`net`), non-fatal rendering fallback |
| `Low` | `low.jsonl` | Minor non-critical events: ignored unknown CSS properties or rules, standard DOM members a script read that Lumen lacks, `XMLHttpRequest` requests that were not sent, skipped external scripts, optional metadata errors, silent background check failures |

### Storage Locations (`default_log_dir`)

Logs persist under `<app_config_dir>/logs/errors/` with platform-native resolution:

- **Windows:** `%APPDATA%\Lumen\logs\errors\` (fallback: `%USERPROFILE%\AppData\Roaming\Lumen\logs\errors\`)
- **Linux:** `$XDG_CONFIG_HOME/lumen/logs/errors/` (fallback: `$HOME/.config/lumen/logs/errors/`)
- **Explicit Override:** `LUMEN_LOG_DIR` environment variable, `set_log_dir_override(...)`, or thread-local `ScopedThreadLogDir::new_temp(...)` for isolated automated tests.
- **Fallback:** `<system_temp_dir>/lumen/logs/errors/` when no user config directory variable is present.

### JSONL Schema

Each entry written by `ErrorLogger::write_error` is a single JSON object terminated by `\n`:

```json
{"timestamp_ms":1700000000000,"tier":"high","subsystem":"ipc","code":"IPC_FRAME_BYTES","message":"resource limit IPC_FRAME_BYTES exceeded: attempted 20971520 (limit 16777216)"}
```

Supported `Subsystem` tags: `limits`, `dom`, `html`, `css`, `script`, `font`, `layout`, `display`, `raster_cpu`, `ipc`, `image`, `window`, `net`, `engine`, `cli`.

---

## 4. Mandatory Log Sanitization & Zero-Credential Network Logging (`sanitize_message`)

`LumenError::new` and `ErrorLogEntry::to_json_line` always sanitize error text before persistence — including every `Subsystem::Net` diagnostic and `NetToHost::FetchError` payload — so secrets, HTTP headers, and raw user content never reach disk:

1. **Control Character Normalization:** Strips and collapses control characters (`\n`, `\r`, `\t`, etc.) into single spaces, preventing JSONL log injection.
2. **URL Credential Redaction:** Replaces embedded userinfo in URLs (`scheme://user:pass@host/...`) with `scheme://[REDACTED]@host/...`.
3. **Bearer Token Redaction:** Redacts `Bearer <token>` payloads into `Bearer [REDACTED]`.
4. **Sensitive Key-Value Redaction:** Redacts values paired with sensitive keys (`authorization`, `proxy-authorization`, `x-api-key`, `api_key`, `apikey`, `access_token`, `refresh_token`, `auth_token`, `session_id`, `token`, `password`, `passwd`, `secret`, `client_secret`, `private_key`, `access_key`, `credential`, `credentials`, `cookie`, `set-cookie`) to `[REDACTED]`. In addition, `CookieJar` keeps `HttpOnly` cookies strictly isolated from `document.cookie` script access and never writes raw `Cookie` or `Set-Cookie` payloads to disk logs.
5. **Known Secret Token Shapes:** Redacts token-shaped words (e.g., JWTs starting with `eyJ` or prefixed keys such as `sk_`, `ghp_`, `gho_`) to `[REDACTED]`.
6. **UTF-8 Length Bounding:** Truncates sanitized messages safely on UTF-8 character boundaries to a maximum of `512` bytes.
