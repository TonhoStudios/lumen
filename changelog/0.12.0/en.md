# Changelog — 0.12.0

## New features

- Added Milestone 12 resource ceilings in `lumen-limits`: `max_cookies_per_origin` (`64` default / `8` strict), `max_cookie_bytes` (`4,096` / `512`), `max_http_cache_entries` (`64` / `8`), `max_http_cache_bytes` (`4 MiB` / `256 KiB`), and `max_selector_nesting_depth` (`8` / `4`), alongside `LimitKind::{CookiesPerOrigin, CookieBytes, HttpCacheEntries, HttpCacheBytes, SelectorNestingDepth}`.
- Added interactive HTTP networking across `lumen-net`, `lumen-ipc`, `lumen-engine`, and `lumen-script`: `fetch()` custom HTTP methods, headers, and request bodies (`HostToNet::FetchRequest`); `AbortController` / `AbortSignal` request cancellation; fail-closed CORS `OPTIONS` preflight validation (`CORS_PREFLIGHT_DENIED`) and HTTP header validation (`INVALID_HTTP_HEADER`); origin-isolated in-memory `CookieJar` + `document.cookie` (with `HttpOnly` isolation and zero-leak log sanitization); and bounded in-memory `HttpCache` (`Cache-Control` and `ETag` / `304 Not Modified` revalidation).
- Added modern JavaScript & DOM APIs in `lumen-script`: `class` / `extends` / `super` / `this`, `switch` statements, array and object destructuring, spread syntax (`...`), `Map` and `Set` collections, `element.innerHTML` fragment parsing (via internal `lumen-html`) with `<script>` stripping, and `Event` / `CustomEvent` with `dispatchEvent`.
- Added modern CSS & interactive form controls across `lumen-css`, `lumen-html`, `lumen-dom`, `lumen-layout`, and `lumen-engine`: `:not(...)`, `:is(...)`, and `:nth-child(...)` selectors bounded by `max_selector_nesting_depth`, `radial-gradient(...)` backgrounds, `object-fit: fill | contain | cover` for replaced elements, `<select>` / `<option>` dropdown controls, and mutually exclusive `<input type="radio">` groups.
- Added the 12th offline WPT specification area `web/modern-apps` (`modern-apps`), expanding verified WPT conformance to `60/60` cases (`tests/wpt/dashboard.{json,md}`), alongside Reftest 24 and the 16th fuzz smoke test.

## Improvements

- Bumped all `16` workspace crates to `0.12.0` (adding `lumen-html` as an internal workspace dependency of `lumen-script`) with `0` additional external dependencies in `Cargo.lock` (`15` of `16` crates remain `std`/internal-only; `rustls` `0.23.46` and `webpki-roots` `1.0.11` remain isolated inside `lumen-net`) and preserved `#![forbid(unsafe_code)]` across `15` of `16` crates.
- Updated `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 12 (`0.12.0`), while cleaning up Milestone 11 roadmap status in `docs/{en,pt-BR}/roadmap/milestones.md`.
