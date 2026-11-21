# Changelog — 0.7.0

## New features

- Added Milestone 7 resource ceilings in `lumen-limits`: `max_css_custom_properties` (`256` default / `32` strict), `max_css_var_depth` (`16` / `8`), `max_pending_timers` (`256` / `32`), and `max_compositor_tiles` (`4_096` / `256`), alongside `LimitKind::{CssCustomProperties, CssVarDepth, PendingTimers, CompositorTiles}`.
- Added responsive `@media` query parsing and viewport-context evaluation (`MediaContext`, `parse_stylesheet_with_media`) in `lumen-css`, supporting `min-width`, `max-width`, `width`, `min-height`, `max-height`, `height`, `orientation: landscape|portrait`, `prefers-color-scheme: light|dark`, `not`/`only`/`and`, and comma-separated rule branches.
- Added cascaded CSS custom properties (`--*`) and bounded `var(--name, fallback)` expansion in `lumen-css` and `lumen-dom` (`camel_to_kebab` now preserves `--*` property names verbatim), enforcing `CSS_CUSTOM_PROPERTIES` and `CSS_VAR_DEPTH` cycle/depth caps without panicking.
- Added `TileCompositor` (`TILE_SIZE = 64`, `CompositorStats`) in `lumen-raster-cpu` implementing `PaintBackend` over factored `paint_display_list_region` and `validate_display_list_limits`, caching unchanged `64x64` tiles across frames, enforcing `max_compositor_tiles`, and preserving bit-for-bit equality with `CpuRasterizer`.
- Added bounded asynchronous timers (`setTimeout`, `clearTimeout`, `requestAnimationFrame`, `cancelAnimationFrame`) in `lumen-script` capped by `max_pending_timers`, exposing `pending_timer_count`, `virtual_time_ms`, and deterministic `tick_timers` progression plus automatic `0 ms` timer draining on initial document load.
- Wired `@media` viewport evaluation into `lumen-engine` (`render_document_pipeline_with_backend`, `render_existing_document_with_backend`, `sandbox::render_worker_display_list`) and integrated persistent `TileCompositor` caching plus `16 ms` frame ticks into `NavigatorSession` (`compositor_stats`, `pending_timer_count`, `tick_timers`, `drive_window`).
- Expanded the offline WPT conformance corpus with `css-media-vars` (`css/media-vars`, `5` HTML+reference pairs under `tests/wpt/suites/css-media-vars/`), raising verified WPT coverage to `35/35` cases, alongside Reftest 19 (`19_compositor_media_vars_and_timers.html`) and `fuzz_media_queries_css_vars_timers_and_compositor_smoke`.

## Improvements

- Routed `NavigatorSession::render_entry` and `NavigatorSession::render_current` through the persistent session `TileCompositor` so incremental scroll, resize, script, and timer updates only re-rasterize dirty tiles.
- Bumped all `16` workspace crates to `0.7.0` with `0` additional external dependencies in `Cargo.lock` (`15` of `16` crates remain `std`/internal-only; `rustls` `0.23.46` and `webpki-roots` `1.0.11` remain isolated inside `lumen-net`) and preserved `#![forbid(unsafe_code)]` across `15` of `16` crates (`UNSAFE_AUDIT.md`).
- Updated `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 7 (`0.7.0`).
