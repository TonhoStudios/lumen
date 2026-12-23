<div align="center">

# Lumen

**A safe, modular, security-first web rendering engine written in Rust.**

HTML · CSS · JavaScript · images · fonts · networking · process isolation — all in one workspace, with memory safety and explicit resource budgets as first-class design goals.

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux-lightgrey.svg)](#quick-start)
[![Unsafe](https://img.shields.io/badge/unsafe-isolated-success.svg)](UNSAFE_AUDIT.md)

[Quick start](#quick-start) · [What it does](#what-it-does) · [Architecture](#architecture) · [Documentation](#documentation) · [Changelog](changelog/README.md)

</div>

---

## Why Lumen?

Browser engines parse hostile input all day: HTML, CSS, scripts, fonts, images and network traffic from anyone on the internet. Lumen is built on the idea that this should not require giving up memory safety or predictability.

- **Memory safe by construction.** The content pipeline forbids `unsafe` code. The Win32 backend and native SDK boundary are documented in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md).
- **Tiny dependency surface.** Parsers, layout, scripting, image/font decoding and compression are written from scratch on top of `std`. The only external dependencies are the audited TLS stack (`rustls` + `webpki-roots`) inside `lumen-net`, the AV1 decoder for AVIF images (`heifer-av1-dec`, safe Rust) inside `lumen-av1` and the mimalloc allocator that the executables link through `lumen-alloc`; see [`DEPENDENCIES.md`](DEPENDENCIES.md).
- **Bounded by design.** Every parser, decoder, script and network stage checks explicit ceilings (`ResourceLimits`) *before* it allocates or recurses, so hostile input fails closed instead of exhausting memory or CPU.
- **Process-isolated.** Content, network and host run behind typed, length-bounded IPC frames, with sandboxed worker processes and crash recovery.
- **Deterministic.** Layout produces a flat, serializable display list; a CPU rasterizer turns it into pixels, so the same input renders the same output.
- **Windows and Linux first-class.**

## What it does

| Area | Highlights |
| :--- | :--- |
| **HTML** | HTML5 tokenizer and tree builder, forms, tables, inline SVG, `<canvas>`, `<template>`, Shadow DOM and `<slot>` |
| **CSS** | Cascade, custom properties and `var()`, `calc()`/`min()`/`max()`/`clamp()`, `@media`, `@font-face`, `@keyframes`, transitions, 2D transforms, gradients, shadows, flexbox, grid, tables, `float`, positioning |
| **JavaScript** | A bounded interpreter with classes, generators, ES modules (`import`/`export`/dynamic `import()`), `Promise`/`async`/`await`, `Proxy`, destructuring, regular expressions, `Intl`, `fetch`, Web Storage, DOM events and `MutationObserver` |
| **Graphics** | PNG, baseline and progressive JPEG, SVG, TrueType/OpenType text, CPU rasterizer with dirty-region tile compositing |
| **Networking** | HTTP/1.1 over TLS, gzip/deflate/Brotli, redirects, CORS with preflight, origin-isolated cookies and HTTP cache |
| **Host** | Native Windows and Linux (X11) windows, scrolling, focus, form input, link navigation, history, accessibility tree |
| **Quality** | Unit, regression, fuzz and Web Platform Test (WPT) reftest suites; four-tier sanitized error logging |

Lumen is under active development: it is regularly tested against real, popular websites, and each release lists what it fixed. See the [changelogs](changelog/README.md).

## Quick start

### Prerequisites

- Rust stable toolchain (Edition 2021) with `rustfmt` and `clippy`
- Windows or Linux

### Render a page to a PNG

```bash
cargo run -p lumen-cli -- render <input.html|url> <output.png>
```

Useful options:

```bash
# Choose the viewport size
cargo run -p lumen-cli -- render https://example.com out.png --width 1024 --height 768

# Let timers run for 2 seconds of virtual time, for pages that build themselves after loading
cargo run -p lumen-cli -- render https://example.com out.png --settle 2000
```

### Open a page in a native window

```bash
cargo run -p lumen-cli -- open <input.html|url>
```

Scroll, click links, fill in forms and navigate back and forward. Try the interactive examples:
[field guide catalog](docs/en/guides/catalog.md) ·
[text editor](docs/en/guides/text-editing.md) ·
[forms](docs/en/guides/forms.md) ·
[field notebook](docs/en/guides/live-list.md)

### Distribute Lumen WebView

The [experimental runtime and SDKs](docs/en/architecture/distribution.md) support standalone, embedded and offscreen use. To create local packages from the workspace root, run the following commands with the [build prerequisites](docs/en/architecture/distribution.md) installed.

```sh
cargo build --workspace --release --locked
python tools/distribution/package.py
python tools/distribution/smoke.py
python tools/distribution/registries.py
```

Find portable binaries and archives under `target/distribution/0.16.2/`. Keep the content helper beside the runtime. This preview may change its APIs.

### Embed HTML in a Rust application

The experimental [Lumen WebView](docs/en/architecture/webview.md) displays self-contained HTML in a host window or provides an RGBA8 buffer. The application owns the event loop.

```sh
cargo run -p lumen-webview --example windowed
cargo run -p lumen-webview --example offscreen
```

Press Escape to close the view and Enter to reopen it. The offscreen example writes `target/webview.png`.

### Benchmarks and WPT reftests

```bash
cargo run -p lumen-cli -- bench
cargo run -p lumen-cli -- wpt
```

`wpt` runs the reftests under `tests/wpt/` and updates `tests/wpt/dashboard.json` and `tests/wpt/dashboard.md`.

### Build, lint and test

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

## Architecture

Lumen is a workspace of small crates with one responsibility each. Content stages never touch the GPU or the OS windowing API: they only produce a display list that the host paints.

```mermaid
flowchart LR
    NET["lumen-net<br/>HTTP / TLS / cookies / cache"] --> HTML["lumen-html<br/>tokenizer + tree builder"]
    HTML --> DOM["lumen-dom<br/>arena DOM"]
    DOM --> CSS["lumen-css<br/>cascade + computed style"]
    DOM <--> JS["lumen-script<br/>JavaScript VM"]
    CSS --> LAYOUT["lumen-layout<br/>block / inline / flex / grid / table"]
    LAYOUT --> DL["lumen-display<br/>DisplayList"]
    DL --> RASTER["lumen-raster-cpu<br/>rasterizer + tiles"]
    RASTER --> WIN["lumen-window<br/>Windows / Linux"]
    IMG["lumen-image<br/>lumen-font<br/>lumen-compress"] --> LAYOUT
    ENGINE["lumen-engine<br/>orchestration + sandbox"] -. "typed IPC (lumen-ipc)" .- NET
    ENGINE -. orchestrates .- LAYOUT
    VIEW["lumen-webview"] --> ENGINE
    VIEW --> WIN
```

Every crate is listed, with its responsibility, in [Workspace crates](docs/en/architecture/crates.md). Cross-cutting crates are `lumen-limits` (resource budgets) and `lumen-error` (sanitized error logging); `lumen-cli` is the command-line front end.

## Security model

- **Resource limits** — `lumen-limits` defines the budgets (`ResourceLimits`, `BudgetCounter`) that every stage checks before allocating or traversing untrusted input. A `ResourceLimits::browsing()` preset offers larger budgets for real-world pages.
- **Sandboxing** — content, network and host communicate only through typed `LIPC` frames; a `SandboxSupervisor` runs isolated worker processes with stripped environments and crash recovery.
- **Sanitized logging** — failures are written to `<app_config_dir>/logs/errors/` as JSON Lines in four severity files (`critical`, `high`, `medium`, `low`). Credentials, tokens, auth and cookie headers and control characters are redacted before anything reaches the disk.

Details: [Security limits and error logging](docs/en/security/limits-and-logging.md) and [IPC and process isolation](docs/en/architecture/ipc-and-processes.md).

## Documentation

All documentation is modular and kept in sync in **English** (primary) and **Brazilian Portuguese**.

| Topic | English | Português (pt-BR) |
| :--- | :--- | :--- |
| Architecture overview | [overview](docs/en/architecture/overview.md) | [visão geral](docs/pt-BR/architecture/overview.md) |
| Workspace crates | [crates](docs/en/architecture/crates.md) | [crates](docs/pt-BR/architecture/crates.md) |
| IPC and process isolation | [ipc-and-processes](docs/en/architecture/ipc-and-processes.md) | [ipc-and-processes](docs/pt-BR/architecture/ipc-and-processes.md) |
| Roadmap and milestones | [milestones](docs/en/roadmap/milestones.md) | [milestones](docs/pt-BR/roadmap/milestones.md) |
| Runtime and SDKs | [Distribution](docs/en/architecture/distribution.md) | [Distribuição](docs/pt-BR/architecture/distribution.md) |
| Lumen WebView | [WebView](docs/en/roadmap/webview.md) | [WebView](docs/pt-BR/roadmap/webview.md) |
| Security limits and logging | [limits-and-logging](docs/en/security/limits-and-logging.md) | [limits-and-logging](docs/pt-BR/security/limits-and-logging.md) |
| Contributor guide | [development-guide](docs/en/contributing/development-guide.md) | [development-guide](docs/pt-BR/contributing/development-guide.md) |
| Debugging page rendering | [debugging-pages](docs/en/contributing/debugging-pages.md) | [depuração de páginas](docs/pt-BR/contributing/debugging-pages.md) |

Also: [`DEPENDENCIES.md`](DEPENDENCIES.md) (third-party attribution and licenses) and [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md) (unsafe boundary registry).

## Changelog

The [changelog index](changelog/README.md) highlights the latest release and lists versions in development, with links to the English and Brazilian Portuguese notes for each version.

## Contributing

Read the [contributor guide](docs/en/contributing/development-guide.md) and the project rules in [`AGENTS.MD`](AGENTS.MD) first. In short: add tests for every change, keep `cargo fmt`, `cargo clippy -D warnings` and `cargo test` green, update the changelog and documentation in both languages, and never commit secrets.

## License

Licensed under the **Apache License, Version 2.0**. See [`LICENSE`](LICENSE) for the full terms.
