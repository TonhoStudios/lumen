# Lumen Roadmap & Milestones (M1–M5)

Lumen progresses through five tightly scoped milestones. Every milestone preserves the core invariants (`#![forbid(unsafe_code)]` across all content crates, explicit `ResourceLimits`, four-tier `lumen-error` logging, CPU -> GPU / Host `DisplayList` separation, and dual Windows/Linux support).

---

## Overview Matrix

| Milestone | Status | Focus | IPC Mode | Paint & Presentation | Measurable Targets |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **M1** (`0.1.0`) | **Delivered** | Static Core & CPU Pipeline | `InProcessChannel` | `lumen-raster-cpu` | `0` ext. deps, `0` unsafe, `0` panics, `lumen-cli` `< 2 MB`, RSS `< 32 MiB`, first paint `< 15 ms` |
| **M2** (`0.2.0`) | **Delivered** | Native Windowing, Images, Scrolling & Local Links | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `0` ext. deps (`std` only), `13/14` crates `#![forbid(unsafe_code)]`, Win32 `unsafe` audited in `UNSAFE_AUDIT.md`, safe X11 over `UnixStream`, PNG/JPEG decoding |
| **M3** | Planned | Networking, TLS & Resource Loading | `InProcessChannel` | CPU + future GPU `PaintBackend` | Audited TLS, `0` leaked credentials in logs, pre-decode resource budget enforcement |
| **M4** | Planned | Rich Layout, Forms & Interaction | `InProcessChannel` | CPU + future GPU `PaintBackend` | `0` panics under layout/hit-test fuzzing, input-to-paint `< 16 ms`, bounded reflow |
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

## M3 — Networking, Audited TLS & Resource Loading

**Status:** Planned

### Scope

- Privileged host-side HTTP/HTTPS transport and resource loader.
- Integration of audited TLS cryptography evaluated and recorded in [`DEPENDENCIES.md`](../../../DEPENDENCIES.md) upon adoption, with strict certificate validation enabled by default.
- Streaming byte and decompression limits enforced via `lumen-limits` prior to content ingestion.
- Subresource loading pipeline (external stylesheets, web fonts, and decoded images bounded by framebuffer/pixel limits).

### Acceptance Criteria & Targets

- **Credential Hygiene:** `0` leaked tokens, cookies, authorization headers, or URL credentials in any `lumen-error` log tier.
- **Pre-Parse Budgeting:** Oversized or malformed network payloads rejected at the stream boundary before DOM/CSS/font/image allocation.
- **Fail-Closed TLS:** Untrusted or invalid certificates rejected and recorded at `ErrorTier::High`.

---

## M4 — Rich Layout, Forms, Accessibility & Interaction

**Status:** Planned

### Scope

- Layout coverage expansion: CSS Grid, positioned elements (`relative`, `absolute`, `fixed`, `sticky`), tables, and overflow scrolling containers.
- Deterministic hit testing and focus management over arena boxes.
- Typed interactive input events (pointer, keyboard, scroll, focus) sent across `lumen-ipc`.
- Built-in form controls and platform accessibility tree export hooks on Windows and Linux.

### Acceptance Criteria & Targets

- **Stability:** `0` panics and `0` unbounded reflow loops (`BudgetCounter` enforcement on `max_layout_steps`).
- **Responsiveness:** Input-to-updated-`DisplayList` latency `< 16 ms` on reference interactive documents.

---

## M5 — Multi-Process Isolation (`OsIpcChannel`) & OS Sandboxing

**Status:** Planned

### Scope

- Replace `InProcessChannel` with `OsIpcChannel` backed by native OS pipes/sockets/shared memory between the privileged host/GPU process and isolated content worker processes.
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
