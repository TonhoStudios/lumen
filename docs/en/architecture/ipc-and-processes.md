# IPC Protocol & Process Architecture

Lumen designs process isolation into its architecture from Milestone 1 through the `lumen-ipc` crate, even while Milestones 1–4 execute inside a single OS process for rapid deterministic verification.

---

## 1. Architectural Boundary: Content vs. Host (`lumen-engine` vs. `lumen-window`)

Lumen divides responsibilities across two distinct trust domains:

- **Untrusted Content Domain:** Parses raw HTML, CSS, font, and image payloads (`lumen-image`), builds the DOM, runs cascade and layout (applying `ViewportScroll` and hit-testing `<a href>` boxes), and emits a validated `DisplayList`.
- **Privileged Host Domain:** Owns OS resources — native window surfaces and input loops via `lumen-window` (Win32 FFI on Windows, 100% safe X11 over `UnixStream` on Linux, or `HeadlessWindow`), `PaintBackend` rasterizer/output files, persistent configuration/log storage, local file resolution, and future M3 network transport.

A key Milestone 2 boundary enforces strict separation between **`lumen-engine`** and **`lumen-window`**:

- **`lumen-engine` (`#![forbid(unsafe_code)]`)** has zero dependency on `lumen-window` or OS window handles. It coordinates the content pipeline, bounded navigation history (`max_history_entries`), local `<a href>` resolution, and `ViewportScroll` state via `lumen-ipc`.
- **`lumen-window`** lives exclusively on the host presentation side (used by `lumen-cli open` or host embedders), receives rendered RGBA8 `Framebuffer` pixels, and translates OS window resize, scroll, pointer, and history navigation events into typed requests without touching DOM or parsing internals.

No internal DOM pointer, stylesheet object, or raw file descriptor ever crosses the boundary. All cross-domain interaction travels as explicit, length-bounded, typed messages defined in `lumen-ipc`.

---

## 2. Typed Protocol & Frame Budgets

Every message sent through `lumen-ipc` follows strict invariants:

1. **Bounded Frame Size:** Every serialized frame is checked against `ResourceLimits::max_ipc_frame_bytes` (default: `16 MiB`; `1 MiB` in `ResourceLimits::strict_for_tests()`) before allocation or decoding.
2. **Typed Message Variants:** Communication uses explicitly tagged enum variants rather than arbitrary unstructured blobs:
   - **`HostToContent`:** `LoadDocument`, `Resize`, `Scroll`, `PointerEvent`, **`NavigateBack`**, **`NavigateForward`**, and `Shutdown`.
   - **`ContentToHost`:** `FrameReady(DisplayList)`, `RequestResource { url }`, `Navigate { url }`, and `ErrorEvent { tier, code, message }`.
   - **`HostToNet` / `NetToHost` (reserved for M3 networking):** `Fetch`, `ResponseChunk`, and `ResponseEnd`.
   - In Milestone 2, `Scroll` updates `ViewportScroll` offsets, `PointerEvent` triggers hit-testing over `<a href>` links (emitting `ContentToHost::Navigate` back to the host), and `NavigateBack` / `NavigateForward` traverse bounded session history (`ResourceLimits::max_history_entries`).
3. **Fail-Closed Decoding:** Corrupted headers, truncated payloads, out-of-range enum discriminants, or oversized frames are rejected cleanly and logged via `lumen-error` at `ErrorTier::High` (`Subsystem::Ipc`), never triggering panics or unbounded allocations.

---

## 3. Channel Abstraction: `InProcessChannel` -> `OsIpcChannel`

`lumen-ipc` decouples message semantics from the underlying transport via a channel abstraction:

### Milestones M1–M4: `InProcessChannel`

- Operates over safe in-memory queues (`std::sync::mpsc`) within a single process.
- Preserves the exact same serialization, validation, and `max_ipc_frame_bytes` framing checks as cross-process transport, ensuring serialization bugs and budget violations are caught immediately in unit tests and CI.
- Enables deterministic headless execution (`lumen-cli render`, `HeadlessWindow`) and interactive local browsing (`lumen-cli open`) with zero OS IPC setup overhead.

### Milestone M5: `OsIpcChannel` & OS Sandboxing

- Replaces `InProcessChannel` at runtime between the privileged host process and isolated content worker processes with `OsIpcChannel`, backed by OS-native IPC primitives (pipes, domain sockets, or shared-memory rings) on **Windows** and **Linux**.
- Content worker processes drop ambient OS privileges (filesystem, network, and direct GPU/window handles) inside an OS sandbox before parsing any untrusted bytes.
- Because `lumen-engine`, `lumen-layout`, `lumen-image`, and `lumen-display` already speak strictly in typed `lumen-ipc` messages and `DisplayList` frames, migrating from `InProcessChannel` to `OsIpcChannel` requires no rewrite of HTML, CSS, font, image, or layout logic.

---

## 4. Crash & Recovery Semantics

- **Unhandled Panic or Worker Crash:** If an isolated content process aborts or fails sandbox/IPC initialization, the host records an `ErrorTier::Critical` entry (`critical.jsonl`) and isolates the failure to the affected document session instead of crashing the host application.
- **Corrupted Frame:** A malformed or oversized IPC frame triggers `ErrorTier::High` (`high.jsonl`), terminates the untrusted channel/session safely, and preserves host stability.
- **Sanitized Diagnostics:** Error payloads exchanged across IPC pass through `lumen-error::sanitize_message` before persistence so untrusted content cannot forge log lines or leak credentials.
