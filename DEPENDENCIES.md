# Dependencies & Third-Party Attribution

## Strict Dependency Policy

Lumen enforces a minimalist, security-audited dependency policy across all workspace crates:

1. **Zero External Dependencies in Milestone 1 (M1) & Milestone 2 (M2):** The entire `0.1.0` and `0.2.0` stack — HTML parsing, DOM, CSS cascade, TrueType/OpenType font parsing, PNG (fixed/dynamic DEFLATE) and baseline JPEG decoding (`lumen-image`), layout, display list serialization, CPU 2D rasterization, PNG encoding, IPC framing, resource limits, error logging, and cross-platform native windowing (`lumen-window` over Win32 FFI on Windows and safe X11 over `UnixStream` on Linux) — is implemented solely on top of the Rust standard library (`std`).
2. **CI Verification:** On-demand CI runs (`workflow_dispatch`) verify `Cargo.lock` and `cargo metadata` to ensure `0` external packages are introduced during Milestones 1 and 2.
3. **Reference Only What Is Used:** Documentation, code comments, and manifest files never cite, list, or promote third-party libraries, tools, engines, or assets that are not actually adopted by Lumen.
4. **Criteria for Future Milestones (M3–M5):** External crates may only be considered in future milestones when strictly justified (for example, audited TLS cryptography for network transport in **M3** or minimal OS sandboxing and GPU bindings in **M5** and future GPU work), and must remain isolated from `#![forbid(unsafe_code)]` core content crates whenever possible.
5. **Mandatory Attribution & Licensing:** Whenever a third-party dependency, source file, font, dataset, or asset is adopted in a future milestone, this file (`DEPENDENCIES.md`) and any required `NOTICE` / license notices must be updated in the same change with exact author credits, version, license identifier, and copyright notices.

---

## Current Dependencies — Milestone 1 (`0.1.0`) & Milestone 2 (`0.2.0`)

| Scope | External Crates | Runtime Dependency | Notes |
| :--- | :---: | :--- | :--- |
| Entire Workspace (`14` `lumen-*` crates) | **0** | Rust `std` only | Verified by CI via `Cargo.lock` and `cargo metadata --format-version 1 --locked` |

### `unsafe` Isolation & Audit

- `13` of the `14` workspace crates enforce `#![forbid(unsafe_code)]` (`0` `unsafe` blocks).
- All `unsafe` code is isolated strictly in the **Win32 FFI backend of `lumen-window`** and documented/audited in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md).
- On Linux, `lumen-window`'s X11 backend communicates directly over `std::os::unix::net::UnixStream` in **100% safe Rust** (`0` `unsafe` blocks, `0` external crates).

### Internal Workspace Crates (`0` external transitive dependencies)

- `lumen-limits` (`0.2.0`) — `std` only
- `lumen-error` (`0.2.0`) — `lumen-limits`
- `lumen-dom` (`0.2.0`) — `lumen-limits`, `lumen-error`
- `lumen-html` (`0.2.0`) — `lumen-limits`, `lumen-error`, `lumen-dom`
- `lumen-css` (`0.2.0`) — `lumen-limits`, `lumen-error`, `lumen-dom`
- `lumen-font` (`0.2.0`) — `lumen-limits`, `lumen-error`
- `lumen-image` (`0.2.0`) — `lumen-limits`, `lumen-error`
- `lumen-display` (`0.2.0`) — `lumen-limits`, `lumen-error`
- `lumen-layout` (`0.2.0`) — `lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-css`, `lumen-font`, `lumen-display`
- `lumen-raster-cpu` (`0.2.0`) — `lumen-limits`, `lumen-error`, `lumen-display`, `lumen-font`
- `lumen-ipc` (`0.2.0`) — `lumen-limits`, `lumen-error`, `lumen-display`
- `lumen-window` (`0.2.0`) — `lumen-limits`, `lumen-error`, `lumen-display` (plus direct OS platform interface: Win32 FFI on Windows, X11 over `UnixStream` on Linux)
- `lumen-engine` (`0.2.0`) — core `lumen-*` pipeline crates (decoupled from `lumen-window`)
- `lumen-cli` (`0.2.0`) — `lumen-limits`, `lumen-error`, `lumen-engine`, `lumen-display`, `lumen-raster-cpu`, `lumen-window`

---

## Future Evaluation Policy (M3–M5)

When later milestones evaluate adopting external components (such as audited TLS in **M3** or OS sandboxing bindings in **M5**), each candidate must pass:

- **License Compatibility:** Compatible with `Apache-2.0` without conflicting copyleft obligations on core crates.
- **Minimal Attack Surface:** Small transitive dependency tree, active maintenance, and explicit audit of any `unsafe` usage in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md).
- **Process Boundary Isolation:** Any component requiring OS bindings, graphics driver handles, or TLS/network I/O lives in host/network/sandbox boundary crates rather than untrusted content parsing crates.
- **Immediate Registration:** Before merging any adopted dependency, its exact crate name, version, license, copyright notice, and architectural justification are recorded here in `DEPENDENCIES.md`.
