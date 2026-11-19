# Lumen Roadmap & Milestones (M1–M5)

Lumen progresses through five tightly scoped milestones. Every milestone preserves the core invariants (`#![forbid(unsafe_code)]` in core crates, explicit `ResourceLimits`, four-tier `lumen-error` logging, CPU -> GPU `DisplayList` separation, and dual Windows/Linux support).

---

## Overview Matrix

| Milestone | Focus | IPC Mode | Paint Backend | Measurable Targets |
| :--- | :--- | :--- | :--- | :--- |
| **M1** (`0.1.0`) | Static Core & CPU Pipeline | `InProcessChannel` | `lumen-raster-cpu` | `0` ext. deps, `0` unsafe, `0` panics, `lumen-cli` `< 2 MB`, RSS `< 32 MiB`, first paint `< 15 ms` |
| **M2** | Native Windowing & GPU Backend | `InProcessChannel` | GPU `PaintBackend` | `0` core unsafe, `60+` FPS (`< 16.6 ms` frame), first paint `< 30 ms`, RSS `< 64 MiB` |
| **M3** | Networking, TLS & Resource Loading | `InProcessChannel` | CPU + GPU `PaintBackend` | Audited TLS, `0` leaked credentials in logs, pre-decode resource budget enforcement |
| **M4** | Rich Layout, Forms & Interaction | `InProcessChannel` | CPU + GPU `PaintBackend` | `0` panics under layout/hit-test fuzzing, input-to-paint `< 16 ms`, bounded reflow |
| **M5** | Multi-Process Isolation & OS Sandbox | `OsIpcChannel` | Isolated Host GPU | Zero ambient OS rights in content workers, crash recovery without host abort, per-tab RSS `< 48 MiB` |

---

## M1 — Static Core & Deterministic CPU Pipeline (`v0.1.0`)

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

## M2 — Native Windowing & GPU `PaintBackend`

### Scope

- Implement a hardware-accelerated `PaintBackend` in a dedicated host/GPU boundary crate consuming the exact `DisplayList` contract from `lumen-display`.
- Native window surface creation and event loop integration for **Windows** and **Linux**.
- Incremental display list diffing / damage regions and glyph/surface caching.
- Any minimal OS windowing or GPU driver bindings required at the host boundary are evaluated strictly against [`DEPENDENCIES.md`](../../../DEPENDENCIES.md) and isolated outside content crates.

### Acceptance Criteria & Targets

- **Core Purity:** `0` `unsafe` in all content-processing crates (`lumen-dom`, `lumen-html`, `lumen-css`, `lumen-font`, `lumen-layout`, `lumen-display`, `lumen-limits`, `lumen-error`).
- **Frame Pacing:** Sustained `>= 60 FPS` (`< 16.6 ms` frame budget) on reference scrollable static layouts.
- **First Paint & Memory:** `< 30 ms` cold surface + first paint; `< 64 MiB` host peak RSS.

---

## M3 — Networking, Audited TLS & Resource Loading

### Scope

- Privileged host-side HTTP/HTTPS transport and resource loader.
- Integration of audited TLS cryptography evaluated and recorded in [`DEPENDENCIES.md`](../../../DEPENDENCIES.md) upon adoption, with strict certificate validation enabled by default.
- Streaming byte and decompression limits enforced via `lumen-limits` prior to content ingestion.
- Subresource loading pipeline (external stylesheets, web fonts, and decoded images bounded by framebuffer/pixel limits).

### Acceptance Criteria & Targets

- **Credential Hygiene:** `0` leaked tokens, cookies, authorization headers, or URL credentials in any `lumen-error` log tier.
- **Pre-Parse Budgeting:** Oversized or malformed network payloads rejected at the stream boundary before DOM/CSS/font allocation.
- **Fail-Closed TLS:** Untrusted or invalid certificates rejected and recorded at `ErrorTier::High`.

---

## M4 — Rich Layout, Forms, Accessibility & Interaction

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

### Scope

- Replace `InProcessChannel` with `OsIpcChannel` backed by native OS pipes/sockets/shared memory between the privileged host/GPU process and isolated content worker processes.
- OS-level process sandboxing on **Linux** and **Windows** stripping filesystem, network, and direct GPU/window handles from content workers.
- Process supervision and crash recovery: content worker crashes record `ErrorTier::Critical` / `ErrorTier::High` diagnostics and recover cleanly without crashing the host window.

### Acceptance Criteria & Targets

- **Privilege Separation:** Content processes operate with zero ambient filesystem, network, or GPU device access.
- **IPC Robustness:** `0` host panics or memory growth spikes under malformed/oversized `OsIpcChannel` fuzz streams (`max_ipc_frame_bytes` enforced).
- **Fault Containment:** Simulated content worker termination is contained and recovered without host termination.
- **Resource Efficiency:** Sandbox worker startup `< 20 ms`; base content-process RSS `< 48 MiB`.

---

## Post-M5 — Isolated Scripting Layer (Future Evaluation)

- Only after **M5** process isolation and OS sandboxing are verified will Lumen evaluate adding an optional scripting layer.
- Any future scripting subsystem will execute inside a dedicated sandboxed boundary with strict time/memory budgets from `lumen-limits` and typed IPC/DOM messaging, keeping the core rendering pipeline safe and deterministic.
