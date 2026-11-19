# Dependencies & Third-Party Attribution

## Strict Dependency Policy

Lumen enforces a minimalist, security-audited dependency policy across all workspace crates:

1. **Zero External Dependencies in Milestone 1 (M1):** The core rendering pipeline (HTML parsing, DOM, CSS cascade, TrueType/OpenType font parsing, layout, display list serialization, CPU 2D rasterization, PNG encoding, IPC framing, resource limits, and error logging) is implemented solely on top of the Rust standard library (`std`).
2. **CI Verification:** On-demand CI runs (`workflow_dispatch`) verify `Cargo.lock` and `cargo metadata` to ensure `0` external packages are introduced during Milestone 1.
3. **Reference Only What Is Used:** Documentation, code comments, and manifest files never cite, list, or promote third-party libraries, tools, engines, or assets that are not actually adopted by Lumen.
4. **Criteria for Future Milestones (M2–M5):** External crates may only be considered in future milestones when strictly justified (for example, audited TLS cryptography for network transport in **M3** or minimal OS windowing/GPU/sandbox bindings in **M2** and **M5**), and must remain isolated from `#![forbid(unsafe_code)]` core content crates whenever possible.
5. **Mandatory Attribution & Licensing:** Whenever a third-party dependency, source file, font, dataset, or asset is adopted in a future milestone, this file (`DEPENDENCIES.md`) and any required `NOTICE` / license notices must be updated in the same change with exact author credits, version, license identifier, and copyright notices.

---

## Current Dependencies — Milestone 1 (`v0.1.0`)

| Scope | External Crates | Runtime Dependency | Notes |
| :--- | :---: | :--- | :--- |
| Entire Workspace (`12` `lumen-*` crates) | **0** | Rust `std` only | Verified by CI via `Cargo.lock` and `cargo metadata --format-version 1 --locked` |

### Internal Workspace Crates (`0` external transitive dependencies)

- `lumen-limits` (`0.1.0`) — `std` only
- `lumen-error` (`0.1.0`) — `lumen-limits`
- `lumen-dom` (`0.1.0`) — `lumen-limits`, `lumen-error`
- `lumen-html` (`0.1.0`) — `lumen-limits`, `lumen-error`, `lumen-dom`
- `lumen-css` (`0.1.0`) — `lumen-limits`, `lumen-error`, `lumen-dom`
- `lumen-font` (`0.1.0`) — `lumen-limits`, `lumen-error`
- `lumen-display` (`0.1.0`) — `lumen-limits`, `lumen-error`
- `lumen-layout` (`0.1.0`) — `lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-css`, `lumen-font`, `lumen-display`
- `lumen-raster-cpu` (`0.1.0`) — `lumen-limits`, `lumen-error`, `lumen-display`, `lumen-font`
- `lumen-ipc` (`0.1.0`) — `lumen-limits`, `lumen-error`, `lumen-display`
- `lumen-engine` (`0.1.0`) — all core `lumen-*` pipeline crates
- `lumen-cli` (`0.1.0`) — `lumen-limits`, `lumen-error`, `lumen-engine`, `lumen-display`, `lumen-raster-cpu`

---

## Future Evaluation Policy (M2–M5)

When later milestones evaluate adopting external components, each candidate must pass:

- **License Compatibility:** Compatible with `Apache-2.0` without conflicting copyleft obligations on core crates.
- **Minimal Attack Surface:** Small transitive dependency tree, active maintenance, and explicit audit of any `unsafe` usage.
- **Process Boundary Isolation:** Any component requiring OS bindings, graphics driver handles, or TLS/network I/O lives in host/network/GPU boundary crates rather than untrusted content parsing crates.
- **Immediate Registration:** Before merging any adopted dependency, its exact crate name, version, license, copyright notice, and architectural justification are recorded here in `DEPENDENCIES.md`.
