# Lumen Roadmap & Milestones (M1–M22)

Lumen progresses through tightly scoped milestones. Every milestone preserves the core invariants (`#![forbid(unsafe_code)]` across all content and script crates, explicit `ResourceLimits`, four-tier `lumen-error` logging, CPU -> GPU / Host `DisplayList` separation, and dual Windows/Linux support).

---

## Planned milestones (M17–M22)

Starting with M13, benchmark the same catalog and dataset to establish a baseline for M20. Record each milestone’s test results as it lands so the M22 compatibility matrix shows how coverage evolves.

| Version | Focus | Acceptance criteria |
| --- | --- | --- |
| 0.17.0 | JavaScript modules | Split the catalog into data, filter and interface modules using `import` and `export`. A shared dependency executes once. A missing import produces an identifiable error. |
| 0.18.0 | Responsive layout | Resize the same page between narrow and wide windows using long titles, images with different aspect ratios and empty lists. Check line breaks and verify that controls remain visible and clickable. |
| 0.19.0 | Native accessibility | Expose the accessibility tree through UI Automation on Windows and AT-SPI on Linux. On each platform, a screen reader announces the field name, its state and the focus change after a validation error. |
| 0.20.0 | Incremental style, layout and paint | Change the selected row in a long list and compare the result pixel by pixel with a full render. Record how many nodes needed style or layout recalculation and how many tiles were repainted. |
| 0.21.0 | Persistent sessions | Close and reopen Lumen and recover preferences from `localStorage`. Verify that a second origin cannot read them and that clearing one origin preserves the other origin’s data. |
| 0.22.0 | Compatibility matrix | Publish results by feature, marking cases as passing, partial or pending. Include complete catalog, form and editor scenarios reproducible offline, with results recorded for Windows and Linux. |

---

## Overview Matrix (M1–M16)

| Milestone | Status | Focus | IPC Mode | Paint & Presentation | Measurable Targets |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **M1** (`0.1.0`) | **Delivered** | Static Core & CPU Pipeline | `InProcessChannel` | `lumen-raster-cpu` | `0` ext. deps, `0` unsafe, `0` panics, `lumen-cli` `< 2 MB`, RSS `< 32 MiB`, first paint `< 15 ms` |
| **M2** (`0.2.0`) | **Delivered** | Native Windowing, Images, Scrolling & Local Links | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `0` ext. deps (`std` only), `13/14` crates `#![forbid(unsafe_code)]`, Win32 `unsafe` audited in `UNSAFE_AUDIT.md`, safe X11 over `UnixStream`, PNG/JPEG decoding |
| **M3** (`0.3.0`) | **Delivered** | Networking, Audited TLS (`rustls`) & Resource Loading | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `rustls` + `webpki-roots` isolated in `lumen-net`, `14/15` crates `#![forbid(unsafe_code)]`, `14/15` crates `0` ext. deps, `lumen-cli` `< 8 MB`, `0` leaked credentials, pre-parse network/stream limits |
| **M4** (`0.4.0`) | **Delivered** | Rich Layout, Forms, Accessibility & Automated WPT Reftest Measurement | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` (GPU `PaintBackend`-ready) | `0` extra ext. deps (`14/15` crates `0` deps), `14/15` crates `#![forbid(unsafe_code)]`, `0` panics under layout/hit-test/form fuzzing, bounded Grid/a11y/form ceilings, automated WPT measurement (`lumen-cli wpt`, `tests/wpt/dashboard.{json,md}`) |
| **M5** (`0.5.0`) | **Delivered** | Multi-Process Isolation & OS Sandboxing | `OsIpcChannel` | `lumen-raster-cpu` + `lumen-window` (GPU `PaintBackend`-ready) | `0` extra ext. deps (`14/15` crates `0` deps), `14/15` crates `#![forbid(unsafe_code)]`, stripped-env read-only jail workers, fail-closed FS/net/GPU gates, crash recovery capped by `max_worker_restarts`, `max_sandbox_memory_bytes` (`48 MiB`) |
| **M6** (`0.6.0`) | **Delivered** | Isolated Scripting (`lumen-script`), DOM Bindings & Reactive Events | `OsIpcChannel` | `lumen-raster-cpu` + `lumen-window` (GPU `PaintBackend`-ready) | `0` extra ext. deps (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, fuel-bounded VM (`max_script_steps`), recursion & heap caps, reactive click/input/change dispatch, `30/30` WPT cases (including `dom/nodes`) |
| **M7** (`0.7.0`) | **Delivered** | Tile Compositor, Responsive CSS (`@media` & Custom Properties) & Timers | `OsIpcChannel` | `TileCompositor` (`PaintBackend`) + `lumen-window` | `0` extra ext. deps (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, dirty-region `64x64` tile caching (`max_compositor_tiles`), `var(--*)` + `@media` queries with cycle/budget limits, bounded `setTimeout` / `requestAnimationFrame` event loop, `35/35` WPT cases, Reftest 19 |
| **M8** (`0.8.0`) | **Delivered** | Canvas 2D, CSS Math & Gradients, `JSON` & Bounded `fetch()` | `OsIpcChannel` | `TileCompositor` + `DrawImage` `<canvas>`/`linear-gradient()` | `0` extra ext. deps (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, `calc()`/`min()`/`max()`/`clamp()`, `<canvas>` 2D (`CanvasSurface`), `JSON.{parse,stringify}`, extended `Math`, offline origin-isolated `fetch()`, `40/40` WPT cases, Reftest 20 |
| **M9** (`0.9.0`) | **Delivered** | Inline `<svg>`, 2D CSS `transform`/`transition`, Web Storage & DOM Geometry | `OsIpcChannel` | `TileCompositor` + Vector `<svg>` & Transformed Layers | `0` extra ext. deps (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, inline `<svg>` shapes/paths (`max_svg_elements`, `max_svg_path_segments`), 2D `transform` & virtual-clock `transition`, origin-isolated `localStorage`/`sessionStorage`, `getBoundingClientRect()`, `45/45` WPT cases, Reftest 21 |
| **M10** (`0.10.0`) | **Delivered** | CSS `@keyframes` Animations, Shadows, `URL`/`history` & `MutationObserver` | `OsIpcChannel` | `TileCompositor` + Shadows & Animated Layers | `0` extra ext. deps (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, `@keyframes` + `box-shadow`/`text-shadow` (`max_keyframes_rules`, `max_keyframes_stops`, `max_active_animations`, `max_shadow_blur_px`), `new` / `URL` / `URLSearchParams` / `window.{location,history}` / `MutationObserver` (`max_mutation_observers`, `max_mutation_records`), `50/50` WPT cases, Reftest 22 |
| **M11** (`0.11.0`) | **Delivered** | Live Web Interactivity: External `<script src>`, Live CORS-Guarded `fetch()`, `async`/`await`, `@font-face` & Dynamic Pseudo-Selectors | `OsIpcChannel` | `TileCompositor` + Web Fonts & Dynamic Pseudo-Elements | `0` extra ext. deps (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, external `<script src>` + live `fetch()` over `OsIpcChannel` -> `lumen-net` with fail-closed SOP/CORS, `Promise`/`async`/`await`/`try`/`catch` microtask queue (`max_microtasks`, `max_external_scripts`, `max_web_fonts`), `@font-face`, `:hover`/`:focus`/`:active` & `::before`/`::after`, `55/55` WPT cases, Reftest 23 |
| **M12** (`0.12.0`) | **Delivered** | Interactive HTTP, Modern JS/DOM (`class`, `Map`/`Set`, `innerHTML`, `CustomEvent`) & Modern CSS/Forms | `OsIpcChannel` | `TileCompositor` + `radial-gradient()`, `object-fit` & `<select>`/`radio` Controls | `0` extra ext. deps (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, `fetch()` methods/headers/body + `AbortController`/`AbortSignal`, CORS `OPTIONS` preflight, origin-isolated `CookieJar` + `HttpCache` (`Cache-Control`, `ETag`/`304`), `HostToNet::FetchRequest`, `class`/`extends`/`switch`/destructuring/spread/`Map`/`Set`/`innerHTML`/`CustomEvent`, `:not()`/`:is()`/`:nth-child()`, `60/60` WPT across `12` areas, Reftest 24, 16th fuzz smoke test |
| **M13** (0.13.0) | **Delivered** | [Interactive catalog](../guides/catalog.md) | Local HTTP over IPC | Native and headless window | Keyboard filtering, reversed responses, retry and focus/scroll restoration |
| **M14** (0.14.0) | **Delivered** | [Text editing](../guides/text-editing.md) | Window keyboard input | Display-list caret and selection | Replace an accented word, preserve line breaks and enforce the UTF-8 byte limit |
| **M15** (0.15.0) | **Delivered** | [Form submission](../guides/forms.md) | HTTP navigation over IPC | Native and headless window | First invalid required control receives focus; loopback server verifies GET and POST fields |
| **M16** (0.16.0) | **Delivered** | [Editable list](../guides/live-list.md) | Session input events | Native and headless window | Add, edit and remove notes with delegated events. Updating one note preserves focus, selection and draft text in another |

---

## M1 — Static Core & Deterministic CPU Pipeline (`v0.1.0`)

**Status:** Delivered (`0.1.0`)

### Scope

- Workspace foundation (`12` `lumen-*` crates) with `0` external dependencies (`std` only).
- `lumen-limits`: complete `ResourceLimits`, `LimitKind`, and `BudgetCounter` enforcement across all subsystems.
- `lumen-error`: four-tier JSONL persistence (`critical.jsonl`, `high.jsonl`, `medium.jsonl`, `low.jsonl`), panic hook, and credential sanitization.
- `lumen-dom` & `lumen-html`: HTML5 tokenizer/tree builder producing `u32`-indexed arena DOMs.
- `lumen-css`: CSS3 tokenizer, selector matching, cascade, and computed style resolution.
- `lumen-font`: safe TrueType/OpenType table reader and analytical glyph rasterizer.
- `lumen-layout`: block, inline, and flexbox geometry engine emitting `DisplayList`s.
- `lumen-display` & `lumen-raster-cpu`: flat `DisplayList`, `PaintBackend` trait, deterministic RGBA8 CPU rasterizer, and pure-Rust PNG encoder.
- `lumen-ipc`, `lumen-engine`, & `lumen-cli`: typed `InProcessChannel` orchestration and headless `render <input.html> <output.png>` CLI.

### Acceptance Criteria & Targets

- **External Dependencies:** `0` external crates (`Cargo.lock` and `cargo metadata` verified on CI).
- **Safety:** `0` `unsafe` blocks workspace-wide (`#![forbid(unsafe_code)]`).
- **Stability:** `0` unhandled panics across malformed HTML, CSS, font, and IPC fuzz/edge-case tests.
- **Release Binary Size:** `lumen-cli` release binary strictly `< 2 MB` (`2,097,152` bytes) on both Windows and Linux.
- **Performance & Memory:** `< 15 ms` headless first paint and `< 32 MiB` peak RSS on bounded static reference documents.

---

## M2 — Native Windowing, Image Decoding, Scrolling & Local Navigation (`v0.2.0`)

**Status:** Delivered (`0.2.0`)

### Scope Delivered

- **`lumen-image` (`#![forbid(unsafe_code)]`, `0` external deps):** Pure-Rust PNG decoder (supporting fixed and dynamic Huffman DEFLATE) and baseline JPEG decoder with `ResourceLimits::validate_image_dimensions` enforced before allocating RGBA pixel buffers.
- **`lumen-window` (`0` external deps, `std` only):** Cross-platform native window creation, event loop, and framebuffer presentation for **Windows** (isolated Win32 FFI bindings, audited in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)) and **Linux** (100% safe Rust X11 protocol client over `UnixStream`), plus deterministic `HeadlessWindow` for automated tests and CI.
- **Embedded `<img>` Pipeline:** HTML, layout, and `DisplayList::DrawImage` support for local PNG and JPEG images bounded by `max_images_per_document`, `max_image_width`, `max_image_height`, and `max_image_bytes`.
- **Scrolling, Local Links & History:** Bounded `ViewportScroll`, hit-testing over `<a href>` local links, bounded navigation history (`max_history_entries`), and `NavigateBack` / `NavigateForward` messages in `lumen-ipc`.
- **CLI & Observability:** Interactive `lumen-cli open <input.html>` subcommand, new `lumen-limits` image/history limits, and `Subsystem::Image` / `Subsystem::Window` logging in `lumen-error`.
- **Engine/Host Separation:** `lumen-engine` remains `100%` safe (`#![forbid(unsafe_code)]`) and completely decoupled from OS windowing handles in `lumen-window`.

### Acceptance Criteria & Safety Guarantees

- **Zero External Dependencies:** `0` external crates across all `14` workspace crates (`std` only, verified via `Cargo.lock` and `cargo metadata`).
- **Core Purity & Isolated `unsafe`:** `13` of `14` crates enforce `#![forbid(unsafe_code)]`; all `unsafe` code is strictly isolated to the Win32 backend of `lumen-window` and documented in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md), while the Linux X11 backend uses 100% safe Rust.
- **Interactive Local Browsing:** Smooth viewport scrolling, local `<a href>` navigation with back/forward history, and PNG/JPEG `<img>` rendering across Windows, Linux, and `HeadlessWindow`.
- **Future GPU Backend Compatibility:** `DisplayList` and `PaintBackend` remain unchanged so a future hardware-accelerated GPU `PaintBackend` plugs cleanly into the host boundary without touching content crates.

---

## M3 — Networking, Audited TLS & Resource Loading (`v0.3.0`)

**Status:** Delivered (`0.3.0`)

### Scope Delivered

- **`lumen-net` (`#![forbid(unsafe_code)]`):** Bounded HTTP/1.1 + fail-closed TLS 1.2/1.3 client (`rustls` `0.23.46` + `webpki-roots` `1.0.11`) with strict certificate validation enabled by default, bounded `gzip`/`deflate` response inflation (`lumen-image::inflate_zlib_bounded` / `inflate_raw_deflate_bounded`), redirect limits (`max_redirects`), connect/read timeouts, and URL/origin isolation (blocking `file://` fetches and redirects from `http://`/`https://` origins).
- **Network Budgets (`lumen-limits`):** Added `max_url_bytes`, `max_http_header_bytes`, `max_http_headers`, `max_http_body_bytes`, `max_redirects`, `max_subresources_per_document`, `net_connect_timeout_ms`, and `net_read_timeout_ms` alongside matching `LimitKind` variants.
- **Network Observability (`lumen-error`):** Added `Subsystem::Net` (`"net"`) with mandatory sanitization of URL userinfo, auth/cookie headers, and bearer/secret tokens.
- **IPC Extensions (`lumen-ipc`):** Added `HostToNet::CancelFetch` and `NetToHost::FetchError` with bounded `LIPC` frame serialization and roundtrip tests.
- **Subresource & CLI Integration:** Added `<link rel="stylesheet">` extraction (`StylesheetSource` in `lumen-dom` / `lumen-html`), remote stylesheet and `<img src>` subresource loading in `lumen-engine` capped by `max_subresources_per_document`, and `http://`/`https://` URL support in `lumen-cli render` and `lumen-cli open`.
- **Attribution, Audit & CI Gates:** Documented all direct, transitive, and build-time locked packages in [`DEPENDENCIES.md`](../../../DEPENDENCIES.md), updated [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) (`14` of `15` crates `#![forbid(unsafe_code)]`), and updated CI checks (`.github/workflows/ci.yml`) for `lumen-net`-isolated external dependencies and `< 8 MB` release binary size.

### Acceptance Criteria & Guarantees

- **Boundary-Isolated Dependencies:** All `14` other workspace crates declare `0` external dependencies; core/content/IPC/window crates have `0` transitive external dependencies, and external TLS crates enter strictly through `lumen-net`.
- **Credential Hygiene:** `0` leaked tokens, cookies, authorization headers, or URL credentials in any `lumen-error` log tier.
- **Pre-Parse Budgeting:** Oversized or malformed network payloads, headers, redirects, and compressed bodies are rejected at the stream boundary before DOM/CSS/image allocation.
- **Fail-Closed TLS:** Untrusted, expired, or mismatched certificates are rejected cleanly and recorded at `ErrorTier::High` (`Subsystem::Net`).
- **Release Binary Size:** `lumen-cli` release executable strictly `< 8 MB` (`8,388,608` bytes) on both Windows and Linux.

---

## M4 — Rich Layout, Forms, Accessibility & Automated WPT Measurement (`v0.4.0`)

**Status:** Delivered (`0.4.0`)

### Scope Delivered

- **Rich Layout & CSS Coverage (`lumen-css`, `lumen-layout`):** Added CSS Grid (`display: grid`, `grid-template-columns`, `grid-template-rows`, column/row spans, `GridTrackSize::{Auto, Px, Percent, Fr}` bounded by `max_grid_tracks`), `<table>` / `table-row` / `table-cell` layout, positioned elements (`position: static|relative|absolute|fixed|sticky`) with offsets (`top`, `right`, `bottom`, `left`) and `z-index` stacking order, `overflow: scroll|auto` containers, and expanded CSS selector support.
- **Built-In Form Controls & Focus Navigation:** Added HTML form control layout/rendering (`<input>`, `<textarea>`, `<button>`, `<label>`), bounded text input (`max_form_text_bytes`), deterministic hit-testing, and keyboard/focus management over arena DOM nodes.
- **Accessibility Tree Export (`build_accessibility_tree`):** Added bounded semantic accessibility tree construction in `lumen-layout` / `lumen-engine` capped by `max_accessibility_nodes` (`ACCESSIBILITY_NODES`) across Windows and Linux without platform-unsafe FFI.
- **Typed Interactive IPC & Window Events (`lumen-ipc`, `lumen-window`):** Extended `HostToContent` with `KeyInput`, `TextInput`, and `FocusNode`; extended `lumen-window` with `KeyCode::{Tab, Enter, Space}` and `WindowEvent::{TextInput, FocusChanged}` across `Win32Window` (`WM_SETFOCUS`, `WM_KILLFOCUS`, `WM_CHAR`) and pure-Rust X11 (`FocusIn`/`FocusOut`, `XK_TAB`, `XK_RETURN`, `XK_SPACE`) with `0` new `unsafe` blocks.
- **Milestone 4 Resource Budgets (`lumen-limits`):** Added `max_grid_tracks` (`256` default / `32` strict), `max_accessibility_nodes` (`10,000` / `256`), and `max_form_text_bytes` (`4,096` / `256`) alongside `LimitKind::{GridTracks, AccessibilityNodes, FormTextBytes}`.
- **Automated WPT Reftest Measurement (`lumen-engine`, `lumen-cli wpt`):** Integrated automated Web Platform Tests (WPT) reftest corpus and comparison runner under `tests/wpt/`, executed via `cargo run -p lumen-cli -- wpt` and generating machine- and human-readable conformance reports (`tests/wpt/dashboard.json` and `tests/wpt/dashboard.md`).

### Acceptance Criteria & Guarantees

- **Zero Additional External Dependencies:** `0` new external crates introduced in `0.4.0`; `14` of `15` workspace crates keep `0` external deps (`std` only) and `rustls` + `webpki-roots` remain isolated in `lumen-net` ([`DEPENDENCIES.md`](../../../DEPENDENCIES.md)).
- **Isolated `unsafe` Boundary Unchanged:** `14` of `15` crates enforce `#![forbid(unsafe_code)]`; M4 introduces `0` new `unsafe` blocks anywhere in the workspace ([`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)).
- **Stability & Bounded Reflow:** `0` panics and `0` unbounded reflow/allocation loops across Grid tracks (`max_grid_tracks`), layout steps (`max_layout_steps`), form text buffers (`max_form_text_bytes`), and accessibility snapshots (`max_accessibility_nodes`).
- **Automated WPT Measurement:** `lumen-cli wpt` deterministically runs `tests/wpt/` reftests and emits `tests/wpt/dashboard.json` and `tests/wpt/dashboard.md` for ongoing standards-conformance tracking.

---

## M5 — Multi-Process Isolation (`OsIpcChannel`) & OS Sandboxing (`v0.5.0`)

**Status:** Delivered (`0.5.0`)

### Scope Delivered

- **`OsIpcChannel` & Pre-Allocation Framing (`lumen-ipc`):** Added `OsIpcChannel`, `os_ipc_pair` (`UnixStream::pair` on Unix/Linux, loopback `127.0.0.1` `TcpStream` on Windows), `read_lipc_frame`, and `write_lipc_frame` validating the `"LIPC"` header and `max_ipc_frame_bytes` before allocating payload buffers, plus `PingSandbox`, `SimulateCrash`, and `SandboxStatus`.
- **Sandboxed Worker Isolation (`lumen-engine`, `lumen-error`, `lumen-cli`):** Implemented `SandboxPolicy`, `enter_content_sandbox`, `ScopedSandboxGuard`, `run_content_worker_over_streams`, `maybe_run_sandbox_worker_from_env`, and `lumen-cli worker` with fail-closed capability gates denying ambient filesystem, network, and GPU/window access, stripped ambient environment variables, read-only jail working directories, and suppressed direct disk log writes (`set_sandbox_log_sink_enabled(false)`).
- **Process Supervision & Fault Containment (`SandboxSupervisor`):** Spawned isolated content worker subprocesses over `OsIpcChannel`, logged worker crashes at `ErrorTier::Critical` (`"CONTENT_WORKER_CRASHED"`), and implemented bounded automatic crash recovery capped by `max_worker_restarts` (`worker_timeout_ms`, `max_sandbox_memory_bytes`).
- **Runtime Pipeline Migration (`lumen-engine`):** Switched `render_document_pipeline_with_state`, `NavigatorSession::dispatch_ipc_control`, and `fetch_url_via_ipc` from in-process queues to cached `OsIpcChannel` OS sockets.

### Acceptance Criteria & Guarantees

- **Privilege Separation:** Content workers run inside stripped environments and fail-closed `SandboxPolicy` gates blocking ambient filesystem (`SANDBOX_FILESYSTEM_DENIED`), network (`SANDBOX_NETWORK_DENIED`), and GPU/window access (`SANDBOX_WINDOW_DENIED`).
- **IPC Robustness:** `0` panics or allocation spikes under malformed/oversized `OsIpcChannel` fuzz streams (`read_lipc_frame` enforces `max_ipc_frame_bytes` before payload allocation).
- **Fault Containment:** Simulated content worker termination is contained, logged (`critical.jsonl` / `high.jsonl`), and recovered without aborting the host process up to `max_worker_restarts`.
- **Zero Additional Dependencies & Unchanged `unsafe` Boundary:** `0` new external crates in `Cargo.lock` and `0` new `unsafe` blocks (`14` of `15` crates `#![forbid(unsafe_code)]`).

---

## M6 — Isolated Scripting Layer (`lumen-script`), Safe DOM Bindings & Reactive Event Dispatch (`v0.6.0`)

**Status:** Delivered (`0.6.0`)

### Scope Delivered

- **`lumen-script` (`#![forbid(unsafe_code)]`, `0` external deps):** Implemented a deterministic, fuel-bounded AST VM for a safe JavaScript subset (variables, functions, arrows, closures, arrays, objects, template literals, control flow, and loops) with zero external crates.
- **Safe DOM Bindings & `Document` Mutation Helpers (`lumen-dom`, `lumen-script`):** Added `collect_script_texts`, `text_content`/`set_text_content`, `get_attribute`/`set_attribute`/`remove_attribute`, `remove_child`, `classList`, and `inline style` helpers on `Document`, exposing `document`, `Element`, `classList`, `style`, `console`, `Math`, and bubbling `event` APIs (`preventDefault`, `stopPropagation`).
- **Script Resource Limits & Error Diagnostics (`lumen-limits`, `lumen-error`):** Added `max_script_bytes` (`512 KiB` default / `16 KiB` strict), `max_script_steps` (`50,000` / `4,096`), `max_script_call_depth` (`64` / `16`), and `max_script_heap_bytes` (`8 MiB` / `256 KiB`), alongside `LimitKind::Script*` and `Subsystem::Script` (`"script"`).
- **Reactive Engine Integration & Live Re-rendering (`lumen-engine`):** Wired `<script>` execution into both `render_document_pipeline_with_state` and `sandbox::render_worker_display_list`, preserved live mutated `Document` trees in `NavigatorSession::render_current`, dispatched `click`/`input`/`change`/`focus`/`keydown` events, and exposed `eval_script`, `dispatch_dom_event`, and `console_logs`.
- **Conformance & Stability Coverage:** Added `dom-script` (`dom/nodes`) WPT tests raising total WPT conformance to `30/30` cases (`tests/wpt/dashboard.{json,md}`), plus Reftest 18 and `fuzz_script_lexer_parser_vm_and_dom_bindings_smoke`.

### Acceptance Criteria & Guarantees

- **Strict Budget Containment:** Infinite loops (`SCRIPT_STEPS`), stack overflows (`SCRIPT_CALL_DEPTH`), oversized scripts (`SCRIPT_BYTES`), and allocation bombs (`SCRIPT_HEAP_BYTES`) fail closed with `ErrorTier::Medium` (`Subsystem::Script`) without crashing the host or sandboxed workers.
- **Worker Parity:** Sandboxed content workers execute `<script>` and produce bit-for-bit identical PNG outputs compared to the in-process pipeline.
- **Zero Additional Dependencies & Unchanged `unsafe` Boundary:** `0` new external crates in `Cargo.lock` and `0` new `unsafe` blocks (`15` of `16` crates `#![forbid(unsafe_code)]`).

---

## M7 — Tile Compositor, Responsive CSS (`@media` & Custom Properties), Deterministic Timers & WPT Expansion (`v0.7.0`)

**Status:** Delivered (`0.7.0`)

### Scope Delivered

- **Tile & Dirty-Region `PaintBackend` Compositor (`lumen-raster-cpu`, `lumen-limits`, `lumen-engine`):** Added `TileCompositor` (`TILE_SIZE = 64`, `CompositorStats`) behind `PaintBackend` over factored `paint_display_list_region` and `validate_display_list_limits`, caching unchanged `64x64` tiles across frames, enforcing `max_compositor_tiles` (`4,096` default / `256` strict), matching `CpuRasterizer` bit-for-bit, and persisting cleanly across `NavigatorSession::render_entry` / `render_current`.
- **Responsive `@media` Queries & CSS Custom Properties (`lumen-css`, `lumen-dom`, `lumen-limits`, `lumen-engine`):** Implemented `MediaContext` and `parse_stylesheet_with_media` (`min-width`, `max-width`, `width`, `min-height`, `max-height`, `height`, `orientation: landscape|portrait`, `prefers-color-scheme: light|dark`, `not`/`only`/`and`, comma disjunctions) wired into `lumen-engine` and sandboxed workers, alongside cascaded `--*` custom properties (case-preserved verbatim in `lumen-dom::camel_to_kebab`) and `var(--name, fallback)` expansion capped by `max_css_custom_properties` (`256` / `32`) and `max_css_var_depth` (`16` / `8`).
- **Bounded Asynchronous Timers (`lumen-script`, `lumen-limits`, `lumen-engine`):** Added `setTimeout`, `clearTimeout`, `requestAnimationFrame`, and `cancelAnimationFrame` bounded by `max_pending_timers` (`256` / `32`), exposing `pending_timer_count`, `virtual_time_ms`, deterministic `tick_timers` progression, `0 ms` timer draining on load, and automatic `16 ms` ticks in `NavigatorSession::drive_window`.
- **WPT & Adversarial Verification Expansion:** Expanded the offline WPT suite with `css-media-vars` (`css/media-vars`, `5` HTML+reference pairs under `tests/wpt/suites/css-media-vars/`), raising total verified WPT conformance to `35/35` cases, alongside Reftest 19 (`19_compositor_media_vars_and_timers.html`) and `fuzz_media_queries_css_vars_timers_and_compositor_smoke`.

### Acceptance Criteria & Guarantees

- **Strict Compositor & CSS Budgets:** Excess custom properties (`CSS_CUSTOM_PROPERTIES`), cyclic or deep `var()` chains (`CSS_VAR_DEPTH`), queued timer floods (`PENDING_TIMERS`), and oversized tile grids (`COMPOSITOR_TILES`) fail cleanly via `lumen-error` without panicking or leaking unbounded allocations.
- **Bit-for-Bit Compositor & Worker Parity:** `TileCompositor` matches full-frame `CpuRasterizer` pixels bit-for-bit across incremental mutations while keeping clean tiles cached, and sandboxed workers match in-process `@media` / `var()` / timer rendering deterministically.
- **Zero Additional Dependencies & Unchanged `unsafe` Boundary:** `0` new external crates in `Cargo.lock` and `0` new `unsafe` blocks (`15` of `16` crates `#![forbid(unsafe_code)]`).

---

## M8 — `<canvas>` 2D Rendering, CSS Math & Gradients, `JSON`, Extended `Math` & Bounded Offline `fetch()` (`v0.8.0`)

**Status:** Delivered (`0.8.0`)

### Scope Delivered

- **Canvas 2D Bitmap Surfaces & Layout Emission (`lumen-dom`, `lumen-layout`, `lumen-limits`, `lumen-script`):** Added `CanvasSurface` (`fillRect`, `strokeRect`, `clearRect`, `beginPath`, `moveTo`, `lineTo`, `arc`, `fill`, `stroke`, `fillText`) on `lumen-dom::Document` guarded by `max_canvas_elements` (`64` default / `8` strict), `max_canvas_ops_per_frame` (`10_000` / `512`), and `validate_image_dimensions`, intrinsic `<canvas>` sizing + `DrawImage` display-list emission in `lumen-layout`, and `<canvas>` / `getContext("2d")` host bindings in `lumen-script`.
- **CSS Math Expressions & Linear Gradients (`lumen-css`, `lumen-layout`, `lumen-limits`):** Added bounded `calc()`, `min()`, `max()`, and `clamp()` expression evaluation (`CssLength::Calc`, capped by `max_css_math_depth`: `16` / `8`), `linear-gradient(...)` parsing and cascade (`GradientStop`, `LinearGradient`, `ComputedStyle::background_gradient`, `background-image`, `background` shorthand), `parse_css_color` export, `img, canvas { display: inline-block; }` UA rule, and rasterized gradient `DrawImage` items in `lumen-layout`.
- **Scripting Standard Library Extensions & Bounded `fetch()` (`lumen-script`, `lumen-engine`, `lumen-limits`):** Extended `Math` (`PI`, `E`, `sin`, `cos`, `sqrt`, `pow`), added depth-bounded `JSON.parse`/`JSON.stringify` (`max_json_depth`: `32` / `8`, `StringBytes`), and implemented offline bounded `fetch()` (`data:` UTF-8/%XX/base64 decoding plus host-registered responses via `NavigatorSession::register_fetch_response`) returning `.then()`/`.catch()` promise objects and rejecting unsafe schemes (`file:`, `javascript:`, `ftp:`, `vbscript:`, or `..`) with sanitized `FETCH_ORIGIN_DENIED` logs.
- **WPT & Adversarial Verification Expansion:** Added `canvas-css-math` (`css/canvas-math`, `5` HTML+reference pairs under `tests/wpt/suites/canvas-css-math/`), raising verified WPT conformance to `40/40` cases, alongside Reftest 20 (`20_canvas_gradients_math_and_fetch.html`) and `fuzz_css_math_gradients_canvas_json_and_fetch_smoke`.

### Acceptance Criteria & Guarantees

- **Strict Math, Canvas, JSON & Fetch Budgets:** Nested `calc()`/`min()`/`max()`/`clamp()` exceeding `CSS_MATH_DEPTH`, deep JSON exceeding `JSON_DEPTH`, excess `<canvas>` elements (`CANVAS_ELEMENTS`) or draw calls (`CANVAS_OPS_PER_FRAME`), oversized payloads (`HttpBodyBytes`/`UrlBytes`), and unsafe `fetch()` schemes (`FETCH_ORIGIN_DENIED`) fail cleanly via `lumen-error` without panicking or leaking secrets.
- **Pixel-Exact WPT & Deterministic Rendering Parity:** All `40/40` offline WPT reftest pairs match with `0` mismatched pixels and sandboxed workers preserve identical PNG outputs.
- **Zero Additional Dependencies & Unchanged `unsafe` Boundary:** `0` new external crates in `Cargo.lock` and `0` new `unsafe` blocks (`15` of `16` crates `#![forbid(unsafe_code)]`).

---

## M9 — Inline `<svg>`, 2D CSS `transform` & `transition`, Origin-Isolated Web Storage & DOM Geometry (`v0.9.0`)

**Status:** Delivered (`0.9.0`)

### Scope Delivered

- **Inline Vector `<svg>` Graphics (`lumen-html`, `lumen-css`, `lumen-dom`, `lumen-layout`, `lumen-limits`):** Added inline `<svg width height viewBox>` support with HTML void shape tags (`rect`, `circle`, `line`, `polyline`, `polygon`, `path`) in `lumen-html`, the `svg { display: inline-block; }` UA rule in `lumen-css`, and intrinsic sizing plus bounded SVG rasterization (`fill`, `stroke`, `stroke-width`, `opacity`, `viewBox`, `<path d="M L H V Z">`) in `lumen-layout` bounded by `max_svg_elements` (`64` default / `8` strict) and `max_svg_path_segments` (`4_096` / `256`).
- **CSS 2D `transform` & Deterministic `transition` (`lumen-css`, `lumen-layout`, `lumen-limits`, `lumen-engine`):** Parsed and applied 2D `transform` functions (`translate(x, y)`, `translateX(x)`, `translateY(y)`, `scale(sx, sy)`, `scaleX(sx)`, `scaleY(sy)`) in layout geometry and display lists, and added deterministic virtual-clock `transition` interpolation (`opacity`, `background-color`, `color`, `width`, `height`, `transform`) integrated with `tick_timers` and capped by `max_active_transitions` (`128` / `16`).
- **Origin-Isolated Web Storage & DOM Geometry (`lumen-dom`, `lumen-script`, `lumen-limits`, `lumen-engine`):** Exposed in-memory `localStorage` and `sessionStorage` (`getItem`, `setItem`, `removeItem`, `clear`, `length`) partitioned per origin and persisted in `NavigatorSession` (zero direct disk writes from sandboxed workers) under `max_storage_entries` (`256` / `32`) and `max_storage_bytes` (`512 KiB` / `16 KiB`), alongside `element.getBoundingClientRect()` (backed by `Document::layout_rect_or_estimate`), `element.children`, `firstElementChild`, `lastElementChild`, `parentElement`, and `element.dataset` (`camelCase` <-> `data-*`).
- **WPT & Adversarial Verification Expansion:** Added the `svg-transforms-storage` area (`5` HTML+reference pairs under `tests/wpt/suites/svg-transforms-storage/`) raising total WPT conformance to `45/45` cases (`tests/wpt/dashboard.{json,md}`), plus Reftest 21 (`21_svg_transforms_transitions_and_storage.html`) and `fuzz_svg_transforms_transitions_and_storage_smoke`.

### Acceptance Criteria & Guarantees

- **Strict SVG, Transition & Storage Budgets:** Path segment bombs (`max_svg_path_segments`), excess SVG nodes (`max_svg_elements`), runaway transitions (`max_active_transitions`), and storage floods (`max_storage_entries` / `max_storage_bytes`) fail cleanly via `lumen-error` without panicking or bypassing worker sandboxes.
- **Deterministic Virtual-Clock Transitions & WPT Parity:** Multi-step transitions advance identically under `tick_timers`, and all `45/45` offline WPT reftest pairs match pixel-for-pixel.
- **Zero Additional Dependencies & Unchanged `unsafe` Boundary:** `0` new external crates in `Cargo.lock` and `0` new `unsafe` blocks (`15` of `16` crates `#![forbid(unsafe_code)]`).

---

## M10 — CSS `@keyframes` Animations, Shadows, `URL`/`history` & `MutationObserver` (`v0.10.0`)

**Status:** Delivered (`0.10.0`)

### Scope Delivered

- **CSS `@keyframes` & Virtual-Clock `animation` (`lumen-css`, `lumen-layout`, `lumen-limits`, `lumen-engine`):** Added `@keyframes` at-rule parsing and `animation` declarations (`animation-name`, `animation-duration`, `animation-iteration-count`, `animation-direction`) evaluated deterministically along the virtual clock (`tick_timers` / `drive_window`) across `opacity`, `width`, `height`, `background-color`, `color`, 2D `transform`, `box-shadow`, and `text-shadow`, bounded by `max_keyframes_rules` (`64` default / `8` strict), `max_keyframes_stops` (`16` / `4`), and `max_active_animations` (`128` / `16`).
- **Visual Shadows (`lumen-css`, `lumen-layout`, `lumen-display`, `lumen-raster-cpu`, `lumen-limits`):** Added `box-shadow` (spread and blur) and `text-shadow` (blur) parsing, layout emission, `DisplayList` primitives, and deterministic CPU rasterization with blur radii bounded by `max_shadow_blur_px` (`64` px / `16` px).
- **`new` Constructors, `URL`/`history` & Bounded `MutationObserver` (`lumen-script`, `lumen-dom`, `lumen-engine`, `lumen-limits`, `lumen-error`):** Added JavaScript `new` constructor syntax, `URL` & `URLSearchParams`, `window` (`innerWidth`, `innerHeight`, `location`, `history` with `pushState`/`replaceState`/`back`/`forward` enforcing same-origin guards via `HISTORY_ORIGIN_DENIED` and URL validation via `INVALID_URL` under `Subsystem::Script`), and bounded `MutationObserver` (`observe`, `disconnect`, `takeRecords`) microtask delivery capped by `max_mutation_observers` (`32` / `8`) and `max_mutation_records` (`256` / `32`).
- **WPT & Adversarial Verification Expansion:** Added the `animations-shadows-dom` area (`css/animations-shadows-dom`), raising total WPT conformance to `50/50` cases across `10` specification areas, alongside Reftest 22 and the 14th fuzz smoke test.

### Acceptance Criteria & Guarantees

- **Strict Animation, Shadow, Origin & Observer Budgets:** Runaway `@keyframes` declarations (`KEYFRAMES_RULES` / `KEYFRAMES_STOPS`), active animation floods (`ACTIVE_ANIMATIONS`), excessive shadow blurs (`SHADOW_BLUR_PX`), observer/record overflows (`MUTATION_OBSERVERS` / `MUTATION_RECORDS`), malformed URLs (`INVALID_URL`), and cross-origin `history` mutations (`HISTORY_ORIGIN_DENIED`) fail cleanly via `lumen-error` without panicking or leaking cross-origin state.
- **Deterministic Virtual-Clock Animations, Microtasks & WPT Parity:** Multi-frame `@keyframes` animations advance identically under `tick_timers` / `drive_window`, `MutationObserver` microtasks flush deterministically before layout, and all `50/50` offline WPT reftest pairs match pixel-for-pixel across `10` areas with worker parity.
- **Zero Additional Dependencies & Unchanged `unsafe` Boundary:** `0` new external crates in `Cargo.lock` and `0` new `unsafe` blocks (`15` of `16` crates `#![forbid(unsafe_code)]`).

---

## M11 — Live Web Interactivity: External `<script src>`, Live CORS-Guarded `fetch()`, `async`/`await`, `@font-face` & Dynamic Pseudo-Selectors (`v0.11.0`)

**Status:** Delivered (`0.11.0`)

### Scope Delivered

- **External `<script src="...">` & Live IPC-Routed `fetch()` (`lumen-dom`, `lumen-html`, `lumen-ipc`, `lumen-net`, `lumen-engine`, `lumen-script`, `lumen-limits`, `lumen-error`):**
  - Extracted external `<script src="...">` descriptors in document order (`ScriptSource`, `Document::collect_script_sources`) alongside inline `<script>` blocks, loaded via the host/network boundary (`lumen-net` or local origin for `file://` documents) and bounded by `max_external_scripts` (`32` default / `4` strict), `max_script_bytes`, and `max_subresources_per_document`.
  - Routed live `http://`/`https://` `fetch()` requests from `lumen-script` through `OsIpcChannel` -> `lumen-net` (`FetchResolver`) without ever exposing sockets to sandboxed content workers, enforcing fail-closed Same-Origin Policy (SOP) and CORS (`Access-Control-Allow-Origin`, `validate_cors_access`, logging `CORS_ORIGIN_DENIED` in `ErrorTier::Medium` under `Subsystem::Net`), plus `Headers` (`get`, `has`) and `Response.headers` while preserving offline `data:` and host-registered fetch responses.
- **Deterministic Async Execution & Error Handling (`lumen-script`, `lumen-limits`):**
  - Added a bounded deterministic microtask queue (`max_microtasks`: `512` default / `64` strict) supporting `Promise.resolve`/`Promise.reject`/`new Promise`/`.then()`/`.catch()`/`.finally()`, `async`/`await` functions and arrow expressions, `Error`, and `try`/`catch`/`finally`/`throw` control flow under existing fuel (`max_script_steps`), recursion (`max_script_call_depth`), and heap (`max_script_heap_bytes`) ceilings.
- **Web Fonts via `@font-face` (`lumen-css`, `lumen-font`, `lumen-layout`, `lumen-engine`, `lumen-limits`):**
  - Parsed `@font-face` rules (`font-family`, `src: url(...)`) in `lumen-css`, loaded inline `data:font/ttf;base64,...`, local `file://`, and remote `http(s)://` TrueType/OpenType payloads bounded by `max_web_fonts` (`16` default / `2` strict) and `max_font_bytes`, and bound resolved faces in `FontRegistry` and `lumen-layout` with safe fallback to the built-in font on malformed or over-budget fonts.
- **Interactive CSS Pseudo-Classes & Pseudo-Elements (`lumen-css`, `lumen-layout`, `lumen-engine`):**
  - Supported dynamic `:hover`, `:focus`, and `:active` pseudo-classes driven by pointer hit-testing, press state (`MouseDown`/`MouseUp`), and keyboard focus in `NavigatorSession` / `lumen-layout`, alongside `::before` and `::after` generated content boxes (`content`, `compute_pseudo_styles_with_state`) bounded by existing `max_layout_boxes` and `max_string_bytes` budgets.
- **WPT & Adversarial Verification Expansion:**
  - Added the 11th offline WPT specification area `live-web-interactivity` (`web/live-interactivity`), raising verified WPT conformance to **`55/55`** cases across `11` areas (`tests/wpt/dashboard.{json,md}`), alongside **Reftest 23** (`reftest_23_live_web_interactivity`) and the **15th fuzz smoke test** (`fuzz_m11_async_microtasks_cors_font_face_and_pseudos_smoke`).

### Acceptance Criteria & Guarantees

- **Strict SOP/CORS, Microtask & Web Font Containment:** Cross-origin `fetch()` without valid CORS (`CORS_ORIGIN_DENIED`), external script floods (`EXTERNAL_SCRIPTS`), microtask bombs (`MICROTASKS`), and oversized or malformed `@font-face` payloads (`WEB_FONTS` / `FONT_BYTES`) fail closed via `lumen-error` without panicking, hanging, or leaking credentials/cross-origin state.
- **Sandboxed Worker Parity:** Sandboxed content workers never open network sockets directly; external scripts, `@font-face` payloads, and live `fetch()` calls cross `OsIpcChannel` cleanly and produce deterministic outputs matching the in-process pipeline.
- **Pixel-Exact WPT & Deterministic Rendering:** All `55/55` offline WPT reftest pairs pass with `0` mismatched pixels, and `async`/`await` microtasks flush deterministically before layout and paint.
- **Zero Additional Dependencies & Unchanged `unsafe` Boundary:** `0` new external crates in `Cargo.lock` and `0` new `unsafe` blocks (`15` of `16` crates `#![forbid(unsafe_code)]`), with full `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, bilingual docs (`docs/en/` + `docs/pt-BR/`), and `changelog/0.11.0/{en,pt-BR}.md`.

---

## M12 — Interactive HTTP, Modern JS/DOM & Modern CSS/Forms (`v0.12.0`)

**Status:** Delivered (`0.12.0`)

### Scope Delivered

- **Interactive HTTP Networking, CORS Preflight, `CookieJar` & `HttpCache` (`lumen-net`, `lumen-ipc`, `lumen-engine`, `lumen-script`, `lumen-limits`, `lumen-error`):**
  - Extended `fetch()` to support custom HTTP methods, request headers, and request bodies routed through `HostToNet::FetchRequest` over `OsIpcChannel` -> `lumen-net` (never exposing sockets to sandboxed content workers), alongside `AbortController` / `AbortSignal` cancellation (`signal`, `abort()`).
  - Enforced fail-closed CORS `OPTIONS` preflight checks (`CORS_PREFLIGHT_DENIED`) and HTTP header validation (`INVALID_HTTP_HEADER`) under `Subsystem::Net` / `Subsystem::Script`.
  - Added an origin-isolated in-memory `CookieJar` (persisted per session in `NavigatorSession` / `lumen-net`) and `document.cookie` bindings with strict `HttpOnly` isolation (never readable by scripts) and zero-leak log sanitization (`sanitize_message`), capped by `max_cookies_per_origin` (`64` default / `8` strict) and `max_cookie_bytes` (`4,096` / `512`).
  - Added a bounded in-memory `HttpCache` respecting `Cache-Control` directives (`no-store`, `no-cache`, `max-age`) and `ETag` / `If-None-Match` (`304 Not Modified`) conditional revalidation, capped by `max_http_cache_entries` (`64` / `8`) and `max_http_cache_bytes` (`4 MiB` / `256 KiB`).
- **Modern JavaScript & DOM APIs (`lumen-script`, `lumen-html`, `lumen-dom`):**
  - Added `class` declarations/expressions, `extends`, `super`, and `this` bindings, `switch`/`case`/`default` statements, array and object destructuring, spread syntax (`...`), and built-in `Map` and `Set` collections in `lumen-script` (adding `lumen-html` as an internal workspace dependency with `0` extra external crates).
  - Added `element.innerHTML` setter/getter with bounded HTML fragment parsing via `lumen-html` and automatic `<script>` stripping, alongside `Event` and `CustomEvent` constructors and `dispatchEvent()` on DOM nodes.
- **Modern CSS Selectors, Visual Properties & Interactive Form Controls (`lumen-css`, `lumen-html`, `lumen-dom`, `lumen-layout`, `lumen-engine`, `lumen-limits`):**
  - Added functional and structural CSS selectors `:not(...)`, `:is(...)`, and `:nth-child(...)` bounded by `max_selector_nesting_depth` (`8` default / `4` strict).
  - Added `radial-gradient(...)` background parsing and rasterization plus `object-fit: fill | contain | cover` image/replaced-element sizing in `lumen-css` and `lumen-layout`.
  - Added interactive `<select>` / `<option>` dropdown controls and mutually exclusive `<input type="radio">` groups across `lumen-html`, `lumen-dom`, `lumen-layout`, and `lumen-engine`.
- **WPT & Adversarial Verification Expansion:**
  - Added the 12th offline WPT specification area `web/modern-apps` (`modern-apps`), raising verified WPT conformance to **`60/60`** cases across `12` areas (`tests/wpt/dashboard.{json,md}`), alongside **Reftest 24** and the **16th fuzz smoke test**.

### Acceptance Criteria & Guarantees

- **Strict Cookie, Cache, Selector & CORS Preflight Containment:** Cookie floods (`COOKIES_PER_ORIGIN` / `COOKIE_BYTES`), cache overflows (`HTTP_CACHE_ENTRIES` / `HTTP_CACHE_BYTES`), deep nested `:not()`/`:is()` selectors (`SELECTOR_NESTING_DEPTH`), invalid HTTP headers (`INVALID_HTTP_HEADER`), and blocked CORS preflights (`CORS_PREFLIGHT_DENIED`) fail closed cleanly via `lumen-error` without panicking, hanging, or leaking `HttpOnly` cookies or credentials.
- **Sandboxed Worker & Origin Isolation:** Sandboxed content workers remain isolated from raw sockets (`HostToNet::FetchRequest` executes behind the host/network boundary), `CookieJar` partitions state strictly per origin, and `innerHTML` strips `<script>` tags deterministically.
- **Pixel-Exact WPT & Deterministic Rendering:** All `60/60` offline WPT reftest pairs pass with `0` mismatched pixels across `12` areas (`tests/wpt/dashboard.{json,md}`).
- **Zero Additional Dependencies & Unchanged `unsafe` Boundary:** `0` new external crates in `Cargo.lock` (`lumen-script` uses only internal `lumen-html`, `15` of `16` crates keep `0` external deps) and `0` new `unsafe` blocks (`15` of `16` crates `#![forbid(unsafe_code)]`).
