# Lumen

**Lumen** is a safe, modular, security-first web rendering engine written in Rust (`Apache-2.0`).

Lumen is engineered around strict memory safety, explicit resource budgets, deterministic rendering contracts, and process-ready isolation across both **Windows** and **Linux**.

---

## Core Guarantees

- **Minimal, Isolated `unsafe` (`15` of `16` Crates `#![forbid(unsafe_code)]`):** Enforced workspace-wide via `[workspace.lints.rust]` in `Cargo.toml` and `#![forbid(unsafe_code)]` across `15` of the `16` workspace crates (including `lumen-script` and `lumen-net`). All Lumen-authored `unsafe` code is isolated exclusively in the Win32 FFI backend of `lumen-window` (`UNSAFE_AUDIT.md`), while Linux X11 (`UnixStream`) and `lumen-net` Rust code contain `0` `unsafe` blocks and external TLS primitives (`ring`) live strictly behind the `lumen-net` boundary.
- **Minimal, Boundary-Isolated Dependencies (`15` of `16` Crates Zero External Deps):** All `15` non-network workspace crates (`lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-html`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-layout`, `lumen-display`, `lumen-raster-cpu`, `lumen-ipc`, `lumen-window`, `lumen-engine`, and `lumen-cli`) declare `0` external dependencies (`std` only in all core/content/script/IPC/window crates). Only `lumen-net` adopts audited TLS (`rustls` + `webpki-roots`), with full attribution in [`DEPENDENCIES.md`](DEPENDENCIES.md).
- **Hard Native Resource Limits (`lumen-limits`):** Every parsing, responsive CSS (`max_css_custom_properties`, `max_css_var_depth`, `max_css_math_depth`, `max_selector_nesting_depth`, `max_active_transitions`, `max_keyframes_rules`, `max_keyframes_stops`, `max_active_animations`, `max_shadow_blur_px`, `max_web_fonts`), inline `<svg>` & `<canvas>` drawing (`max_svg_elements`, `max_svg_path_segments`, `max_canvas_elements`, `max_canvas_ops_per_frame`), isolated scripting, microtasks, Web Storage, DOM observation & data parsing (`max_external_scripts`, `max_script_bytes`, `max_script_steps`, `max_script_call_depth`, `max_script_heap_bytes`, `max_microtasks`, `max_pending_timers`, `max_json_depth`, `max_storage_entries`, `max_storage_bytes`, `max_mutation_observers`, `max_mutation_records`), image decoding, layout, font, display list, framebuffer/tile compositing (`max_compositor_tiles`), navigation history, form text, accessibility tree, IPC, sandboxed worker lifecycle (`max_worker_restarts`, `worker_timeout_ms`, `max_sandbox_memory_bytes`), and HTTP/TLS/cookie/cache networking stage (`max_grid_tracks`, `max_accessibility_nodes`, `max_form_text_bytes`, `max_url_bytes`, `max_http_header_bytes`, `max_http_headers`, `max_http_body_bytes`, `max_redirects`, `max_subresources_per_document`, `max_cookies_per_origin`, `max_cookie_bytes`, `max_http_cache_entries`, `max_http_cache_bytes`, `net_connect_timeout_ms`, `net_read_timeout_ms`) enforces explicit ceilings (`ResourceLimits`, `BudgetCounter`) before allocating or traversing untrusted input.
- **Four-Tier Sanitized Error Logging (`lumen-error`):** Runtime failures and unhandled panics are sanitized (redacting credentials, bearer tokens, auth/cookie headers, `HttpOnly` cookies, URLs with userinfo, and control characters) and persisted as JSON Lines into four severity files (`critical.jsonl`, `high.jsonl`, `medium.jsonl`, `low.jsonl`) under `<app_config_dir>/logs/errors/`, including `Subsystem::Net` (`"net"`) and `Subsystem::Script` (`"script"`), while sandboxed workers suppress direct disk writes (`set_sandbox_log_sink_enabled(false)`) and relay errors over IPC.
- **Strict CPU -> GPU / Host Contract (`DisplayList` & `PaintBackend`):** Content stages and `lumen-engine` never invoke graphics drivers or OS windowing APIs directly. Layout emits a flat, serializable `DisplayList` (including `DrawImage` for decoded `<img>` bitmaps, rasterized `linear-gradient()` / `radial-gradient()` backgrounds, `object-fit` sizing, `<canvas>` surfaces, and inline `<svg>` vector graphics, plus `box-shadow`/`text-shadow` and 2D `transform`/`transition`/`@keyframes` geometry) consumed by a `PaintBackend` (`CpuRasterizer` or dirty-region `TileCompositor` in `lumen-raster-cpu`), while `lumen-window` presents rendered framebuffers on the host side and `build_accessibility_tree` exports bounded semantic accessibility trees.
- **Process-Isolated OS IPC Boundary & Sandboxing (`lumen-ipc`, `lumen-engine`):** Content, network, and host pipelines communicate exclusively via typed length-bounded `LIPC` frames (`HostToContent` including `KeyInput`, `TextInput`, `FocusNode`, `PingSandbox`, `SimulateCrash`; `ContentToHost` including `SandboxStatus`; `HostToNet` including `FetchRequest`; `NetToHost`) over **`OsIpcChannel`** (`UnixStream::pair` on Unix/Linux, loopback `TcpStream` on Windows), with **`SandboxSupervisor`** enforcing isolated OS worker processes, fail-closed filesystem/network/GPU capability gates, stripped environments, and crash recovery.
- **Dual-Platform Support:** First-class support and CI validation on both **Windows** and **Linux**.

---

## Workspace Architecture (`16` `lumen-*` Crates)

| Crate | Responsibility |
| :--- | :--- |
| `lumen-limits` | Configurable resource budgets (`ResourceLimits`), `LimitKind`, `BudgetCounter`, dimension checks, Grid/a11y/form/canvas/SVG/transition/`@keyframes`/shadow/MutationObserver/storage/math/JSON/cookie/HTTP-cache/selector-nesting ceilings, worker/sandbox limits, script/timer/var/compositor budgets, and network limits |
| `lumen-error` | Four-tier severity logging (`ErrorTier`), `Subsystem` tags (including `Image`, `Window`, `Net`, and `Script`), sandbox disk-sink toggle, sanitization (`sanitize_message`), and panic hook |
| `lumen-dom` | Arena-backed DOM tree (`u32` indices), string interner, script/mutation/traversal helpers (`classList`, `dataset`, `children`, `layout_rect_or_estimate`, inline styles preserving `--*` verbatim, attributes), bounded `<canvas>` `CanvasSurface` bitmaps, `ScriptSource`, and `StylesheetSource` descriptors |
| `lumen-html` | Safe HTML5 tokenizer and tree builder extracting `<style>` blocks, `<link rel="stylesheet">` sources, inline & external `<script src>` elements, `<canvas>`, inline `<svg>` + void shape tags (`rect`, `circle`, `line`, `polyline`, `polygon`, `path`), and form controls (`<input>` including `radio`, `<textarea>`, `<select>`/`<option>`, `<button>`, `<label>`) |
| `lumen-css` | Safe CSS3 tokenizer, `svg { display: inline-block; }` UA rule, `@media` viewport evaluator (`MediaContext`), `@font-face` & `@keyframes`/`animation` parsers, expanded selector matcher (`:not(...)`, `:is(...)`, `:nth-child(...)` bounded by `max_selector_nesting_depth`, `:active`, `::before`/`::after`), cascade with `--*` / `var()`, `calc()`/`min()`/`max()`/`clamp()`, `linear-gradient()`, `radial-gradient()`, `object-fit`, `box-shadow`/`text-shadow`, `font-family`/`content`, 2D `transform` (`translate*`, `scale*`), `transition`, and computed style engine (CSS Grid, `position`, `z-index`, tables, and `overflow` modes) |
| `lumen-script` | Safe (`#![forbid(unsafe_code)]`, `0` ext. deps, internal `lumen-html` dep for bounded `innerHTML` with `<script>` stripping) bounded AST JavaScript-subset VM with `class`/`extends`/`super`/`this`, `switch`, destructuring, spread (`...`), `Map`, `Set`, `new` constructor syntax, `try`/`catch`/`finally`/`throw`, `Error`, `Promise`/`async`/`await` + bounded microtask queue (`max_microtasks`), `Event`/`CustomEvent` + `dispatchEvent()`, `AbortController`/`AbortSignal`, `Headers`, `Response.headers`, `document.cookie`, `URL`/`URLSearchParams`, `window` (`innerWidth`, `innerHeight`, `location`, `history` with `pushState`/`replaceState`/`back`/`forward`), `MutationObserver` microtask delivery, DOM/CSS/`dataset`/`getBoundingClientRect()` bindings, origin-isolated `localStorage`/`sessionStorage`, `<canvas>` 2D context, `JSON`, `Math`, live IPC-routed (`fetch()` methods/headers/body) & offline `fetch()`, bubbling event dispatch, `setTimeout`/`requestAnimationFrame` timers, fuel stepping (`max_script_steps`), depth caps, and heap byte accounting |
| `lumen-font` | Safe TrueType/OpenType font reader, named web-font `FontRegistry`, and analytical glyph rasterizer |
| `lumen-image` | Safe pure-Rust (`#![forbid(unsafe_code)]`) PNG (fixed/dynamic DEFLATE), baseline JPEG decoders, and bounded Zlib/DEFLATE helpers |
| `lumen-net` | Safe (`#![forbid(unsafe_code)]`) bounded HTTP/1.1 (custom methods/headers/body, header validation) + fail-closed TLS (`rustls` + `webpki-roots`) transport, gzip/deflate inflation, redirects, SOP/CORS validation (`validate_cors_access`, fail-closed `OPTIONS` preflight `CORS_PREFLIGHT_DENIED`), origin-isolated `CookieJar` (`HttpOnly`), bounded `HttpCache` (`Cache-Control`, `ETag`/`304`), and origin isolation |
| `lumen-layout` | Block, inline, flexbox, CSS Grid, `<table>`, positioned/`z-index`, overflow scrolling, `::before`/`::after` pseudo boxes, `FontRegistry` web-font glyph emission, `<img>` (`object-fit: fill|contain|cover`), `<canvas>`, inline `<svg>` intrinsic sizing & bounded vector rasterization, `box-shadow`/`text-shadow`, 2D `transform` geometry, `linear-gradient()` / `radial-gradient()` backgrounds, and form control layout engine (`<select>`/`<option>`, exclusive `<input type="radio">`) with `ViewportScroll`, hit-testing, and `build_accessibility_tree` emitting `DisplayList`s |
| `lumen-display` | Flat, serializable `DisplayList` (`DrawImage`, shadow, vector, and glyph primitives) and `PaintBackend` contract |
| `lumen-raster-cpu` | Deterministic CPU 2D RGBA8 rasterizer (`CpuRasterizer` with bounded shadow blur), dirty-region `64x64` `TileCompositor` (`PaintBackend`), and pure-Rust PNG encoder |
| `lumen-ipc` | Typed `LIPC` IPC protocol (`HostToContent` with `KeyInput`, `TextInput`, `FocusNode`, `PingSandbox`, `SimulateCrash`; `ContentToHost` with `SandboxStatus`; `HostToNet` with `FetchRequest`; `NetToHost`), header-first stream framing, and `OsIpcChannel` / `InProcessChannel` transports |
| `lumen-window` | Cross-platform native window backend (Win32 FFI audited in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md), safe X11 over `UnixStream`, and `HeadlessWindow`) emitting resize, scroll, pointer, key, `TextInput`, and `FocusChanged` events |
| `lumen-engine` | Safe (`#![forbid(unsafe_code)]`) high-level embedding API orchestrating `OsIpcChannel` pipelines, `SandboxSupervisor` process isolation and crash recovery, persistent `TileCompositor`, responsive `@media` viewport re-evaluation, sandboxed `<script>` & ordered `<script src>` execution, live CORS `fetch()` (methods/headers/body, `AbortController`, `OPTIONS` preflight, `CookieJar`, `HttpCache`) over `OsIpcChannel`, `@font-face` web fonts, `:hover`/`:active`/`:focus` & `::before`/`::after`, virtual-clock `transition` & `@keyframes` `animation` interpolation (`tick_timers` / `drive_window`), origin-isolated `NavigatorSession` Web Storage & `<select>`/`radio` form state, subresource loading, accessibility snapshots, WPT evaluation (`60/60` across `12` areas including `web/modern-apps`), and history |
| `lumen-cli` | Command-line interface for headless rendering (`render`), interactive native windowing (`open`), benchmarks (`bench`), automated WPT reftests (`wpt`), and sandboxed worker execution (`worker`) |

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

Try keyboard filtering and history navigation in the [interactive field guide catalog](docs/en/guides/catalog.md).

Try multiline keyboard editing in the [local text editor](docs/en/guides/text-editing.md).

Submit a labeled form to a local receiver with the [GET and POST example](docs/en/guides/forms.md).

Add, edit and remove notes in the [local field notebook](docs/en/guides/live-list.md).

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
| Roadmap & Milestones (M1–M22) | [docs/en/roadmap/milestones.md](docs/en/roadmap/milestones.md) | [docs/pt-BR/roadmap/milestones.md](docs/pt-BR/roadmap/milestones.md) |
| Security Limits & Error Logging | [docs/en/security/limits-and-logging.md](docs/en/security/limits-and-logging.md) | [docs/pt-BR/security/limits-and-logging.md](docs/pt-BR/security/limits-and-logging.md) |
| Contributor & Development Guide | [docs/en/contributing/development-guide.md](docs/en/contributing/development-guide.md) | [docs/pt-BR/contributing/development-guide.md](docs/pt-BR/contributing/development-guide.md) |

- Dependency & Attribution Policy: [`DEPENDENCIES.md`](DEPENDENCIES.md)
- Unsafe Boundary Audit Registry: [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md)
- Version `0.16.0` Changelog: [English](changelog/0.16.0/en.md) | [Português](changelog/0.16.0/pt-BR.md)
- Version `0.15.0` Changelog: [English](changelog/0.15.0/en.md) | [Português](changelog/0.15.0/pt-BR.md)
- Version `0.14.0` Changelog: [English](changelog/0.14.0/en.md) | [Português](changelog/0.14.0/pt-BR.md)
- Version `0.13.0` Changelog: [English](changelog/0.13.0/en.md) | [Português](changelog/0.13.0/pt-BR.md)
- Version `0.12.0` Changelog: [`changelog/0.12.0/en.md`](changelog/0.12.0/en.md) | [`changelog/0.12.0/pt-BR.md`](changelog/0.12.0/pt-BR.md)
- Version `0.11.0` Changelog: [`changelog/0.11.0/en.md`](changelog/0.11.0/en.md) | [`changelog/0.11.0/pt-BR.md`](changelog/0.11.0/pt-BR.md)
- Version `0.10.0` Changelog: [`changelog/0.10.0/en.md`](changelog/0.10.0/en.md) | [`changelog/0.10.0/pt-BR.md`](changelog/0.10.0/pt-BR.md)
- Version `0.9.0` Changelog: [`changelog/0.9.0/en.md`](changelog/0.9.0/en.md) | [`changelog/0.9.0/pt-BR.md`](changelog/0.9.0/pt-BR.md)
- Version `0.8.0` Changelog: [`changelog/0.8.0/en.md`](changelog/0.8.0/en.md) | [`changelog/0.8.0/pt-BR.md`](changelog/0.8.0/pt-BR.md)
- Version `0.7.0` Changelog: [`changelog/0.7.0/en.md`](changelog/0.7.0/en.md) | [`changelog/0.7.0/pt-BR.md`](changelog/0.7.0/pt-BR.md)
- Version `0.6.0` Changelog: [`changelog/0.6.0/en.md`](changelog/0.6.0/en.md) | [`changelog/0.6.0/pt-BR.md`](changelog/0.6.0/pt-BR.md)
- Version `0.5.0` Changelog: [`changelog/0.5.0/en.md`](changelog/0.5.0/en.md) | [`changelog/0.5.0/pt-BR.md`](changelog/0.5.0/pt-BR.md)
- Version `0.4.0` Changelog: [`changelog/0.4.0/en.md`](changelog/0.4.0/en.md) | [`changelog/0.4.0/pt-BR.md`](changelog/0.4.0/pt-BR.md)
- Version `0.3.0` Changelog: [`changelog/0.3.0/en.md`](changelog/0.3.0/en.md) | [`changelog/0.3.0/pt-BR.md`](changelog/0.3.0/pt-BR.md)
- Version `0.2.0` Changelog: [`changelog/0.2.0/en.md`](changelog/0.2.0/en.md) | [`changelog/0.2.0/pt-BR.md`](changelog/0.2.0/pt-BR.md)

---

## License

Licensed under the **Apache License, Version 2.0**. See [`LICENSE`](LICENSE) for full terms.
