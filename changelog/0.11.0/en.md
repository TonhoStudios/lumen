# Changelog — 0.11.0

## New features

- Added Milestone 11 resource ceilings in `lumen-limits`: `max_external_scripts` (`32` default / `4` strict), `max_microtasks` (`512` / `64`), and `max_web_fonts` (`16` / `2`), alongside `LimitKind::{ExternalScripts, Microtasks, WebFonts}`.
- Added document-order `<script src="...">` extraction (`ScriptSource::{Inline, External}`, `Document::collect_script_sources`) and bounded local/`http(s)://` script loading across `lumen-dom` and `lumen-engine` under `max_external_scripts`, `max_script_bytes`, and `max_subresources_per_document`.
- Added live `http://`/`https://` `fetch()` routing in `lumen-engine` over `OsIpcChannel` -> `lumen-net` (`FetchResolver`, never exposing sockets to sandboxed content workers) with fail-closed Same-Origin Policy & CORS (`Access-Control-Allow-Origin`) validation (`CORS_ORIGIN_DENIED`), plus `Headers` (`get`, `has`) and `Response.headers` metadata in `lumen-script`.
- Added bounded JavaScript `Promise` / microtask queue scheduling (`max_microtasks`, `Promise.resolve`/`Promise.reject`/`new Promise`/`.then`/`.catch`/`.finally`), `async`/`await` functions and arrow expressions, `try`/`catch`/`finally`/`throw` control flow, and the `Error` constructor in `lumen-script`.
- Added CSS `@font-face` (`font-family`, `src: url(...)` supporting `data:font/ttf;base64,...`, local `file://`, and remote `http(s)://`) across `lumen-css`, `lumen-font` (`FontRegistry`), `lumen-layout`, and `lumen-engine` with safe fallback to the built-in font.
- Added interactive CSS `:active` pseudo-class state (`MouseDown`/`MouseUp` hit-testing in `NavigatorSession`), `::before` and `::after` generated content boxes (`content`, `compute_pseudo_styles_with_state`) across inline and block formatting contexts in `lumen-layout`, and sandboxed worker parity for inline `data:` `@font-face`, `::before`/`::after`, and `async`/`await`.
- Added the 11th offline WPT specification area `live-web-interactivity` (`web/live-interactivity`), expanding verified WPT conformance to `55/55` cases (`tests/wpt/dashboard.{json,md}`), alongside `reftest_23_live_web_interactivity` and `fuzz_m11_async_microtasks_cors_font_face_and_pseudos_smoke`.

## Improvements

- Bumped all `16` workspace crates to `0.11.0` with `0` additional external dependencies in `Cargo.lock` (`15` of `16` crates remain `std`/internal-only; `rustls` `0.23.46` and `webpki-roots` `1.0.11` remain isolated inside `lumen-net`) and preserved `#![forbid(unsafe_code)]` across `15` of `16` crates.
- Eliminated dead code/visibility compiler warnings in `lumen-engine` and updated `README.md` and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 11 (`0.11.0`).
