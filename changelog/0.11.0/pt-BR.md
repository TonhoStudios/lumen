# Changelog — 0.11.0

## Novas funcionalidades

- Adicionados os tetos do Marco 11 em `lumen-limits`: `max_external_scripts` (`32` padrão / `4` estrito), `max_microtasks` (`512` / `64`) e `max_web_fonts` (`16` / `2`), além de `LimitKind::{ExternalScripts, Microtasks, WebFonts}`.
- Adicionada extração em ordem de documento de `<script src="...">` (`ScriptSource::{Inline, External}`, `Document::collect_script_sources`) e carregamento limitado de scripts locais/`http(s)://` entre `lumen-dom` e `lumen-engine` sob `max_external_scripts`, `max_script_bytes` e `max_subresources_per_document`.
- Adicionado roteamento ao vivo de `fetch()` `http://`/`https://` em `lumen-engine` via `OsIpcChannel` -> `lumen-net` (`FetchResolver`, sem jamais expor sockets aos workers em sandbox) com validação fail-closed de Política de Mesma Origem e CORS (`Access-Control-Allow-Origin`, `CORS_ORIGIN_DENIED`), além de `Headers` (`get`, `has`) e metadados `Response.headers` em `lumen-script`.
- Adicionados fila determinística limitada de microtarefas (`max_microtasks`), suporte completo a `Promise` (`Promise.resolve`/`Promise.reject`/`new Promise`/`.then`/`.catch`/`.finally`), funções e arrow functions `async`/`await`, controle de fluxo `try`/`catch`/`finally`/`throw` e construtor `Error` em `lumen-script`.
- Adicionado suporte a regras `@font-face` (`font-family`, `src: url(...)` para `data:font/ttf;base64,...`, `file://` local e `http(s)://` remoto) entre `lumen-css`, `lumen-font` (`FontRegistry`), `lumen-layout` e `lumen-engine` com fallback seguro para a fonte embutida.
- Adicionados estado dinâmico `:active` (`MouseDown`/`MouseUp` no `NavigatorSession`), caixas geradas `::before` e `::after` (`content`, `compute_pseudo_styles_with_state`) em contextos inline e de bloco no `lumen-layout` e paridade em workers em sandbox para `@font-face` `data:`, `::before`/`::after` e `async`/`await`.
- Adicionada a 11ª área offline da suíte WPT `live-web-interactivity` (`web/live-interactivity`), elevando a conformidade verificada para `55/55` casos (`tests/wpt/dashboard.{json,md}`), além de `reftest_23_live_web_interactivity` e `fuzz_m11_async_microtasks_cors_font_face_and_pseudos_smoke`.

## Melhorias

- Atualizados todos os `16` crates do workspace para `0.11.0` com `0` dependências externas adicionais em `Cargo.lock` (`15` dos `16` crates permanecem apenas com `std`/internos; `rustls` `0.23.46` e `webpki-roots` `1.0.11` seguem isolados em `lumen-net`), preservando `#![forbid(unsafe_code)]` em `15` dos `16` crates.
- Removidos avisos de compilação em `lumen-engine` e atualizados `README.md` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 11 (`0.11.0`).
