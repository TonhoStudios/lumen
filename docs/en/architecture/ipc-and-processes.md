# IPC Protocol & Process Architecture

Lumen designs process isolation into its architecture from Milestone 1 through the `lumen-ipc` crate, even while Milestone 1–4 execute inside a single OS process for rapid deterministic verification.

---

## 1. Architectural Boundary: Content vs. Host

Lumen divides responsibilities across two distinct trust domains:

- **Untrusted Content Domain:** Parses raw HTML, CSS, and font payloads, builds the DOM, runs cascade and layout, and emits a validated `DisplayList`.
- **Privileged Host Domain:** Owns OS resources (window surfaces, GPU `PaintBackend` / CPU rasterizer output files, persistent configuration/log storage, and future M3 network transport).

No internal DOM pointer, stylesheet object, or raw file descriptor ever crosses the boundary. All cross-domain interaction travels as explicit, length-bounded, typed messages defined in `lumen-ipc`.

---

## 2. Typed Protocol & Frame Budgets

Every message sent through `lumen-ipc` follows strict invariants:

1. **Bounded Frame Size:** Every serialized frame is checked against `ResourceLimits::max_ipc_frame_bytes` (default: `16 MiB`; `1 MiB` in `ResourceLimits::strict_for_tests()`) before allocation or decoding.
2. **Typed Message Variants:** Requests (e.g., render document payload with viewport dimensions and `ResourceLimits`) and responses (e.g., serialized `DisplayList`, structured `LumenError` summaries, or frame telemetry) use explicitly versioned/tagged message types rather than arbitrary unstructured blobs.
3. **Fail-Closed Decoding:** Corrupted headers, truncated payloads, out-of-range enum discriminants, or oversized frames are rejected cleanly and logged via `lumen-error` at `ErrorTier::High` (`Subsystem::Ipc`), never triggering panics or unbounded allocations.

---

## 3. Channel Abstraction: `InProcessChannel` -> `OsIpcChannel`

`lumen-ipc` decouples message semantics from the underlying transport via a channel abstraction:

### Milestones M1–M4: `InProcessChannel`

- Operates over safe in-memory queues within a single process.
- Preserves the exact same serialization, validation, and `max_ipc_frame_bytes` framing checks as cross-process transport, ensuring serialization bugs and budget violations are caught immediately in unit tests and CI.
- Enables deterministic headless execution (`lumen-cli render`) with zero OS IPC setup overhead.

### Milestone M5: `OsIpcChannel` & OS Sandboxing

- Replaces `InProcessChannel` at runtime between the privileged host process and isolated content worker processes with `OsIpcChannel`, backed by OS-native IPC primitives (pipes, domain sockets, or shared-memory rings) on **Windows** and **Linux**.
- Content worker processes drop ambient OS privileges (filesystem, network, and direct GPU/window handles) inside an OS sandbox before parsing any untrusted bytes.
- Because `lumen-engine`, `lumen-layout`, and `lumen-display` already speak strictly in typed `lumen-ipc` messages and `DisplayList` frames, migrating from `InProcessChannel` to `OsIpcChannel` requires no rewrite of HTML, CSS, font, or layout logic.

---

## 4. Crash & Recovery Semantics

- **Unhandled Panic or Worker Crash:** If an isolated content process aborts or fails sandbox/IPC initialization, the host records an `ErrorTier::Critical` entry (`critical.jsonl`) and isolates the failure to the affected document session instead of crashing the host application.
- **Corrupted Frame:** A malformed or oversized IPC frame triggers `ErrorTier::High` (`high.jsonl`), terminates the untrusted channel/session safely, and preserves host stability.
- **Sanitized Diagnostics:** Error payloads exchanged across IPC pass through `lumen-error::sanitize_message` before persistence so untrusted content cannot forge log lines or leak credentials.
