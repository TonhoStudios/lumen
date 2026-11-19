# Changelog — 0.4.0

## New features

- Added CSS Grid layout and style support (`display: grid`, `grid-template-columns`, `grid-template-rows`, `GridTrackSize::{Auto, Px, Percent, Fr}`, column/row spans bounded by `max_grid_tracks`), `<table>` (`table`, `table-row`, `table-cell`) layout, positioned elements (`position: static|relative|absolute|fixed|sticky` with `top`/`right`/`bottom`/`left` offsets and `z-index` stacking order), `overflow: scroll|auto` containers, and expanded CSS selectors across `lumen-css` and `lumen-layout`.
- Added built-in HTML form control rendering (`<input>`, `<textarea>`, `<button>`, `<label>`), bounded form text state (`max_form_text_bytes`), and deterministic focus navigation across arena DOM nodes in `lumen-layout` and `lumen-engine`.
- Added bounded semantic accessibility tree export (`build_accessibility_tree`) capped by `max_accessibility_nodes` across Windows and Linux without platform-unsafe FFI.
- Added automated Web Platform Tests (WPT) reftest corpus under `tests/wpt/` and the `lumen-cli wpt` subcommand to evaluate reftests deterministically and emit `tests/wpt/dashboard.json` and `tests/wpt/dashboard.md`.
- Extended `lumen-ipc` with `HostToContent::KeyInput`, `HostToContent::TextInput`, and `HostToContent::FocusNode`, and extended `lumen-window` with `KeyCode::{Tab, Enter, Space}`, `WindowEvent::TextInput`, and `WindowEvent::FocusChanged` across both `Win32Window` (`WM_SETFOCUS`, `WM_KILLFOCUS`, `WM_CHAR`) and safe X11 (`FocusIn`/`FocusOut`, `XK_TAB`, `XK_RETURN`, `XK_SPACE`).
- Added Milestone 4 resource limits to `lumen-limits`: `max_grid_tracks` (`256` default / `32` strict), `max_accessibility_nodes` (`10,000` / `256`), and `max_form_text_bytes` (`4,096` / `256`), together with `LimitKind::GridTracks` (`GRID_TRACKS`), `LimitKind::AccessibilityNodes` (`ACCESSIBILITY_NODES`), and `LimitKind::FormTextBytes` (`FORM_TEXT_BYTES`).

## Improvements

- Bumped all `15` workspace crates to `0.4.0` with `0` additional external dependencies in `Cargo.lock`, preserving `0` external dependencies (`std` only) across `14` of `15` crates while keeping `rustls` (`0.23.46`) and `webpki-roots` (`1.0.11`) strictly isolated inside `lumen-net`.
- Preserved `#![forbid(unsafe_code)]` across `14` of `15` workspace crates and introduced `0` new `unsafe` blocks or FFI declarations across all M4 layout, CSS, form control, accessibility, WPT, IPC, and Win32/X11 input additions.
- Updated `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 4 (`0.4.0`).
