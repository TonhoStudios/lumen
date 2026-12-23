# IPC Protocol & Process Architecture

Lumen designs process isolation into its architecture from Milestone 1 through the `lumen-ipc` crate, migrating in Milestone 5 (`v0.5.0`) to OS-backed streaming IPC (`OsIpcChannel`), sandboxed content worker processes (`SandboxSupervisor`), and crash containment.

---

## 1. Architectural Boundary: Content, Network, and Host

Lumen divides responsibilities across three distinct trust domains:

- **Untrusted Content Domain:** Parses raw HTML, CSS, script, font, and image payloads (`lumen-image`), builds the DOM, executes bounded `<script>` logic and DOM event listeners (`lumen-script`), runs cascade and layout (CSS Grid, `<table>`, positioned/`z-index`, form controls, `ViewportScroll`, hit-testing over `<a href>` and interactive controls, and `build_accessibility_tree`), and emits a validated `DisplayList`. Content crates (`lumen-html`, `lumen-dom`, `lumen-script`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) never touch sockets, TLS credentials, or OS window handles.
- **Network Domain (`lumen-net`, Milestone 3):** Isolates TCP/DNS sockets, HTTP/1.1 framing, fail-closed TLS (`rustls` + `webpki-roots`), bounded `gzip`/`deflate` inflation, redirect budgets, and origin/scheme policy (`http://` and `https://` pages are forbidden from fetching or navigating to `file://`). All network payloads are validated against `lumen-limits` before reaching content parsers. Addresses of hosts are kept for 60 seconds, for at most 256 hosts (`dns.rs`).
- **Privileged Host Domain:** Owns OS resources — native window surfaces and input loops via `lumen-window` (Win32 FFI on Windows, 100% safe X11 over `UnixStream` on Linux, or `HeadlessWindow`), `PaintBackend` rasterizer/output files, persistent configuration/log storage, local file resolution, and coordination between Content and Network domains.

Strict crate boundaries reinforce this separation:

- **`lumen-engine` (`#![forbid(unsafe_code)]`)** stays decoupled from `lumen-window` OS handles and raw `rustls` sockets; it coordinates document loading, subresource loading (`<link rel="stylesheet">` and `<img>`), bounded navigation history (`max_history_entries`), `ViewportScroll` state, form/focus interaction, and accessibility snapshot export.
- **`lumen-net` (`#![forbid(unsafe_code)]`)** isolates external TLS dependencies (`rustls` and `webpki-roots`) strictly away from content parsing crates and host windowing.
- **`lumen-window`** lives exclusively on the host presentation side (used by `lumen-cli open` or host embedders), receives rendered RGBA8 `Framebuffer` pixels, and translates OS window resize, scroll, pointer, history navigation, keyboard (`KeyDown` including `Tab`, `Enter`, `Space`), character text input (`WindowEvent::TextInput { ch }`), and window focus (`WindowEvent::FocusChanged { focused }`) events into typed requests without touching DOM, CSS, or TLS internals.

No internal DOM pointer, stylesheet object, TLS key, or raw file descriptor ever crosses the boundary. All cross-domain interaction travels as explicit, length-bounded, typed messages defined in `lumen-ipc`.

---

## 2. Typed Protocol & Frame Budgets

Every message sent through `lumen-ipc` follows strict invariants:

1. **Bounded Frame Size:** Every serialized frame is checked against `ResourceLimits::max_ipc_frame_bytes` (default: `16 MiB`; `80 MiB` in `ResourceLimits::browsing()`, enough for the largest script or decoded image; `1 MiB` in `ResourceLimits::strict_for_tests()`) before allocation or decoding.
2. **Typed Message Variants:** Communication uses explicitly tagged enum variants rather than arbitrary unstructured blobs:
   - **`HostToContent`:**
     - Core & navigation (M1–M3): `LoadDocument`, `Resize`, `Scroll`, `PointerEvent`, `Shutdown`, `NavigateBack`, and `NavigateForward`.
     - Input, focus & sandbox extensions (Milestones 4–5):
       - **`KeyInput { key_code, shift, alt }`** — dispatches typed keyboard navigation/control input (e.g., `Tab` focus cycling, `Enter`, `Space`, arrows, and editing keys) across the IPC boundary.
       - **`TextInput { text }`** — delivers UTF-8 character/string input (originating from `WindowEvent::TextInput { ch }`) to the focused form control, bounded by `max_form_text_bytes` and `max_ipc_frame_bytes`.
       - **`FocusNode { node_id }`** (`Option<u32>`) — explicitly focuses a target arena DOM node (`Some(id)`) or clears active focus (`None`), synchronizing with host focus transitions (`WindowEvent::FocusChanged`).
       - **`PingSandbox` / `SimulateCrash`** (Milestone 5) — queries worker privilege isolation (`SandboxStatus`) or triggers controlled worker termination in crash-recovery tests.
     - Resource broker: **`FetchResponse { request_id, status, final_url, headers, body }`** and **`FetchFailed { request_id, tier, code }`** answer a `ContentToHost::Fetch` with the same id.
     - System fonts: **`SystemFontData { request_id, bytes }`** answers a `ContentToHost::SystemFont { request_id, name }`: the font file (at most 64 MiB), or `None`. A name is a plain file name of at most 64 bytes (ASCII letters, digits and `-_.[]`, not starting with a dot); anything else is a corrupt frame. The host sends a file only when it uses system fallback fonts itself, the name is one of their fixed candidates, and it has not sent that name to this content process before.
   - **`ContentToHost`:** `FrameReady(DisplayList)`, `ImageData { id, width, height, pixels }` and `ViewFrame(bytes)` (embedded-document frames whose images refer to pixels sent once, by content digest), `Busy` (liveness signal that restarts the host's `worker_timeout_ms` wait), `Fetch { request_id, url, method, headers, body, referrer }` (a request the page made after loading, which the host fetches for the sandboxed worker; `referrer` is an address of at most `max_url_bytes` and a policy number, and an unknown number is a corrupt frame), `RequestResource { url }`, `Navigate { url }`, `ErrorEvent { tier, code, message }`, and **`SandboxStatus { pid, sandboxed, fs_blocked, net_blocked, gpu_blocked, estimated_mem_bytes }`** (Milestone 5).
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

### Milestone M5 (Delivered in `0.5.0`): `OsIpcChannel` & OS Sandboxing

- Migrates runtime pipelines in `lumen-engine` (`render_document_pipeline_with_state`, `NavigatorSession::dispatch_ipc_control`, `fetch_url_via_ipc`) to cached **`OsIpcChannel`** (`os_ipc_pair`) backed by OS sockets (`std::os::unix::net::UnixStream::pair` on Unix/Linux and loopback `127.0.0.1` `TcpStream` on Windows).
- `read_lipc_frame` validates the 8-byte `"LIPC"` magic header and `max_ipc_frame_bytes` **before** allocating any payload buffer, eliminating allocation spikes on crafted oversized headers.
- **`SandboxSupervisor` & Worker Scripting:** `lumen-engine` executes `<script>` blocks inside `render_worker_display_list` as well as `render_document_pipeline_with_state`, keeping script fuel (`max_script_steps`), call-depth (`max_script_call_depth`), and heap (`max_script_heap_bytes`) failures confined inside the untrusted content domain and relayed as `ContentToHost::ErrorEvent` diagnostics when running in sandboxed workers.
- `SandboxSupervisor` spawns isolated content child processes (`lumen-cli worker` / `maybe_run_sandbox_worker_from_env`) with `.env_clear()` (stripping `HOME`, `USERPROFILE`, `APPDATA`, `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`), a read-only empty temporary jail `current_dir`, disabled direct disk error logging (`set_sandbox_log_sink_enabled(false)`), and fail-closed `SandboxPolicy` gates blocking ambient filesystem, network, and GPU/window access.
- On worker termination (`SimulateCrash` or unexpected `IPC_CHANNEL_CLOSED`), `SandboxSupervisor` logs `ErrorTier::Critical` (`"CONTENT_WORKER_CRASHED"`) and automatically respawns a fresh worker up to `ResourceLimits::max_worker_restarts` (`ErrorTier::High` `"WORKER_RESTARTS"` when exhausted).

---

## 4. Crash & Recovery Semantics

- **Unhandled Panic or Worker Crash:** If an isolated content or network process aborts or fails sandbox/IPC initialization, the host records an `ErrorTier::Critical` entry (`critical.jsonl`) and isolates the failure to the affected document session instead of crashing the host application.
- **Corrupted Frame:** A malformed or oversized IPC frame triggers `ErrorTier::High` (`high.jsonl`), terminates the untrusted channel/session safely, and preserves host stability.
- **Sanitized Diagnostics:** Error payloads exchanged across IPC (`ContentToHost::ErrorEvent` and `NetToHost::FetchError`) pass through `lumen-error::sanitize_message` before persistence so untrusted content or remote servers cannot forge log lines or leak credentials.
