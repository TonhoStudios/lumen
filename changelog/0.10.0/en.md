# Changelog — 0.10.0

## New features

- Added Milestone 10 resource ceilings in `lumen-limits`: `max_keyframes_rules` (`64` default / `8` strict), `max_keyframes_stops` (`16` / `4`), `max_active_animations` (`128` / `16`), `max_shadow_blur_px` (`64` px / `16` px), `max_mutation_observers` (`32` / `8`), and `max_mutation_records` (`256` / `32`), alongside `LimitKind::{KeyframesRules, KeyframesStops, ActiveAnimations, ShadowBlurPx, MutationObservers, MutationRecords}`.
- Added CSS `@keyframes` rules and `animation` properties (`animation-name`, `animation-duration`, `animation-iteration-count`, `animation-direction`) interpolated deterministically on the virtual clock (`tick_timers` / `drive_window`) over `opacity`, `width`, `height`, `background-color`, `color`, 2D `transform`, `box-shadow`, and `text-shadow`, bounded by `KEYFRAMES_RULES`, `KEYFRAMES_STOPS`, and `ACTIVE_ANIMATIONS`.
- Added visual shadow support (`box-shadow` with spread and blur, and `text-shadow` with blur) across `lumen-css`, `lumen-layout`, `lumen-display`, and `lumen-raster-cpu`, with blur radii capped by `max_shadow_blur_px` (`SHADOW_BLUR_PX`).
- Added JavaScript `new` constructor syntax, `URL` & `URLSearchParams`, `window` (`innerWidth`, `innerHeight`, `location`, `history` with `pushState`/`replaceState`/`back`/`forward` enforcing same-origin guards via `HISTORY_ORIGIN_DENIED` and URL validation via `INVALID_URL` under `Subsystem::Script`), and bounded `MutationObserver` (`observe`, `disconnect`, `takeRecords`) microtask delivery capped by `MUTATION_OBSERVERS` and `MUTATION_RECORDS`.
- Expanded the offline WPT conformance corpus with the `animations-shadows-dom` area (`css/animations-shadows-dom`), raising verified WPT coverage to `50/50` cases across `10` specification areas, alongside Reftest 22 and the 14th fuzz smoke test.

## Improvements

- Bumped all `16` workspace crates to `0.10.0` with `0` additional external dependencies in `Cargo.lock` (`15` of `16` crates remain `std`/internal-only; `rustls` `0.23.46` and `webpki-roots` `1.0.11` remain isolated inside `lumen-net`) and preserved `#![forbid(unsafe_code)]` across `15` of `16` crates (`UNSAFE_AUDIT.md`).
- Updated `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 10 (`0.10.0`).
