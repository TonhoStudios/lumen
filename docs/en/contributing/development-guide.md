# Contributor & Development Guide

This guide documents the engineering standards, validation checks, `unsafe` audit rules, changelog workflow, and bilingual documentation rules required for all contributions to **Lumen**.

---

## 1. Local Toolchain & Mandatory Checks

Lumen targets **Windows** and **Linux** using stable Rust (`Edition 2021`). Before completing any code change, run the full verification suite:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

When modifying layout, CSS, HTML, form controls, or rendering stages, also run the automated Web Platform Tests (WPT) reftest harness via `lumen-cli wpt` to evaluate fixtures under `tests/wpt/` and regenerate/verify `tests/wpt/dashboard.json` and `tests/wpt/dashboard.md`:

```bash
cargo run -p lumen-cli -- wpt
```

### Continuous Integration Policy (`.github/workflows/ci.yml`)

Manual CI runs (`workflow_dispatch`) execute on both `ubuntu-latest` and `windows-latest` and verify:

1. Formatting (`cargo fmt --check`)
2. Zero warnings under `cargo clippy --workspace --all-targets -- -D warnings`
3. Passing unit and integration tests (`cargo test --workspace`)
4. **Dependency Isolation Gate (M3–M12):** `cargo metadata --format-version 1 --locked` and `Cargo.lock` verify that every workspace member except `lumen-net`, `lumen-av1` and `lumen-alloc` declares `0` direct external dependencies, core/content/script/IPC/window crates have `0` transitive external dependencies besides the AV1 decoder described below, and external TLS crates (`rustls` and `webpki-roots` plus their locked transitive graph) enter strictly through `lumen-net`. Since `0.16.2` a second boundary, `lumen-alloc`, is the only crate allowed to depend on `mimalloc`, and only the executables `lumen-cli`, `lumen-runtime` and `lumen-content` may depend on `lumen-alloc`. A third boundary, `lumen-av1`, is the only crate allowed to depend on `heifer-av1-dec` and may reach no other external crate; only `lumen-image` may depend on `lumen-av1`.
5. **Release Binary Size Gate:** `lumen-cli` release executable strictly `< 8 MB` (`8,388,608` bytes) on both Linux and Windows. The AV1 decoder and the crates whose speed does not show in page load times are built for size (`[profile.release.package.*]` in `Cargo.toml`).

---

## 2. Testing & Error-Logging Standards

- **Isolated Temporary Test Data:** Tests must never read or depend on personal user directories, home directories, or external internet services. Network tests must run strictly against isolated local loopback listeners or deterministic byte fixtures. Both `tests/reftests/` and `tests/wpt/` (`lumen-cli wpt`) operate deterministically on local repository fixtures without external network access.
- **Error Log Isolation:** Whenever testing code paths that emit `lumen-error` records, redirect thread-local logs to a self-cleaning temporary directory using `lumen_error::ScopedThreadLogDir::new_temp("...")` and use `lumen_limits::ResourceLimits::strict_for_tests()` where appropriate.
- **Headless Window Testing:** Automated tests exercising host window loops should target `lumen_window::HeadlessWindow` rather than requiring a live desktop display server.
- **Memory Budgets:** `crates/lumen-cli/tests/memory_budget.rs` generates fixed, heavy local pages (photos below the viewport, a large script with thousands of custom properties), renders each with `lumen-cli render --report-memory` and fails when the peak memory goes over its budget. A budget is the peak measured when it was set plus room for platform differences. When a change lowers memory for good, lower the budget with it; never raise one without a stated, measured reason.
- **Untrusted Input Coverage:** Every bug fix and parser/decoder/layout/network/IPC feature must include unit tests covering valid inputs, malformed inputs, and resource-limit rejections.
- **Compliance with Four-Tier Logging:** All new or modified error paths must record failures through `lumen-error` at the appropriate `ErrorTier` (`Critical`, `High`, `Medium`, `Low`) and `Subsystem` (including `Image`, `Window`, `Net`, and `Script`) with zero unsanitized secrets, tokens, cookies, or URL credentials.

---

## 3. Code Organization, `unsafe` Audit & Cross-Platform Compatibility

- Keep the repository root clean; place implementation modules inside dedicated crates under `crates/`.
- Keep `unsafe` code forbidden in every workspace member (`unsafe_code = "forbid"` through `[lints] workspace = true`, plus `#![forbid(unsafe_code)]` in each crate root) except the audited boundaries `lumen-window` and `lumen-ffi` (see `AGENTS.md`, rule 13).
- **Mandatory `UNSAFE_AUDIT.md` Registration:** Any Lumen-authored OS-boundary `unsafe` block (currently confined strictly to the **Win32 FFI backend of `lumen-window`**, which sets `#![deny(unsafe_code)]` at the crate root) must have a local safety justification comment and be registered and audited in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) in the same change. Linux X11 windowing must remain 100% safe Rust over `UnixStream`, and external cryptographic primitives (`ring`) must remain isolated behind `lumen-net` and audited in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) & [`DEPENDENCIES.md`](../../../DEPENDENCIES.md).
- Keep **Windows** and **Linux** compatibility intact across path handling, socket timeouts, environment resolution, and conditional `#[cfg(...)]` blocks.

---

## 4. Bilingual Documentation Standard

- **Primary Language:** All official English documentation resides under `docs/en/` (plus root `README.md`, `DEPENDENCIES.md`, and `UNSAFE_AUDIT.md`).
- **Exact Portuguese Mirror (`pt-BR`):** Every file under `docs/en/` must have a synchronized Brazilian Portuguese translation under `docs/pt-BR/` using the exact same folder and file names.
- Never dump all documentation into a single monolithic file; keep topics modular by domain (`architecture/`, `roadmap/`, `security/`, `contributing/`).

---

## 5. Changelog Policy (From Version `0.2.0` Onward)

- **Initial Release (`0.1.0`):** Version `0.1.0` is the initial release and **has no changelog**.
- **Later Releases (`0.2.0+`):** Every subsequent version maintains its own folder under `changelog/<version>/` (for example [`changelog/0.12.0/en.md`](../../../changelog/0.12.0/en.md) and [`changelog/0.12.0/pt-BR.md`](../../../changelog/0.12.0/pt-BR.md)) containing two synchronized files:
  - `changelog/<version>/en.md` (English)
  - `changelog/<version>/pt-BR.md` (Brazilian Portuguese)
- **Required Category Order:**
  - English (`en.md`): `New features`, `Improvements`, `Fixes`
  - Portuguese (`pt-BR.md`): `Novas funcionalidades`, `Melhorias`, `Correções`
- Omit any category that has no entries.
- Update both languages together for every user-visible change. Never rewrite published notes.
- When adding a version folder, run `python tools/distribution/changelog_index.py` and include the [index](../../../changelog/README.md) in the change. Use `--check` to verify it without writing. After a release, and when version notes change on the default branch, the `Refresh changelog index` workflow regenerates the index on the `automation/changelog-index` branch and opens a pull request, or updates the open one, because the default branch accepts changes only through pull requests. Merge it to publish the index. Repository settings must allow GitHub Actions to create pull requests.
- The index uses numeric version order. The workflow refreshes it when notes reach the default branch and after publication succeeds. Only the release workflow passes `--published vX.Y.Z`. A folder above the latest published version stays in development.

---

## 6. Third-Party Attribution & Zero-Leak Verification

- **Strict Dependency & Reference Discipline:** Follow [`DEPENDENCIES.md`](../../../DEPENDENCIES.md). Never cite, list, or reference un-adopted third-party libraries, engines, tools, or assets in docs, comments, or code. Any adopted dependency must carry full author credits, version, SPDX license identifier, and verbatim copyright notices.
- **Zero-Leak Pre-Commit Check:** Never stage or commit `.env`, `.env.*`, keys (`*.pem`, `*.key`, `*.p12`, `*.pfx`), local databases (`*.db`, `*.sqlite`), or log files (`*.log`, `*.jsonl`). Before any commit, inspect `git status`, `git diff`, and `.gitignore`.
