# Lumen

**Lumen** is a safe, modular, security-first web rendering engine written in Rust (`Apache-2.0`).

Lumen is engineered around strict memory safety, explicit resource budgets, deterministic rendering contracts, and process-ready isolation across both **Windows** and **Linux**.

---

## Core Guarantees

- **Minimal, Isolated `unsafe` (`14` of `15` Crates `#![forbid(unsafe_code)]`):** Enforced workspace-wide via `[workspace.lints.rust]` in `Cargo.toml` and `#![forbid(unsafe_code)]` across `14` of the `15` workspace crates (including `lumen-net`). All Lumen-authored `unsafe` code is isolated exclusively in the Win32 FFI backend of `lumen-window` (`UNSAFE_AUDIT.md`), while Linux X11 (`UnixStream`) and `lumen-net` Rust code contain `0` `unsafe` blocks and external TLS primitives (`ring`) live strictly behind the `lumen-net` boundary.
- **Minimal, Boundary-Isolated Dependencies (`14` of `15` Crates Zero External Deps):** All `14` non-network workspace crates (`lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-html`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`, `lumen-display`, `lumen-raster-cpu`, `lumen-ipc`, `lumen-window`, `lumen-engine`, and `lumen-cli`) declare `0` external dependencies (`std` only in all core/content/IPC/window crates). Only `lumen-net` adopts audited TLS (`rustls` + `webpki-roots`), with full attribution in [`DEPENDENCIES.md`](DEPENDENCIES.md).
- **Hard Native Resource Limits (`lumen-limits`):** Every parsing, image decoding, layout, font, display list, framebuffer, navigation history, form text, accessibility tree, IPC, and HTTP/TLS networking stage (`max_grid_tracks`, `max_accessibility_nodes`, `max_form_text_bytes`, `max_url_bytes`, `max_http_header_bytes`, `max_http_headers`, `max_http_body_bytes`, `max_redirects`, `max_subresources_per_document`, `net_connect_timeout_ms`, `net_read_timeout_ms`) enforces explicit ceilings (`ResourceLimits`, `BudgetCounter`) before allocating or traversing untrusted input.
- **Four-Tier Sanitized Error Logging (`lumen-error`):** Runtime failures and unhandled panics are sanitized (redacting credentials, bearer tokens, auth/cookie headers, URLs with userinfo, and control characters) and persisted as JSON Lines into four severity files (`critical.jsonl`, `high.jsonl`, `medium.jsonl`, `low.jsonl`) under `<app_config_dir>/logs/errors/`, including `Subsystem::Net` (`"net"`).
- **Strict CPU -> GPU / Host Contract (`DisplayList` & `PaintBackend`):** Content stages and `lumen-engine` never invoke graphics drivers or OS windowing APIs directly. Layout emits a flat, serializable `DisplayList` (including `DrawImage` for decoded `<img>` bitmaps) consumed by a `PaintBackend` (`lumen-raster-cpu`), while `lumen-window` presents rendered framebuffers on the host side and `build_accessibility_tree` exports bounded semantic accessibility trees.
- **Process-Ready IPC Boundary (`lumen-ipc`):** Content, network, and host pipelines communicate exclusively via typed IPC messages (`HostToContent` including `KeyInput`, `TextInput`, and `FocusNode`; `ContentToHost`; `HostToNet` including `CancelFetch`; `NetToHost` including `FetchError`) over `InProcessChannel` in M1–M4 and isolated OS processes with `OsIpcChannel` + OS sandboxing in M5.
- **Dual-Platform Support:** First-class support and CI validation on both **Windows** and **Linux**.

---

## Workspace Architecture (`15` `lumen-*` Crates)

| Crate | Responsibility |
| :--- | :--- |
| `lumen-limits` | Configurable resource budgets (`ResourceLimits`), `LimitKind`, `BudgetCounter`, dimension checks, Grid/accessibility/form ceilings, and network/subresource limits |
| `lumen-error` | Four-tier severity logging (`ErrorTier`), `Subsystem` tags (including `Image`, `Window`, and `Net`), sanitization (`sanitize_message`), and panic hook |
| `lumen-dom` | Arena-backed DOM tree (`u32` indices), string interner, and `StylesheetSource` descriptors |
| `lumen-html` | Safe HTML5 tokenizer and tree builder extracting `<style>` blocks, `<link rel="stylesheet">` sources, and form controls |
| `lumen-css` | Safe CSS3 tokenizer, expanded selector matcher, cascade, and computed style engine (CSS Grid, `position`, `z-index`, tables, and `overflow` modes) |
| `lumen-font` | Safe TrueType/OpenType font reader and analytical glyph rasterizer |
| `lumen-image` | Safe pure-Rust (`#![forbid(unsafe_code)]`) PNG (fixed/dynamic DEFLATE), baseline JPEG decoders, and bounded Zlib/DEFLATE helpers |
| `lumen-net` | Safe (`#![forbid(unsafe_code)]`) bounded HTTP/1.1 + fail-closed TLS (`rustls` + `webpki-roots`) transport, gzip/deflate inflation, redirects, and origin isolation |
| `lumen-layout` | Block, inline, flexbox, CSS Grid, `<table>`, positioned/`z-index`, overflow scrolling, `<img>`, and form control layout engine with `ViewportScroll`, hit-testing, and `build_accessibility_tree` emitting `DisplayList`s |
| `lumen-display` | Flat, serializable `DisplayList` (`DrawImage`, vector, and glyph primitives) and `PaintBackend` contract |
| `lumen-raster-cpu` | Deterministic CPU 2D RGBA8 rasterizer and pure-Rust PNG encoder |
| `lumen-ipc` | Typed IPC protocol (`HostToContent` with `KeyInput`, `TextInput`, and `FocusNode`; `ContentToHost`; `HostToNet` with `CancelFetch`; `NetToHost` with `FetchError`) and `IpcChannel` abstraction |
| `lumen-window` | Cross-platform native window backend (Win32 FFI audited in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md), safe X11 over `UnixStream`, and `HeadlessWindow`) emitting resize, scroll, pointer, key, `TextInput`, and `FocusChanged` events |
| `lumen-engine` | Safe (`#![forbid(unsafe_code)]`) high-level embedding API orchestrating parsing, `<link rel="stylesheet">` / `<img>` loading, scrolling, focus/form interaction, accessibility snapshots, WPT reftest evaluation, navigation history, and IPC |
| `lumen-cli` | Command-line interface for headless rendering (`render` from file or HTTP/HTTPS URL), interactive native windowing (`open` from file or HTTP/HTTPS URL), benchmarks (`bench`), and automated WPT reftests (`wpt`) |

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

Render a local HTML document or an `http://` / `https://` URL to a PNG image via `lumen-cli`:

```bash
cargo run -p lumen-cli -- render <input.html|url> <output.png>
```

### Interactive Native Window CLI

Open a local HTML document or an `http://` / `https://` URL in a native **Windows** or **Linux** window with remote/local `<link rel="stylesheet">` CSS, `<img>` decoding (PNG/JPEG), viewport scrolling, form/focus interaction, `<a href>` link click navigation, and navigation history:

```bash
cargo run -p lumen-cli -- open <input.html|url>
```

### Benchmarks & Automated WPT Reftest Runner

Run deterministic performance benchmarks (`bench`) or execute the automated Web Platform Tests (WPT) reftest suite under `tests/wpt/` (generating/updating `tests/wpt/dashboard.json` and `tests/wpt/dashboard.md`):

```bash
cargo run -p lumen-cli -- bench
cargo run -p lumen-cli -- wpt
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
- Version `0.4.0` Changelog: [`changelog/0.4.0/en.md`](changelog/0.4.0/en.md) | [`changelog/0.4.0/pt-BR.md`](changelog/0.4.0/pt-BR.md)
- Version `0.3.0` Changelog: [`changelog/0.3.0/en.md`](changelog/0.3.0/en.md) | [`changelog/0.3.0/pt-BR.md`](changelog/0.3.0/pt-BR.md)
- Version `0.2.0` Changelog: [`changelog/0.2.0/en.md`](changelog/0.2.0/en.md) | [`changelog/0.2.0/pt-BR.md`](changelog/0.2.0/pt-BR.md)

---

## License

Licensed under the **Apache License, Version 2.0**. See [`LICENSE`](LICENSE) for full terms.
