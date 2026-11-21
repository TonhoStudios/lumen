# Changelog — 0.9.0

## New features

- Added Milestone 9 resource ceilings in `lumen-limits`: `max_svg_elements` (`64` default / `8` strict), `max_svg_path_segments` (`4_096` / `256`), `max_active_transitions` (`128` / `16`), `max_storage_entries` (`256` / `32`), and `max_storage_bytes` (`512 KiB` / `16 KiB`), alongside `LimitKind::{SvgElements, SvgPathSegments, ActiveTransitions, StorageEntries, StorageBytes}`.
- Added inline `<svg>` vector graphics support: HTML void shape tag handling (`rect`, `circle`, `line`, `polyline`, `polygon`, `path`) in `lumen-html`, the `svg { display: inline-block; }` UA rule in `lumen-css`, and intrinsic sizing plus bounded SVG rasterization (`fill`, `stroke`, `stroke-width`, `opacity`, `viewBox`, `<path d="M L H V Z">`) in `lumen-layout` guarded by `SVG_ELEMENTS` and `SVG_PATH_SEGMENTS`.
- Added CSS 2D `transform` (`translate`, `translateX`, `translateY`, `scale`, `scaleX`, `scaleY`) and deterministic virtual-clock `transition` interpolation (`opacity`, `background-color`, `color`, `width`, `height`, `transform`, driven via `tick_timers`) across `lumen-css`, `lumen-layout`, and `lumen-engine`, capped by `ACTIVE_TRANSITIONS`.
- Added origin-isolated in-memory `localStorage` and `sessionStorage` (partitioned by origin, persisted across navigations in `NavigatorSession`, zero direct disk access from sandboxed workers, bounded by `STORAGE_ENTRIES` and `STORAGE_BYTES`), `element.dataset` (`camelCase` <-> `data-*`), DOM traversal (`children`, `firstElementChild`, `lastElementChild`, `parentElement`), and `getBoundingClientRect()` (`Document::layout_rect_or_estimate`) across `lumen-dom`, `lumen-script`, and `lumen-engine`.
- Expanded the offline WPT conformance corpus with `svg-transforms-storage` (`5` HTML+reference pairs under `tests/wpt/suites/svg-transforms-storage/`), raising verified WPT coverage to `45/45` cases, alongside Reftest 21 (`21_svg_transforms_transitions_and_storage.html`) and `fuzz_svg_transforms_transitions_and_storage_smoke`.

## Improvements

- Bumped all `16` workspace crates to `0.9.0` with `0` additional external dependencies in `Cargo.lock` (`15` of `16` crates remain `std`/internal-only; `rustls` `0.23.46` and `webpki-roots` `1.0.11` remain isolated inside `lumen-net`) and preserved `#![forbid(unsafe_code)]` across `15` of `16` crates (`UNSAFE_AUDIT.md`).
- Updated `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 9 (`0.9.0`).
