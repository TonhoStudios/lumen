# Changelog — 0.7.0

## Novas funcionalidades

- Adicionados os limites do Marco 7 em `lumen-limits`: `max_css_custom_properties` (`256` padrão / `32` estrito), `max_css_var_depth` (`16` / `8`), `max_pending_timers` (`256` / `32`) e `max_compositor_tiles` (`4_096` / `256`), juntamente com `LimitKind::{CssCustomProperties, CssVarDepth, PendingTimers, CompositorTiles}`.
- Adicionada avaliação de queries responsivas `@media` baseadas em viewport (`MediaContext`, `parse_stylesheet_with_media`) em `lumen-css`, com suporte a `min-width`, `max-width`, `width`, `min-height`, `max-height`, `height`, `orientation: landscape|portrait`, `prefers-color-scheme: light|dark`, `not`/`only`/`and` e listas separadas por vírgula.
- Adicionadas CSS custom properties em cascata (`--*`) e expansão limitada de `var(--nome, fallback)` em `lumen-css` e `lumen-dom` (`camel_to_kebab` agora preserva nomes `--*` literalmente), impondo os tetos `CSS_CUSTOM_PROPERTIES` e `CSS_VAR_DEPTH` contra ciclos e excessos sem panics.
- Adicionado `TileCompositor` (`TILE_SIZE = 64`, `CompositorStats`) em `lumen-raster-cpu` implementando `PaintBackend` sobre `paint_display_list_region` e `validate_display_list_limits`, mantendo cache de tiles `64x64` inalterados entre quadros, impondo `max_compositor_tiles` e preservando igualdade bit a bit com `CpuRasterizer`.
- Adicionados timers assíncronos limitados (`setTimeout`, `clearTimeout`, `requestAnimationFrame`, `cancelAnimationFrame`) em `lumen-script` sob o teto `max_pending_timers`, expondo `pending_timer_count`, `virtual_time_ms`, avanço determinístico em `tick_timers` e drenagem automática de timers de `0 ms` no carregamento inicial.
- Integrada a avaliação responsiva `@media` em `lumen-engine` (`render_document_pipeline_with_backend`, `render_existing_document_with_backend`, `sandbox::render_worker_display_list`), além de `TileCompositor` persistente e ticks de quadro de `16 ms` em `NavigatorSession` (`compositor_stats`, `pending_timer_count`, `tick_timers`, `drive_window`).
- Expandido o corpus offline de conformidade WPT com `css-media-vars` (`css/media-vars`, `5` pares HTML+referência em `tests/wpt/suites/css-media-vars/`), elevando a suíte verificada para `35/35` casos, além do Reftest 19 (`19_compositor_media_vars_and_timers.html`) e de `fuzz_media_queries_css_vars_timers_and_compositor_smoke`.

## Melhorias

- Roteados `NavigatorSession::render_entry` e `NavigatorSession::render_current` pelo `TileCompositor` persistente da sessão para que atualizações incrementais de rolagem, redimensionamento, script e timers re-rasterizem apenas tiles sujos.
- Atualizados todos os `16` crates do workspace para `0.7.0` com `0` dependências externas adicionais em `Cargo.lock` (`15` dos `16` crates permanecem apenas com `std`/internos; `rustls` `0.23.46` e `webpki-roots` `1.0.11` seguem isolados em `lumen-net`), mantendo `#![forbid(unsafe_code)]` em `15` dos `16` crates (`UNSAFE_AUDIT.md`).
- Atualizados `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 7 (`0.7.0`).
