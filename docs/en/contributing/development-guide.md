# Contributor & Development Guide

This guide documents the engineering standards, validation checks, changelog workflow, and bilingual documentation rules required for all contributions to **Lumen**.

---

## 1. Local Toolchain & Mandatory Checks

Lumen targets **Windows** and **Linux** using stable Rust (`Edition 2021`). Before completing any code change, run the full verification suite:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

### Continuous Integration Policy (`.github/workflows/ci.yml`)

Manual CI runs (`workflow_dispatch`) execute on both `ubuntu-latest` and `windows-latest` and verify:

1. Formatting (`cargo fmt --check`)
2. Zero warnings under `cargo clippy --workspace --all-targets -- -D warnings`
3. Passing unit and integration tests (`cargo test --workspace`)
4. **Milestone 1 Dependency Gate:** `0` external dependencies in `Cargo.lock` and `cargo metadata --format-version 1 --locked`
5. **Release Binary Size Gate:** `lumen-cli` release executable strictly `< 2 MB` (`2,097,152` bytes) on both Linux and Windows

---

## 2. Testing & Error-Logging Standards

- **Isolated Temporary Test Data:** Tests must never read or depend on personal user directories, home directories, or external network services.
- **Error Log Isolation:** Whenever testing code paths that emit `lumen-error` records, redirect thread-local logs to a self-cleaning temporary directory using `lumen_error::ScopedThreadLogDir::new_temp("...")` and use `lumen_limits::ResourceLimits::strict_for_tests()` where appropriate.
- **Untrusted Input Coverage:** Every bug fix and parser/layout/IPC feature must include unit tests covering valid inputs, malformed inputs, and resource-limit rejections.
- **Compliance with Four-Tier Logging:** All new or modified error paths must record failures through `lumen-error` at the appropriate `ErrorTier` (`Critical`, `High`, `Medium`, `Low`) with zero unsanitized secrets.

---

## 3. Code Organization & Cross-Platform Compatibility

- Keep the repository root clean; place implementation modules inside dedicated crates under `crates/`.
- Enforce `#![forbid(unsafe_code)]` across all core crates.
- Keep **Windows** and **Linux** compatibility intact across path handling, environment resolution, and conditional `#[cfg(...)]` blocks.

---

## 4. Bilingual Documentation Standard

- **Primary Language:** All official English documentation resides under `docs/en/` (plus root `README.md` and `DEPENDENCIES.md`).
- **Exact Portuguese Mirror (`pt-BR`):** Every file under `docs/en/` must have a synchronized Brazilian Portuguese translation under `docs/pt-BR/` using the exact same folder and file names.
- Never dump all documentation into a single monolithic file; keep topics modular by domain (`architecture/`, `roadmap/`, `security/`, `contributing/`).

---

## 5. Changelog Policy (From Version `0.2.0` Onward)

- **Initial Release (`0.1.0`):** Version `0.1.0` is the initial release and **has no changelog**.
- **Later Releases (`0.2.0+`):** Every subsequent version must maintain its own folder under `changelog/<version>/` (for example, `changelog/0.2.0/`) containing two synchronized files:
  - `changelog/<version>/en.md` (English)
  - `changelog/<version>/pt-BR.md` (Brazilian Portuguese)
- **Required Category Order:**
  - English (`en.md`): `New features`, `Improvements`, `Fixes`
  - Portuguese (`pt-BR.md`): `Novas funcionalidades`, `Melhorias`, `Correções`
- Omit any category that has no entries.
- Update the in-progress version's changelog in both languages within the same change whenever introducing user-visible behavior or fixes. Never rewrite changelogs of already-released versions.

---

## 6. Third-Party Attribution & Zero-Leak Verification

- **Strict Dependency & Reference Discipline:** Follow [`DEPENDENCIES.md`](../../../DEPENDENCIES.md). Never cite, list, or reference un-adopted third-party libraries, engines, tools, or assets in docs, comments, or code. Any adopted dependency must carry full author credits, license identifiers, and copyright notices.
- **Zero-Leak Pre-Commit Check:** Never stage or commit `.env`, `.env.*`, keys (`*.pem`, `*.key`, `*.p12`, `*.pfx`), local databases (`*.db`, `*.sqlite`), or log files (`*.log`, `*.jsonl`). Before any commit, inspect `git status`, `git diff`, and `.gitignore`.
