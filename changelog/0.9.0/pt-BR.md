# Changelog — 0.9.0

## Novas funcionalidades

- Adicionados os limites do Marco 9 em `lumen-limits`: `max_svg_elements` (`64` padrão / `8` estrito), `max_svg_path_segments` (`4.096` / `256`), `max_active_transitions` (`128` / `16`), `max_storage_entries` (`256` / `32`) e `max_storage_bytes` (`512 KiB` / `16 KiB`), juntamente com `LimitKind::{SvgElements, SvgPathSegments, ActiveTransitions, StorageEntries, StorageBytes}`.
- Adicionado suporte a gráficos vetoriais inline `<svg>`: tratamento de tags void de formas SVG em HTML (`rect`, `circle`, `line`, `polyline`, `polygon`, `path`) em `lumen-html`, regra UA `svg { display: inline-block; }` em `lumen-css` e dimensionamento intrínseco mais rasterização SVG limitada (`fill`, `stroke`, `stroke-width`, `opacity`, `viewBox`, `<path d="M L H V Z">`) em `lumen-layout` protegidos por `SVG_ELEMENTS` e `SVG_PATH_SEGMENTS`.
- Adicionados `transform` CSS 2D (`translate`, `translateX`, `translateY`, `scale`, `scaleX`, `scaleY`) e interpolação determinística de `transition` por relógio virtual (`opacity`, `background-color`, `color`, `width`, `height`, `transform`, avançados via `tick_timers`) entre `lumen-css`, `lumen-layout` e `lumen-engine`, limitados por `ACTIVE_TRANSITIONS`.
- Adicionados `localStorage` e `sessionStorage` em memória isolados por origem (particionados por origem, persistidos entre navegações em `NavigatorSession`, sem acesso direto ao disco por workers em sandbox, limitados por `STORAGE_ENTRIES` e `STORAGE_BYTES`), `element.dataset` (`camelCase` <-> `data-*`), travessia DOM (`children`, `firstElementChild`, `lastElementChild`, `parentElement`) e `getBoundingClientRect()` (`Document::layout_rect_or_estimate`) entre `lumen-dom`, `lumen-script` e `lumen-engine`.
- Expandido o corpus offline de conformidade WPT com `svg-transforms-storage` (`5` pares HTML+referência em `tests/wpt/suites/svg-transforms-storage/`), elevando a suíte verificada para `45/45` casos, além do Reftest 21 (`21_svg_transforms_transitions_and_storage.html`) e de `fuzz_svg_transforms_transitions_and_storage_smoke`.

## Melhorias

- Atualizados todos os `16` crates do workspace para `0.9.0` com `0` dependências externas adicionais em `Cargo.lock` (`15` dos `16` crates permanecem apenas com `std`/internos; `rustls` `0.23.46` e `webpki-roots` `1.0.11` seguem isolados em `lumen-net`), mantendo `#![forbid(unsafe_code)]` em `15` dos `16` crates (`UNSAFE_AUDIT.md`).
- Atualizados `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 9 (`0.9.0`).
