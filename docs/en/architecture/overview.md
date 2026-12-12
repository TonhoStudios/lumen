# Lumen Architecture Overview

Lumen is structured as a layered, memory-safe web rendering engine written in Rust (`Edition 2021`, `Apache-2.0`). Fifteen of the sixteen workspace crates enforce `#![forbid(unsafe_code)]`; all `15` non-network workspace crates declare `0` external dependencies, while **`lumen-net`** isolates audited TLS cryptography (`rustls` + `webpki-roots`, fully attributed in [`DEPENDENCIES.md`](../../../DEPENDENCIES.md)) behind the network boundary. All Lumen-authored `unsafe` code is isolated strictly to the Win32 FFI backend of `lumen-window` and audited in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) (while the Linux X11 backend runs in 100% safe Rust over `UnixStream`). All allocations are bounded through `lumen-limits`, and untrusted document processing stays strictly separated from privileged host rendering and network transport.

---

## 1. End-to-End Rendering Pipeline

```text
  HTTP / HTTPS URL  ──▶ [ lumen-net ] (HTTP/1.1 + rustls + origin isolation)
                             │  (bounded HTML, CSS, & image bytes)
                             ▼
  HTML Bytes  ──▶ [ lumen-html ]  ──▶ Arena DOM (u32 indices) ──┐
                    (<style>, <link>, form controls)               ▼
  CSS Bytes   ──▶ [ lumen-css ]   ──▶ Cascade, Selectors & Style┐ │
                                                                 ▼ ▼
  Font Bytes  ──▶ [ lumen-font ]  ──▶ Metrics & Glyph Outlines ─┼─┼─▶ [ lumen-layout ] ──▶ DisplayList
                                                                 ▲ │    (Block/Flex/Grid/Table/Positioned,
  Image Bytes ──▶ [ lumen-image ] ──▶ Decoded RGBA8 Buffers ────┘ │     z-index, forms, build_accessibility_tree)
                                                                   │
                                  CPU -> GPU / Host Boundary       │
                                  (typed, serializable DisplayList)▼
                                                             PaintBackend
                                                          (lumen-raster-cpu)
                                                                   │
                                            ┌──────────────────────┴──────────────────────┐
                                            ▼                                             ▼
                                   PNG / WPT Reftest Runner                        [ lumen-window ]
                                 (lumen-cli render / wpt)                Native Win32 / Safe X11 / HeadlessWindow
                                                                                    (lumen-cli open)
```

### Pipeline Stages

1. **Bounded Networking & Origin Policy (`lumen-net`):**
   - Executes HTTP/1.1 (supporting custom methods, request headers, and request bodies) and fail-closed TLS 1.2/1.3 (`rustls` `0.23.46` with Mozilla CA trust anchors from `webpki-roots` `1.0.11`) behind `#![forbid(unsafe_code)]` Rust orchestration.
   - Enforces URL length (`max_url_bytes`), header line count (`max_http_headers`), cumulative header bytes (`max_http_header_bytes`), header validation (`INVALID_HTTP_HEADER`), body byte caps (`max_http_body_bytes`), redirect depth (`max_redirects`), and connect/read timeouts (`net_connect_timeout_ms`, `net_read_timeout_ms`) before content ingestion.
   - Enforces fail-closed CORS `OPTIONS` preflight checks (`CORS_PREFLIGHT_DENIED`), maintains an origin-isolated in-memory `CookieJar` (`max_cookies_per_origin`, `max_cookie_bytes`, `HttpOnly` isolation), and retains bounded in-memory `HttpCache` entries (`max_http_cache_entries`, `max_http_cache_bytes`) honoring `Cache-Control` and `ETag` / `304 Not Modified` revalidation.
   - Inflates bounded `gzip` and `deflate` HTTP responses using `lumen-image`'s pure-Rust DEFLATE helpers (`inflate_zlib_bounded`, `inflate_raw_deflate_bounded`) capped by `max_http_body_bytes`.
   - Enforces origin/scheme isolation: remote `http://` and `https://` origins cannot fetch subresources or navigate to `file://` URLs.
2. **HTML Ingestion & Script Execution (`lumen-html` -> `lumen-dom` -> `lumen-script`):**
   - Validates input byte length against `ResourceLimits::max_html_bytes`.
   - Collects inline `<style>` blocks, external `<link rel="stylesheet" href="...">` (`StylesheetSource`), inline & external `<script src="...">` (`ScriptSource`, bounded by `max_external_scripts`), `<canvas>` surfaces, inline `<svg>` subtrees, `<img>`, `<a href>`, `<table>` structures, and form controls (including `<select>`/`<option>` dropdowns and mutually exclusive `<input type="radio">` groups).
   - Executes ordered `<script>` blocks deterministically through `lumen-script` (`#![forbid(unsafe_code)]`, `0` external dependencies, using internal `lumen-html` for bounded `innerHTML` fragment parsing with `<script>` stripping) under fuel (`max_script_steps`), byte (`max_script_bytes`), microtask (`max_microtasks`), external script (`max_external_scripts`), cookie (`max_cookies_per_origin`, `max_cookie_bytes`), JSON recursion (`max_json_depth`), canvas op (`max_canvas_ops_per_frame`), storage (`max_storage_entries`, `max_storage_bytes`), mutation observer (`max_mutation_observers`, `max_mutation_records`), timer (`max_pending_timers` for `setTimeout`/`clearTimeout`/`requestAnimationFrame`/`cancelAnimationFrame`), recursion (`max_script_call_depth`), and heap (`max_script_heap_bytes`) ceilings prior to draining `Promise` microtasks + `MutationObserver` callbacks, `0 ms` timers, and post-mutation stylesheets (`collect_stylesheet_sources`). Exposes `class`/`extends`/`super`/`this`, `switch`, destructuring, spread (`...`), `Map`, `Set`, `new` constructor syntax, `try`/`catch`/`finally`/`throw`, `Error`, `Promise` (`resolve`, `reject`, `.then`, `.catch`, `.finally`), `async`/`await`, `Event` / `CustomEvent` + `dispatchEvent()`, `AbortController` / `AbortSignal`, `Headers`, `Response.headers`, `document.cookie`, `URL` & `URLSearchParams`, `window` (`innerWidth`, `innerHeight`, `location`, same-origin `history`), bounded `MutationObserver`, `<canvas>` 2D, origin-isolated `localStorage`/`sessionStorage`, `element.dataset`, traversal, `getBoundingClientRect()`, `Math`, strict `JSON.parse`/`JSON.stringify`, and live CORS-guarded IPC `fetch()` (with custom methods/headers/body, `validate_cors_access`, `CORS_ORIGIN_DENIED`, and `CORS_PREFLIGHT_DENIED`) alongside offline `data:` and host-registered responses.
   - Outside the content sandbox, documents with scripts of at least 32 KiB execute their initial script batch on a scoped worker with a 64 MiB stack. The document shares one VM across scripts and retains its existing fuel, call-depth and heap limits.
   - The VM uses UTC for both local and UTC date fields. `setInterval` shares the pending timer budget with `setTimeout`. The virtual clock coalesces missed intervals and enforces a minimum interval of 1 ms. Hosts advance time through `tick_timers`.
   - The browsing preset allows 256 KiB of aggregate `innerHTML`, capped by the document budget. Individual text nodes and attributes retain the 64 KiB limit. Other presets inherit `max_string_bytes` unless `max_inner_html_bytes` is set.
   - Templates created with `document.createElement` store their contents in a detached fragment. Inserting a fragment moves its children. The registry settles pending `whenDefined` promises on registration. Automatic custom element upgrade and connection callbacks remain incomplete.
   - Nested timeouts and intervals scheduled from a timer with nesting level above five have a minimum delay of 4 ms. The per-tick and pending timer budgets still apply.
   - Before running a function, the VM collects `var` declarations from its control flow, excluding nested functions. Syntax errors from `JSON.parse` reach script handlers while resource limits still abort execution.
   - Media elements expose an empty state. Without a decoder, `canPlayType` returns the empty string and `play` rejects with `NotSupportedError`. No media stream is downloaded or decoded by these methods.
   - Element queries use the receiving node as the traversal root, including in detached trees. `matches()` checks the element itself and `closest()` walks up from it. Both propagate selector budget errors.
   - Plain JavaScript objects use context-owned references. Assignment and function calls preserve the object's identity, so changes through an alias are visible wherever the object is used. Object storage counts toward the script heap limit. The heap limit follows memory that is still held: overwriting a variable, property or object field returns the old value's share, and a function's local variables return theirs once no running frame or closure can reach them. Bindings captured by a closure stay counted while the closure exists. Navigation history keeps a bounded, independent copy of the state. Closures keep their lexical bindings live across calls. Array methods update their evaluated member or indexed receiver without evaluating that path again. DOM elements resolve methods installed on `Element.prototype`.
   - Strings (tag names, attribute keys/values, text payloads) are deduplicated through an arena string interner bounded by `max_string_bytes`, while `camel_to_kebab` preserves `--*` custom property names verbatim.
3. **Styling & Cascade (`lumen-css`):**
   - Validates stylesheet byte length (`max_css_bytes`), rule counts (`max_css_rules`), selector list lengths (`max_selectors_per_rule`), selector nesting depth (`max_selector_nesting_depth` for `:not(...)` and `:is(...)`), declaration counts (`max_declarations_per_rule`), `@keyframes` rules (`max_keyframes_rules`) and stops (`max_keyframes_stops`), CSS custom properties per element (`max_css_custom_properties`), `var()` chain depth (`max_css_var_depth`), CSS math nesting depth (`max_css_math_depth` for `calc()`/`min()`/`max()`/`clamp()`), and CSS Grid track definitions (`max_grid_tracks`).
   - Evaluates `@media` viewport queries (`MediaContext` with `min-width`/`max-width`/`width`/`min-height`/`max-height`/`height`/`orientation`/`prefers-color-scheme`) and expanded CSS selectors (including `:not(...)`, `:is(...)`, `:nth-child(...)`, `:active`, `:hover`, `:focus`, `::before`, `::after`, and the `svg { display: inline-block; }` UA rule) across inline `<style>` and loaded `<link rel="stylesheet">` stylesheets in document order, parses `@font-face` (`font-family`, `src: url(...)`, bounded by `max_web_fonts`) and `@keyframes` rules, resolves inherited `--*` custom properties + `var(--name, fallback)`, `font-family`/`content` (`compute_pseudo_styles_with_state`), CSS math expressions, `linear-gradient(...)` & `radial-gradient(...)`, `object-fit: fill | contain | cover`, 2D `transform` lists, `box-shadow` / `text-shadow`, `animation`, and `transition`, producing computed styles for block, inline, flex, grid, table, positioned, and overflow containers.
4. **Typography, Web Fonts & Glyph Extraction (`lumen-font`):**
   - Parses TrueType/OpenType tables safely in pure Rust (`#![forbid(unsafe_code)]`) without pointer arithmetic or raw memory casts.
   - Manages named web fonts in `FontRegistry` (`normalize_font_family_key`) with safe fallback to the built-in font, enforcing bounds on font count (`max_web_fonts`), font size (`max_font_bytes`), glyph count (`max_font_glyphs`), contour count (`max_glyph_contours`), outline point count (`max_glyph_points`), and composite glyph recursion depth (`max_composite_glyph_depth`).
   - Provides metrics for layout and analytical glyph rasterization for CPU backends.
5. **Image Decoding & Bounded Inflation (`lumen-image`):**
   - Decodes PNG streams (including fixed and dynamic Huffman DEFLATE) and baseline JPEG images in pure safe Rust (`#![forbid(unsafe_code)]`, `0` external dependencies), and exposes bounded Zlib/raw-DEFLATE primitives reused by `lumen-net`.
   - Validates dimensions and pixel byte budgets (`max_image_width`, `max_image_height`, `max_image_bytes`) through `ResourceLimits::validate_image_dimensions` before allocating RGBA buffers, while enforcing `max_images_per_document`.
6. **Rich Layout, Forms, Scrolling, Hit-Testing & Accessibility (`lumen-layout`):**
   - Computes block, inline, flexbox, **CSS Grid** (`grid-template-columns`, `grid-template-rows`, `fr`/`px`/`%`/`auto` tracks bounded by `max_grid_tracks`), **`<table>` (`table`, `table-row`, `table-cell`)**, **positioned elements (`relative`, `absolute`, `fixed`, `sticky`) with `z-index` stacking order**, synthetic `::before` and `::after` pseudo-element boxes, `FontRegistry` web-font glyph measurement & rasterization, `overflow` scrolling containers (`scroll`/`auto`), `<img>` and intrinsic `<canvas>` replaced elements (including `object-fit: fill | contain | cover`), inline `<svg>` intrinsic sizing & bounded vector rasterization (`fill`, `stroke`, `stroke-width`, `opacity`, `viewBox`, `<path d="M L H V Z">` guarded by `max_svg_elements` and `max_svg_path_segments`), `box-shadow` (spread/blur) & `text-shadow` (blur) bounded by `max_shadow_blur_px`, 2D CSS `transform` (`translate*`, `scale*`) and interpolated `transition` / `@keyframes` `animation` geometry, `linear-gradient()` and `radial-gradient()` background images, and **built-in form controls** (including `<select>`/`<option>` dropdowns, mutually exclusive `<input type="radio">` groups, and text values bounded by `max_form_text_bytes`), while recording box rectangles for `Document::layout_rect_or_estimate` / `getBoundingClientRect()`.
   - Applies `ViewportScroll` offsets and supports deterministic hit-testing and focus navigation over `<a href>` link boxes and interactive form controls.
   - Exports a bounded semantic **accessibility tree (`build_accessibility_tree`)** capped by `max_accessibility_nodes` for host/platform inspection without platform-unsafe FFI inside layout.
   - Bounds box generation (`max_layout_boxes`) and iterative layout passes (`max_layout_steps`) so pathological documents cannot trigger unbounded reflow or stack overflow.
   - Emits a flat, resolved `DisplayList` (`lumen-display`).
7. **Display List & Backend Contract (`lumen-display` -> `PaintBackend`):**
   - `DisplayList` is a self-contained, serializable sequence of drawing commands (solid rectangles, borders, box/text shadow primitives, rounded clips, opacity layers, positioned glyphs, and `DrawImage` bitmaps) bounded by `max_display_items` and `max_positioned_glyphs`.
   - `PaintBackend` defines the narrow abstraction implemented by renderers.
8. **Rasterization, Tile Compositing & Host Presentation (`lumen-raster-cpu`, `lumen-window`):**
   - `lumen-raster-cpu` provides a deterministic 2D RGBA8 CPU rasterizer (`CpuRasterizer` with bounded shadow blur capped by `max_shadow_blur_px`), a stateful dirty-region `64x64` **`TileCompositor`** implementing `PaintBackend` (`max_compositor_tiles` budget), and a pure-Rust PNG encoder.
   - Validates framebuffer width, height, and byte size (`width * height * 4`) via `ResourceLimits::validate_framebuffer_dimensions`, as well as clip (`max_clip_stack_depth`) and opacity (`max_opacity_stack_depth`) stack depths.
   - `lumen-window` presents rendered RGBA8 framebuffers to the host surface via Win32 FFI on **Windows** (audited in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)), a 100% safe Rust X11 client over `UnixStream` on **Linux**, or deterministic `HeadlessWindow` in tests/CI, returning resize, scroll, pointer, keyboard (`KeyDown` including `Tab`, `Enter`, `Space`), `TextInput`, and `FocusChanged` events to the host loop.
9. **Orchestration, OS Process Isolation & Tooling (`lumen-ipc`, `lumen-engine`, `lumen-cli`):**
   - `lumen-ipc` defines typed `LIPC` messages (`HostToContent` including `KeyInput`, `TextInput`, `FocusNode`, `PingSandbox`, `SimulateCrash`; `ContentToHost` including `SandboxStatus`; `HostToNet` including `FetchRequest`; `NetToHost`), header-first stream framing (`read_lipc_frame`, `write_lipc_frame`), and both `OsIpcChannel` (`UnixStream::pair` / loopback `TcpStream`) and `InProcessChannel`.
   - `lumen-engine` (`#![forbid(unsafe_code)]`) orchestrates document loading over `OsIpcChannel`, multi-process sandboxing and automatic worker crash recovery (`sandbox::SandboxSupervisor`, `SandboxPolicy`, `enter_content_sandbox`, fail-closed FS/net/GPU capability gates), persistent `TileCompositor` caching, ordered `<script src>` execution, live CORS-validated `fetch()` (with custom methods/headers/body, `AbortController`/`AbortSignal`, and CORS `OPTIONS` preflight) over `OsIpcChannel` (`HostToNet::FetchRequest`), origin-isolated `CookieJar` (`document.cookie` with `HttpOnly` isolation) and bounded in-memory `HttpCache` (`Cache-Control`, `ETag`/`304`), `@font-face` web font resolution (`data:`, `file://`, `http(s)://`), interactive `:hover`/`:active`/`:focus` & `::before`/`::after` state updates, virtual-clock `transition` (`max_active_transitions`) and `@keyframes` `animation` (`max_active_animations`) interpolation + `16 ms` event-loop timer ticking (`tick_timers` / `drive_window`), origin-isolated in-memory `localStorage`/`sessionStorage` and same-origin `window.history` persisted in `NavigatorSession` (with zero direct disk access from sandboxed workers), responsive `@media` viewport re-evaluation, local and remote `<link rel="stylesheet">` / `<img>` subresource resolution (bounded by `max_subresources_per_document`), `ViewportScroll`, link hit-testing, form/focus interaction (including `<select>`/`<option>` and `<input type="radio">`), layout geometry sync for `getBoundingClientRect()`, accessibility snapshot export (`build_accessibility_tree`), WPT reftest comparison helpers (`60/60` across `12` areas including `web/modern-apps`), and bounded navigation history (`max_history_entries`) with zero dependency on `lumen-window` internals or raw OS handles.
   - `lumen-cli` exposes headless PNG rendering (`render <input.html|url> <output.png>`), reproducible benchmarks (`bench`), interactive native windowing (`open <input.html|url>`), the automated WPT reftest runner (`wpt`) generating `tests/wpt/dashboard.json` and `tests/wpt/dashboard.md`, and sandboxed worker execution (`worker`).

---

## 2. Arena-Backed Data Model (`u32` Indices)

Instead of pointer-heavy reference-counted trees (`Rc`/`Arc` node graphs) that fragment memory and risk deep recursive drops:

- **Contiguous Storage:** DOM nodes, layout boxes, and display commands are stored in flat `Vec`-backed arenas indexed by compact `u32` handles.
- **Deterministic Destruction:** Dropping an arena frees a contiguous buffer in $O(1)$ allocator operations without recursive stack traversal.
- **Cache Locality & Serializability:** Flat `u32` indices keep node headers compact, improve CPU cache utilization during cascade and layout passes, and translate cleanly across serialization/IPC boundaries.
- **Bounded Capacity:** All indices and lengths are checked against `lumen-limits` ceilings prior to allocation.

---

## 3. Strict CPU -> GPU / Host & Network Separation

A foundational invariant of Lumen is the **strict separation between Untrusted Content, Network Transport, and Host Presentation** anchored in `lumen-display`, `lumen-ipc`, and `lumen-net`:

| Layer | Allowed Knowledge | Forbidden Knowledge |
| :--- | :--- | :--- |
| **Content Core** (`lumen-dom`, `lumen-html`, `lumen-script`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) | Bytes, `u32` arena handles, `ResourceLimits`, bounded AST scripts, event listeners, decoded RGBA image buffers, `ViewportScroll`, form/focus state, `build_accessibility_tree` snapshots, `DisplayList` commands | Sockets, TLS state, GPU APIs, OS window handles, driver contexts, platform FFI |
| **Network Boundary** (`lumen-net`) | URL/origin policies, HTTP/1.1 framing, `rustls` + `webpki-roots` TLS verification, `ResourceLimits` network budgets | Mutable DOM trees, CSS cascade state, GPU APIs, OS window handles |
| **Boundary & Safe Orchestration** (`lumen-display`, `lumen-ipc`, `lumen-engine`) | Flat `DisplayList`, `PaintBackend` trait, bounded IPC frames (`HostToContent` / `ContentToHost` / `HostToNet` / `NetToHost`), navigation history, accessibility tree snapshots, WPT comparison results | Raw DOM pointers, OS window handles, raw graphics/window FFI |
| **Backend / Host Presentation** (`lumen-raster-cpu`, `lumen-window`, future GPU `PaintBackend`) | Framebuffer pixels implementing `PaintBackend`, Win32/X11 presentation surfaces, `HeadlessWindow`, OS input/focus events (`KeyDown`, `TextInput`, `FocusChanged`) | HTML/CSS parsing state, image decoding, TLS keys, mutable DOM trees |

Why this separation matters:

- **Security & `unsafe` Containment:** Untrusted web content (`lumen-html`, `lumen-dom`, `lumen-script`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) never touches sockets, TLS cryptography (`ring`), OS window handles, or graphics drivers; all Lumen-authored `unsafe` code lives exclusively in `lumen-window`'s Win32 backend, while `ring` remains isolated behind `lumen-net`.
- **Determinism & Testability:** Every layout, scripting, form, accessibility, and image-composition change can be verified by inspecting the serialized `DisplayList`, running `lumen-raster-cpu`, driving `HeadlessWindow`, or executing `lumen-cli wpt` against `tests/wpt/` in headless CI without requiring a GPU driver, display server, or external network access.
- **Seamless Future GPU Evolution:** Adding a hardware-accelerated GPU `PaintBackend` requires implementing `PaintBackend` at the host/GPU boundary while leaving `lumen-html`, `lumen-script`, `lumen-css`, `lumen-image`, `lumen-layout`, `lumen-display`, `lumen-net`, and `lumen-engine` unchanged.

---

## 4. Cross-Cutting Infrastructure Crates

- **`lumen-limits`:** Central source of truth for `ResourceLimits`, `LimitKind`, `LimitViolation`, and `BudgetCounter`. Every crate accepts limits explicitly rather than hardcoding magic constants.
- **`lumen-error`:** Centralizes the four-tier error model (`Critical`, `High`, `Medium`, `Low`), `Subsystem` tags (including `Image`, `Window`, `Net`, and `Script`), secret redaction (`sanitize_message`), panic hook installation (`install_panic_hook`), and JSONL persistence (`ErrorLogger`).
