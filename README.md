# Lumen

**Lumen** is a safe, modular, security-first web rendering engine written in Rust (`Apache-2.0`).

Lumen is engineered around strict memory safety, explicit resource budgets, deterministic rendering contracts, and process-ready isolation across both **Windows** and **Linux**.

---

## Core Guarantees

- **Minimal, Isolated `unsafe` (`13` of `14` Crates `#![forbid(unsafe_code)]`):** Enforced workspace-wide via `[workspace.lints.rust]` in `Cargo.toml` and `#![forbid(unsafe_code)]` across `13` of the `14` workspace crates. All `unsafe` code is isolated exclusively in the Win32 FFI backend of `lumen-window` and audited in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md), while the Linux X11 backend in `lumen-window` is 100% safe Rust over `UnixStream`.
- **Zero External Dependencies in Milestones 1 & 2 (`v0.1.0` & `v0.2.0`):** Built exclusively on the Rust standard library (`std`) — zero third-party crates across all `14` workspace crates. See [`DEPENDENCIES.md`](DEPENDENCIES.md).
- **Hard Native Resource Limits (`lumen-limits`):** Every parsing, image decoding, layout, font, display list, framebuffer, navigation history, and IPC stage enforces explicit compile-time and runtime ceilings (`ResourceLimits`, `BudgetCounter`) before allocating or traversing untrusted input.
- **Four-Tier Sanitized Error Logging (`lumen-error`):** Runtime failures and unhandled panics are sanitized (redacting credentials, tokens, URLs with userinfo, and control characters) and persisted as JSON Lines into four severity files (`critical.jsonl`, `high.jsonl`, `medium.jsonl`, `low.jsonl`) under `<app_config_dir>/logs/errors/`.
- **Strict CPU -> GPU / Host Contract (`DisplayList` & `PaintBackend`):** Content stages and `lumen-engine` never invoke graphics drivers or OS windowing APIs directly. Layout emits a flat, serializable `DisplayList` (including `DrawImage` for decoded `<img>` bitmaps) consumed by a `PaintBackend` (`lumen-raster-cpu`), while `lumen-window` presents rendered framebuffers on the host side.
- **Process-Ready IPC Boundary (`lumen-ipc`):** Content and host pipelines communicate exclusively via typed IPC messages (`InProcessChannel` in M1–M4, including `NavigateBack` and `NavigateForward`; isolated OS processes with `OsIpcChannel` + OS sandboxing in M5).
- **Dual-Platform Support:** First-class support and CI validation on both **Windows** and **Linux**.

---

## Workspace Architecture (`14` `lumen-*` Crates)

| Crate | Responsibility |
| :--- | :--- |
| `lumen-limits` | Configurable resource budgets (`ResourceLimits`), `LimitKind`, `BudgetCounter`, and dimension validation |
| `lumen-error` | Four-tier severity logging (`ErrorTier`), `Subsystem` tags (including `Image` and `Window`), sanitization (`sanitize_message`), and panic hook |
| `lumen-dom` | Arena-backed DOM tree (`u32` indices) and string interner |
| `lumen-html` | Safe HTML5 tokenizer and tree builder |
| `lumen-css` | Safe CSS3 tokenizer, selector matcher, cascade, and computed style engine |
| `lumen-font` | Safe TrueType/OpenType font reader and analytical glyph rasterizer |
| `lumen-image` | Safe pure-Rust (`#![forbid(unsafe_code)]`) PNG (fixed/dynamic DEFLATE) and baseline JPEG decoders |
| `lumen-layout` | Block, inline, flexbox, and `<img>` layout engine with `ViewportScroll` and hit-testing emitting `DisplayList`s |
| `lumen-display` | Flat, serializable `DisplayList` (`DrawImage`, vector, and glyph primitives) and `PaintBackend` contract |
| `lumen-raster-cpu` | Deterministic CPU 2D RGBA8 rasterizer and pure-Rust PNG encoder |
| `lumen-ipc` | Typed IPC protocol (`HostToContent`, `ContentToHost`, `HostToNet`, `NetToHost`) and `IpcChannel` abstraction |
| `lumen-window` | Cross-platform native window backend (Win32 FFI audited in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md), safe X11 over `UnixStream`, and `HeadlessWindow`) |
| `lumen-engine` | Safe (`#![forbid(unsafe_code)]`) high-level embedding API orchestrating parsing, images, scrolling, local `<a href>` navigation history, and IPC |
| `lumen-cli` | Command-line interface for headless rendering (`render`), benchmarks (`bench`), and interactive native windowing (`open`) |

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

### Interactive Native Window CLI

Open a local HTML document in a native **Windows** or **Linux** window with `<img>` decoding (PNG/JPEG), viewport scrolling, local `<a href>` link click navigation, and navigation history:

```bash
cargo run -p lumen-cli -- open <input.html>
```

---

## Documentation & Changelogs

All official documentation is modular and synchronized in **English** (primary) and **Brazilian Portuguese (`pt-BR`)**, alongside [`DEPENDENCIES.md`](DEPENDENCIES.md) and [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md).

| Topic | English (`docs/en/`) | Português (`docs/pt-BR/`) |
| :--- | :--- | :--- |
| Architecture Overview | [docs/en/architecture/overview.md](docs/en/architecture/overview.md) | [docs/pt-BR/architecture/overview.md](docs/pt-BR/architecture/overview.md) |
| IPC & Process Isolation | [docs/en/architecture/ipc-and-processes.md](docs/en/architecture/ipc-and-processes.md) | [docs/pt-BR/architecture/ipc-and-processes.md](docs/pt-BR/architecture/ipc-and-processes.md) |
| Roadmap & Milestones (M1–M5) | [docs/en/roadmap/milestones.md](docs/en/roadmap/milestones.md) | [docs/pt-BR/roadmap/milestones.md](docs/pt-BR/roadmap/milestones.md) |
| Security Limits & Error Logging | [docs/en/security/limits-and-logging.md](docs/en/security/limits-and-logging.md) | [docs/pt-BR/security/limits-and-logging.md](docs/pt-BR/security/limits-and-logging.md) |
| Contributor & Development Guide | [docs/en/contributing/development-guide.md](docs/en/contributing/development-guide.md) | [docs/pt-BR/contributing/development-guide.md](docs/pt-BR/contributing/development-guide.md) |

- Dependency & Attribution Policy: [`DEPENDENCIES.md`](DEPENDENCIES.md)
- Unsafe Boundary Audit Registry: [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md)
- Version `0.2.0` Changelog: [`changelog/0.2.0/en.md`](changelog/0.2.0/en.md) | [`changelog/0.2.0/pt-BR.md`](changelog/0.2.0/pt-BR.md)

---

## License

Licensed under the **Apache License, Version 2.0**. See [`LICENSE`](LICENSE) for full terms.
