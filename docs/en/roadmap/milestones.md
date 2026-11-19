# Lumen Roadmap & Milestones (M1–M5)

Lumen progresses through five tightly scoped milestones. Every milestone preserves the core invariants (`#![forbid(unsafe_code)]` across all content crates, explicit `ResourceLimits`, four-tier `lumen-error` logging, CPU -> GPU / Host `DisplayList` separation, and dual Windows/Linux support).

---

## Overview Matrix

| Milestone | Status | Focus | IPC Mode | Paint & Presentation | Measurable Targets |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **M1** (`0.1.0`) | **Delivered** | Static Core & CPU Pipeline | `InProcessChannel` | `lumen-raster-cpu` | `0` ext. deps, `0` unsafe, `0` panics, `lumen-cli` `< 2 MB`, RSS `< 32 MiB`, first paint `< 15 ms` |
| **M2** (`0.2.0`) | **Delivered** | Native Windowing, Images, Scrolling & Local Links | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `0` ext. deps (`std` only), `13/14` crates `#![forbid(unsafe_code)]`, Win32 `unsafe` audited in `UNSAFE_AUDIT.md`, safe X11 over `UnixStream`, PNG/JPEG decoding |
| **M3** (`0.3.0`) | **Delivered** | Networking, Audited TLS (`rustls`) & Resource Loading | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `rustls` + `webpki-roots` isolated in `lumen-net`, `14/15` crates `#![forbid(unsafe_code)]`, `14/15` crates `0` ext. deps, `lumen-cli` `< 8 MB`, `0` leaked credentials, pre-parse network/stream limits |
| **M4** (`0.4.0`) | **Delivered** | Rich Layout, Forms, Accessibility & Automated WPT Reftest Measurement | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` (GPU `PaintBackend`-ready) | `0` extra ext. deps (`14/15` crates `0` deps), `14/15` crates `#![forbid(unsafe_code)]`, `0` panics under layout/hit-test/form fuzzing, bounded Grid/a11y/form ceilings, automated WPT measurement (`lumen-cli wpt`, `tests/wpt/dashboard.{json,md}`) |
| **M5** | Planned | Multi-Process Isolation & OS Sandbox | `OsIpcChannel` | Isolated Host Backend / GPU | Zero ambient OS rights in content workers, crash recovery without host abort, per-tab RSS `< 48 MiB` |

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

## M5 — Multi-Process Isolation (`OsIpcChannel`) & OS Sandboxing

**Status:** Planned

### Scope

- Replace `InProcessChannel` with `OsIpcChannel` backed by native OS pipes/sockets/shared memory between the privileged host/GPU process, isolated content worker processes, and the dedicated network process.
- OS-level process sandboxing on **Linux** and **Windows** stripping filesystem, network, and direct GPU/window handles from content workers.
- Process supervision and crash recovery: content worker crashes record `ErrorTier::Critical` / `ErrorTier::High` diagnostics and recover cleanly without crashing the host window.

### Acceptance Criteria & Targets

- **Privilege Separation:** Content processes operate with zero ambient filesystem, network, or GPU device access.
- **IPC Robustness:** `0` panics or memory growth spikes under malformed/oversized `OsIpcChannel` fuzz streams (`max_ipc_frame_bytes` enforced).
- **Fault Containment:** Simulated content worker termination is contained and recovered without host termination.
- **Resource Efficiency:** Sandbox worker startup `< 20 ms`; base content-process RSS `< 48 MiB`.

---

## Post-M5 — Isolated Scripting Layer (Future Evaluation)

- Only after **M5** process isolation and OS sandboxing are verified will Lumen evaluate adding an optional scripting layer.
- Any future scripting subsystem will execute inside a dedicated sandboxed boundary with strict time/memory budgets from `lumen-limits` and typed IPC/DOM messaging, keeping the core rendering pipeline safe and deterministic.
