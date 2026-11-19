# Changelog — 0.2.0

## New features

- Added `lumen-image`: pure-Rust (`#![forbid(unsafe_code)]`, `0` external dependencies) PNG decoder (supporting fixed and dynamic Huffman DEFLATE) and baseline JPEG decoder with pre-allocation dimension validation.
- Added `lumen-window`: cross-platform host windowing crate (`0` external dependencies) featuring an isolated Win32 FFI backend on Windows, a 100% safe Rust X11 client over `UnixStream` on Linux, and `HeadlessWindow` for deterministic testing.
- Added `<img>` element rendering across HTML, layout, and `DisplayList::DrawImage` for local PNG and JPEG images.
- Added viewport scrolling (`ViewportScroll`), hit-testing for local `<a href>` links, and bounded navigation history.
- Added `lumen-cli open <input.html>` subcommand to open and navigate local HTML documents inside a native window.
- Added image and history ceilings to `lumen-limits` (`max_image_width`, `max_image_height`, `max_image_bytes`, `max_images_per_document`, `max_history_entries`, and `ResourceLimits::validate_image_dimensions`).
- Added `Subsystem::Image` and `Subsystem::Window` variants to `lumen-error` for structured four-tier error logging.
- Added `UNSAFE_AUDIT.md` documenting and auditing the isolated Win32 `unsafe` boundary in `lumen-window`, while `13` of `14` workspace crates remain `#![forbid(unsafe_code)]`.

## Improvements

- Extended `lumen-ipc` (`HostToContent::NavigateBack`, `HostToContent::NavigateForward`) and preserved complete decoupling between safe `lumen-engine` (`#![forbid(unsafe_code)]`) and host presentation in `lumen-window`.
- Updated `README.md`, `DEPENDENCIES.md`, and bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 2 (`0.2.0`), preserving `0` external dependencies (`std` only).
