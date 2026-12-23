# Workspace Crates

Lumen is a Cargo workspace of small crates with one responsibility each. For how they fit together at runtime, see the [architecture overview](overview.md) and [IPC and process isolation](ipc-and-processes.md).

## Foundation

| Crate | Responsibility |
| :--- | :--- |
| `lumen-limits` | Resource budgets (`ResourceLimits`, `LimitKind`, `BudgetCounter`) for every stage: parsing, CSS, scripting, images, fonts, layout, IPC, sandbox workers and networking. Includes the larger `ResourceLimits::browsing()` preset for real-world pages, and `MemoryGate`, a byte budget that threads share. |
| `lumen-error` | Four-tier severity logging (`ErrorTier`), `Subsystem` tags, message sanitization (`sanitize_message`), the panic hook and the sandbox log-sink toggle. |
| `lumen-url` | URLs as pages see them: the parser, serializer and setters of the WHATWG URL Standard, shared by `lumen-script` (`URL`, `location`, links) and `lumen-net`, and the names of the referrer policies. It only understands URLs; which ones may be loaded is decided in `lumen-net`. |
| `lumen-compress` | Bounded decompressors shared by images, fonts and networking: Zlib/DEFLATE (RFC 1950/1951) and Brotli (RFC 7932). They fail closed on malformed input. |

## Content pipeline

| Crate | Responsibility |
| :--- | :--- |
| `lumen-dom` | Arena-backed DOM tree, string interner, traversal and mutation helpers, inline styles, bounded `<canvas>` bitmaps and script/stylesheet source descriptors. |
| `lumen-html` | HTML5 tokenizer and tree builder: `<style>`, `<link>`, `<script>`, `<canvas>`, inline `<svg>`, `<template>` and form controls. |
| `lumen-css` | CSS tokenizer, selector matcher, cascade with custom properties and `var()`, math functions, `@media`, `@container`, `@font-face`, `@keyframes`, transitions, 2D transforms, gradients, shadows and the computed style engine. |
| `lumen-script` | Bounded JavaScript interpreter (`#![forbid(unsafe_code)]`, no external dependencies): classes, generators, ES modules, `Promise`/`async`/`await`, `Proxy`, regular expressions (with the general categories, binary properties and scripts of the Unicode Character Database for `\p{...}`), `Intl`, DOM and CSSOM bindings, events, `MutationObserver`, Web Storage, `fetch`, timers, fuel stepping, depth caps and heap accounting. |
| `lumen-font` | TrueType/OpenType reader (including color emoji tables), web-font registry and analytical glyph rasterizer. |
| `lumen-image` | PNG, baseline and progressive JPEG, GIF, WebP and AVIF decoders. Bounds the memory that concurrent decodes hold together. |
| `lumen-av1` | Boundary around the external AV1 decoder (`heifer-av1-dec`) that `lumen-image` uses for AVIF pictures: one still picture per call, checked against a pixel limit before decoding. |
| `lumen-layout` | Block, inline, flexbox, grid, table, positioned and floated layout, overflow scrolling, pseudo-elements, images, canvas, inline SVG, shadows, transforms, gradients, form controls, hit testing and the accessibility tree. Emits a `DisplayList`. |
| `lumen-display` | The flat, serializable `DisplayList` and the `PaintBackend` contract between content and host. |
| `lumen-raster-cpu` | Deterministic CPU RGBA8 rasterizer, dirty-region `TileCompositor` and PNG encoder. |

## Network, isolation and host

| Crate | Responsibility |
| :--- | :--- |
| `lumen-net` | Bounded HTTP/1.1 client with fail-closed TLS (`rustls` + `webpki-roots`), content decoding, redirects, the `Referer` of each request and redirect, same-origin and CORS validation with preflight, origin-isolated cookie jar and HTTP cache. |
| `lumen-ipc` | Typed `LIPC` protocol between host, content and network, header-first stream framing and the `OsIpcChannel` / `InProcessChannel` transports. |
| `lumen-window` | Native window backend: Win32 (audited FFI, see [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)), X11 over `UnixStream` and a `HeadlessWindow`. Emits resize, scroll, pointer, key, text-input and focus events. Also reports the device's memory (`physical_memory_bytes`), which sizes the browsing profile's script heap. |
| `lumen-engine` | High-level embedding API: orchestrates the IPC pipelines, `SandboxSupervisor` process isolation and crash recovery, navigation sessions, script execution, live `fetch()`, web fonts, animations, subresource loading, accessibility snapshots and WPT evaluation. |
| [`lumen-webview`](webview.md) | Experimental Rust API for self-contained HTML, input and windowed or offscreen rendering. |
| `lumen-cli` | Command-line front end: `render`, `open`, `bench`, `wpt` and the sandboxed `worker`. |
| `lumen-runtime`, `lumen-content` | Runtime host and dedicated content executable. |
| `lumen-alloc` | Process allocator of the executables (`lumen-cli`, `lumen-runtime`, `lumen-content`): routes allocation through mimalloc. Libraries never depend on it. |
| `lumen-runtime-client`, `lumen-ffi` | Process client and thread-bound C ABI. |
| `lumen-updater` | Offline verification, installation and rollback of signed updates. |
