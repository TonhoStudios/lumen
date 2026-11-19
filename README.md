# Lumen

**Lumen** is a safe, modular, security-first web rendering engine written in Rust (`Apache-2.0`).

Lumen is engineered around strict memory safety, explicit resource budgets, deterministic rendering contracts, and process-ready isolation across both **Windows** and **Linux**.

---

## Core Guarantees

- **Zero `unsafe` in Core (`#![forbid(unsafe_code)]`):** Enforced workspace-wide via `[workspace.lints.rust]` in `Cargo.toml` and `#![forbid(unsafe_code)]` in every core crate.
- **Zero External Dependencies in Milestone 1:** Built exclusively on the Rust standard library (`std`) — zero third-party crates at Milestone 1 (`M1`). See [`DEPENDENCIES.md`](DEPENDENCIES.md).
- **Hard Native Resource Limits (`lumen-limits`):** Every parsing, layout, font, display list, framebuffer, and IPC stage enforces explicit compile-time and runtime ceilings (`ResourceLimits`, `BudgetCounter`) before allocating or traversing untrusted input.
- **Four-Tier Sanitized Error Logging (`lumen-error`):** Runtime failures and unhandled panics are sanitized (redacting credentials, tokens, URLs with userinfo, and control characters) and persisted as JSON Lines into four severity files (`critical.jsonl`, `high.jsonl`, `medium.jsonl`, `low.jsonl`) under `<app_config_dir>/logs/errors/`.
- **Strict CPU -> GPU Contract (`DisplayList` & `PaintBackend`):** Content stages never invoke graphics drivers directly. Layout emits a flat, serializable `DisplayList` consumed by a `PaintBackend` (`lumen-raster-cpu` in M1; GPU backend in M2).
- **Process-Ready IPC Boundary (`lumen-ipc`):** Content and host pipelines communicate exclusively via typed IPC messages (`InProcessChannel` in M1–M4; isolated OS processes with `OsIpcChannel` + OS sandboxing in M5).
- **Dual-Platform Support:** First-class support and CI validation on both **Windows** and **Linux**.

---

## Workspace Architecture

| Crate | Responsibility |
| :--- | :--- |
| `lumen-limits` | Configurable resource budgets (`ResourceLimits`), `LimitKind`, and `BudgetCounter` enforcement |
| `lumen-error` | Four-tier severity logging (`ErrorTier`), sanitization (`sanitize_message`), and panic hook |
| `lumen-dom` | Arena-backed DOM tree (`u32` indices) and string interner |
| `lumen-html` | Safe HTML5 tokenizer and tree builder |
| `lumen-css` | Safe CSS3 tokenizer, selector matcher, cascade, and computed style engine |
| `lumen-font` | Safe TrueType/OpenType font reader and analytical glyph rasterizer |
| `lumen-layout` | Block, inline, and flexbox layout engine emitting `DisplayList`s |
| `lumen-display` | Flat, serializable `DisplayList` and `PaintBackend` contract |
| `lumen-raster-cpu` | Deterministic CPU 2D RGBA8 rasterizer and pure-Rust PNG encoder |
| `lumen-ipc` | Typed IPC protocol and channel abstraction (`InProcessChannel` / future `OsIpcChannel`) |
| `lumen-engine` | High-level embedding API orchestrating content and host pipelines |
| `lumen-cli` | Command-line interface for headless rendering and benchmarks |

---

## Quick Start

### Prerequisites

- Rust stable toolchain (Edition 2021) with `rustfmt` and `clippy`
- Supported hosts: **Windows** and **Linux**

### Build, Lint, and Test

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

### Headless Rendering CLI

Render an HTML document to a PNG image via `lumen-cli`:

```bash
cargo run -p lumen-cli -- render <input.html> <output.png>
```

---

## Documentation

All official documentation is modular and synchronized in **English** (primary) and **Brazilian Portuguese (`pt-BR`)**, alongside [`DEPENDENCIES.md`](DEPENDENCIES.md).

| Topic | English (`docs/en/`) | Português (`docs/pt-BR/`) |
| :--- | :--- | :--- |
| Architecture Overview | [docs/en/architecture/overview.md](docs/en/architecture/overview.md) | [docs/pt-BR/architecture/overview.md](docs/pt-BR/architecture/overview.md) |
| IPC & Process Isolation | [docs/en/architecture/ipc-and-processes.md](docs/en/architecture/ipc-and-processes.md) | [docs/pt-BR/architecture/ipc-and-processes.md](docs/pt-BR/architecture/ipc-and-processes.md) |
| Roadmap & Milestones (M1–M5) | [docs/en/roadmap/milestones.md](docs/en/roadmap/milestones.md) | [docs/pt-BR/roadmap/milestones.md](docs/pt-BR/roadmap/milestones.md) |
| Security Limits & Error Logging | [docs/en/security/limits-and-logging.md](docs/en/security/limits-and-logging.md) | [docs/pt-BR/security/limits-and-logging.md](docs/pt-BR/security/limits-and-logging.md) |
| Contributor & Development Guide | [docs/en/contributing/development-guide.md](docs/en/contributing/development-guide.md) | [docs/pt-BR/contributing/development-guide.md](docs/pt-BR/contributing/development-guide.md) |

- Dependency & Attribution Policy: [`DEPENDENCIES.md`](DEPENDENCIES.md)

---

## License

Licensed under the **Apache License, Version 2.0**. See [`LICENSE`](LICENSE) for full terms.
