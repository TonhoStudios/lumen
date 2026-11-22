# Changelog — 0.10.0

## Novas funcionalidades

- Adicionados os limites do Marco 10 em `lumen-limits`: `max_keyframes_rules` (`64` padrão / `8` estrito), `max_keyframes_stops` (`16` / `4`), `max_active_animations` (`128` / `16`), `max_shadow_blur_px` (`64` px / `16` px), `max_mutation_observers` (`32` / `8`) e `max_mutation_records` (`256` / `32`), juntamente com `LimitKind::{KeyframesRules, KeyframesStops, ActiveAnimations, ShadowBlurPx, MutationObservers, MutationRecords}`.
- Adicionadas regras CSS `@keyframes` e propriedades `animation` (`animation-name`, `animation-duration`, `animation-iteration-count`, `animation-direction`) interpoladas deterministicamente no relógio virtual (`tick_timers` / `drive_window`) sobre `opacity`, `width`, `height`, `background-color`, `color`, `transform` 2D, `box-shadow` e `text-shadow`, limitadas por `KEYFRAMES_RULES`, `KEYFRAMES_STOPS` e `ACTIVE_ANIMATIONS`.
- Adicionado suporte visual a sombras (`box-shadow` com spread e blur, e `text-shadow` com blur) entre `lumen-css`, `lumen-layout`, `lumen-display` e `lumen-raster-cpu`, com raio de desfoque limitado por `max_shadow_blur_px` (`SHADOW_BLUR_PX`).
- Adicionados sintaxe de construtor `new` em JavaScript, `URL` e `URLSearchParams`, `window` (`innerWidth`, `innerHeight`, `location`, `history` com `pushState`/`replaceState`/`back`/`forward` impondo verificação de mesma origem via `HISTORY_ORIGIN_DENIED` e validação de URL via `INVALID_URL` em `Subsystem::Script`) e entrega limitada de microtarefas do `MutationObserver` (`observe`, `disconnect`, `takeRecords`) sob `MUTATION_OBSERVERS` e `MUTATION_RECORDS`.
- Expandido o corpus offline de conformidade WPT com a área `animations-shadows-dom` (`css/animations-shadows-dom`), elevando a cobertura WPT verificada para `50/50` casos em `10` áreas de especificação, além do Reftest 22 e do 14º teste de fuzz smoke.

## Melhorias

- Atualizados todos os `16` crates do workspace para `0.10.0` com `0` dependências externas adicionais em `Cargo.lock` (`15` dos `16` crates permanecem apenas com `std`/internos; `rustls` `0.23.46` e `webpki-roots` `1.0.11` seguem isolados em `lumen-net`), mantendo `#![forbid(unsafe_code)]` em `15` dos `16` crates (`UNSAFE_AUDIT.md`).
- Atualizados `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 10 (`0.10.0`).
