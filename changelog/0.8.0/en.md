# Changelog — 0.8.0

## New features

- Added Milestone 8 resource ceilings in `lumen-limits`: `max_css_math_depth` (`16` default / `8` strict), `max_canvas_elements` (`64` / `8`), `max_canvas_ops_per_frame` (`10_000` / `512`), and `max_json_depth` (`32` / `8`), alongside `LimitKind::{CssMathDepth, CanvasElements, CanvasOpsPerFrame, JsonDepth}`.
- Added bounded CSS math expressions (`calc()`, `min()`, `max()`, `clamp()`) and `linear-gradient(...)` parsing/cascade (`GradientStop`, `LinearGradient`, `ComputedStyle::background_gradient`, `parse_css_color` export, and `img, canvas { display: inline-block; }` UA rule) in `lumen-css`, enforcing `CSS_MATH_DEPTH`.
- Added in-memory `CanvasSurface` 2D bitmap surfaces (`fillRect`, `strokeRect`, `clearRect`, `beginPath`, `moveTo`, `lineTo`, `arc`, `fill`, `stroke`, `fillText`) on `lumen-dom::Document` guarded by `CANVAS_ELEMENTS`, `CANVAS_OPS_PER_FRAME`, and `validate_image_dimensions`.
- Added intrinsic `<canvas>` layout sizing + `DrawImage` emission and rasterized `linear-gradient()` `DrawImage` primitives in `lumen-layout`.
- Extended `lumen-script` and `lumen-engine` with `<canvas>` 2D bindings (`getContext("2d")`, `width`, `height`), extended `Math` helpers (`PI`, `E`, `sin`, `cos`, `sqrt`, `pow`), strict-depth `JSON.parse`/`JSON.stringify` (`JsonDepth`, `StringBytes`), and bounded offline `fetch()` (`data:` UTF-8/%XX/base64 decoding plus host-registered responses via `NavigatorSession::register_fetch_response`) with settled/rejected `.then()`/`.catch()` promises and fail-closed origin/scheme sanitization (`FETCH_ORIGIN_DENIED`, `FETCH_NOT_FOUND`, `FETCH_INVALID_DATA_URL`).
- Expanded the offline WPT conformance corpus with `canvas-css-math` (`css/canvas-math`, `5` HTML+reference pairs under `tests/wpt/suites/canvas-css-math/`), raising verified WPT coverage to `40/40` cases, alongside Reftest 20 (`20_canvas_gradients_math_and_fetch.html`) and `fuzz_css_math_gradients_canvas_json_and_fetch_smoke`.

## Improvements

- Bumped all `16` workspace crates to `0.8.0` with `0` additional external dependencies in `Cargo.lock` (`15` of `16` crates remain `std`/internal-only; `rustls` `0.23.46` and `webpki-roots` `1.0.11` remain isolated inside `lumen-net`) and preserved `#![forbid(unsafe_code)]` across `15` of `16` crates (`UNSAFE_AUDIT.md`).
- Updated `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 8 (`0.8.0`).
