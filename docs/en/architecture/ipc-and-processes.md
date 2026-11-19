# IPC Protocol & Process Architecture

Lumen designs process isolation into its architecture from Milestone 1 through the `lumen-ipc` crate, even while Milestones 1–4 execute inside a single OS process for rapid deterministic verification.

---

## 1. Architectural Boundary: Content, Network, and Host

Lumen divides responsibilities across three distinct trust domains:

- **Untrusted Content Domain:** Parses raw HTML, CSS, font, and image payloads (`lumen-image`), builds the DOM, runs cascade and layout (CSS Grid, `<table>`, positioned/`z-index`, form controls, `ViewportScroll`, hit-testing over `<a href>` and interactive controls, and `build_accessibility_tree`), and emits a validated `DisplayList`. Content crates (`lumen-html`, `lumen-dom`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) never touch sockets, TLS credentials, or OS window handles.
- **Network Domain (`lumen-net`, Milestone 3):** Isolates TCP/DNS sockets, HTTP/1.1 framing, fail-closed TLS (`rustls` + `webpki-roots`), bounded `gzip`/`deflate` inflation, redirect budgets, and origin/scheme policy (`http://` and `https://` pages are forbidden from fetching or navigating to `file://`). All network payloads are validated against `lumen-limits` before reaching content parsers.
- **Privileged Host Domain:** Owns OS resources — native window surfaces and input loops via `lumen-window` (Win32 FFI on Windows, 100% safe X11 over `UnixStream` on Linux, or `HeadlessWindow`), `PaintBackend` rasterizer/output files, persistent configuration/log storage, local file resolution, and coordination between Content and Network domains.

Strict crate boundaries reinforce this separation:

- **`lumen-engine` (`#![forbid(unsafe_code)]`)** stays decoupled from `lumen-window` OS handles and raw `rustls` sockets; it coordinates document loading, subresource loading (`<link rel="stylesheet">` and `<img>`), bounded navigation history (`max_history_entries`), `ViewportScroll` state, form/focus interaction, and accessibility snapshot export.
- **`lumen-net` (`#![forbid(unsafe_code)]`)** isolates external TLS dependencies (`rustls` and `webpki-roots`) strictly away from content parsing crates and host windowing.
- **`lumen-window`** lives exclusively on the host presentation side (used by `lumen-cli open` or host embedders), receives rendered RGBA8 `Framebuffer` pixels, and translates OS window resize, scroll, pointer, history navigation, keyboard (`KeyDown` including `Tab`, `Enter`, `Space`), character text input (`WindowEvent::TextInput { ch }`), and window focus (`WindowEvent::FocusChanged { focused }`) events into typed requests without touching DOM, CSS, or TLS internals.

No internal DOM pointer, stylesheet object, TLS key, or raw file descriptor ever crosses the boundary. All cross-domain interaction travels as explicit, length-bounded, typed messages defined in `lumen-ipc`.

---

## 2. Typed Protocol & Frame Budgets

Every message sent through `lumen-ipc` follows strict invariants:

1. **Bounded Frame Size:** Every serialized frame is checked against `ResourceLimits::max_ipc_frame_bytes` (default: `16 MiB`; `1 MiB` in `ResourceLimits::strict_for_tests()`) before allocation or decoding.
2. **Typed Message Variants:** Communication uses explicitly tagged enum variants rather than arbitrary unstructured blobs:
   - **`HostToContent`:**
     - Core & navigation (M1–M3): `LoadDocument`, `Resize`, `Scroll`, `PointerEvent`, `Shutdown`, `NavigateBack`, and `NavigateForward`.
     - Input & focus extensions (Milestone 4):
       - **`KeyInput { key_code, shift, alt }`** — dispatches typed keyboard navigation/control input (e.g., `Tab` focus cycling, `Enter`, `Space`, arrows, and editing keys) across the IPC boundary.
       - **`TextInput { text }`** — delivers UTF-8 character/string input (originating from `WindowEvent::TextInput { ch }`) to the focused form control, bounded by `max_form_text_bytes` and `max_ipc_frame_bytes`.
       - **`FocusNode { node_id }`** (`Option<u32>`) — explicitly focuses a target arena DOM node (`Some(id)`) or clears active focus (`None`), synchronizing with host focus transitions (`WindowEvent::FocusChanged`).
   - **`ContentToHost`:** `FrameReady(DisplayList)`, `RequestResource { url }`, `Navigate { url }`, and `ErrorEvent { tier, code, message }`.
   - **`HostToNet` (Milestone 3 Network Separation):**
     - `Fetch { request_id, url }` — requests a bounded HTTP/HTTPS fetch from the network domain.
     - **`CancelFetch { request_id }`** — cancels an in-flight or queued fetch cleanly when navigating away, closing a session, or exceeding subresource limits.
   - **`NetToHost` (Milestone 3 Network Separation):**
     - `ResponseChunk { request_id, data }` — streams bounded response bytes back to the host.
     - `ResponseEnd { request_id, status }` — signals clean response completion with HTTP status code.
     - **`FetchError { request_id, tier, code, message }`** — reports sanitized TLS, origin-policy, timeout, redirect, or HTTP budget failures across IPC with structured `ErrorTier` (`High` for TLS/security policy violations, `Medium` for timeouts and limit rejections).
3. **Fail-Closed Decoding:** Corrupted headers, truncated payloads, out-of-range enum discriminants, invalid UTF-8 strings, or oversized frames are rejected cleanly and logged via `lumen-error` at `ErrorTier::High` (`Subsystem::Ipc`), never triggering panics or unbounded allocations.

---

## 3. Channel Abstraction: `InProcessChannel` -> `OsIpcChannel`

`lumen-ipc` decouples message semantics from the underlying transport via a channel abstraction:

### Milestones M1–M4: `InProcessChannel`

- Operates over safe in-memory queues (`std::sync::mpsc`) within a single process.
- Preserves the exact same serialization, validation, and `max_ipc_frame_bytes` framing checks across `HostToContent` (including `KeyInput`, `TextInput`, and `FocusNode`), `ContentToHost`, `HostToNet` (including `CancelFetch`), and `NetToHost` (including `FetchError`), ensuring serialization bugs and budget violations are caught immediately in unit tests and CI.
- Enables deterministic headless execution (`lumen-cli render`, `HeadlessWindow`) and interactive local/remote browsing (`lumen-cli open`) with zero OS IPC setup overhead.

### Milestone M5: `OsIpcChannel` & OS Sandboxing

- Replaces `InProcessChannel` at runtime between the privileged host process, isolated content worker processes, and the dedicated network process with `OsIpcChannel`, backed by OS-native IPC primitives (pipes, domain sockets, or shared-memory rings) on **Windows** and **Linux**.
- Content worker processes drop ambient OS privileges (filesystem, network, and direct GPU/window handles) inside an OS sandbox before parsing any untrusted bytes.
- Because `lumen-engine`, `lumen-layout`, `lumen-image`, `lumen-net`, and `lumen-display` already speak strictly in typed `lumen-ipc` messages (`HostToContent`, `ContentToHost`, `HostToNet`, `NetToHost`) and `DisplayList` frames, migrating from `InProcessChannel` to `OsIpcChannel` requires no rewrite of HTML, CSS, font, image, layout, or network logic.

---

## 4. Crash & Recovery Semantics

- **Unhandled Panic or Worker Crash:** If an isolated content or network process aborts or fails sandbox/IPC initialization, the host records an `ErrorTier::Critical` entry (`critical.jsonl`) and isolates the failure to the affected document session instead of crashing the host application.
- **Corrupted Frame:** A malformed or oversized IPC frame triggers `ErrorTier::High` (`high.jsonl`), terminates the untrusted channel/session safely, and preserves host stability.
- **Sanitized Diagnostics:** Error payloads exchanged across IPC (`ContentToHost::ErrorEvent` and `NetToHost::FetchError`) pass through `lumen-error::sanitize_message` before persistence so untrusted content or remote servers cannot forge log lines or leak credentials.
