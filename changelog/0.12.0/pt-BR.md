# Changelog — 0.12.0

## Novas funcionalidades

- Adicionados os tetos do Marco 12 em `lumen-limits`: `max_cookies_per_origin` (`64` padrão / `8` estrito), `max_cookie_bytes` (`4.096` / `512`), `max_http_cache_entries` (`64` / `8`), `max_http_cache_bytes` (`4 MiB` / `256 KiB`) e `max_selector_nesting_depth` (`8` / `4`), além de `LimitKind::{CookiesPerOrigin, CookieBytes, HttpCacheEntries, HttpCacheBytes, SelectorNestingDepth}`.
- Adicionada rede HTTP interativa entre `lumen-net`, `lumen-ipc`, `lumen-engine` e `lumen-script`: métodos HTTP, cabeçalhos e corpos de requisição em `fetch()` (`HostToNet::FetchRequest`); cancelamento via `AbortController` / `AbortSignal`; validação fail-closed de preflight CORS `OPTIONS` (`CORS_PREFLIGHT_DENIED`) e validação de cabeçalhos HTTP (`INVALID_HTTP_HEADER`); `CookieJar` em memória isolado por origem + `document.cookie` (com isolamento `HttpOnly` e sanitização zero-leak em logs); e `HttpCache` em memória limitado (`Cache-Control` e revalidação `ETag` / `304 Not Modified`).
- Adicionados recursos modernos de JavaScript e APIs DOM em `lumen-script`: `class` / `extends` / `super` / `this`, `switch`, desestruturação de arrays e objetos, sintaxe spread (`...`), coleções `Map` e `Set`, `element.innerHTML` com parsing via dependência interna `lumen-html` e remoção de `<script>`, e `Event` / `CustomEvent` com `dispatchEvent`.
- Adicionados recursos modernos de CSS e controles de formulário interativos entre `lumen-css`, `lumen-html`, `lumen-dom`, `lumen-layout` e `lumen-engine`: seletores `:not(...)`, `:is(...)` e `:nth-child(...)` limitados por `max_selector_nesting_depth`, fundos `radial-gradient(...)`, `object-fit: fill | contain | cover` para elementos substituídos, controles `<select>` / `<option>` e grupos mutuamente exclusivos de `<input type="radio">`.
- Adicionada a 12ª área offline da suíte WPT `web/modern-apps` (`modern-apps`), elevando a conformidade verificada para `60/60` casos (`tests/wpt/dashboard.{json,md}`), além do Reftest 24 e do 16º teste de fuzz smoke.

## Melhorias

- Atualizados todos os `16` crates do workspace para `0.12.0` (com `lumen-html` adicionado como dependência interna de workspace em `lumen-script`) com `0` dependências externas adicionais em `Cargo.lock` (`15` dos `16` crates permanecem apenas com `std`/internos; `rustls` `0.23.46` e `webpki-roots` `1.0.11` seguem isolados em `lumen-net`), preservando `#![forbid(unsafe_code)]` em `15` dos `16` crates.
- Atualizados `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 12 (`0.12.0`), além de limpar o status do Marco 11 em `docs/{en,pt-BR}/roadmap/milestones.md`.
