# Changelog — 0.8.0

## Novas funcionalidades

- Adicionados os limites do Marco 8 em `lumen-limits`: `max_css_math_depth` (`16` padrão / `8` estrito), `max_canvas_elements` (`64` / `8`), `max_canvas_ops_per_frame` (`10_000` / `512`) e `max_json_depth` (`32` / `8`), juntamente com `LimitKind::{CssMathDepth, CanvasElements, CanvasOpsPerFrame, JsonDepth}`.
- Adicionadas expressões matemáticas CSS limitadas (`calc()`, `min()`, `max()`, `clamp()`) e leitura/cascata de `linear-gradient(...)` (`GradientStop`, `LinearGradient`, `ComputedStyle::background_gradient`, exportação de `parse_css_color` e regra UA `img, canvas { display: inline-block; }`) em `lumen-css`, impondo o teto `CSS_MATH_DEPTH`.
- Adicionadas superfícies bitmap 2D em memória `CanvasSurface` (`fillRect`, `strokeRect`, `clearRect`, `beginPath`, `moveTo`, `lineTo`, `arc`, `fill`, `stroke`, `fillText`) em `lumen-dom::Document` protegidas por `CANVAS_ELEMENTS`, `CANVAS_OPS_PER_FRAME` e `validate_image_dimensions`.
- Adicionados dimensionamento intrínseco de `<canvas>` + emissão `DrawImage` e primitivas `DrawImage` rasterizadas de `linear-gradient()` em `lumen-layout`.
- Estendidos `lumen-script` e `lumen-engine` com bindings `<canvas>` 2D (`getContext("2d")`, `width`, `height`), helpers estendidos de `Math` (`PI`, `E`, `sin`, `cos`, `sqrt`, `pow`), `JSON.parse`/`JSON.stringify` com limite estrito de profundidade (`JsonDepth`, `StringBytes`) e `fetch()` offline limitado (decodificação `data:` UTF-8/%XX/base64 e respostas registradas via `NavigatorSession::register_fetch_response`) com promises `.then()`/`.catch()` e isolamento fail-closed de origem/esquema (`FETCH_ORIGIN_DENIED`, `FETCH_NOT_FOUND`, `FETCH_INVALID_DATA_URL`).
- Expandido o corpus offline de conformidade WPT com `canvas-css-math` (`css/canvas-math`, `5` pares HTML+referência em `tests/wpt/suites/canvas-css-math/`), elevando a suíte verificada para `40/40` casos, além do Reftest 20 (`20_canvas_gradients_math_and_fetch.html`) e de `fuzz_css_math_gradients_canvas_json_and_fetch_smoke`.

## Melhorias

- Atualizados todos os `16` crates do workspace para `0.8.0` com `0` dependências externas adicionais em `Cargo.lock` (`15` dos `16` crates permanecem apenas com `std`/internos; `rustls` `0.23.46` e `webpki-roots` `1.0.11` seguem isolados em `lumen-net`), mantendo `#![forbid(unsafe_code)]` em `15` dos `16` crates (`UNSAFE_AUDIT.md`).
- Atualizados `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 8 (`0.8.0`).
